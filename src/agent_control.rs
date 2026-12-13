//! Driving sessions from scripts and agents: `cx send|read|wait|clear|compact|handoff`
//! and the `--detach` launches that start what they drive.
//!
//! Writes reach only a session this caller started with `--detach` (the owned list in
//! `agent-sessions.json`), by exact id, still the terminal and process it was when it
//! started, and never the caller's own terminal. Reads and waits take any managed
//! session by exact id. Input is never retried; a lost reply is resolved by `cx read`.
use crate::model::{Device, Operation, Session, TerminalIdentity};
use crate::{store, transport};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const OWNED: &str = "agent-sessions.json";
const OWNED_LIMIT: usize = 256 * 1024;
const OWNED_MAX: usize = 128;
/// One `SessionPaneInput` carries at most 8192 hex digits.
const CHUNK: usize = 4096;
/// Text sent in one call; a handoff goes by path, never by content.
const TEXT_MAX: usize = 64 * 1024;
/// Between text and its Enter, so an agent's paste detection cannot swallow the Enter.
const ENTER_DELAY: Duration = Duration::from_millis(250);
const POLL: Duration = Duration::from_millis(500);

/// A session started by `--detach`, as it was when it started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owned {
    pub device: String,
    pub id: String,
    pub provider: String,
    pub pid: u32,
    pub started: String,
    pub boot_id: String,
    pub terminal: TerminalIdentity,
    /// The agent's own process (pid, start ticks), once observed.
    #[serde(default)]
    pub process: Option<(u32, String)>,
    /// Who may write to it: the starting tmux pane, or `None` from outside tmux.
    pub owner: Option<String>,
}

fn owned_list() -> Result<Vec<Owned>> {
    Ok(store::read_state(OWNED, OWNED_LIMIT as u64)?.unwrap_or_default())
}
/// Change the owned list under its lock.
fn change_owned<T>(f: impl FnOnce(&mut Vec<Owned>) -> Result<T>) -> Result<T> {
    let dir = store::ensure()?;
    let _lock = store::private_lock(&dir, "agent-sessions.lock", true)?;
    let mut list = owned_list()?;
    let out = f(&mut list)?;
    store::write_state(OWNED, &list, OWNED_LIMIT)?;
    Ok(out)
}
/// Forget a session (it ended or was stopped). Not owned: nothing to do.
pub fn forget(device: &str, id: &str) {
    let _ = change_owned(|l| {
        l.retain(|o| !(o.device == device && o.id == id));
        Ok(())
    });
}

/// The caller's tmux pane (`socket:pane`), if it runs in one: who owns what it starts.
fn caller() -> Option<String> {
    let (socket, _, _) = tmux_env()?;
    let pane = std::env::var("TMUX_PANE").ok()?;
    Some(format!("{socket}:{pane}"))
}
/// `$TMUX` is `socket,server pid,session id number`.
fn tmux_env() -> Option<(String, String, String)> {
    let t = std::env::var("TMUX").ok()?;
    let mut parts = t.rsplitn(3, ',');
    let session = parts.next()?.to_string();
    let pid = parts.next()?.to_string();
    let socket = parts.next()?.to_string();
    Some((socket, pid, session))
}
fn same_path(a: &str, b: &str) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .ok()
            .zip(std::fs::canonicalize(b).ok())
            .is_some_and(|(a, b)| a == b)
}
/// Whether `s` (with input pane `pane`) is the caller's own terminal: its pane, or
/// the tmux session the caller runs in, on this boot.
fn is_caller(s: &Session, pane: &str) -> bool {
    let Some((socket, _, number)) = tmux_env() else {
        return false;
    };
    let here = s.boot_id == crate::sessions::boot_id()
        && s.socket
            .as_deref()
            .is_some_and(|sock| same_path(sock, &socket));
    let own_pane = std::env::var("TMUX_PANE").is_ok_and(|p| p == pane);
    let own_session = s
        .terminal
        .as_ref()
        .is_some_and(|t| t.session_id == format!("${number}"));
    here && (own_pane || own_session)
}

/// What changed between the session as owned and as it is now, if anything.
fn changed(o: &Owned, s: &Session) -> Option<&'static str> {
    if s.provider != o.provider {
        return Some("its agent");
    }
    if s.boot_id != o.boot_id {
        return Some("the machine restarted");
    }
    if s.terminal.as_ref() != Some(&o.terminal) {
        return Some("its terminal");
    }
    if s.pid != o.pid || s.started != o.started {
        return Some("its process");
    }
    match (&o.process, &s.process) {
        (Some((pid, start)), Some(p)) if p.pid != *pid || p.start_ticks != *start => {
            Some("its agent process")
        }
        _ => None,
    }
}

fn sessions(d: &Device) -> Result<Vec<Session>> {
    Ok(serde_json::from_value(transport::request(
        d,
        Operation::Sessions,
    )?)?)
}
/// The managed session with exactly this id (names never select).
fn find(d: &Device, id: &str) -> Result<Option<Session>> {
    Ok(sessions(d)?.into_iter().find(|s| s.id == id))
}
fn label(s: &Session) -> String {
    crate::ui::safe_label(&format!("{} · {} · {}", s.id, s.name, s.provider))
}

/// A session this caller may write to, as it is now. Refuses
/// anything not started by this caller with `--detach`, or changed since.
fn checked(d: &Device, id: &str) -> Result<Session> {
    let owned = owned_list()?
        .into_iter()
        .find(|o| o.device == d.id && o.id == id)
        .with_context(|| {
            format!(
                "{id} was not started with --detach here: cx writes only to sessions you \
                 started for this (attach to type into others yourself)"
            )
        })?;
    if owned.owner != caller() {
        bail!(
            "{id} was started from {}; only that terminal drives it",
            owned.owner.as_deref().unwrap_or("outside tmux")
        );
    }
    let Some(s) = find(d, id)? else {
        forget(&d.id, id);
        bail!("{id} has ended");
    };
    if let Some(what) = changed(&owned, &s) {
        bail!(
            "{id}: {what} changed since it started; nothing sent (`cx read {id}` shows it, \
             `cx kill {id}` stops it)"
        );
    }
    // The agent's own process, first seen now: pinned from here on.
    if let (None, Some(p)) = (&owned.process, &s.process) {
        let seen = (p.pid, p.start_ticks.clone());
        change_owned(|l| {
            if let Some(o) = l.iter_mut().find(|o| o.device == d.id && o.id == id) {
                o.process.get_or_insert(seen);
            }
            Ok(())
        })?;
    }
    Ok(s)
}

pub fn require_capability(d: &Device) -> Result<()> {
    if d.target.is_none() {
        return Ok(());
    }
    let info = transport::request(d, Operation::Info)?;
    anyhow::ensure!(
        info["capabilities"]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| c == "session-preview-v1")),
        "{} needs a newer cx to read or drive sessions (`cx update --device {}`)",
        d.name,
        d.name
    );
    Ok(())
}

fn preview(d: &Device, s: &Session, scrollback: bool) -> Result<serde_json::Value> {
    transport::request(
        d,
        Operation::SessionPreview {
            session: s.clone(),
            scrollback,
            history_start: None,
        },
    )
}

/// Screen lines as plain text: no control characters, trailing blanks dropped.
pub fn screen_text(lines: &[String], last: Option<usize>) -> Vec<String> {
    let mut out: Vec<String> = lines
        .iter()
        .map(|l| {
            l.chars()
                .filter(|c| !c.is_control() && !is_bidi(*c))
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect();
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    if let Some(n) = last {
        out.drain(..out.len().saturating_sub(n));
    }
    out
}
fn is_bidi(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
}
fn lines_of(v: &serde_json::Value) -> Vec<String> {
    v["lines"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// A named key's bytes.
pub fn key_bytes(name: &str) -> Result<&'static [u8]> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "enter" => b"\r",
        "escape" | "esc" => b"\x1b",
        "tab" => b"\t",
        "c-c" | "ctrl-c" => b"\x03",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        _ => bail!("unknown key {name:?} (enter, escape, tab, c-c, up, down)"),
    })
}

/// Text as typed into the pane: refused if it holds control characters other than
/// newline and tab; several lines go as one bracketed paste where the pane asked for
/// it, else each newline as Enter.
pub fn text_bytes(text: &str, bracketed_paste: bool) -> Result<Vec<u8>> {
    anyhow::ensure!(!text.is_empty(), "nothing to send");
    anyhow::ensure!(
        text.len() <= TEXT_MAX,
        "text over {} KiB: write it to a file and send its path",
        TEXT_MAX / 1024
    );
    anyhow::ensure!(
        !text
            .chars()
            .any(|c| (c.is_control() && c != '\n' && c != '\t') || is_bidi(c)),
        "text holds control characters: send keys with --key"
    );
    let text = text.trim_end_matches('\n');
    if !text.contains('\n') {
        return Ok(text.as_bytes().to_vec());
    }
    Ok(if bracketed_paste {
        [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat()
    } else {
        text.replace('\n', "\r").into_bytes()
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Input for one checked session: text, then keys, then Enter. Never into the caller's
/// own terminal. (A split or respawned pane changes the session's process: `changed`.)
struct Input {
    text: Option<String>,
    keys: Vec<String>,
    enter: bool,
}

/// Deliver input to a checked session. Returns the bytes sent (for `--dry-run`, the
/// bytes it would send).
fn deliver(d: &Device, s: &Session, input: &Input, dry_run: bool) -> Result<Vec<u8>> {
    let view = preview(d, s, false)?;
    let pane = view["pane_id"]
        .as_str()
        .context("the session shows no pane")?
        .to_string();
    anyhow::ensure!(
        !is_caller(s, &pane),
        "{} is this terminal itself; nothing sent",
        s.id
    );
    let mut parts: Vec<Vec<u8>> = Vec::new();
    if let Some(text) = &input.text {
        anyhow::ensure!(
            s.activity.as_deref() != Some("waiting"),
            "{} is waiting on a question: read it (`cx read {}`) and answer with --key; \
             nothing sent",
            s.id,
            s.id
        );
        parts.push(text_bytes(text, view["bracketed_paste"] == true)?);
    }
    for k in &input.keys {
        parts.push(key_bytes(k)?.to_vec());
    }
    if input.enter {
        parts.push(b"\r".to_vec());
    }
    anyhow::ensure!(!parts.is_empty(), "nothing to send");
    let all = parts.concat();
    if dry_run {
        return Ok(all);
    }
    let last = parts.len() - 1;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 && input.enter && i == last {
            std::thread::sleep(ENTER_DELAY);
        }
        for chunk in part.chunks(CHUNK) {
            transport::request(
                d,
                Operation::SessionPaneInput {
                    session: s.clone(),
                    pane_id: pane.clone(),
                    hex: hex(chunk),
                },
            )?;
        }
    }
    Ok(all)
}

fn show_bytes(b: &[u8]) -> String {
    String::from_utf8_lossy(b).escape_debug().to_string()
}

/// `cx send ID [TEXT] [--file F] [--key K]… [--no-enter] [--dry-run]`
pub fn send(
    id: &str,
    text: Option<String>,
    file: Option<std::path::PathBuf>,
    keys: Vec<String>,
    no_enter: bool,
    device: Option<String>,
    dry_run: bool,
) -> Result<()> {
    let d = crate::device(device)?;
    require_capability(&d)?;
    let text = match (text, file) {
        (Some(_), Some(_)) => bail!("give TEXT or --file, not both"),
        (t, None) => t,
        (None, Some(f)) => {
            let meta = std::fs::metadata(&f).with_context(|| format!("{}", f.display()))?;
            anyhow::ensure!(
                meta.len() as usize <= TEXT_MAX,
                "file over 64 KiB: send its path"
            );
            Some(std::fs::read_to_string(&f).with_context(|| format!("{}", f.display()))?)
        }
    };
    let enter = text.is_some() && !no_enter;
    let s = checked(&d, id)?;
    let sent = deliver(&d, &s, &Input { text, keys, enter }, dry_run)?;
    if dry_run {
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
    } else {
        eprintln!("sent {} bytes to {}", sent.len(), label(&s));
    }
    Ok(())
}

/// `cx read ID [--lines N] [--scrollback]`: any managed session, by exact id.
pub fn read(
    id: &str,
    lines: Option<usize>,
    scrollback: bool,
    device: Option<String>,
) -> Result<()> {
    let d = crate::device(device)?;
    require_capability(&d)?;
    let s = find(&d, id)?.with_context(|| format!("no session {id} (exact ids: `cx sessions`)"))?;
    for line in screen_text(&lines_of(&preview(&d, &s, scrollback)?), lines) {
        println!("{line}");
    }
    Ok(())
}

/// Whether a session has settled: not running, and no output for `quiet` seconds
/// (or, from a helper without output ages, idle or waiting by its own evidence).
pub fn settled(s: &Session, quiet: u64) -> Option<&'static str> {
    let activity = s.activity.as_deref();
    if activity == Some("running") {
        return None;
    }
    let state = match activity {
        Some("idle") => "idle",
        Some("waiting") => "waiting",
        _ => "quiet",
    };
    match s.idle_seconds {
        Some(age) => (age >= quiet).then_some(state),
        None => (state != "quiet").then_some(state),
    }
}

pub enum Waited {
    Done(Session, &'static str),
    Gone,
    Timeout(Option<Session>),
}
/// Poll until the session settles on two polls in a row.
fn wait_settled(d: &Device, id: &str, quiet: u64, timeout: Duration) -> Result<Waited> {
    let start = Instant::now();
    let mut streak = 0;
    loop {
        let Some(s) = find(d, id)? else {
            return Ok(Waited::Gone);
        };
        match settled(&s, quiet) {
            Some(state) if streak >= 1 => return Ok(Waited::Done(s, state)),
            Some(_) => streak += 1,
            None => streak = 0,
        }
        if start.elapsed() >= timeout {
            return Ok(Waited::Timeout(Some(s)));
        }
        std::thread::sleep(POLL);
    }
}
fn report(state: &str, s: Option<&Session>) -> String {
    serde_json::json!({
        "state": state,
        "activity": s.and_then(|s| s.activity.clone()),
        "idle_seconds": s.and_then(|s| s.idle_seconds),
    })
    .to_string()
}

/// `cx wait ID [--quiet S] [--timeout S] [--for TEXT]`: exit 0 settled (or TEXT shown),
/// 2 on timeout, 3 when the session is gone.
pub fn wait(
    id: &str,
    quiet: u64,
    timeout: u64,
    text: Option<String>,
    device: Option<String>,
) -> Result<()> {
    let d = crate::device(device)?;
    let timeout = Duration::from_secs(timeout);
    if let Some(text) = text {
        require_capability(&d)?;
        let start = Instant::now();
        loop {
            let Some(s) = find(&d, id)? else {
                println!("{}", report("gone", None));
                std::process::exit(3);
            };
            let screen = screen_text(&lines_of(&preview(&d, &s, false)?), None);
            if let Some(line) = screen.iter().find(|l| l.contains(&text)) {
                println!("{line}");
                return Ok(());
            }
            if start.elapsed() >= timeout {
                println!("{}", report("timeout", Some(&s)));
                std::process::exit(2);
            }
            std::thread::sleep(POLL);
        }
    }
    match wait_settled(&d, id, quiet, timeout)? {
        Waited::Done(s, state) => {
            println!("{}", report(state, Some(&s)));
            Ok(())
        }
        Waited::Gone => {
            println!("{}", report("gone", None));
            std::process::exit(3)
        }
        Waited::Timeout(s) => {
            println!("{}", report("timeout", s.as_ref()));
            std::process::exit(2)
        }
    }
}

/// Idle or waiting by the session's own evidence: the only state a context change is
/// typed into. Unknown is not idle.
fn require_idle(s: &Session, what: &str) -> Result<()> {
    match s.activity.as_deref() {
        Some("idle") => Ok(()),
        other => bail!(
            "{} is {}: {what} needs it idle (`cx wait {}` first); nothing sent",
            s.id,
            other.map_or("of unknown activity".to_string(), |a| a.to_string()),
            s.id
        ),
    }
}
fn agent_of(s: &Session) -> Result<&'static crate::model::Agent> {
    crate::model::agent(&s.provider)
        .with_context(|| format!("{} is a {}, not an agent", s.id, s.provider))
}

/// A file on the device: its absolute path and size (0 when missing).
pub fn device_file(d: &Device, path: &str) -> Result<(String, u64)> {
    let path = if d.target.is_some() {
        anyhow::ensure!(
            path.starts_with('/'),
            "on another device give an absolute path"
        );
        path.to_string()
    } else {
        let p = std::path::Path::new(path);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()?.join(p)
        };
        crate::files::encode_path(&p)
    };
    let info = transport::request(
        d,
        Operation::FileInfo {
            path: path.clone(),
            follow: false,
        },
    )?;
    let size = if info["kind"] == "file" {
        info["size"].as_u64().unwrap_or(0)
    } else {
        0
    };
    Ok((info["path"].as_str().unwrap_or(&path).to_string(), size))
}
pub fn handoff_prompt(path: &str) -> String {
    format!("Read {path} and continue from it.")
}

/// `cx clear ID (--handoff FILE | --discard)`: the agent's clear, then (with a handoff)
/// the prompt to read it. Only an idle owned agent; confirmed by its conversation id
/// changing where the agent reports one.
pub fn clear(
    id: &str,
    handoff: Option<String>,
    discard: bool,
    device: Option<String>,
    dry_run: bool,
) -> Result<()> {
    anyhow::ensure!(
        handoff.is_some() != discard,
        "give --handoff FILE (what it continues from) or --discard (lose its context)"
    );
    let d = crate::device(device)?;
    require_capability(&d)?;
    let s = checked(&d, id)?;
    let agent = agent_of(&s)?;
    let command = agent
        .clear
        .with_context(|| format!("cx cannot clear {} sessions", agent.label))?;
    let handoff = match handoff {
        Some(f) => {
            let (path, size) = device_file(&d, &f)?;
            anyhow::ensure!(size > 0, "{f} is missing or empty; nothing sent");
            Some(crate::files::decode_path(&path)?.display().to_string())
        }
        None => None,
    };
    require_idle(&s, "clearing")?;
    let input = |text: String| Input {
        text: Some(text),
        keys: Vec::new(),
        enter: true,
    };
    if dry_run {
        let sent = deliver(&d, &s, &input(command.into()), true)?;
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
        if let Some(path) = &handoff {
            println!("then: {}", handoff_prompt(path));
        }
        return Ok(());
    }
    let before = s.conversation.clone();
    deliver(&d, &s, &input(command.into()), false)?;
    let s = match wait_settled(&d, id, 2, Duration::from_secs(60))? {
        Waited::Done(s, _) => s,
        Waited::Gone => bail!("{id} ended while clearing"),
        Waited::Timeout(_) => {
            bail!("{id} did not settle after {command}; check it with `cx read {id}`")
        }
    };
    let after = s.conversation.clone();
    let confirmed = match (&before, &after) {
        (Some(b), Some(a)) if a == b => {
            bail!("{id}: {command} did not start a new conversation; nothing more sent")
        }
        (Some(_), Some(_)) => true,
        _ => false,
    };
    if !confirmed {
        eprintln!("cx: {id} reports no conversation id: the clear is sent but unconfirmed");
    }
    if let Some(path) = &handoff {
        let s = checked(&d, id)?;
        deliver(&d, &s, &input(handoff_prompt(path)), false)?;
    }
    println!(
        "{}",
        serde_json::json!({"cleared": true, "confirmed": confirmed, "handoff": handoff})
    );
    Ok(())
}

/// `cx compact ID [FOCUS…]`: the agent's compact, then wait for it to settle.
pub fn compact(
    id: &str,
    focus: Vec<String>,
    timeout: u64,
    device: Option<String>,
    dry_run: bool,
) -> Result<()> {
    let d = crate::device(device)?;
    require_capability(&d)?;
    let s = checked(&d, id)?;
    let agent = agent_of(&s)?;
    let command = agent
        .compact
        .with_context(|| format!("cx cannot compact {} sessions", agent.label))?;
    require_idle(&s, "compacting")?;
    let focus = focus.join(" ");
    let text = if focus.trim().is_empty() {
        command.to_string()
    } else {
        format!("{command} {}", focus.trim())
    };
    let input = Input {
        text: Some(text),
        keys: Vec::new(),
        enter: true,
    };
    let sent = deliver(&d, &s, &input, dry_run)?;
    if dry_run {
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
        return Ok(());
    }
    // It starts work: wait for that, then for the end.
    std::thread::sleep(Duration::from_secs(1));
    match wait_settled(&d, id, 3, Duration::from_secs(timeout))? {
        Waited::Done(s, state) => println!("{}", report(state, Some(&s))),
        Waited::Gone => bail!("{id} ended while compacting"),
        Waited::Timeout(s) => {
            println!("{}", report("timeout", s.as_ref()));
            std::process::exit(2)
        }
    }
    Ok(())
}

/// `cx handoff ID [--out PATH]`: ask the agent to write its handoff to PATH, wait for
/// the file and for it to settle, print PATH.
pub fn handoff(
    id: &str,
    out: Option<String>,
    timeout: u64,
    device: Option<String>,
    dry_run: bool,
) -> Result<()> {
    let d = crate::device(device)?;
    require_capability(&d)?;
    let s = checked(&d, id)?;
    agent_of(&s)?;
    require_idle(&s, "a handoff")?;
    let out = out.unwrap_or_else(|| {
        let dir = if d.target.is_some() {
            "/tmp".into()
        } else {
            std::env::temp_dir().display().to_string()
        };
        let short: String = id.trim_start_matches("cx-").chars().take(8).collect();
        format!("{dir}/cx-handoff-{short}-{}.md", transport::now())
    });
    let (path, size) = device_file(&d, &out)?;
    let path = crate::files::decode_path(&path)?.display().to_string();
    anyhow::ensure!(size == 0, "{path} exists already: choose another --out");
    let text = format!(
        "Write a handoff document to {path} for a fresh agent that will continue your work: \
         the goal, what is done, what is next, the key files, decisions made and open \
         questions. Reference existing files, plans and commits by path instead of copying \
         them, and leave out secrets. Reply only DONE when it is written."
    );
    let input = Input {
        text: Some(text),
        keys: Vec::new(),
        enter: true,
    };
    let sent = deliver(&d, &s, &input, dry_run)?;
    if dry_run {
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
        return Ok(());
    }
    std::thread::sleep(Duration::from_secs(1));
    let start = Instant::now();
    loop {
        let remaining = Duration::from_secs(timeout).saturating_sub(start.elapsed());
        match wait_settled(&d, id, 3, remaining)? {
            Waited::Done(..) if device_file(&d, &path)?.1 > 0 => {
                println!("{path}");
                return Ok(());
            }
            Waited::Done(..) if start.elapsed() < Duration::from_secs(timeout) => {
                std::thread::sleep(Duration::from_secs(2));
            }
            Waited::Gone => bail!("{id} ended before writing {path}"),
            _ => {
                println!("{}", report("timeout", None));
                eprintln!("cx: {path} not written yet; check `cx read {id}`");
                std::process::exit(2)
            }
        }
    }
}

/// Screen text that means an agent is asking a question of its own at startup (folder
/// trust, a permissions-mode warning, sign-in): a first prompt is never typed into it.
const DIALOGS: &[&str] = &[
    "do you trust",
    "trust the files",
    "trust this folder",
    "trust the contents",
    "yes, i trust",
    "yes, i accept",
    "bypass permissions mode",
    "select login method",
    "choose the text style",
    "press enter to continue",
    "allow codex to work",
    "update now",
    "skip until next version",
    "sign in with chatgpt",
];
pub fn startup_dialog(screen: &[String]) -> bool {
    screen.iter().any(|l| {
        let l = l.to_lowercase();
        DIALOGS.iter().any(|d| l.contains(d))
    })
}

/// Ready for a first prompt: idle by its own report; or, from an agent that reports
/// nothing yet (a fresh Codex has no thread), quiet for 4 s with something on screen.
/// Never while running or waiting, never into a startup question (checked first).
pub fn ready(s: &Session, screen: &[String]) -> bool {
    match s.activity.as_deref() {
        Some("idle") => true,
        Some("running" | "waiting") => false,
        _ => s.idle_seconds.is_some_and(|a| a >= 4) && !screen.is_empty(),
    }
}

/// Record a session just started with `--detach` as owned by this caller.
pub fn own(d: &Device, s: &Session) -> Result<Owned> {
    let terminal = s
        .terminal
        .clone()
        .context("the new session reports no terminal identity")?;
    let owned = Owned {
        device: d.id.clone(),
        id: s.id.clone(),
        provider: s.provider.clone(),
        pid: s.pid,
        started: s.started.clone(),
        boot_id: s.boot_id.clone(),
        terminal,
        process: s.process.as_ref().map(|p| (p.pid, p.start_ticks.clone())),
        owner: caller(),
    };
    let live: Vec<String> = sessions(d)?.into_iter().map(|s| s.id).collect();
    let record = owned.clone();
    change_owned(move |l| {
        // Sessions on this device that have ended are forgotten here.
        l.retain(|o| o.device != record.device || (o.id != record.id && live.contains(&o.id)));
        anyhow::ensure!(
            l.len() < OWNED_MAX,
            "{OWNED_MAX} sessions started with --detach are running: stop some first"
        );
        l.push(record);
        Ok(())
    })?;
    Ok(owned)
}

/// After a `--detach` launch: wait until the agent is ready for its first prompt, then
/// type it. Never into a startup question; says so instead.
pub fn first_prompt(d: &Device, s: &Session, text: &str) -> Result<()> {
    let start = Instant::now();
    let timeout = Duration::from_secs(90);
    loop {
        let Some(live) = find(d, &s.id)? else {
            bail!("{} ended before its first prompt", s.id);
        };
        let quiet = live.idle_seconds.is_some_and(|a| a >= 2);
        if quiet {
            let screen = screen_text(&lines_of(&preview(d, &live, false)?), None);
            if startup_dialog(&screen) {
                bail!(
                    "{} is asking a startup question (`cx read {}`); answer it with \
                     `cx send {} --key …`, then send the prompt with `cx send`",
                    s.id,
                    s.id,
                    s.id
                );
            }
            if ready(&live, &screen) {
                let live = checked(d, &s.id)?;
                deliver(
                    d,
                    &live,
                    &Input {
                        text: Some(text.to_string()),
                        keys: Vec::new(),
                        enter: true,
                    },
                    false,
                )?;
                return Ok(());
            }
        }
        if start.elapsed() >= timeout {
            bail!(
                "{} did not report itself ready within {} s (`cx read {}`); send the \
                 prompt with `cx send` once it is",
                s.id,
                timeout.as_secs(),
                s.id
            );
        }
        std::thread::sleep(POLL);
    }
}

/// The skill this binary ships: how an agent drives cx sessions.
pub const SKILL: &str = include_str!("../assets/skills/cx-orchestrate/SKILL.md");

/// `cx skill install [--force]`: write the skill to `~/.claude/skills/cx-orchestrate`.
pub fn install_skill(force: bool) -> Result<()> {
    let home = std::env::var_os("HOME").context("HOME unavailable")?;
    let dir = std::path::Path::new(&home).join(".claude/skills/cx-orchestrate");
    let file = dir.join("SKILL.md");
    match std::fs::read_to_string(&file) {
        Ok(current) if current == SKILL => {
            eprintln!("{} is up to date", file.display());
            return Ok(());
        }
        Ok(_) if !force => bail!(
            "{} differs from this cx's copy (edited, or another version): --force replaces it",
            file.display()
        ),
        _ => {}
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(".SKILL.md.tmp");
    std::fs::write(&tmp, SKILL)?;
    std::fs::rename(&tmp, &file)?;
    eprintln!("installed {}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(activity: Option<&str>, idle: Option<u64>) -> Session {
        serde_json::from_value(serde_json::json!({
            "id": "cx-1", "name": "w", "directory": "/p", "provider": "claude",
            "host": "h", "account": "a", "pid": 10, "started": "1:2", "boot_id": "b",
            "external": false, "socket": "/s",
            "terminal": {"server_pid": 1, "server_start": "9", "session_id": "$3", "created": "1"},
            "activity": activity, "idle_seconds": idle,
        }))
        .unwrap()
    }
    fn owned(s: &Session) -> Owned {
        Owned {
            device: "local".into(),
            id: s.id.clone(),
            provider: s.provider.clone(),
            pid: s.pid,
            started: s.started.clone(),
            boot_id: s.boot_id.clone(),
            terminal: s.terminal.clone().unwrap(),
            process: Some((20, "5".into())),
            owner: None,
        }
    }

    #[test]
    fn settled_needs_quiet_output_and_never_running() {
        assert_eq!(settled(&session(Some("running"), Some(99)), 3), None);
        assert_eq!(settled(&session(Some("idle"), Some(1)), 3), None);
        assert_eq!(settled(&session(Some("idle"), Some(3)), 3), Some("idle"));
        assert_eq!(
            settled(&session(Some("waiting"), Some(5)), 3),
            Some("waiting")
        );
        assert_eq!(settled(&session(None, Some(5)), 3), Some("quiet"));
        assert_eq!(settled(&session(Some("output"), Some(0)), 3), None);
        // An older helper without output ages: only the session's own evidence.
        assert_eq!(settled(&session(Some("idle"), None), 3), Some("idle"));
        assert_eq!(settled(&session(None, None), 3), None);
    }

    #[test]
    fn any_identity_change_is_refused() {
        let s = session(Some("idle"), Some(1));
        let o = owned(&s);
        assert_eq!(changed(&o, &s), None);
        let mut t = s.clone();
        t.terminal.as_mut().unwrap().created = "2".into();
        assert_eq!(changed(&o, &t), Some("its terminal"));
        let mut t = s.clone();
        t.terminal.as_mut().unwrap().server_pid = 7;
        assert_eq!(changed(&o, &t), Some("its terminal"));
        let mut t = s.clone();
        t.pid = 11;
        assert_eq!(changed(&o, &t), Some("its process"));
        let mut t = s.clone();
        t.boot_id = "c".into();
        assert_eq!(changed(&o, &t), Some("the machine restarted"));
        let mut t = s.clone();
        t.provider = "codex".into();
        assert_eq!(changed(&o, &t), Some("its agent"));
        let mut t = s.clone();
        t.process = Some(crate::model::ProcessIdentity {
            pid: 21,
            start_ticks: "5".into(),
            native_id: None,
        });
        assert_eq!(changed(&o, &t), Some("its agent process"));
        // The conversation id may change (a clear); the process may not.
        t.process.as_mut().unwrap().pid = 20;
        t.process.as_mut().unwrap().native_id = Some("new".into());
        assert_eq!(changed(&o, &t), None);
        // Not observed now: no evidence of a change.
        t.process = None;
        assert_eq!(changed(&o, &t), None);
    }

    #[test]
    fn text_is_typed_safely() {
        assert_eq!(text_bytes("hi", true).unwrap(), b"hi");
        assert_eq!(text_bytes("hi\n", false).unwrap(), b"hi");
        assert_eq!(
            text_bytes("a\nb", true).unwrap(),
            b"\x1b[200~a\nb\x1b[201~".to_vec()
        );
        assert_eq!(text_bytes("a\nb", false).unwrap(), b"a\rb");
        assert!(text_bytes("", true).is_err());
        assert!(text_bytes("a\x1b[201~b", true).is_err(), "no paste escape");
        assert!(text_bytes("a\x03", true).is_err());
        assert!(text_bytes("a\u{202e}b", true).is_err());
        assert!(text_bytes(&"x".repeat(TEXT_MAX + 1), true).is_err());
        assert_eq!(text_bytes("tab\there", true).unwrap(), b"tab\there");
    }

    #[test]
    fn keys_are_a_fixed_set() {
        assert_eq!(key_bytes("Enter").unwrap(), b"\r");
        assert_eq!(key_bytes("esc").unwrap(), b"\x1b");
        assert_eq!(key_bytes("C-c").unwrap(), b"\x03");
        assert!(key_bytes("f1").is_err());
        assert_eq!(hex(b"\x1b[A"), "1b5b41");
    }

    #[test]
    fn screen_text_is_plain_and_bounded() {
        let lines = vec![
            "a\u{7}b  ".to_string(),
            "x\u{202e}y".to_string(),
            "".to_string(),
            "  ".to_string(),
        ];
        assert_eq!(screen_text(&lines, None), vec!["ab", "xy"]);
        assert_eq!(screen_text(&lines, Some(1)), vec!["xy"]);
        assert_eq!(screen_text(&lines, Some(9)), vec!["ab", "xy"]);
    }

    #[test]
    fn startup_questions_are_recognised() {
        let screen = |s: &str| vec![s.to_string()];
        assert!(startup_dialog(&screen(
            " Do you trust the files in this folder?"
        )));
        assert!(startup_dialog(&screen("❯ 1. Yes, I trust this folder")));
        assert!(startup_dialog(&screen(
            "WARNING: Claude Code running in Bypass Permissions mode"
        )));
        assert!(!startup_dialog(&screen("> Try \"refactor ui.rs\"")));
    }

    #[test]
    fn a_first_prompt_waits_for_evidence() {
        let screen = vec!["› Ask Codex to do anything".to_string()];
        assert!(ready(&session(Some("idle"), Some(2)), &screen));
        assert!(!ready(&session(Some("running"), Some(60)), &screen));
        assert!(!ready(&session(Some("waiting"), Some(60)), &screen));
        // Nothing reported: only a quiet screen with something on it.
        assert!(!ready(&session(None, Some(3)), &screen));
        assert!(ready(&session(None, Some(4)), &screen));
        assert!(!ready(&session(None, Some(9)), &[]));
        assert!(!ready(&session(None, None), &screen));
        assert!(startup_dialog(&[
            "  1. Update now (runs `npm install`)".to_string()
        ]));
    }

    #[test]
    fn handoff_prompt_names_the_file() {
        assert_eq!(
            handoff_prompt("/tmp/h.md"),
            "Read /tmp/h.md and continue from it."
        );
    }

    #[test]
    fn every_agent_says_whether_it_clears_and_compacts() {
        use crate::model::{CLAUDE, CODEX};
        assert_eq!(CLAUDE.clear, Some("/clear"));
        assert_eq!(CLAUDE.compact, Some("/compact"));
        assert_eq!(CODEX.clear, Some("/new"));
        assert_eq!(CODEX.compact, Some("/compact"));
        assert!(crate::model::AGY.clear.is_none() && crate::model::OPENCODE.compact.is_none());
    }

    #[test]
    fn the_shipped_skill_names_every_verb() {
        for verb in [
            "--detach",
            "cx send",
            "cx read",
            "cx wait",
            "cx clear",
            "cx compact",
            "cx handoff",
            "cx kill",
        ] {
            assert!(SKILL.contains(verb), "{verb}");
        }
    }
}
