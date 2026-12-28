//! Event loop and terminal ownership: Screen, input batching, task workers, auth prompts,
//! self-restart state and update checks.
use super::*;

pub(super) fn load_cache(app: &mut App) {
    let path = store::state_dir().join("ui-sessions.json");
    if std::fs::metadata(&path).map_or(true, |m| m.len() > 1024 * 1024) {
        return;
    }
    if let Ok(data) = std::fs::read(path) {
        if let Ok(cache) = serde_json::from_slice::<HashMap<String, Vec<Session>>>(&data) {
            for (d, w) in app.devices.iter().zip(&mut app.work) {
                if let Some(s) = cache.get(&d.id) {
                    w.sessions = s.clone();
                }
            }
        }
    }
}
// Secrets have their own short-lived editor; they never enter App/cache/snapshots.
pub(super) struct SecretInput(String);
impl Drop for SecretInput {
    fn drop(&mut self) {
        unsafe {
            for b in self.0.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
    }
}
/// The modal reads the terminal itself, so the input thread waits meanwhile.
pub(super) fn authentication_modal(
    screen: &mut Screen,
    prompt: crate::auth::Prompt,
) -> Result<crate::auth::Answer> {
    pause_input();
    let answer = prompt_modal(screen, prompt);
    resume_input();
    answer
}
fn prompt_modal(screen: &mut Screen, prompt: crate::auth::Prompt) -> Result<crate::auth::Answer> {
    use crate::auth::{Answer, PromptKind};
    let trust = prompt.kind == PromptKind::HostKey;
    let title = match prompt.kind {
        PromptKind::HostKey => "Verify host key",
        PromptKind::Password if prompt.text.to_ascii_lowercase().contains("sudo") => {
            "Administrator password"
        }
        PromptKind::Password => "SSH password",
        PromptKind::KeyPassphrase => "Unlock SSH key",
        PromptKind::Verification => "SSH verification",
    };
    let mut secret = SecretInput(String::with_capacity(8192));
    let started = Instant::now();
    let mut scroll = 0u16;
    let mut reviewed = false;
    let mut show_secret = false;
    let mut toggle_hit = None;
    loop {
        if started.elapsed() > Duration::from_secs(240) {
            return Ok(Answer::Cancel);
        }
        screen.terminal.draw(|f| {
            let area = popup(
                f.area(),
                if trust { 76 } else { 64 },
                if trust { 13 } else { 7 },
            );
            f.render_widget(Clear, area);
            let panel = overlay_block(title.into()).padding(Padding::horizontal(1));
            let inner = panel.inner(area);
            f.render_widget(panel, area);
            if trust {
                let content = Rect {
                    height: inner.height.saturating_sub(2),
                    ..inner
                };
                let mut lines = Vec::new();
                for original in prompt.text.lines() {
                    let mut line = String::new();
                    let mut width = 0usize;
                    for c in safe_label(original).chars() {
                        let cells = if c.is_ascii() { 1 } else { 2 };
                        if width + cells > content.width as usize && !line.is_empty() {
                            lines.push(Line::from(std::mem::take(&mut line)));
                            width = 0;
                        }
                        line.push(c);
                        width += cells;
                    }
                    lines.push(Line::from(line));
                }
                let last = lines
                    .len()
                    .saturating_sub(content.height as usize)
                    .min(u16::MAX as usize) as u16;
                scroll = scroll.min(last);
                reviewed |= content.height > 0 && scroll >= last;
                f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), content);
                let footer = Rect {
                    y: inner.y + inner.height.saturating_sub(1),
                    height: 1,
                    ..inner
                };
                f.render_widget(
                    Paragraph::new(if reviewed {
                        "y Trust fingerprint   n Cancel"
                    } else {
                        "↓ Review fingerprint   n Cancel"
                    })
                    .style(warn()),
                    footer,
                );
            } else {
                let prompt_area = Rect { height: 1, ..inner };
                f.render_widget(
                    Paragraph::new(safe_label(
                        prompt.text.lines().next().unwrap_or("SSH authentication"),
                    )),
                    prompt_area,
                );
                let field = Rect {
                    y: inner.y + 2,
                    height: 1,
                    ..inner
                };
                let shown = if show_secret {
                    safe_label(&secret.0)
                } else {
                    (if ascii() { "*" } else { "•" }).repeat(
                        secret
                            .0
                            .chars()
                            .count()
                            .min(inner.width.saturating_sub(2) as usize),
                    )
                };
                let width = Span::raw(shown.as_str()).width() as u16;
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::raw("> "),
                        Span::styled(shown, accent()),
                    ])),
                    field,
                );
                f.set_cursor_position((
                    field.x + (width + 2).min(field.width.saturating_sub(1)),
                    field.y,
                ));
                let footer = Rect {
                    y: inner.y + inner.height.saturating_sub(1),
                    height: 1,
                    ..inner
                };
                let controls = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Min(1), Constraint::Length(9)])
                    .split(footer);
                f.render_widget(
                    Paragraph::new("Enter OK · Esc Back").style(muted()),
                    controls[0],
                );
                f.render_widget(
                    Paragraph::new(if show_secret { "F2 Hide" } else { "F2 Show" }).style(accent()),
                    controls[1],
                );
                toggle_hit = Some(controls[1]);
            }
        })?;
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.code == KeyCode::Esc
                    || (key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL))
                {
                    return Ok(Answer::Cancel);
                }
                if trust {
                    match key.code {
                        KeyCode::Char('y') if reviewed => return Ok(Answer::Submit("yes".into())),
                        KeyCode::Char('n') => return Ok(Answer::Cancel),
                        KeyCode::Down | KeyCode::PageDown => scroll = scroll.saturating_add(1),
                        KeyCode::Up | KeyCode::PageUp => scroll = scroll.saturating_sub(1),
                        _ => {}
                    }
                } else {
                    match key.code {
                        KeyCode::Enter => return Ok(Answer::Submit(std::mem::take(&mut secret.0))),
                        KeyCode::F(2) => show_secret = !show_secret,
                        KeyCode::Backspace => {
                            if let Some((index, _)) = secret.0.char_indices().last() {
                                unsafe {
                                    for b in &mut secret.0.as_bytes_mut()[index..] {
                                        std::ptr::write_volatile(b, 0);
                                    }
                                }
                                secret.0.truncate(index);
                            }
                        }
                        KeyCode::Char(c)
                            if !c.is_control()
                                && !key
                                    .modifiers
                                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                                && secret.0.len() + c.len_utf8() < 8192 =>
                        {
                            secret.0.push(c)
                        }
                        _ => {}
                    }
                }
            }
            Event::Mouse(mouse)
                if !trust
                    && mouse.kind == MouseEventKind::Down(crossterm::event::MouseButton::Left) =>
            {
                if toggle_hit
                    .is_some_and(|rect: Rect| rect.contains((mouse.column, mouse.row).into()))
                {
                    show_secret = !show_secret;
                }
            }
            _ => {}
        }
    }
}
// A physical detent can arrive as identical wheel reports a few microseconds
// apart (verified by a physical input trace). Normalize only that short burst;
// direction, coordinates and modifiers distinguish separate input contexts.
pub(super) const WHEEL_BURST: Duration = Duration::from_millis(2);
#[derive(Default)]
pub(super) struct WheelReports {
    last: Option<(MouseEvent, Instant)>,
    /// Over SSH separate detents arrive bunched in one packet, microseconds apart as a
    /// burst of one would: every report counts there.
    pub(super) remote: bool,
}
pub(super) fn wheel_report(input: &Event) -> Option<MouseEvent> {
    match input {
        Event::Mouse(mouse)
            if matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ) =>
        {
            Some(*mouse)
        }
        _ => None,
    }
}
impl WheelReports {
    pub(super) fn accepts(&mut self, input: &Event, observed: Instant) -> bool {
        let Some(mouse) = wheel_report(input) else {
            self.last = None;
            return true;
        };
        if self.remote {
            return true;
        }
        if self.last.is_some_and(|(previous, at)| {
            previous == mouse && observed.saturating_duration_since(at) < WHEEL_BURST
        }) {
            return false;
        }
        self.last = Some((mouse, observed));
        true
    }
}
// A terminal whose pty hung up (or whose session leader died and left us
// reparented to init) must not keep the UI spinning: nothing will ever deliver
// SIGHUP to a process in its own group.
pub(super) fn terminal_gone() -> bool {
    // SAFETY: tcgetattr only reads into a zeroed termios; getppid has no preconditions.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        libc::tcgetattr(0, &mut t) != 0 || (libc::getppid() == 1 && libc::isatty(0) == 0)
    }
}
// Backstop for a main thread stuck inside a terminal read/poll: exit when the
// terminal is gone, or when a requested stop (SIGHUP/SIGTERM/SIGINT) is not honoured.
pub(super) fn spawn_exit_watchdog(stopping: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    thread::spawn(move || {
        let mut stop_seen = 0u32;
        loop {
            thread::sleep(Duration::from_millis(500));
            if stopping.load(std::sync::atomic::Ordering::Relaxed) {
                stop_seen += 1;
            }
            if terminal_gone() || stop_seen >= 6 {
                // _exit skips destructors: drop the askpass directory first.
                crate::auth::sweep_askpass_dirs(true);
                // SAFETY: _exit is async-signal-safe and skips destructors on purpose.
                unsafe { libc::_exit(1) }
            }
        }
    });
}
/// Reports that cannot change cx state relevant to a pending attachment.
pub(super) fn passive_input(input: &Event) -> bool {
    match input {
        Event::Mouse(m) => matches!(
            m.kind,
            MouseEventKind::Moved | MouseEventKind::Up(_) | MouseEventKind::Drag(_)
        ),
        Event::FocusGained | Event::FocusLost | Event::Resize(..) => true,
        // (Kitty keyboard protocol:) a key's release and a bare modifier are no typing:
        // Enter's own release never cancels the attach it asked for.
        Event::Key(k) => {
            k.kind == KeyEventKind::Release
                || super::keyboard::silent(k)
                || super::keyboard::shift_change(k).is_some()
        }
        _ => false,
    }
}
/// Everything that can wake the event loop arrives on one channel: terminal
/// input (from the input thread), task replies and helper events.
pub(super) enum Wake {
    Input(Event, Instant),
    Reply(Box<Reply>),
    /// A pushed helper event: the SSH target (None for this host) and `{kind, ...}`.
    Event(Option<String>, Value),
    /// Meshes and lan candidates, observed off the UI thread (`vitals::observe_topology`).
    Topology(Vec<super::vitals::Mesh>, Option<Value>),
}
impl From<Reply> for Wake {
    fn from(reply: Reply) -> Self {
        Wake::Reply(Box::new(reply))
    }
}
#[derive(Default)]
struct InputGate {
    pauses: u32,
    parked: bool,
}
/// The only reader of terminal input while cx owns the terminal. It blocks
/// in poll(2) on the terminal, SIGWINCH and a wake pipe, and parks whenever
/// the terminal is handed to something else (an attach, a prompt), so it
/// never reads input meant for that program.
pub(super) struct InputThread {
    gate: std::sync::Arc<(std::sync::Mutex<InputGate>, std::sync::Condvar)>,
    wake: std::os::fd::OwnedFd,
}
static INPUT: std::sync::OnceLock<InputThread> = std::sync::OnceLock::new();
fn pipe() -> io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::FromRawFd;
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe {
        (
            std::os::fd::OwnedFd::from_raw_fd(fds[0]),
            std::os::fd::OwnedFd::from_raw_fd(fds[1]),
        )
    })
}
fn drain(fd: &std::os::fd::OwnedFd) {
    use std::os::fd::AsRawFd;
    let mut buf = [0u8; 64];
    while unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
}
pub(super) fn start_input(tx: mpsc::Sender<Wake>) -> Result<()> {
    use std::os::fd::AsRawFd;
    let (wake_read, wake) = pipe()?;
    let (winch_read, winch) = pipe()?;
    signal_hook::low_level::pipe::register(signal_hook::consts::SIGWINCH, winch)?;
    // crossterm reads stdin when it is the terminal, else /dev/tty.
    let tty = (unsafe { libc::isatty(0) } == 0)
        .then(|| std::fs::File::open("/dev/tty"))
        .transpose()?;
    let tty_fd = tty.as_ref().map_or(0, |t| t.as_raw_fd());
    let gate = std::sync::Arc::new((
        std::sync::Mutex::new(InputGate::default()),
        std::sync::Condvar::new(),
    ));
    let shared = gate.clone();
    thread::Builder::new()
        .name("cx-input".into())
        .spawn(move || {
            let _tty = tty;
            let (lock, changed) = &*shared;
            read_input(lock, changed, &tx, tty_fd, &wake_read, &winch_read);
            // Gone for good: a pause must never wait for it.
            lock.lock().unwrap().parked = true;
            changed.notify_all();
        })?;
    let _ = INPUT.set(InputThread { gate, wake });
    Ok(())
}
fn read_input(
    lock: &std::sync::Mutex<InputGate>,
    changed: &std::sync::Condvar,
    tx: &mpsc::Sender<Wake>,
    tty_fd: i32,
    wake_read: &std::os::fd::OwnedFd,
    winch_read: &std::os::fd::OwnedFd,
) {
    use std::os::fd::AsRawFd;
    let mut replies = super::caps::ReplyFilter::default();
    let send = |events: Vec<Event>| {
        events
            .into_iter()
            .all(|e| tx.send(Wake::Input(e, Instant::now())).is_ok())
    };
    loop {
        {
            let mut state = lock.lock().unwrap();
            if state.pauses > 0 {
                // Held keys go out before someone else takes the terminal.
                drop(state);
                if !send(replies.flush()) {
                    return;
                }
                state = lock.lock().unwrap();
            }
            while state.pauses > 0 {
                state.parked = true;
                changed.notify_all();
                state = changed.wait(state).unwrap();
            }
            state.parked = false;
        }
        // crossterm may hold parsed events poll(2) cannot see.
        loop {
            match event::poll(Duration::ZERO) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => return,
            }
            let Ok(input) = event::read() else {
                return;
            };
            if !send(replies.push(input, Instant::now())) {
                return;
            }
        }
        let mut fds =
            [tty_fd, wake_read.as_raw_fd(), winch_read.as_raw_fd()].map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
        // Held events that may be a late probe reply wait at most until their deadline.
        let timeout = replies.deadline().map_or(-1, |d| {
            d.saturating_duration_since(Instant::now()).as_millis() as i32 + 1
        });
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready == 0 {
            if !send(replies.expire(Instant::now())) {
                return;
            }
            continue;
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
            && fds[0].revents & libc::POLLIN == 0
        {
            return; // The terminal is gone; the loop notices and exits.
        }
        drain(wake_read);
        drain(winch_read);
    }
}
/// Stop reading terminal input until the matching `resume_input`; returns
/// once the input thread is parked. A no-op without the thread (tests).
pub(super) fn pause_input() {
    use std::os::fd::AsRawFd;
    let Some(input) = INPUT.get() else {
        return;
    };
    let (lock, changed) = &*input.gate;
    let mut state = lock.lock().unwrap();
    state.pauses += 1;
    unsafe { libc::write(input.wake.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
    while !state.parked {
        state = changed.wait(state).unwrap();
    }
}
pub(super) fn resume_input() {
    let Some(input) = INPUT.get() else {
        return;
    };
    let (lock, changed) = &*input.gate;
    let mut state = lock.lock().unwrap();
    state.pauses = state.pauses.saturating_sub(1);
    changed.notify_all();
}
/// What a dropped remote attach says while it reconnects: what happened, then the
/// device and when it tries next (whole seconds, never 0), and the way out.
pub(super) fn reconnect_banner(name: &str, retry_in: Option<Duration>) -> [String; 2] {
    let when = match retry_in {
        Some(wait) => format!("next try in {}s", wait.as_millis().div_ceil(1000).max(1)),
        None => "trying now".into(),
    };
    [
        "connection lost · reconnecting".into(),
        format!("{name} · {when} · esc leaves"),
    ]
}
/// The reconnect card, centred over the session's last screen: a rounded frame, the
/// banner, and the busy comet beside it (three braille dots circling their cell, a
/// frame per tick, `motion::comet`; `|/-\` in ASCII; still when motion is reduced).
pub(super) fn reconnect_card(
    lines: &[String; 2],
    tick: usize,
    ascii: bool,
    still: bool,
) -> Vec<String> {
    const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
    let comet = super::motion::comet(tick).to_string();
    let spin = match (ascii, still) {
        (true, true) => "*",
        (true, false) => ASCII[tick % ASCII.len()],
        (false, true) => "⠶",
        (false, false) => comet.as_str(),
    };
    let lines = lines
        .clone()
        .map(|l| if ascii { l.replace('·', "-") } else { l });
    let width = |s: &str| Line::raw(s).width();
    let inner = lines.iter().map(|l| width(l)).max().unwrap_or(0) + 3;
    let [tl, tr, bl, br, h, v] = if ascii {
        ["+", "+", "+", "+", "-", "|"]
    } else {
        ["╭", "╮", "╰", "╯", "─", "│"]
    };
    let row = |lead: &str, text: &str| {
        format!(
            "{v} {lead}  {text}{} {v}",
            " ".repeat(inner - 3 - width(text))
        )
    };
    vec![
        format!("{tl}{}{tr}", h.repeat(inner + 2)),
        row(spin, &lines[0]),
        row(" ", &lines[1]),
        format!("{bl}{}{br}", h.repeat(inner + 2)),
    ]
}
/// Wait before the next reconnect attempt after `attempts` failed ones: at once,
/// then 0.5 s, 1 s, 2 s, 4 s, then every 5 s.
pub(super) fn reconnect_backoff(attempts: u32) -> Duration {
    match attempts {
        0 => Duration::ZERO,
        n => (Duration::from_millis(250) * 2u32.pow(n.min(5))).min(Duration::from_secs(5)),
    }
}
/// After a remote attach's connection dropped (`sessions::Dropped`), with the input
/// thread parked and the terminal still showing the session's last screen (cx never
/// sees the remote bytes, so it is left as tmux drew it): a one-line banner on the
/// bottom row, and attempts to reattach the same session (by runtime identity:
/// terminal id, server pid and start ticks) with backoff. Each attempt first
/// confirms or rebuilds the route's master (a stuck one is stopped) and lists the
/// device's sessions over it, which also starts the address fallback when the name
/// stops resolving or connecting. Ok(None): reattached, then left by a detach or
/// the session's end; Ok(Some(notice)): Esc gave up, or the session ended meanwhile.
fn reconnect(device: &Device, session: &Session, observe: bool) -> Result<Option<String>> {
    use crossterm::{cursor, style};
    use std::io::Write;
    let key = workspaces::runtime_key(session);
    let mut attempts = 0;
    let mut next = Instant::now();
    let mut probe: Option<mpsc::Receiver<Result<Option<Session>>>> = None;
    let mut shown = String::new();
    // Modes the remote tmux client set and could not undo (mouse, focus, paste,
    // modifyOtherKeys): reports they would send are not keys for this loop.
    let quiet = |out: &mut io::Stdout| -> io::Result<()> {
        out.write_all(
            b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[>4m\x1b[?25l",
        )?;
        out.flush()
    };
    terminal::enable_raw_mode()?;
    quiet(&mut io::stdout())?;
    let name = safe_label(&device.name);
    let still = motion::Clock::for_terminal().reduced();
    let start = Instant::now();
    loop {
        let now = Instant::now();
        let lines = reconnect_banner(
            &name,
            probe.is_none().then(|| next.saturating_duration_since(now)),
        );
        let tick = (now.duration_since(start).as_millis() / 100) as usize;
        let card = reconnect_card(&lines, tick, ascii(), still);
        let text = card.join("\n");
        if text != shown {
            let (cols, rows) = terminal::size()?;
            let w = Line::raw(card[0].as_str()).width() as u16;
            let x = cols.saturating_sub(w) / 2;
            let y = rows.saturating_sub(card.len() as u16) / 2;
            let mut out = io::stdout();
            crossterm::queue!(out, cursor::SavePosition)?;
            for (i, line) in card.iter().enumerate() {
                crossterm::queue!(out, cursor::MoveTo(x, y + i as u16))?;
                if i == 1 {
                    // The orbit in the accent hue, the words plain, the frame dim.
                    let (frame, rest) =
                        line.split_at(line.char_indices().nth(2).map_or(0, |(i, _)| i));
                    let (spin, rest) = rest.split_at(rest.chars().next().map_or(0, char::len_utf8));
                    crossterm::queue!(
                        out,
                        style::SetAttribute(style::Attribute::Dim),
                        style::Print(frame),
                        style::SetAttribute(style::Attribute::Reset),
                        style::SetForegroundColor(style::Color::Cyan),
                        style::SetAttribute(style::Attribute::Bold),
                        style::Print(spin),
                        style::SetAttribute(style::Attribute::Reset),
                        style::Print(&rest[..rest.len() - 3]),
                        style::SetAttribute(style::Attribute::Dim),
                        style::Print(&rest[rest.len() - 3..]),
                        style::SetAttribute(style::Attribute::Reset),
                    )?;
                } else {
                    crossterm::queue!(
                        out,
                        style::SetAttribute(style::Attribute::Dim),
                        style::Print(line),
                        style::SetAttribute(style::Attribute::Reset),
                    )?;
                }
            }
            crossterm::queue!(out, cursor::RestorePosition)?;
            out.flush()?;
            shown = text;
        }
        if let Some(rx) = &probe {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {}
                Ok(Ok(Some(fresh))) => {
                    probe = None;
                    terminal::disable_raw_mode()?;
                    match sessions::attach(device, &fresh, observe) {
                        Ok(()) => return Ok(None),
                        Err(e) if e.is::<sessions::Dropped>() => {
                            terminal::enable_raw_mode()?;
                            quiet(&mut io::stdout())?;
                            shown.clear();
                            attempts = 1;
                            next = Instant::now();
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(Ok(None)) => {
                    return Ok(Some(format!(
                        "Session ended on {} while disconnected",
                        identity(device)
                    )))
                }
                Ok(Err(e))
                    if matches!(
                        e.downcast_ref::<transport::ConnectionFailure>(),
                        Some(
                            transport::ConnectionFailure::Authentication
                                | transport::ConnectionFailure::HostKey
                                | transport::ConnectionFailure::MissingHelper
                        )
                    ) =>
                {
                    return Err(e.context("connection lost"))
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    probe = None;
                    attempts += 1;
                    next = Instant::now() + reconnect_backoff(attempts);
                }
            }
        } else if now >= next {
            let (tx, rx) = mpsc::channel();
            let (device, key) = (device.clone(), key.clone());
            std::thread::spawn(move || {
                let _ = transport::prewarm_blocking(&device);
                let found = transport::request(&device, Operation::Sessions)
                    .and_then(|v| Ok(serde_json::from_value::<Vec<Session>>(v)?))
                    .map(|list| list.into_iter().find(|s| workspaces::runtime_key(s) == key));
                let _ = tx.send(found);
            });
            probe = Some(rx);
        }
        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(k) = event::read()? {
                let leave = k.code == KeyCode::Esc
                    || (k.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(k.code, KeyCode::Char('\\' | '4')));
                if leave && k.kind != KeyEventKind::Release {
                    return Ok(Some(format!(
                        "Left {} · connection lost · the session keeps running there",
                        identity(device)
                    )));
                }
            }
        }
    }
}
/// The frame an attach lands on (`App::landing`), alone on a cleared frame.
fn draw_landing(screen: &mut Screen, app: &App, key: &str, area: Rect) -> Result<()> {
    let vm = viewmodel::ViewModel::from(app);
    if let Some(buf) = app.landing(&vm, key, area) {
        screen.draw(|f| f.buffer_mut().merge(&buf))?;
    }
    Ok(())
}
/// DEC private mode 2026: begin / end synchronized update.
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
const SYNC_END: &[u8] = b"\x1b[?2026l";
/// At most one frame per this interval (~60 fps); bursts are coalesced.
pub(super) const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// Files paints a reply that lands just after a key's frame without waiting out the
/// 60 fps budget (a local listing or preview arrives in a few milliseconds).
fn frame_interval(app: &App) -> Duration {
    if app.view == View::Files {
        FRAME_INTERVAL / 4
    } else {
        FRAME_INTERVAL
    }
}
/// How long the event loop may block before its next pass. Input, replies
/// and helper events wake it at once; this covers only timers.
pub(super) fn loop_wait(app: &App, now: Instant, frame_wait: Option<Duration>) -> Duration {
    let mut wait = notifications::poll_interval(app.notice_start(), app.notice_deadline, now);
    if matches!(app.view, View::Work | View::Network) {
        wait = wait.min(Duration::from_millis(250));
    }
    if app.command_panel.as_ref().is_some_and(|p| p.alive) {
        wait = wait.min(Duration::from_millis(80));
    }
    if let Some(due) = app.files_due(now) {
        wait = wait.min(due);
    }
    if let Some(preview) = app.session_preview_wait() {
        wait = wait.min(preview);
    }
    if let Some(frame_wait) = frame_wait {
        wait = wait.min(frame_wait);
    }
    if let Some(next) = app.motion.wait(now) {
        wait = wait.min(next);
    }
    if app.expanding(now) || app.leaving.is_some() {
        wait = wait.min(FRAME_INTERVAL);
    }
    for deadline in [app.press_deadline()].into_iter().flatten() {
        wait = wait.min(deadline.saturating_duration_since(now));
    }
    wait
}

/// What ratatui's crossterm backend writes after every frame's cell updates
/// (colour/attribute resets), derived from the backend itself so it tracks
/// the crate's features rather than a hard-coded byte string.
fn frame_reset() -> &'static [u8] {
    static RESET: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    RESET.get_or_init(|| {
        use ratatui::backend::Backend;
        struct Sink(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
        impl io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let bytes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut backend = CrosstermBackend::new(Sink(bytes.clone()));
        let _ = backend.draw(std::iter::empty());
        let reset = bytes.borrow().clone();
        reset
    })
}
fn find_last(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    (needle.len() <= haystack.len())
        .then(|| {
            (0..=haystack.len() - needle.len())
                .rev()
                .find(|&i| haystack[i..].starts_with(needle))
        })
        .flatten()
}
/// Decide what one composed frame must send. A frame with no cell updates
/// whose cursor state matches the previous frame sends nothing at all (the
/// idle redraws used to emit resets and cursor-hide on every tick).
pub(super) fn frame_payload(bytes: &[u8], last_tail: &mut Vec<u8>) -> Option<Vec<u8>> {
    let reset = frame_reset();
    let (body, tail) = match find_last(bytes, reset) {
        Some(at) => (&bytes[..at], &bytes[at + reset.len()..]),
        None => (&bytes[..0], bytes),
    };
    if body.is_empty() {
        if tail == last_tail.as_slice() {
            return None;
        }
        *last_tail = tail.to_vec();
        return Some(tail.to_vec());
    }
    *last_tail = tail.to_vec();
    Some(bytes.to_vec())
}
#[derive(Default)]
struct FrameState {
    frame: Option<Vec<u8>>,
    last_tail: Vec<u8>,
}
/// The terminal's writer. Outside a frame it passes through; inside a frame it
/// buffers, then sends the frame once, wrapped in synchronized output.
pub(super) struct FrameWriter {
    out: io::Stdout,
    state: std::rc::Rc<std::cell::RefCell<FrameState>>,
}
impl io::Write for FrameWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.state.borrow_mut();
        if let Some(frame) = &mut state.frame {
            frame.extend_from_slice(buf);
            Ok(buf.len())
        } else {
            // Anything written between frames may move the cursor.
            state.last_tail.clear();
            self.out.write(buf)
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.state.borrow().frame.is_some() {
            Ok(())
        } else {
            self.out.flush()
        }
    }
}
/// Screen-side handle on the writer's frame buffer.
struct FrameControl {
    state: std::rc::Rc<std::cell::RefCell<FrameState>>,
    sync: bool,
}
impl FrameControl {
    fn begin(&self) {
        self.state.borrow_mut().frame = Some(Vec::new());
    }
    /// Send the composed frame; false when it was a no-op and nothing was sent.
    fn commit(&self) -> io::Result<bool> {
        use io::Write;
        let payload = {
            let mut state = self.state.borrow_mut();
            let bytes = state.frame.take().unwrap_or_default();
            frame_payload(&bytes, &mut state.last_tail)
        };
        let Some(payload) = payload else {
            return Ok(false);
        };
        let mut out = Vec::with_capacity(payload.len() + 16);
        if self.sync {
            out.extend_from_slice(SYNC_BEGIN);
        }
        out.extend_from_slice(&payload);
        if self.sync {
            out.extend_from_slice(SYNC_END);
        }
        let mut stdout = io::stdout();
        stdout.write_all(&out)?;
        stdout.flush()?;
        Ok(true)
    }
}
/// The terminal backend: crossterm's, except that cells are drawn by `encode`.
pub(super) struct FrameBackend(CrosstermBackend<FrameWriter>);
impl io::Write for FrameBackend {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(&mut self.0)
    }
}
impl ratatui::backend::Backend for FrameBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        encode(&mut self.0, content.collect())
    }
    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.0.append_lines(n)
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.0.hide_cursor()
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        self.0.show_cursor()
    }
    fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
        self.0.get_cursor_position()
    }
    fn set_cursor_position<P: Into<ratatui::layout::Position>>(
        &mut self,
        position: P,
    ) -> io::Result<()> {
        self.0.set_cursor_position(position)
    }
    fn clear(&mut self) -> io::Result<()> {
        self.0.clear()
    }
    fn clear_region(&mut self, clear_type: ratatui::backend::ClearType) -> io::Result<()> {
        self.0.clear_region(clear_type)
    }
    fn size(&self) -> io::Result<ratatui::layout::Size> {
        self.0.size()
    }
    fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
        self.0.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        ratatui::backend::Backend::flush(&mut self.0)
    }
}
/// Cells as ratatui's crossterm backend draws them, in fewer bytes: a jump along the
/// row moves by column only (CHA), a run of blank cells is erased in place (ECH) when
/// that is shorter than spaces, and a colour change sends only the colour that changed.
/// Ends with the backend's reset (`frame_reset`), as ratatui's does.
pub(super) fn encode(
    w: &mut impl io::Write,
    cells: Vec<(u16, u16, &ratatui::buffer::Cell)>,
) -> io::Result<()> {
    use crossterm::style::{
        Attribute, Color as C, SetAttribute, SetBackgroundColor, SetColors, SetForegroundColor,
        SetUnderlineColor,
    };
    let (mut fg, mut bg, mut underline) = (Color::Reset, Color::Reset, Color::Reset);
    let mut modifier = Modifier::empty();
    // Where the cursor is: one cell past the last one printed (ratatui's own step; a wide
    // symbol's next cell is never adjacent in a diff), or where an erase left it.
    let mut cursor = None;
    let mut i = 0;
    while let Some(&(x, y, cell)) = cells.get(i) {
        match cursor {
            Some(at) if at == (x, y) => {}
            Some((_, row)) if row == y => write!(w, "\x1b[{}G", x + 1)?,
            _ => crossterm::queue!(w, crossterm::cursor::MoveTo(x, y))?,
        }
        // Blank cells look erased only on the default background without attributes.
        let blank = |c: &ratatui::buffer::Cell| {
            c.symbol() == " " && c.bg == Color::Reset && c.modifier.is_empty()
        };
        let run = cells[i..]
            .iter()
            .zip(x..)
            .take_while(|((cx, cy, c), want)| *cy == y && cx == want && blank(c))
            .count();
        if run > 0 && bg == Color::Reset && modifier.is_empty() {
            let end = x + run as u16;
            let erase = format!("\x1b[{run}X");
            let resume = match cells.get(i + run) {
                Some(&(nx, ny, _)) if (nx, ny) == (end, y) => format!("\x1b[{}G", end + 1).len(),
                _ => 0,
            };
            if erase.len() + resume < run {
                w.write_all(erase.as_bytes())?;
                cursor = Some((x, y));
                i += run;
                continue;
            }
        }
        if cell.modifier != modifier {
            let removed = modifier - cell.modifier;
            let mut added = cell.modifier - modifier;
            for (gone, attribute) in [
                (Modifier::REVERSED, Attribute::NoReverse),
                (Modifier::BOLD | Modifier::DIM, Attribute::NormalIntensity),
                (Modifier::ITALIC, Attribute::NoItalic),
                (Modifier::UNDERLINED, Attribute::NoUnderline),
                (Modifier::CROSSED_OUT, Attribute::NotCrossedOut),
                (
                    Modifier::SLOW_BLINK | Modifier::RAPID_BLINK,
                    Attribute::NoBlink,
                ),
            ] {
                if removed.intersects(gone) {
                    crossterm::queue!(w, SetAttribute(attribute))?;
                    // Normal intensity ends bold and dim alike: the kept one comes back.
                    added |= cell.modifier & gone;
                }
            }
            for (new, attribute) in [
                (Modifier::REVERSED, Attribute::Reverse),
                (Modifier::BOLD, Attribute::Bold),
                (Modifier::ITALIC, Attribute::Italic),
                (Modifier::UNDERLINED, Attribute::Underlined),
                (Modifier::DIM, Attribute::Dim),
                (Modifier::CROSSED_OUT, Attribute::CrossedOut),
                (Modifier::SLOW_BLINK, Attribute::SlowBlink),
                (Modifier::RAPID_BLINK, Attribute::RapidBlink),
            ] {
                if added.contains(new) {
                    crossterm::queue!(w, SetAttribute(attribute))?;
                }
            }
            modifier = cell.modifier;
        }
        match (cell.fg != fg, cell.bg != bg) {
            (true, true) => crossterm::queue!(
                w,
                SetColors(crossterm::style::Colors::new(
                    cell.fg.into(),
                    cell.bg.into()
                ))
            )?,
            (true, false) => crossterm::queue!(w, SetForegroundColor(cell.fg.into()))?,
            (false, true) => crossterm::queue!(w, SetBackgroundColor(cell.bg.into()))?,
            (false, false) => {}
        }
        (fg, bg) = (cell.fg, cell.bg);
        if cell.underline_color != underline {
            crossterm::queue!(w, SetUnderlineColor(C::from(cell.underline_color)))?;
            underline = cell.underline_color;
        }
        w.write_all(cell.symbol().as_bytes())?;
        cursor = Some((x + 1, y));
        i += 1;
    }
    w.write_all(frame_reset())
}
/// OSC 52: put `text` on the system clipboard (tmux passes it on with `set-clipboard on`).
fn osc52(text: &str) -> Vec<u8> {
    use base64::Engine;
    format!(
        "\x1b]52;c;{}\x07",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
    .into_bytes()
}
fn frame_writer() -> (FrameWriter, FrameControl) {
    let state = std::rc::Rc::new(std::cell::RefCell::new(FrameState::default()));
    // Terminals ignore unknown private modes; the Linux console and dumb
    // terminals are skipped so nothing stray ever reaches them.
    let sync = !std::env::var("TERM").is_ok_and(|t| t == "dumb" || t == "linux");
    (
        FrameWriter {
            out: io::stdout(),
            state: state.clone(),
        },
        FrameControl { state, sync },
    )
}
pub(super) struct Screen {
    terminal: Terminal<FrameBackend>,
    frames: FrameControl,
    active: bool,
    mouse: bool,
    paste: bool,
    /// The kitty keyboard protocol (`keyboard`): asked once, on while cx has the screen.
    keyboard: super::keyboard::Enhancement,
}
impl Screen {
    /// `opening` has the terminal in raw mode on the alternate screen already.
    fn new(opening: Option<super::opening::Opening>) -> Result<Self> {
        if opening.is_none() {
            terminal::enable_raw_mode()?;
            if let Err(e) = execute!(io::stdout(), EnterAlternateScreen) {
                let _ = terminal::disable_raw_mode();
                return Err(e.into());
            }
        }
        // The startup query asked. Only where it didn't run, or on a slow link it gave up
        // on, crossterm asks (up to 2 s), before the input thread starts reading
        // and while cx's name still shows.
        let tty = unsafe { libc::isatty(0) == 1 && libc::isatty(1) == 1 };
        let keyboard = super::keyboard::Enhancement {
            supported: tty
                && super::keyboard::wanted(&|k| std::env::var(k).ok())
                && super::keyboard::known(super::caps::keyboard_reply(), &|k| {
                    std::env::var(k).ok()
                })
                .unwrap_or_else(|| terminal::supports_keyboard_enhancement().unwrap_or(false)),
            pushed: false,
        };
        if let Some(opening) = opening {
            opening.hand_over();
        }
        let (writer, frames) = frame_writer();
        let terminal = match Terminal::new(FrameBackend(CrosstermBackend::new(writer))) {
            Ok(t) => t,
            Err(e) => {
                let _ = terminal::disable_raw_mode();
                let _ = execute!(io::stdout(), LeaveAlternateScreen);
                return Err(e.into());
            }
        };
        let mut screen = Self {
            terminal,
            frames,
            active: true,
            mouse: false,
            paste: false,
            keyboard,
        };
        screen.keyboard.push(&mut io::stdout())?;
        Ok(screen)
    }
    fn bracketed_paste(&mut self, enabled: bool) -> Result<()> {
        if enabled != self.paste {
            if enabled {
                execute!(self.terminal.backend_mut(), event::EnableBracketedPaste)?;
            } else {
                execute!(self.terminal.backend_mut(), event::DisableBracketedPaste)?;
            }
            self.paste = enabled;
        }
        Ok(())
    }
    fn mouse_capture(&mut self, enabled: bool) -> Result<()> {
        if enabled != self.mouse {
            if enabled {
                execute!(self.terminal.backend_mut(), EnableMouseCapture)?;
            } else {
                execute!(self.terminal.backend_mut(), DisableMouseCapture)?;
            }
            self.mouse = enabled;
        }
        Ok(())
    }
    /// Leave the TUI for a subprocess. `clear` wipes the primary screen that
    /// LeaveAlternateScreen restores: without it, a slow remote handoff briefly
    /// shows the previous attach's "Connection closed"/"[detached]" teardown
    /// text before tmux repaints, which looks like the session failed to load.
    /// Final teardown (Drop) passes `false` so the user's own terminal is kept.
    fn suspend(&mut self, clear: bool) -> Result<()> {
        self.release(true, clear)
    }
    /// Hand the terminal to a native attach while the frame just drawn (the
    /// session's live screen) stays up: tmux paints over it in place.
    fn hand_off(&mut self) -> Result<()> {
        self.release(false, false)
    }
    fn release(&mut self, leave_screen: bool, clear: bool) -> Result<()> {
        if self.active {
            pause_input();
            // First: whatever reads the keys next (tmux, a shell, the user's own
            // terminal) reads them in its own encoding, on this screen's stack.
            let keyboard = self.keyboard.pop(&mut io::stdout()).map(|popped| {
                if popped {
                    super::keyboard::settle();
                }
            });
            let paste = self.bracketed_paste(false);
            let mouse = self.mouse_capture(false);
            self.active = false;
            let raw = terminal::disable_raw_mode();
            let leave = if leave_screen {
                execute!(self.terminal.backend_mut(), LeaveAlternateScreen)
            } else {
                Ok(())
            };
            let wipe = if clear {
                execute!(
                    self.terminal.backend_mut(),
                    terminal::Clear(terminal::ClearType::All),
                    crossterm::cursor::MoveTo(0, 0)
                )
            } else {
                Ok(())
            };
            let cursor = self.terminal.show_cursor();
            keyboard?;
            paste?;
            mouse?;
            raw?;
            leave?;
            wipe?;
            cursor?;
        }
        Ok(())
    }
    /// Draw one frame: composed off-screen, sent once (synchronized), or not
    /// at all when nothing on screen changed.
    /// Returns whether anything was written.
    fn draw(&mut self, render: impl FnOnce(&mut Frame<'_>)) -> Result<bool> {
        self.frames.begin();
        let drawn = self.terminal.draw(render);
        let committed = self.frames.commit();
        drawn?;
        Ok(committed?)
    }
    /// Back from a handoff. The retained buffer still describes the last
    /// frame, so only a clear of the terminal's screen is needed, not of the
    /// buffer: the next draw repaints every cell that differs from blank.
    fn resume(&mut self) -> Result<()> {
        terminal::enable_raw_mode()?;
        let was_active = std::mem::replace(&mut self.active, true);
        execute!(
            self.terminal.backend_mut(),
            EnterAlternateScreen,
            terminal::Clear(terminal::ClearType::All)
        )?;
        self.keyboard.push(&mut io::stdout())?;
        // Diff the next frame against blank: that repaints exactly what is drawn.
        self.terminal.swap_buffers();
        self.terminal.current_buffer_mut().reset();
        if !was_active {
            resume_input();
        }
        Ok(())
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.suspend(false);
    }
}
pub(super) const MAX_RESTART_STATE: usize = 4 * 1024 * 1024;
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct RestartState {
    schema: u32,
    expires_at: u64,
    device_ids: Vec<String>,
    device: usize,
    focus: Focus,
    view: View,
    selected: usize,
    #[serde(default)]
    selected_session: Option<(String, String)>,
    search: String,
    browser: Option<Browser>,
    other_browser: Option<Browser>,
    destination_active: bool,
    conflict: usize,
    launch_provider: Option<String>,
    clipboard: Option<Clipboard>,
    submitted: HashMap<String, crate::model::TransferSpec>,
}
pub(super) fn restart_browser(browser: &Option<Browser>) -> Option<Browser> {
    browser.as_ref().map(|browser| {
        let mut snapshot = browser.clone();
        snapshot.restore_selection = browser_entries(browser)
            .get(browser.selected)
            .map(|entry| entry.path.clone());
        snapshot
    })
}
pub(super) fn save_restart(app: &App) -> Result<String> {
    save_restart_at(app, &store::ensure()?)
}
pub(super) fn save_restart_at(app: &App, directory: &std::path::Path) -> Result<String> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let state = RestartState {
        schema: 1,
        expires_at: transport::now() + 300,
        device_ids: app.devices.iter().map(|d| d.id.clone()).collect(),
        device: app.device,
        focus: app.focus,
        view: app.view,
        selected: app.selected,
        selected_session: app
            .selected_session()
            .map(|(device, session)| (app.devices[device].id.clone(), session.id)),
        search: app.search.clone(),
        browser: restart_browser(&app.browser),
        other_browser: restart_browser(&app.other_browser),
        destination_active: app.destination_active,
        conflict: app.conflict,
        launch_provider: app.launch_provider.clone(),
        clipboard: app.clipboard.clone(),
        submitted: app.submitted.clone(),
    };
    let bytes = serde_json::to_vec(&state)?;
    anyhow::ensure!(
        bytes.len() <= MAX_RESTART_STATE,
        "Workspace too large for automatic restart; return to Sessions first"
    );
    let name = format!("viewer-restart-{}.json", unique_key());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join(&name))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(name)
}
pub(super) fn restore_restart(app: &mut App, name: &str) -> Result<()> {
    restore_restart_at(app, name, &store::ensure()?)
}
// A restart handoff is single-use: whether it restores or not (expired, unsafe,
// unreadable), consume it so a failed handoff never lingers in the state directory.
pub(super) fn restore_restart_at(
    app: &mut App,
    name: &str,
    directory: &std::path::Path,
) -> Result<()> {
    let result = restore_restart_inner(app, name, directory);
    if restart_name_valid(name) {
        let _ = std::fs::remove_file(directory.join(name));
    }
    result
}
pub(super) fn restart_name_valid(name: &str) -> bool {
    name.starts_with("viewer-restart-")
        && name.ends_with(".json")
        && name.len() < 100
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || b"viewer-sta.json".contains(&b))
}
/// Remove restart handoffs older than their 300 s validity window that no viewer consumed.
pub(crate) fn sweep_stale_restarts(directory: &std::path::Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !restart_name_valid(name) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > max_age));
        if stale && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}
pub(super) fn restore_restart_inner(
    app: &mut App,
    name: &str,
    directory: &std::path::Path,
) -> Result<()> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    };
    anyhow::ensure!(restart_name_valid(name), "Invalid restart state name");
    let path = directory.join(name);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.permissions().mode() & 0o077 == 0
            && metadata.len() <= MAX_RESTART_STATE as u64,
        "Unsafe restart state"
    );
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_RESTART_STATE as u64 + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= MAX_RESTART_STATE,
        "Restart state exceeds limit"
    );
    let mut state: RestartState = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        state.schema == 1
            && state.expires_at >= transport::now()
            && state.expires_at <= transport::now() + 300,
        "Restart state expired or unsupported"
    );
    let remap = |old: usize| {
        state
            .device_ids
            .get(old)
            .and_then(|id| app.devices.iter().position(|d| &d.id == id))
    };
    app.device = if state.device == 0 {
        0
    } else {
        remap(state.device - 1).map(|d| d + 1).unwrap_or(0)
    };
    for browser in [&mut state.browser, &mut state.other_browser] {
        if let Some(b) = browser {
            if let Some(device) = remap(b.device) {
                b.device = device;
            } else {
                *browser = None;
            }
        }
    }
    app.clipboard = state.clipboard.and_then(|mut c| {
        c.device = remap(c.device)?;
        Some(c)
    });
    app.browser = state.browser;
    app.other_browser = state.other_browser;
    app.view = if state.view == View::Files && app.browser.is_none() {
        View::Work
    } else {
        state.view
    };
    app.focus = state.focus;
    app.search = state.search;
    app.selected = state
        .selected_session
        .and_then(|(device, id)| {
            app.session_rows()
                .iter()
                .position(|(d, s)| app.devices[*d].id == device && workspaces::runtime_key(s) == id)
        })
        .unwrap_or(
            state
                .selected
                .min(app.session_rows().len().saturating_sub(1)),
        );
    app.destination_active = state.destination_active;
    app.conflict = state.conflict.min(2);
    app.launch_provider = state.launch_provider;
    app.submitted = state.submitted;
    Ok(())
}
pub(super) fn can_restart(app: &App) -> bool {
    app.input.is_none()
        && app.dialog.is_none()
        && !app.help
        && !app.creating
        && app.pending_attach.is_none()
        && app.pending_command.is_none()
        && app.pending_jump.is_none()
        && app.pending_command_panel.is_none()
        && app.command_panel.is_none()
        && app.pending_add.is_none()
        && app.network_add_target.is_none()
        && app.pending_add_via.is_none()
        && app.pending_requests.get() == 0
        && !app.file_busy
        && app.file_queue.is_empty()
        && app.browser.as_ref().is_none_or(|b| b.preview.is_none())
}
pub(super) fn restart_ready(app: &App, idle: Duration, pending_input: bool) -> bool {
    !pending_input && idle >= Duration::from_secs(3) && can_restart(app)
}
pub(super) fn version_notice(message: &str) -> String {
    format!(
        "cx v{} {} {}",
        env!("CARGO_PKG_VERSION"),
        if ascii() { "|" } else { "·" },
        safe_text(message)
    )
}
pub(super) fn update_check_notice(result: &Result<crate::update::CheckOutcome>) -> String {
    use crate::update::CheckOutcome;
    version_notice(&match result {
        Ok(CheckOutcome::Offline) => "update unreachable; retry".into(),
        Ok(CheckOutcome::Unavailable(message)) => safe_text(message),
        Ok(CheckOutcome::Skipped) => "update check already running".into(),
        Ok(CheckOutcome::Current) => "up to date".into(),
        Ok(CheckOutcome::Ready(plan)) => {
            format!("v{} ready; waiting for idle", safe_label(&plan.version))
        }
        Err(_) => "update unavailable; version kept".into(),
    })
}
pub(super) fn update_notice_kind(result: &Result<crate::update::CheckOutcome>) -> NoticeKind {
    use crate::update::CheckOutcome;
    match result {
        Ok(CheckOutcome::Current | CheckOutcome::Ready(_)) => NoticeKind::Success,
        Ok(CheckOutcome::Offline | CheckOutcome::Unavailable(_) | CheckOutcome::Skipped) => {
            NoticeKind::Warning
        }
        Err(_) => NoticeKind::Error,
    }
}
pub(super) enum UpdatePhase {
    Idle,
    Checking,
    Ready(crate::update::UpdatePlan),
    Installing,
    Installed(std::path::PathBuf),
}
pub(super) enum UpdateEvent {
    Checked(bool, Result<crate::update::CheckOutcome>),
    Installed(Result<std::path::PathBuf>),
}
pub(super) fn start_update_check(tx: &mpsc::Sender<UpdateEvent>, force: bool) {
    let tx = tx.clone();
    thread::spawn(move || {
        let result = crate::update::check(force);
        let _ = tx.send(UpdateEvent::Checked(force, result));
    });
}
/// Where `task` joins the queue: what the user just asked for (start, stop or move a
/// session) runs next on its lane, ahead of queued refreshes and probes, in order among
/// such requests; everything else at the end. (A request already running finishes first.)
pub(super) fn queue_position(
    tasks: &VecDeque<Task>,
    task: &Task,
    lane: impl Fn(&Task) -> String,
) -> usize {
    let urgent = |t: &Task| {
        matches!(
            t.op,
            Operation::Create(_)
                | Operation::CreateYolo(_)
                | Operation::StopSession { .. }
                | Operation::StopAgentSession { .. }
                | Operation::StopExternal { .. }
                | Operation::AdoptSession { .. }
                | Operation::RestoreSession { .. }
                | Operation::RestoreDismiss { .. }
        )
    };
    if !urgent(task) {
        return tasks.len();
    }
    let own = lane(task);
    tasks
        .iter()
        .position(|t| !urgent(t) && lane(t) == own)
        .unwrap_or(tasks.len())
}
// Eight workers permit independent hosts and lanes to progress while preserving FIFO per
// lane. A device has up to seven lanes (metadata, capabilities, bulk, interactive, panel,
// files, hover), and opening a lane's helper channel blocks its worker for a handshake:
// with fewer workers a Files read waited on another lane's channel setup.
/// Workers held back for this device's own lanes: a fleet of slow or unreachable
/// devices (each request waiting out its timeout) never leaves this device's listing
/// waiting seconds for a free worker.
const LOCAL_WORKERS: usize = 2;
const WORKERS: usize = 8;

/// The next task a free worker takes: the first whose lane is idle, a remote one only
/// while fewer than `WORKERS - LOCAL_WORKERS` remote lanes are busy.
pub(super) fn next_task(
    tasks: &VecDeque<Task>,
    busy: &BTreeSet<String>,
    endpoint: impl Fn(&Task) -> String,
) -> Option<usize> {
    let local = |lane: &str| lane.contains("<local");
    let remote_busy = busy.iter().filter(|l| !local(l)).count();
    tasks.iter().position(|task| {
        let lane = endpoint(task);
        !busy.contains(&lane) && (local(&lane) || remote_busy < WORKERS - LOCAL_WORKERS)
    })
}

// Both the incoming channel and scheduler backlog are bounded. Sleeping workers use a
// condition variable, so an idle fleet causes no polling or redraw loop.
pub(super) fn start_task_workers<W: From<Reply> + Send + 'static>(
    rx: mpsc::Receiver<Task>,
    replies: mpsc::Sender<W>,
) {
    use std::sync::{Arc, Condvar, Mutex};
    #[derive(Default)]
    struct Queue {
        tasks: VecDeque<Task>,
        busy: BTreeSet<String>,
        closed: bool,
    }
    fn endpoint(task: &Task) -> String {
        // Interactive traffic (screens, keystrokes, the watch) and a command
        // panel's start run on their own lane, as the former have their own
        // helper channel: never serialized behind slow refreshes.
        let panel = matches!(task.op, Operation::CommandPanel { .. })
            || transport::channel_class(&task.op) == transport::Channel::Interactive;
        // Bulk work (files, containers, transfers) has its own lane, as it
        // has its own helper channel: a container burst never delays sessions.
        let class = transport::channel_class(&task.op);
        let bulk = class == transport::Channel::Bulk;
        // File browsing reads have their own lane and helper channel too: a listing
        // never waits for a container burst, a transfer or the startup inventory.
        let files = class == transport::Channel::Files;
        if class == transport::Channel::Capabilities {
            return format!(
                "capabilities:{}",
                task.execution.target.as_deref().unwrap_or("<local>")
            );
        }
        match &task.execution.target {
            Some(target) if panel => format!("panel:{target}"),
            Some(target) if bulk => format!("bulk:{target}"),
            Some(target) if files && task.hover => format!("files-hover:{target}"),
            Some(target) if files => format!("files:{target}"),
            Some(target) => target.clone(),
            None if panel => "<local-command>".into(),
            None if task.hover => "<local-hover>".into(),
            None if matches!(
                task.op,
                Operation::List { .. }
                    | Operation::ListPage { .. }
                    | Operation::Preview { .. }
                    | Operation::PreviewPage { .. }
                    | Operation::PreviewImage { .. }
            ) =>
            {
                "<local-files-read>".into()
            }
            None if bulk => "<local-bulk>".into(),
            None => "<local>".into(),
        }
    }
    let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
    let input = shared.clone();
    let discarded_replies = replies.clone();
    thread::spawn(move || {
        let (lock, changed) = &*input;
        while let Ok(task) = rx.recv() {
            let mut queue = lock.lock().unwrap();
            for old in workspaces::superseded_reads(&mut queue.tasks, &task) {
                let _ = discarded_replies.send(W::from(Reply {
                    device_id: Some(old.execution.id.clone()),
                    execution_target: Some(old.execution.target.clone()),
                    preview: None,
                    device: old.device,
                    op: old.op,
                    generation: old.generation,
                    result: Ok(Value::Null),
                }));
            }
            while queue.tasks.len() >= 32 {
                queue = changed.wait(queue).unwrap();
            }
            let at = queue_position(&queue.tasks, &task, endpoint);
            queue.tasks.insert(at, task);
            changed.notify_all();
        }
        lock.lock().unwrap().closed = true;
        changed.notify_all();
    });
    for _ in 0..WORKERS {
        let shared = shared.clone();
        let replies = replies.clone();
        thread::spawn(move || {
            let (lock, changed) = &*shared;
            loop {
                let (task, host) = {
                    let mut queue = lock.lock().unwrap();
                    loop {
                        if let Some(index) = next_task(&queue.tasks, &queue.busy, endpoint) {
                            let task = queue.tasks.remove(index).unwrap();
                            let host = endpoint(&task);
                            queue.busy.insert(host.clone());
                            changed.notify_all();
                            break (task, host);
                        }
                        if queue.closed && queue.tasks.is_empty() {
                            return;
                        }
                        queue = changed.wait(queue).unwrap();
                    }
                };
                if let (
                    false,
                    Operation::ListPage {
                        path,
                        offset,
                        limit,
                    },
                ) = (task.hover, &task.op)
                {
                    // A long listing: pages pipelined a batch at a time; the rest goes back
                    // in the queue, so other reads of this device interleave between batches.
                    // A listing of another folder since then stops it.
                    let superseded = |queue: &Queue| {
                        queue.tasks.iter().any(|t| {
                            t.device == task.device
                                && !t.hover
                                && t.generation > task.generation
                                && t.generation != super::WARM_GENERATION
                                && matches!(&t.op, Operation::List { path: p } | Operation::ListPage { path: p, .. } if p != path)
                        })
                    };
                    let mut delivered = true;
                    let more = transport::list_pages(
                        &task.execution,
                        path,
                        *offset,
                        *limit,
                        |op, result| {
                            delivered = replies
                                .send(W::from(Reply {
                                    device_id: Some(task.execution.id.clone()),
                                    execution_target: Some(task.execution.target.clone()),
                                    preview: None,
                                    device: task.device,
                                    op,
                                    generation: task.generation,
                                    result,
                                }))
                                .is_ok();
                            delivered && !superseded(&lock.lock().unwrap())
                        },
                    );
                    let mut queue = lock.lock().unwrap();
                    queue.busy.remove(&host);
                    if let Some((offset, limit)) = more.filter(|_| delivered && !superseded(&queue))
                    {
                        queue.tasks.push_back(Task {
                            device: task.device,
                            execution: task.execution.clone(),
                            op: Operation::ListPage {
                                path: path.clone(),
                                offset,
                                limit,
                            },
                            generation: task.generation,
                            hover: false,
                        });
                    }
                    changed.notify_all();
                    drop(queue);
                    if !delivered {
                        return;
                    }
                    continue;
                }
                let result = if task.hover {
                    transport::request_hover(&task.execution, task.op.clone())
                } else {
                    transport::request(&task.execution, task.op.clone())
                };
                let preview = if matches!(
                    match &task.op {
                        Operation::ContainerFiles { operation, .. } => operation.as_ref(),
                        other => other,
                    },
                    Operation::Preview { .. }
                        | Operation::PreviewPage { .. }
                        | Operation::PreviewImage { .. }
                ) {
                    // Plain text paints first; source highlighting follows below.
                    result.as_ref().ok().map(RichPreview::plain)
                } else if matches!(task.op, Operation::ReadChunk { .. }) {
                    // Streamed text previews: decode and highlight off the UI thread.
                    result
                        .as_ref()
                        .ok()
                        .and_then(|value| stream_chunk(&task.op, value))
                } else {
                    None
                };
                let source = preview
                    .as_ref()
                    // Markdown too: a hover preview shows it as highlighted source.
                    .filter(|p| p.kind == "code" || p.kind == "markdown")
                    .and(result.as_ref().ok())
                    .map(|value| {
                        let text = safe_text(value["text"].as_str().unwrap_or(""));
                        (text, value["path"].as_str().unwrap_or("").to_owned())
                    });
                let reply = |preview, op, result| Reply {
                    device_id: Some(task.execution.id.clone()),
                    execution_target: Some(task.execution.target.clone()),
                    preview,
                    device: task.device,
                    op,
                    generation: task.generation,
                    result,
                };
                let delivered = replies
                    .send(W::from(reply(preview, task.op.clone(), result)))
                    .is_ok();
                lock.lock().unwrap().busy.remove(&host);
                changed.notify_all();
                if !delivered {
                    return;
                }
                if let Some((text, path)) = source {
                    let highlighted = highlighted_preview(text, &path);
                    if replies
                        .send(W::from(reply(Some(highlighted), task.op, Ok(Value::Null))))
                        .is_err()
                    {
                        return;
                    }
                }
            }
        });
    }
}
/// Geometry mirrors the existing workspace layout; no preview owns another location.
/// The browser whose image the terminal draws natively, and where: the opened
/// preview, or the yazi view's preview column for a hovered image.
fn native_source(app: &App, area: Rect) -> Option<(&Browser, Rect)> {
    if area.width < 36
        || area.height < 10
        || app.view != View::Files
        || app.help
        || app.dialog.is_some()
        || app.input.is_some()
        || notifications::visible(&app.notice)
    {
        return None;
    }
    let browser = app.browser.as_ref()?;
    let (shown, rect) = if browser.preview.is_some() {
        // Where the last frame drew the preview surface.
        (browser, app.preview_rect.get()?)
    } else {
        // Overlays (which-key, popups, send-to) sit over the column: no bitmap then.
        if !app.yz.pending.is_empty() || app.yz.popup.is_some() || app.send_pick {
            return None;
        }
        let hovered = browser_entries(browser).get(browser.selected)?.path.clone();
        let peek = browser
            .peek
            .as_deref()
            .filter(|p| p.preview_path.as_deref() == Some(hovered.as_str()))?;
        peek.preview.as_ref()?;
        (peek, app.yz.preview_rect.get())
    };
    let rich = shown.preview_rich.as_ref()?;
    if !matches!(rich.kind.as_str(), "image" | "pdf") || rich.raster.is_none() {
        return None;
    }
    (rect.width > 0 && rect.height > 0).then_some((shown, rect))
}
pub(super) fn native_preview_area(app: &App, area: Rect) -> Option<Rect> {
    native_source(app, area).map(|(_, r)| r)
}
pub(super) fn prepare_native_preview(
    app: &App,
    area: Rect,
    native: &mut crate::terminal_preview::NativePreview,
) {
    if let Some((browser, area)) = native_source(app, area) {
        let (width, height, rgba) = browser
            .preview_rich
            .as_ref()
            .unwrap()
            .raster
            .as_ref()
            .unwrap();
        // Revision changes on every accepted response, even if title/path/dimensions match.
        let key = format!(
            "{}:{}:{}:{}",
            app.generation,
            browser.device,
            browser.preview_path.as_deref().unwrap_or(""),
            browser.preview_revision
        );
        native.prepare(&key, *width as u32, *height as u32, rgba, area);
    } else {
        native.hide();
    }
}
pub(super) fn cleanup_native_preview(
    screen: &mut Screen,
    native: &mut crate::terminal_preview::NativePreview,
) -> Result<()> {
    native.hide();
    if native.cleanup(&mut io::stdout())? {
        screen.terminal.clear()?;
    }
    Ok(())
}
/// Apply one task reply; returns (redraw, navigation cache changed).
fn apply_reply(app: &mut App, reply: Reply) -> (bool, bool) {
    if matches!(reply.op, Operation::Watch { .. }) {
        return (app.watch_replied(reply), false);
    }
    // An identical live capture changes nothing on screen: skip the frame.
    // (A thumbnail capture always lands in a tile.)
    let preview = matches!(reply.op, Operation::SessionPreview { .. })
        && reply.generation != super::session_preview::THUMB_GENERATION;
    let revision = app.session_preview_revision();
    let cached = matches!(
        reply.op,
        Operation::Sessions
            | Operation::ExternalSessions
            | Operation::Containers
            | Operation::List { .. }
            | Operation::ListPage { .. }
            | Operation::ContainerFiles { .. }
    ) && reply.result.is_ok();
    let info = matches!(reply.op, Operation::Info).then(|| {
        (
            reply.device,
            reply.result.as_ref().err().map(|e| format!("{e:#}")),
        )
    });
    app.apply(reply);
    // A device's capabilities (or that it can't be reached): the History panel may ask it now.
    if let Some((device, error)) = info {
        if error.is_none() {
            app.restore_info(device);
        }
        app.history_info(device, error);
    }
    (
        !preview || app.session_preview_revision() != revision,
        cached,
    )
}
/// With the input thread parked: apply queued replies and events, and move
/// the first typed (non-passive) input, queued or still unread, into
/// `carried`. Returns whether there was one.
fn queued_input(
    wake_rx: &mpsc::Receiver<Wake>,
    app: &mut App,
    carried: &mut Vec<(Event, Instant)>,
) -> Result<bool> {
    while let Ok(wake) = wake_rx.try_recv() {
        match wake {
            Wake::Input(input, at) => {
                if !passive_input(&input) {
                    carried.push((input, at));
                    break;
                }
            }
            Wake::Reply(reply) => {
                apply_reply(app, *reply);
            }
            Wake::Event(target, event) => {
                app.watch_event(target, event);
            }
            Wake::Topology(meshes, lan) => app.topology(meshes, lan),
        }
    }
    while carried.is_empty() && event::poll(Duration::ZERO)? {
        let input = event::read()?;
        if !passive_input(&input) {
            carried.push((input, Instant::now()));
        }
    }
    Ok(!carried.is_empty())
}
pub fn run() -> Result<()> {
    run_restored(None)
}
pub fn run_restored(restore: Option<&str>) -> Result<()> {
    // The viewer lives long enough to search routes itself.
    transport::search_routes_in_process();
    run_with(restore, None)
}
/// An attach made outside the viewer (`cx claude`, `cx attach`, a moved terminal's new
/// window) that returned: the device, the session and how it ended.
pub struct Returned {
    pub device: String,
    pub session: Session,
    pub result: Result<()>,
}
/// Open cx after an attach it did not make, as if the viewer had made it: on the
/// session's device, its tile selected after a detach, or saying it ended.
pub fn run_after(returned: Returned) -> Result<()> {
    run_with(None, Some(returned))
}
fn run_with(restore: Option<&str>, returned: Option<Returned>) -> Result<()> {
    let stopping = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        signal_hook::flag::register(sig, stopping.clone())?;
    }
    // First, before any question to the terminal or read from disk.
    let opening = super::opening::Opening::show();
    store::warm();
    // Detect terminal capabilities (incl. the bounded OSC 11 background query)
    // before any thread reads the terminal.
    let _ = super::caps::caps();
    let devices = store::devices()?;
    anyhow::ensure!(!devices.is_empty(), "No local device available");
    // Off the start path: attach guards a killed attach left behind.
    thread::spawn(crate::sessions::sweep_attach_leftovers);
    let (tx, rx) = mpsc::sync_channel::<Task>(32);
    // One wake source: input, replies and helper events share this channel.
    let (wake_tx, wake_rx) = mpsc::channel::<Wake>();
    start_task_workers(rx, wake_tx.clone());
    let events = std::sync::Mutex::new(wake_tx.clone());
    transport::set_event_sink(Box::new(move |target, event| {
        if let Ok(events) = events.lock() {
            let _ = events.send(Wake::Event(target, event));
        }
    }));
    // Meshes and the lan: at start, then every five minutes, never on the UI thread.
    let meshes_tx = wake_tx.clone();
    let meshes_stopping = stopping.clone();
    thread::spawn(move || loop {
        let (meshes, lan) = super::vitals::observe_topology();
        if meshes_tx.send(Wake::Topology(meshes, lan)).is_err() {
            return;
        }
        for _ in 0..300 {
            if meshes_stopping.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    let (core_tx, core_rx) = mpsc::channel();
    let core_stopping = stopping.clone();
    thread::spawn(move || {
        while !core_stopping.load(std::sync::atomic::Ordering::Relaxed) {
            let result = crate::peers::sync();
            if core_tx.send(result).is_err() {
                break;
            }
            for _ in 0..60 {
                if core_stopping.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    });
    let mut last_inventory_check = Instant::now();
    let mut app = App::new(devices, tx);
    // `cx` started in a folder: `c x s` on the hub start there.
    app.here = std::env::current_dir()
        .ok()
        .map(|p| crate::files::encode_path(&p));
    app.motion = super::motion::Clock::for_terminal();
    load_cache(&mut app);
    app.pins = store::session_pins().unwrap_or_default();
    if let Ok(Some(cache)) =
        store::read_state::<workspaces::NavigationCache>("ui-navigation.json", 2 * 1024 * 1024)
    {
        cache.restore(&mut app);
    }
    let navigation_writer = workspaces::cache_writer();
    let preferences = store::save_in_background();
    // Off the input thread (a folder listing waited seconds under disk load, 12-21);
    // it removes only handoffs past their 300 s window, so a restore below is safe.
    let state = store::state_dir();
    thread::spawn(move || sweep_stale_restarts(&state, Duration::from_secs(600)));
    if let Some(name) = restore {
        if let Err(error) = restore_restart(&mut app, name) {
            app.set_notice(safe_text(&format!(
                "Update restored workspace defaults: {error:#}"
            )));
        }
    }
    if restore.is_some() && app.view == View::Files {
        app.fill_browser_from_cache();
        app.refresh_browser();
        if let Some(b) = app.browser.as_ref() {
            let (d, path) = (b.device, b.path.clone());
            app.yazi_warm_hover(d, path);
        }
        app.yazi_warm_devices();
    }
    if restore.is_none() {
        // Files of this device open in the launch folder.
        app.open_startup_directory(std::env::current_dir()?);
    }
    app.start_view(restore.is_some());
    if let Some(r) = returned {
        if let Some(d) = app.devices.iter().position(|x| x.id == r.device) {
            let running = r
                .result
                .as_ref()
                .ok()
                .and_then(|_| sessions::still_running(&app.devices[d], &r.session));
            let key = workspaces::runtime_key(&r.session);
            // Not listed yet: its tile shows now (the first listing reconciles it).
            if running != Some(false)
                && r.result.is_ok()
                && !app.work[d]
                    .sessions
                    .iter()
                    .any(|s| workspaces::runtime_key(s) == key)
            {
                app.work[d].sessions.push(r.session.clone());
            }
            app.attach_returned(d, &r.session, r.result, None, running);
        }
    }
    app.reload_edges();
    app.refresh_work();
    app.refresh_containers();
    for d in 0..app.devices.len() {
        app.check_providers(d);
        app.send(d, Operation::TransferJobs);
    }
    let mut screen = Screen::new(opening).context("open terminal workspace")?;
    start_input(wake_tx)?;
    let mut prewarmed: Option<usize> = None;
    spawn_exit_watchdog(stopping.clone());
    // Drop ordering cleans owned bitmaps before Screen restores the original terminal.
    let mut native_preview = crate::terminal_preview::NativePreview::detect();
    let mut dirty = true;
    let mut last_draw = Instant::now() - FRAME_INTERVAL;
    let mut carried: Vec<(Event, Instant)> = Vec::new();
    let (update_tx, update_rx) = mpsc::channel::<UpdateEvent>();
    start_update_check(&update_tx, false);
    let mut update_phase = UpdatePhase::Checking;
    let mut update_report_requested = false;
    let mut last_update_check = Instant::now();
    let mut last_interaction = Instant::now();
    let mut wheel_reports = WheelReports {
        remote: std::env::var_os("SSH_CONNECTION").is_some()
            || std::env::var_os("SSH_TTY").is_some(),
        ..WheelReports::default()
    };
    let mut last_refresh = Instant::now();
    let mut last_session_refresh = Instant::now();
    let mut last_containers = Instant::now();
    let mut last_jobs = Instant::now();
    let mut last_vitals = Instant::now() - super::vitals::EVERY;
    let mut last_transfer_frame = Instant::now();
    let mut notice_was_animating = false;
    // The notice last drawn (when it came): a new one draws at once even when it does
    // not animate in (reduced motion).
    let mut notice_drawn: Option<Instant> = None;
    // A persistent askpass broker lets `sudo` while moving a terminal prompt
    // for a password without blocking the event loop or the loader animation.
    // It is started off the input thread (making its folder in a busy temp dir waited
    // seconds under heavy disk load, 12-21) and taken up once it is ready.
    let mut askpass_start = Some(thread::spawn(crate::auth::Broker::start));
    let mut askpass: Option<crate::auth::Broker> = None;
    while !app.quit && !stopping.load(std::sync::atomic::Ordering::Relaxed) && !terminal_gone() {
        if askpass_start.as_ref().is_some_and(|h| h.is_finished()) {
            askpass = askpass_start.take().and_then(|h| h.join().ok()?.ok());
            if let Some(broker) = &askpass {
                std::env::set_var("CX_ASKPASS_SOCKET", broker.socket());
                std::env::set_var("CX_ASKPASS_NONCE", broker.nonce());
            }
        }
        // Service one pending password prompt per iteration, if any.
        if let Some((prompt, pending)) = askpass.as_ref().and_then(|b| b.accept()) {
            let answer =
                authentication_modal(&mut screen, prompt).unwrap_or(crate::auth::Answer::Cancel);
            pending.answer(answer);
            last_interaction = Instant::now();
            dirty = true;
        }
        if let Some(error) = preferences.failure() {
            app.set_notice_as(
                NoticeKind::Warning,
                format!("Not saved: {}", safe_text(&error)),
            );
            dirty = true;
        }
        if core_rx.try_iter().next().is_some()
            || last_inventory_check.elapsed() >= Duration::from_secs(5)
        {
            last_inventory_check = Instant::now();
            if let Ok(devices) = store::devices() {
                if app.reconcile_devices(devices) {
                    app.refresh_work();
                    for d in 0..app.devices.len() {
                        app.check_providers(d);
                    }
                    dirty = true;
                }
            }
        }
        for update in transport::drain_host_updates() {
            app.host_updated(update);
            dirty = true;
        }
        if app
            .pending_adoption
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() >= Duration::from_secs(12))
        {
            app.pending_adoption = None;
            app.set_notice_as(
                NoticeKind::Warning,
                "Terminal availability timed out · no move was started".into(),
            );
            dirty = true;
        }
        app.start_next_file_action();
        if app.force_update {
            app.force_update = false;
            if matches!(update_phase, UpdatePhase::Idle) {
                start_update_check(&update_tx, true);
                update_phase = UpdatePhase::Checking;
                last_update_check = Instant::now();
                app.set_notice(version_notice("checking verified releases..."));
                dirty = true;
            } else if matches!(update_phase, UpdatePhase::Checking) {
                update_report_requested = true;
                app.set_notice(version_notice("checking verified releases..."));
                dirty = true;
            }
        }
        while let Ok(event) = update_rx.try_recv() {
            match event {
                UpdateEvent::Checked(force, result) => {
                    let force = force || std::mem::take(&mut update_report_requested);
                    update_phase = match result {
                        Ok(crate::update::CheckOutcome::Ready(plan)) => {
                            app.set_notice_as(
                                NoticeKind::Success,
                                version_notice(&format!(
                                    "v{} ready; waiting for idle",
                                    safe_label(&plan.version)
                                )),
                            );
                            dirty = true;
                            UpdatePhase::Ready(plan)
                        }
                        other => {
                            if force {
                                app.set_notice_as(
                                    update_notice_kind(&other),
                                    update_check_notice(&other),
                                );
                                dirty = true;
                            }
                            UpdatePhase::Idle
                        }
                    };
                }
                UpdateEvent::Installed(result) => {
                    update_phase = match result {
                        Ok(path) => UpdatePhase::Installed(path),
                        Err(_) => {
                            app.set_notice_as(
                                NoticeKind::Error,
                                version_notice("update could not install; version kept"),
                            );
                            dirty = true;
                            UpdatePhase::Idle
                        }
                    };
                }
            }
        }
        if matches!(
            update_phase,
            UpdatePhase::Ready(_) | UpdatePhase::Installed(_)
        ) && restart_ready(&app, last_interaction.elapsed(), !carried.is_empty())
        {
            if matches!(update_phase, UpdatePhase::Ready(_)) {
                if let UpdatePhase::Ready(plan) =
                    std::mem::replace(&mut update_phase, UpdatePhase::Installing)
                {
                    let tx = update_tx.clone();
                    thread::spawn(move || {
                        let _ = tx.send(UpdateEvent::Installed(crate::update::install(&plan)));
                    });
                    app.set_notice(version_notice("installing verified update..."));
                    dirty = true;
                }
            } else if let UpdatePhase::Installed(path) = &update_phase {
                match save_restart(&app) {
                    Ok(name) => {
                        // A key can arrive while serializing the snapshot; consume it before takeover.
                        pause_input();
                        let queued = queued_input(&wake_rx, &mut app, &mut carried)?;
                        if queued {
                            resume_input();
                            let _ = std::fs::remove_file(store::state_dir().join(name));
                            last_interaction = Instant::now();
                            continue;
                        }
                        use std::os::unix::process::CommandExt;
                        preferences.flush();
                        cleanup_native_preview(&mut screen, &mut native_preview)?;
                        screen.suspend(true)?;
                        let error = std::process::Command::new(path)
                            .arg("restart")
                            .arg(&name)
                            .exec();
                        let _ = std::fs::remove_file(store::state_dir().join(name));
                        resume_input();
                        screen.resume()?;
                        app.set_notice_as(
                            NoticeKind::Warning,
                            safe_text(&format!("Update installed; reopen cx to use it: {error}")),
                        );
                        dirty = true;
                        update_phase = UpdatePhase::Idle;
                    }
                    Err(_) => {
                        app.set_notice_as(NoticeKind::Warning, "Update installed · workspace too large to restore; reopen cx when convenient".into());
                        dirty = true;
                        update_phase = UpdatePhase::Idle;
                    }
                }
            }
        }
        if let Some(target) = app.pending_add.take() {
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            let via = app.pending_add_via.take();
            let owned_target = target.clone();
            let one_way = std::mem::take(&mut app.add_one_way);
            let done = std::sync::Arc::new(std::sync::Mutex::new(crate::Enrolled::default()));
            let outcome = done.clone();
            app.set_notice(format!("Connecting to {}", safe_label(&target)));
            screen
                .terminal
                .draw(|frame| render_with_native(frame, &app, None))?;
            let result = crate::auth::with_broker(
                move || {
                    let enrolled = crate::add_via(&owned_target, via.as_ref(), one_way)?;
                    if let Ok(mut outcome) = outcome.lock() {
                        *outcome = enrolled;
                    }
                    Ok(())
                },
                |prompt| authentication_modal(&mut screen, prompt),
            );
            match result {
                Ok(()) => {
                    let updated = store::devices()?;
                    let old: HashMap<_, _> = app
                        .devices
                        .iter()
                        .zip(app.work.drain(..))
                        .map(|(d, w)| (d.id.clone(), w))
                        .collect();
                    app.work = updated
                        .iter()
                        .map(|d| {
                            old.get(&d.id)
                                .map(|w| Cached {
                                    sessions: w.sessions.clone(),
                                    loading: false,
                                    error: w.error.clone(),
                                    fetched: w.fetched,
                                })
                                .unwrap_or(Cached {
                                    sessions: vec![],
                                    loading: false,
                                    error: None,
                                    fetched: 0,
                                })
                        })
                        .collect();
                    app.devices = updated;
                    app.policies = app
                        .devices
                        .iter()
                        .map(|device| store::policy(device).unwrap_or_default())
                        .collect();
                    let enrolled = done.lock().map(|e| e.clone()).unwrap_or_default();
                    let access = if enrolled.one_way {
                        "one-way: it can't log in to yours"
                    } else {
                        "both ways"
                    };
                    let mut words = vec![format!("Added {} · {access}", safe_label(&target))];
                    words.extend(enrolled.notes);
                    app.set_notice_as(NoticeKind::Success, safe_text(&words.join(" · ")));
                    app.refresh_work();
                }
                Err(e) => {
                    // The next try starts from the same choice.
                    app.add_one_way = one_way;
                    app.set_notice_as(
                        NoticeKind::Error,
                        safe_text(&format!("Enrollment failed: {e:#}")),
                    )
                }
            }
            dirty = true;
        }
        if let Some((d, session)) = app.pending_ptrace.take() {
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            let device = app.devices[d].clone();
            let name = if device.target.is_none() {
                "local".to_string()
            } else {
                device.name.clone()
            };
            screen.suspend(true)?;
            eprintln!(
                "\nSetting up terminal moving on {}. This installs a small helper and asks for your \n\
                 administrator password once; it is only used to let CX move terminals you own.\n",
                identity(&device)
            );
            let result = crate::device_ptrace(&name, crate::PtraceAction::Enable, None);
            screen.resume()?;
            last_interaction = Instant::now();
            match result {
                Ok(status) if status["adoption"] == "enabled (no prompt)" => {
                    // The move continues by itself once the device reports the relay.
                    app.providers.remove(&d);
                    app.provider_loading.remove(&d);
                    app.adopt_external_session(d, session);
                }
                Ok(status) => app.set_notice_as(
                    NoticeKind::Error,
                    safe_text(&format!(
                        "Setup finished but moving is still unavailable: {}",
                        status["reason"].as_str().unwrap_or("relay not verified")
                    )),
                ),
                Err(e) => app.set_notice_as(
                    NoticeKind::Error,
                    safe_text(&format!("Setup did not complete: {e:#}")),
                ),
            }
            dirty = true;
        }
        if let Some(device) = app.pending_terminal.take() {
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            screen.suspend(true)?;
            let result = sessions::login_terminal(&device);
            screen.resume()?;
            last_interaction = Instant::now();
            app.set_notice_as(
                if result.is_err() {
                    NoticeKind::Error
                } else {
                    NoticeKind::Info
                },
                match result {
                    Ok(()) => format!("Returned from {}", identity(&device)),
                    Err(e) => safe_text(&format!("Terminal failed: {e:#}")),
                },
            );
            dirty = true;
        }
        if let Some((d, command)) = app.pending_command_panel.take() {
            // Open a floating panel for the command instead of leaving CX. A
            // panel is already open? Close it first.
            if let Some(panel) = app.command_panel.take() {
                app.send(panel.device, Operation::PaneClose { id: panel.id });
            }
            let (cols, rows) = command_panel_size(screen.terminal.size()?);
            app.command_panel_label = Some(safe_text(&command.command));
            app.send(
                d,
                Operation::CommandPanel {
                    request: command,
                    cols,
                    rows,
                },
            );
            app.set_notice("Running…".into());
            dirty = true;
        }
        // Poll the open command panel for fresh output while it runs.
        if let Some(panel) = app.command_panel.as_ref() {
            let due = panel.last_poll.elapsed() >= Duration::from_millis(100);
            if !panel.inflight && due && (panel.alive || panel.lines.is_empty()) {
                let (id, device, cols, rows) =
                    (panel.id.clone(), panel.device, panel.cols, panel.rows);
                if app.send(device, Operation::CapturePane { id, cols, rows }) {
                    if let Some(panel) = app.command_panel.as_mut() {
                        panel.inflight = true;
                    }
                }
            }
        }
        if let Some((d, session)) = app.pending_panel_expand.take() {
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            app.stop_watches();
            screen.suspend(true)?;
            let result = sessions::attach(&app.devices[d], &session, false);
            screen.resume()?;
            last_interaction = Instant::now();
            if let Err(e) = result {
                app.set_notice_as(
                    NoticeKind::Error,
                    safe_text(&format!("Expand failed: {e:#}")),
                );
            }
            dirty = true;
        }
        if let Some((zoxide, dir)) = app.pending_jump.take() {
            // `z`/`Z`: fzf or zoxide owns the terminal; its answer is where Files goes.
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            app.stop_watches();
            screen.suspend(true)?;
            let mut command = if zoxide {
                let mut c = std::process::Command::new("zoxide");
                c.args(["query", "-i"]);
                c
            } else {
                std::process::Command::new("fzf")
            };
            let output = command
                .current_dir(&dir)
                .stdin(std::process::Stdio::inherit())
                .stderr(std::process::Stdio::inherit())
                .stdout(std::process::Stdio::piped())
                .output();
            screen.resume()?;
            last_interaction = Instant::now();
            if let Some(out) = output.ok().filter(|o| o.status.success()) {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !picked.is_empty() {
                    app.yazi_jump_to(&dir, &picked);
                }
            }
            dirty = true;
        }
        if let Some((device, command)) = app.pending_command.take() {
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            app.stop_watches();
            screen.suspend(true)?;
            let result = sessions::run_command(&device, &command);
            screen.resume()?;
            last_interaction = Instant::now();
            app.set_notice_as(
                if result.is_err() {
                    NoticeKind::Error
                } else {
                    NoticeKind::Info
                },
                match result {
                    Ok(()) => format!("Returned from {}", identity(&device)),
                    Err(e) => safe_text(&format!("Command failed: {e:#}")),
                },
            );
            if app.view == View::Files {
                app.refresh();
            }
            dirty = true;
        }
        // The attach is prepared off the loop while the tile grows (its local tmux
        // settings, the command line), dropped if the attach is.
        if app.pending_attach.is_none() {
            app.attach_prep = None;
        } else if app.attach_prep.is_none() && app.expand.as_ref().is_some_and(|e| e.grow) {
            let (d, s, observe) = app.pending_attach.clone().unwrap();
            let device = app.devices[d].clone();
            app.attach_prep = Some((
                workspaces::runtime_key(&s),
                std::thread::spawn(move || sessions::attach_command(&device, &s, observe)),
            ));
        }
        // The grow plays until it lands (about three quarters of EXPAND), then hands
        // off; a remote attach starts a round trip early, while its last frames play
        // (no byte of it can come back sooner).
        let size = screen.terminal.size()?;
        let full = Rect::new(0, 0, size.width, size.height);
        let now = Instant::now();
        let expanding = app.attach_waits(now, full) && !app.attach_starts_early(now, full);
        if app.pending_attach.is_some() && carried.is_empty() && !expanding {
            // Typed input stays cx-owned: a queued key, paste, click or wheel is
            // handled first and may cancel the attachment. Passive reports
            // (pointer motion, button release, focus, resize) never postpone it.
            // Parked first, the input thread cannot read ahead into the attach.
            pause_input();
            if queued_input(&wake_rx, &mut app, &mut carried)? || app.pending_attach.is_none() {
                resume_input();
            }
        }
        let carding = app
            .handing
            .as_ref()
            .is_some_and(|(t, _)| t.elapsed() < rendering::HAND_OFF_CARD);
        if app.pending_attach.is_some() && carried.is_empty() && !expanding && !carding {
            app.handing = None;
            let (d, session, observe) = app.pending_attach.take().unwrap();
            let grow = app.expand.take().filter(|e| e.grow);
            let key = workspaces::runtime_key(&session);
            let prepared = app
                .attach_prep
                .take()
                .filter(|(k, _)| *k == key)
                .and_then(|(_, h)| h.join().ok());
            cleanup_native_preview(&mut screen, &mut native_preview)?;
            app.stop_watches();
            // The frame the tmux client paints over: the landed screen (the live
            // screen when cx holds it), on a cleared frame. Frames still due (an early
            // remote start) play first.
            let spawnable = matches!(prepared, Some(Ok(Some(_))));
            let pending = grow
                .clone()
                .filter(|e| spawnable && Instant::now() < e.lands_at(full));
            let landing = app.show_attach_frame(&session) || grow.is_some();
            if pending.is_none() && landing {
                draw_landing(&mut screen, &app, &key, full)?;
            }
            screen.hand_off()?;
            // The drain's pause ends here; hand_off holds its own until resume.
            resume_input();
            let result = match prepared {
                Some(Ok(Some(mut c))) => match c.spawn() {
                    Ok(mut child) => {
                        if let Some(e) = pending {
                            app.expand = Some(e.clone());
                            let end = e.lands_at(full);
                            while Instant::now() < end {
                                screen.draw(|f| rendering::render_with_native(f, &app, None))?;
                                std::thread::sleep(
                                    end.saturating_duration_since(Instant::now())
                                        .min(FRAME_INTERVAL),
                                );
                            }
                            app.expand = None;
                            draw_landing(&mut screen, &app, &key, full)?;
                        }
                        child
                            .wait()
                            .context("native terminal attachment failed")
                            .and_then(|status| sessions::attach_ended(&app.devices[d], status))
                    }
                    Err(e) => {
                        Err(anyhow::Error::from(e).context("native terminal attachment failed"))
                    }
                },
                Some(Err(e)) => Err(e),
                _ => sessions::attach(&app.devices[d], &session, observe),
            };
            // A dropped connection stays in the session and reconnects (Esc leaves).
            let (result, left) = match result {
                Err(e) if e.is::<sessions::Dropped>() => {
                    match reconnect(&app.devices[d], &session, observe) {
                        Ok(left) => (Ok(()), left),
                        Err(e) => (Err(e), None),
                    }
                }
                result => (result, None),
            };
            screen.resume()?;
            // (A Shift held as the attach began was released in the session.)
            app.shift_held = false;
            last_interaction = Instant::now();
            // Handed off while attached (`--replace`). Here one local listing tells that
            // and whether it still runs: moved in place onto the successor and left it
            // (land on its tile), or detached to follow one on another server (a card,
            // never this screen, while it is looked up in the background). On another
            // device the next listing tells (`follow_listed`). Nothing waits on the network.
            let returned = matches!((&result, &left), (Ok(()), None));
            let ret = if !returned || session.external {
                crate::follow::Return::Usual(None)
            } else if app.devices[d].target.is_none() {
                crate::follow::listed(&app.devices[d])
                    .map_or(crate::follow::Return::Usual(None), |l| {
                        crate::follow::after_return(&l, &session)
                    })
            } else {
                if session.successor.is_none() {
                    app.awaiting_follow = Some((
                        d,
                        session.clone(),
                        observe,
                        Instant::now() + Duration::from_secs(10),
                    ));
                }
                crate::follow::Return::Usual(None)
            };
            match ret {
                crate::follow::Return::Usual(running) => {
                    let running = running.or_else(|| {
                        result
                            .as_ref()
                            .ok()
                            .and_then(|_| sessions::still_running(&app.devices[d], &session))
                    });
                    app.attach_returned(d, &session, result, left, running);
                    if app.awaiting_follow.is_some() {
                        app.refresh_work();
                    }
                }
                crate::follow::Return::Landed(next) => {
                    app.attach_returned(d, &next, result, left, Some(true));
                    app.after_hand_off(d, &session, crate::follow::Return::Landed(next), observe);
                }
                ret @ crate::follow::Return::Ended => {
                    app.attach_returned(d, &session, result, left, Some(true));
                    app.after_hand_off(d, &session, ret, observe);
                }
                ret @ crate::follow::Return::Follow { .. } => {
                    // Straight to the card: no device screen between the two sessions.
                    app.handing = Some((Instant::now(), String::new()));
                    app.after_hand_off(d, &session, ret, observe);
                    app.refresh_work();
                }
            }
            // The vitals fell due while attached: a sample now would redraw the frame
            // just painted on return (a new rtt point) a round trip later.
            last_vitals = Instant::now();
            dirty = true;
        }
        dirty |= app.expire_notice(Instant::now());
        dirty |= app.poll_edge_job();
        dirty |= app.poll_following();
        dirty |= app.poll_invite();
        dirty |= app.poll_secret_job();
        dirty |= app.poll_history();
        dirty |= app.poll_restores();
        let was_encoding = native_preview.pending();
        let size = screen.terminal.size()?;
        prepare_native_preview(
            &app,
            Rect::new(0, 0, size.width, size.height),
            &mut native_preview,
        );
        if was_encoding && !native_preview.pending() {
            // The fitted native image may occupy fewer cells than the fallback.
            // Reset the terminal cache so old half-block rows cannot survive.
            screen.terminal.clear()?;
            dirty = true;
        }
        if native_preview.cleanup(&mut io::stdout())? || std::mem::take(&mut app.repaint) {
            screen.terminal.clear()?;
            dirty = true;
        }
        // Animate only while work is pending; idle keeps its existing bounded redraw.
        if (app.creating
            || !app.active_transfer_keys().is_empty()
            || (matches!(app.view, View::Work | View::Network)
                && app
                    .session_rows()
                    .iter()
                    .any(|(d, s)| session_activity_current(&app, *d) && session_busy(s))))
            && last_transfer_frame.elapsed() >= Duration::from_millis(160)
        {
            app.transfer_frame = app.transfer_frame.wrapping_add(1);
            last_transfer_frame = Instant::now();
            dirty = true;
        }
        let notice_is_animating =
            notifications::animating(app.notice_start(), app.notice_deadline, Instant::now());
        dirty |= notice_is_animating || notice_was_animating;
        notice_was_animating = notice_is_animating;
        if app.notice_started != notice_drawn {
            notice_drawn = app.notice_started;
            dirty = true;
        }
        // Capture wheel reports throughout cx so the emulator does not replace
        // them with accelerated arrow-key bursts. suspend() releases this before
        // handing the terminal to SSH/tmux/native commands.
        screen.bracketed_paste(app.pane_focused() || app.secret_entry_open())?;
        screen.mouse_capture(true)?;
        dirty |= app.refresh_session_preview();
        app.sync_watches();
        app.fetch_thumbnails();
        // Warm the master of the device the selection points at (hover/focus).
        let focus = app
            .selected_session()
            .map(|(d, _)| d)
            .or(app.device.checked_sub(1));
        if focus != prewarmed {
            if let Some(d) = focus.filter(|d| *d < app.devices.len()) {
                transport::prewarm(&app.devices[d]);
            }
            prewarmed = focus;
        }
        let now = Instant::now();
        // The map's transition: started by a new selection, drawn until it settles.
        let sel = app.map_selection();
        app.motion.track(sel.as_deref(), now);
        app.motion.track_root(app.map_root().as_deref(), now);
        app.motion.track_pop(app.outside_focused(), now);
        dirty |= app.motion.animating(now);
        // The hand-off card draws each frame while it is up (and its lookup answers).
        dirty |= app.handing.is_some() || app.following.is_some();
        // The map's ambient life: a frame per tick while it plays.
        dirty |= app.motion.ambient_due(now);
        // Pings: something happened on a device; its ripple draws each frame.
        app.motion.observe(now, viewmodel::pulses(&app));
        dirty |= app.motion.ping_due(now);
        // SESSIONS gliding to its scroll: a frame each pass until it lands.
        dirty |= app.view == View::Work && app.tile_scroll.get().moving();
        // The expand / shrink draws every frame while it plays; once done, one plain
        // frame (a grow whose attach is due hands off instead: no flash of the tiles).
        if app.expanding(now) {
            dirty = true;
        } else if app.expand.is_some() && app.pending_attach.is_none() {
            app.expand = None;
            dirty = true;
        }
        // A stopped tile fades each frame, then its row leaves.
        if let Some(l) = &app.leaving {
            if l.progress(now).is_none() {
                app.finish_leave();
            }
            dirty = true;
        }
        dirty |= app.tick_press(now);
        dirty |= app.files_tick(now);
        // Coalesce bursts (key repeat, reply floods) to at most ~60 fps.
        let mut frame_wait = None;
        if dirty {
            let since = last_draw.elapsed();
            let grace = app.live_frame_grace();
            let interval = frame_interval(&app);
            if let Some(grace) = grace {
                frame_wait = Some(grace.max(interval.saturating_sub(since)));
            } else if since >= interval {
                // A pass that wrote nothing (a key with no visible effect)
                // does not delay the next frame, such as its echo.
                if screen
                    .draw(|frame| render_with_native(frame, &app, Some(&mut native_preview)))?
                {
                    last_draw = Instant::now();
                }
                dirty = false;
            } else {
                frame_wait = Some(interval - since);
            }
        }
        // Hover prefetches queued for this frame leave once it is out.
        app.flush_hover();
        let batch = if !carried.is_empty() {
            std::mem::take(&mut carried)
        } else {
            let mut batch = Vec::new();
            let first = match wake_rx.recv_timeout(loop_wait(&app, now, frame_wait)) {
                Ok(wake) => Some(wake),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let mut cache_changed = false;
            for wake in first
                .into_iter()
                .chain(std::iter::from_fn(|| wake_rx.try_recv().ok()).take(255))
            {
                match wake {
                    Wake::Input(input, at) => {
                        app.motion.poke(at);
                        batch.push((input, at))
                    }
                    Wake::Reply(reply) => {
                        let (redraw, cached) = apply_reply(&mut app, *reply);
                        dirty |= redraw;
                        cache_changed |= cached;
                    }
                    Wake::Event(target, event) => {
                        let (redraw, cached) = app.watch_event(target, event);
                        dirty |= redraw;
                        cache_changed |= cached;
                    }
                    Wake::Topology(meshes, lan) => {
                        app.topology(meshes, lan);
                        dirty = true;
                    }
                }
            }
            if cache_changed {
                navigation_writer.save(workspaces::NavigationCache::snapshot(&app));
            }
            batch
        };
        {
            for (input, observed) in batch {
                if !wheel_reports.accepts(&input, observed) {
                    continue;
                }
                match input {
                    // (Kitty keyboard protocol only.) A bare Shift turns the launch
                    // keys to the resume look while held; it is no key of its own.
                    Event::Key(k) if super::keyboard::shift_change(&k).is_some() => {
                        let held = super::keyboard::shift_change(&k) == Some(true);
                        dirty |= app.shift_held != held;
                        app.shift_held = held;
                    }
                    Event::Key(k) if super::keyboard::silent(&k) => {}
                    Event::Key(k) => {
                        last_interaction = Instant::now();
                        if app.shift_held && super::keyboard::ends_shift(&k) {
                            app.shift_held = false;
                        }
                        app.key(super::keyboard::normalize(k));
                        dirty = true;
                    }
                    Event::Paste(text) if app.pane_focused() => {
                        app.session_pane_paste(&text);
                        dirty = true;
                    }
                    Event::Paste(mut text) if app.secret_entry_open() => {
                        app.secret_paste(&text);
                        zeroize::Zeroize::zeroize(&mut text);
                        dirty = true;
                    }
                    Event::Resize(_, _) => {
                        native_preview.hide();
                        dirty = true;
                    }
                    Event::Mouse(mouse) => {
                        let size = screen.terminal.size()?;
                        let handled = app.mouse(mouse, Rect::new(0, 0, size.width, size.height));
                        if handled {
                            last_interaction = Instant::now();
                            dirty = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(text) = app.copy_out.take() {
            use io::Write;
            let mut out = io::stdout();
            out.write_all(&osc52(&text))?;
            out.flush()?;
        }
        if last_jobs.elapsed() >= Duration::from_secs(2) {
            let active = app
                .jobs
                .values()
                .filter_map(|v| v["jobs"].as_array())
                .flatten()
                .any(|j| {
                    matches!(
                        j["status"].as_str(),
                        Some("queued" | "running" | "submitting")
                    )
                });
            if active {
                if let Some(local) = app.devices.iter().position(|d| d.target.is_none()) {
                    app.send(local, Operation::TransferJobs);
                }
            }
            last_jobs = Instant::now();
        }
        if matches!(update_phase, UpdatePhase::Idle)
            && last_update_check.elapsed() >= Duration::from_secs(3600)
        {
            start_update_check(&update_tx, false);
            update_phase = UpdatePhase::Checking;
            last_update_check = Instant::now();
        }
        // Containers refresh on demand, plus once a minute in the background.
        if last_containers.elapsed() >= Duration::from_secs(60) {
            app.refresh_containers();
            last_containers = Instant::now();
        }
        if matches!(app.view, View::Work | View::Network)
            && last_session_refresh.elapsed() >= Duration::from_secs(3)
        {
            app.poll_sessions();
            last_session_refresh = Instant::now();
        }
        if last_vitals.elapsed() >= super::vitals::EVERY
            || (app.vitals_due() && last_vitals.elapsed() >= super::vitals::SOON)
        {
            app.poll_vitals();
            last_vitals = Instant::now();
        }
        // Session and container caches are reconciled even while browsing files.
        // Bounded fleet refresh; idle does not continuously redraw.
        if last_refresh.elapsed() >= Duration::from_secs(30) {
            if let Some(browser) = &app.browser {
                app.check_providers(browser.device);
            }
            if let Some(Dialog::Provider(device, _) | Dialog::SessionChooser(device, _)) =
                app.dialog
            {
                app.check_providers(device);
            }
            app.refresh_work();
            if app.view == View::Network {
                app.reload_edges();
            }
            if app.browser.is_some() {
                if let Some(local) = app.devices.iter().position(|d| d.target.is_none()) {
                    app.send(local, Operation::TransferJobs);
                }
            }
            last_refresh = Instant::now();
        }
    }
    cleanup_native_preview(&mut screen, &mut native_preview)?;
    navigation_writer.finish(workspaces::NavigationCache::snapshot(&app));
    Ok(())
}
