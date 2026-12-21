//! Live tmux screens and explicitly focused input. Bounded read-only scrollback; no emulation or resize.
use super::*;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::process::Stdio;
use std::time::Instant;

const LIVE_VIEW_FORMAT: &str = "#{pane_width} #{pane_height} #{cursor_x} #{cursor_y} #{?cursor_flag,1,0} #{?bracket_paste_flag,1,0} #{?keypad_cursor_flag,1,0} #{history_size} #{?alternate_on,1,0} #{?mouse_any_flag,1,0} #{?mouse_sgr_flag,1,0} #{?pane_in_mode,1,0} #{?#{==:#{bracket_paste_flag},},1,0}";
/// How long a screen read waits on tmux: a preview is redrawn often, so a slow one is
/// dropped and read again.
const PREVIEW_BOUND: Duration = Duration::from_millis(750);
/// How long a pane input waits on tmux. Its keys may be in already when the client is
/// slow to end (its check spawns cx, and a loaded, swapping machine takes seconds), so
/// stopping early reports input as failed that did arrive: a typed prompt whose Enter
/// was then never sent. Long enough for load 50 with swap.
const INPUT_BOUND: Duration = Duration::from_secs(15);
fn bounded(mut command: Command, bound: Duration) -> Result<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child.stdout.take().context("preview pipe unavailable")?;
    let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        let _ = child.kill();
        let _ = child.wait();
        bail!("preview pipe unavailable");
    }
    let result = (|| -> Result<String> {
        let end = Instant::now() + bound;
        let mut bytes = Vec::new();
        loop {
            anyhow::ensure!(Instant::now() < end, "tmux did not answer in time");
            let mut buf = [0u8; 4096];
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    anyhow::ensure!(
                        bytes.len() + n <= 256 * 1024,
                        "preview exceeds screen limit"
                    );
                    bytes.extend_from_slice(&buf[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // Block until output or the deadline instead of sleeping in
                    // fixed steps: keystroke echo pays this on every capture.
                    let mut fd = libc::pollfd {
                        fd: pipe.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let wait = end.saturating_duration_since(Instant::now()).as_millis();
                    unsafe { libc::poll(&mut fd, 1, wait.clamp(1, 750) as libc::c_int) };
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        // The pipe closed, so the child is exiting; reap it without a 5 ms step.
        let mut pause = Duration::from_micros(200);
        loop {
            if let Some(status) = child.try_wait()? {
                anyhow::ensure!(status.success(), "preview unavailable");
                return Ok(String::from_utf8_lossy(&bytes).into_owned());
            }
            anyhow::ensure!(Instant::now() < end, "tmux did not answer in time");
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
/// Runs one tmux command on the session's server and returns its output:
/// a bounded process, or the control client.
pub(super) type Run<'a> = &'a dyn Fn(&[&str]) -> Result<String>;
fn spawned(managed: bool, bound: Duration) -> impl Fn(&[&str]) -> Result<String> {
    move |args| {
        let mut command = tmux(managed)?;
        command.args(args);
        bounded(command, bound)
    }
}
fn observe(run: Run, id: &str) -> Result<SessionSnapshot> {
    let rows =
        parse_snapshot(run(&["display-message", "-p", "-t", id, SNAPSHOT_FORMAT])?.trim_end())?;
    anyhow::ensure!(rows.len() == 1 && !rows[0].dead, "preview terminal ended");
    Ok(rows.into_iter().next().unwrap())
}

pub fn preview(
    session: &Session,
    scrollback: bool,
    history_start: Option<u32>,
) -> Result<serde_json::Value> {
    if !session.external {
        // Watching already: the control client reads it without a spawn.
        if let Some(client) = super::control::running() {
            let via = |args: &[&str]| client.run(args);
            if let Ok(value) = preview_with(&via, session, scrollback, history_start) {
                return Ok(value);
            }
        }
    }
    preview_with(
        &spawned(!session.external, PREVIEW_BOUND),
        session,
        scrollback,
        history_start,
    )
}
pub(super) fn preview_with(
    run: Run,
    session: &Session,
    scrollback: bool,
    history_start: Option<u32>,
) -> Result<serde_json::Value> {
    // Reuse the exact checked-attachment identity validation, without its stateful guard.
    let request = CheckedAttach {
        session: session.clone(),
        observe: true,
        guard: None,
        ascii: false,
    };
    let request = parse_attach_payload(&attach_payload(&request)?)?;
    let terminal = request.session.terminal.as_ref().unwrap();
    let before = observe(run, &terminal.session_id)?;
    verify_attach_generation(&request, before.server_pid, &before.id, &before.created)?;
    // Flags are written as conditionals so every field prints a digit: a
    // variable this tmux lacks (bracket_paste_flag before 3.5) reads false
    // instead of expanding to nothing and shifting the field count.
    let meta = run(&[
        "display-message",
        "-p",
        "-t",
        &before.pane_id,
        LIVE_VIEW_FORMAT,
    ])?;
    let dims: Vec<u32> = meta
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()?;
    anyhow::ensure!(
        dims.len() == 13 && dims[0] > 0 && dims[0] <= 1000 && dims[1] > 0 && dims[1] <= 300,
        "terminal dimensions exceed live view limits"
    );
    // Coordinates are retained-history row numbers, not offsets from the cursor.
    // Fetch bounded pages rather than retaining an entire conversation in the UI.
    let history_total = if dims[8] == 0 { dims[7] } else { 0 };
    let total = history_total.saturating_add(dims[1]);
    let line_start = if scrollback {
        history_start
            .unwrap_or(history_total.saturating_sub(500))
            .min(total.saturating_sub(1))
    } else {
        history_total
    };
    let line_end = if history_start.is_some() && scrollback {
        line_start.saturating_add(500).min(total)
    } else {
        total
    };
    let start = (i64::from(line_start) - i64::from(history_total)).to_string();
    let end = (i64::from(line_end) - i64::from(history_total) - 1).to_string();
    let capture = |padding: bool| -> Result<String> {
        let mut args = vec!["capture-pane", "-e", "-p"];
        if padding {
            args.push("-N");
        }
        args.extend(["-t", &before.pane_id, "-S", &start, "-E", &end]);
        run(&args)
    };
    // -N preserves painted trailing cells. Older tmux is padded by the renderer.
    let screen = capture(true).or_else(|_| capture(false))?;
    let styled = styled_screen(&screen);
    let history = history_total
        .saturating_sub(line_start)
        .min(styled.len() as u32);
    let palette8 = run(&[
        "show-options",
        "-p",
        "-A",
        "-qv",
        "-t",
        &before.pane_id,
        "pane-colours[8]",
    ])
    .ok()
    .map(|s| s.trim().to_owned())
    .filter(|s| {
        s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
    });
    // Seconds since a person last typed into this session through an attached client
    // that may write (read-only observers excluded): `cx send` holds back while it is
    // recent, so a script never types into what someone is writing. Keys sent through
    // cx's own view (`send-keys`) stamp no client activity, so they do not count here.
    // `typed_unknown`: the clients could not be listed, so a person may have typed.
    let clients = run(&[
        "list-clients",
        "-t",
        &terminal.session_id,
        "-F",
        "#{client_activity} #{client_readonly}",
    ]);
    let typed_unknown = clients.is_err();
    let typed_seconds = clients.ok().and_then(|out| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        typed_age(&out, now)
    });
    let after = observe(run, &terminal.session_id)?;
    verify_attach_generation(&request, after.server_pid, &after.id, &after.created)?;
    anyhow::ensure!(before.pane_id == after.pane_id, "preview pane changed");
    Ok(serde_json::json!({
        "typed_seconds": typed_seconds, "typed_unknown": typed_unknown,
        "lines": clean_screen(&screen), "styled_lines": styled,
        "pane_id": before.pane_id, "cols": dims[0], "rows": dims[1],
        "cursor_x": dims[2], "cursor_y": dims[3], "cursor_visible": dims[4] != 0,
        // (Unknown: a tmux before 3.5 does not say, and reads as not wanted.)
        "bracketed_paste": dims[5] != 0, "bracketed_paste_unknown": dims[12] != 0,
        "application_cursor": dims[6] != 0,
        "palette8": palette8, "live": true, "history_rows": history,
        "history_total": history_total, "line_start": line_start, "alternate": dims[8] != 0, "mouse_tracking": dims[9] != 0, "mouse_sgr": dims[10] != 0,
        // A person scrolled back (copy-mode): keys go to tmux, not the program.
        "in_mode": dims[11] != 0
    }))
}

/// The age in seconds of the newest activity among writable clients (`list-clients`
/// lines of `activity readonly`), if any is attached.
pub(crate) fn typed_age(list: &str, now: u64) -> Option<u64> {
    list.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let at: u64 = w.next()?.parse().ok()?;
            (w.next()? == "0").then_some(at)
        })
        .max()
        .map(|at| now.saturating_sub(at))
}

/// Input is guarded on the same tmux command queue as send-keys, preventing
/// server restarts from redirecting input between validation and delivery.
pub fn session_pane_input(
    session: &Session,
    pane_id: &str,
    hex: &str,
    typing: bool,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        pane_id
            .strip_prefix('%')
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())),
        "invalid pane identity"
    );
    anyhow::ensure!(
        !hex.is_empty()
            && hex.len() <= 8192
            && hex.len() % 2 == 0
            && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid input"
    );
    // Who typed is listed in the same tmux command list as the keys, so the watching
    // UI's control client (keys only) does not carry it.
    if let Some(sent) = (!typing)
        .then(|| super::control::input(session, pane_id, hex))
        .flatten()
    {
        sent?;
        return Ok(serde_json::json!({"delivered": true}));
    }
    let request = CheckedAttach {
        session: session.clone(),
        observe: false,
        guard: None,
        ascii: false,
    };
    let mut request = parse_attach_payload(&attach_payload(&request)?)?;
    let terminal = request.session.terminal.clone().unwrap();
    let current = observe(
        &spawned(!session.external, INPUT_BOUND),
        &terminal.session_id,
    )?;
    verify_attach_generation(&request, current.server_pid, &current.id, &current.created)?;
    anyhow::ensure!(
        current.pane_id == pane_id,
        "terminal pane changed; refocus before typing"
    );
    let mut guard = AttachGuard::new()?;
    request.guard = Some(guard.token.clone());
    let predicate = attach_predicate(&crate::self_exe()?, &attach_payload(&request)?)?;
    // `send-keys -H` (raw bytes) needs tmux 3.0; checked once per process.
    static HEX: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let keys = if *HEX.get_or_init(|| tmux_at_least(3, 0)) {
        format!("-H {}", hex_pairs(hex))
    } else {
        legacy_key_names(hex)?
    };
    // `typing`: the session's clients, listed right after the keys in the same command
    // list, then a marker (no clients lists nothing; no marker: the list did not run).
    // A person's key goes through tmux's key callback, which stamps the client's
    // activity before it writes the key to the pane, so a key that reached the pane
    // before these keys shows in the list; tmux runs one client's command list without
    // taking other clients' input between its commands, so a key after them does not.
    // Only terminal clients' keys go through that callback: keys sent through cx's own
    // view (a control client's or a command's `send-keys`) stamp nothing (a known gap).
    let target = &terminal.session_id;
    let listed = typing
        && target.len() > 1
        && target.starts_with('$')
        && target[1..].bytes().all(|b| b.is_ascii_digit());
    let mut commands = format!("send-keys -t {pane_id} {keys}");
    if listed {
        commands.push_str(&format!(
            " ; list-clients -t '{target}' -F '#{{client_activity}} #{{client_readonly}}' ; \
             display-message -p {TYPING_MARK}"
        ));
    }
    let mut command = tmux(!session.external)?;
    command.args(["if-shell", "-t", target, &predicate, &commands, ""]);
    let out = bounded(command, INPUT_BOUND)
        .context("the input's outcome is unknown: tmux did not finish delivering it")?;
    anyhow::ensure!(guard.passed()?, "terminal changed; input refused");
    if !typing {
        return Ok(serde_json::json!({"delivered": true}));
    }
    Ok(serde_json::json!({"delivered": true, "typing": typing_after(&out, listed)}))
}

/// The line that ends the clients listed with a pane input's keys.
const TYPING_MARK: &str = "cx-typing-listed";

/// `typed_seconds` and `typed_unknown` (as a screen read has them) from what a pane input
/// with `typing` printed: unknown unless the clients were listed and the marker followed.
fn typing_after(out: &str, listed: bool) -> serde_json::Value {
    let mut lines: Vec<&str> = out.lines().collect();
    let marked = listed && lines.pop().map(str::trim) == Some(TYPING_MARK);
    if !marked {
        return serde_json::json!({"typed_seconds": null, "typed_unknown": true});
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    serde_json::json!({
        "typed_seconds": typed_age(&lines.join("\n"), now),
        "typed_unknown": false,
    })
}

fn hex_pairs(hex: &str) -> String {
    hex.as_bytes()
        .chunks_exact(2)
        .map(|b| std::str::from_utf8(b).unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}
/// tmux < 3.0 (Rocky 8 ships 2.7) has no `-H`, but takes `0x<codepoint>` key
/// names, which it writes back as UTF-8. Input must therefore be UTF-8.
fn legacy_key_names(hex: &str) -> Result<String> {
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let text = std::str::from_utf8(&bytes).context("input is not UTF-8")?;
    Ok(text
        .chars()
        .map(|c| format!("0x{:x}", u32::from(c)))
        .collect::<Vec<_>>()
        .join(" "))
}
/// Preserve screen rows and only SGR styling; discard OSC/DCS/other controls.
fn styled_screen(text: &str) -> Vec<String> {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    let mut sequence = String::new();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            if c == 'm'
                                && sequence.len() <= 128
                                && sequence
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || b == b';' || b == b':')
                            {
                                out.push_str("\x1b[");
                                out.push_str(&sequence);
                                out.push('m');
                            }
                            break;
                        }
                        if sequence.len() <= 128 {
                            sequence.push(c);
                        }
                    }
                }
                Some(']') | Some('P') | Some('_') | Some('^') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\n'
            || c == '\t'
            || (!c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            out.push(c);
        }
        if out.len() >= 256 * 1024 {
            break;
        }
    }
    // Drop only capture-pane's final separator, retaining blank screen rows.
    out.strip_suffix('\n')
        .unwrap_or(&out)
        .split('\n')
        .take(800)
        .map(str::to_owned)
        .collect()
}

fn clean_screen(text: &str) -> Vec<String> {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if out.len() + c.len_utf8() > 24 * 1024 {
            break;
        }
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') | Some('P') | Some('_') | Some('^') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\n'
            || c == '\t'
            || (!c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            out.push(c);
        }
    }
    out.trim_end_matches('\n')
        .lines()
        .take(60)
        .map(|line| line.chars().take(512).collect())
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_view_flags_always_print_a_digit_on_older_tmux() {
        // tmux expands an unknown variable to nothing but treats it as false in a
        // conditional; bare flags dropped a field on tmux 3.4 (no bracket_paste_flag).
        let fields: Vec<&str> = LIVE_VIEW_FORMAT.split(' ').collect();
        assert_eq!(fields.len(), 13);
        for field in fields {
            let name = field.trim_start_matches("#{").trim_end_matches('}');
            if name.contains("flag") || name.contains("_on,") || name.contains("_mode,") {
                assert!(
                    field.starts_with("#{?") && field.ends_with(",1,0}"),
                    "{field} must be a conditional"
                );
            }
        }
    }
    #[test]
    fn live_screen_preserves_layout_and_sgr_only() {
        assert_eq!(
            styled_screen("\x1b[31mred\x1b[0m\n\nlast\n"),
            vec!["\x1b[31mred\x1b[0m", "", "last"]
        );
        assert_eq!(
            styled_screen("x\x1b]52;c;private\x07\x1b[2J\x1bPdiscard\x1b\\y\n"),
            vec!["xy"]
        );
        assert_eq!(styled_screen("\n\n\n"), vec!["", "", ""]);
        assert_eq!(styled_screen(&"line\n".repeat(900)).len(), 800);
    }
    #[test]
    fn snapshot_text_has_no_terminal_controls_and_is_bounded() {
        assert_eq!(
            clean_screen("ok\x1b[31m red\x1b[0m\x1b]52;c;hidden\x07\u{202e}\nnext"),
            vec!["ok red", "next"]
        );
        let lines = clean_screen(&"雪".repeat(40000));
        assert!(lines.iter().map(String::len).sum::<usize>() <= 24576);
        assert!(lines[0].chars().count() <= 512);
        assert_eq!(clean_screen(&"line\n".repeat(200)).len(), 60);
    }
    #[test]
    fn capture_process_timeout_and_output_limit() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec sleep 10"]);
        let start = Instant::now();
        assert!(bounded(cmd, PREVIEW_BOUND).is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 270000 /dev/zero"]);
        assert!(bounded(cmd, PREVIEW_BOUND).is_err());
    }
}
/// A preview as the helper builds it (`preview_with`, its real cut of `lines` and
/// `styled_lines`) of a shell pane holding `history` above `screen`, over a fake tmux.
/// `pages`: whether the helper reads `history_start` (0.1.95 and later).
#[cfg(test)]
pub(crate) fn fake_shell_preview(
    history: Vec<String>,
    screen: Vec<String>,
    pages: bool,
) -> impl Fn(bool, Option<u32>) -> Result<serde_json::Value> {
    let pid = std::process::id();
    let session: Session = serde_json::from_value(serde_json::json!({
        "id": "w5", "name": "W5", "directory": "/", "provider": "shell", "host": "h",
        "account": "a", "pid": 1, "started": "1:2", "boot_id": identity().2,
        "external": false,
        "terminal": {"server_pid": pid, "server_start": process_start_ticks(pid).unwrap(),
                     "session_id": "$3", "created": "100"},
    }))
    .unwrap();
    move |scrollback, history_start| {
        let run = |args: &[&str]| -> Result<String> {
            match args {
                ["display-message", "-p", "-t", "$3", _] => {
                    Ok(format!("$3\t42\t100\t%7\t0\t{pid}\t1\t1\t0\n"))
                }
                ["display-message", "-p", "-t", "%7", _] => Ok(format!(
                    "80 {} 0 {} 1 0 0 {} 0 0 0 0 0\n",
                    screen.len(),
                    screen.len() - 1,
                    history.len()
                )),
                ["capture-pane", .., "-S", from, "-E", to] => {
                    let base = history.len() as i64;
                    let from = (base + from.parse::<i64>()?) as usize;
                    let to = (base + to.parse::<i64>()?) as usize;
                    Ok(history.iter().chain(&screen).collect::<Vec<_>>()[from..=to]
                        .iter()
                        .map(|l| format!("{l}\n"))
                        .collect())
                }
                _ => anyhow::bail!("not faked"),
            }
        };
        preview_with(&run, &session, scrollback, history_start.filter(|_| pages))
    }
}

#[cfg(test)]
mod input_tests {
    #[test]
    fn typing_age_counts_only_writable_clients() {
        use super::typed_age;
        assert_eq!(typed_age("100 0\n140 1\n", 150), Some(50));
        assert_eq!(typed_age("100 0\n148 0\n", 150), Some(2));
        assert_eq!(typed_age("140 1\n", 150), None);
        assert_eq!(typed_age("", 150), None);
        assert_eq!(typed_age("garbage\n", 150), None);
    }

    #[test]
    fn typing_after_input_is_unknown_without_the_marker() {
        use super::{typing_after, TYPING_MARK};
        let unknown = serde_json::json!({"typed_seconds": null, "typed_unknown": true});
        // Not listed, or the list did not finish (no marker): unknown, never "nobody".
        assert_eq!(typing_after("", false), unknown);
        assert_eq!(typing_after("", true), unknown);
        assert_eq!(typing_after("1 0\n", true), unknown);
        assert_eq!(typing_after(&format!("{TYPING_MARK}\n"), false), unknown);
        // No clients attached: nobody typed.
        let none = typing_after(&format!("{TYPING_MARK}\n"), true);
        assert_eq!(none["typed_unknown"], false);
        assert!(none["typed_seconds"].is_null());
        // A writable client's activity just now.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let typed = typing_after(&format!("{now} 0\n{TYPING_MARK}\n"), true);
        assert!(typed["typed_seconds"].as_u64().is_some_and(|a| a <= 1));
    }

    use super::*;
    #[test]
    fn legacy_tmux_input_uses_codepoint_key_names() {
        assert_eq!(hex_pairs("1d61"), "1d 61");
        // Ctrl+], a, Esc [ A, é (UTF-8 c3 a9) as one key.
        assert_eq!(
            legacy_key_names("1d611b5b41c3a9").unwrap(),
            "0x1d 0x61 0x1b 0x5b 0x41 0xe9"
        );
        assert!(legacy_key_names("ff").is_err());
    }
}
