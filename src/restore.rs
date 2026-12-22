//! Sessions of this device that its restart ended, offered to be started again.
//!
//! A saver (`cx session-saver`, one per managed tmux server, running under it) keeps
//! what each session needs under `restore/live/<id>` while it runs. Once that server is
//! gone (the device restarted, `cx reset`), those sessions move to `restore/lost`, where
//! they wait until they are restored or dismissed: nothing starts by itself.
//!
//! A restored session keeps its cx id. Claude and Codex resume their exact conversation;
//! a shell starts in its folder under what its terminal showed. The command a shell was
//! running is named there, never run again.
use crate::model::{CreateSession, Session, TerminalIdentity};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Helper capability: `Operation::RestoreList`, `RestoreSession` and `RestoreDismiss`.
pub const CAPABILITY: &str = "restore-v1";
/// How often the saver looks (assumed: what a power cut may lose of a shell's output).
const EVERY: Duration = Duration::from_secs(30);
/// A session seen to end this close to the saver's last look ended with the server (a
/// shutdown ends sessions first), not by its user.
const TOGETHER: u64 = 5;
/// Bytes kept of a shell's history: its newest.
const SCREEN_MAX: usize = 1024 * 1024;
/// A restored agent that ends this soon (seconds; assumed) never really came back (a login,
/// a network or config error): it is offered again.
const SETTLED: u64 = 120;
/// How long dismissed sessions can be brought back, in seconds (assumed: 30 days).
const DISMISSED_FOR: u64 = 30 * 24 * 3600;
/// Told to an agent that was at work when the device went down, or stopped for it.
const CONTINUE: &str = "This device restarted, so whatever you had running (background commands, subagents, servers) has stopped. Check the state of your work first, then continue where you stopped. If you were waiting for an answer from me, ask again.";
/// Told to an idle agent whose background commands went down with it.
const LOST_BACKGROUND: &str = "This device restarted, so the background commands you had running have stopped. If your work was waiting on one of them, check what it got done and continue; otherwise there is nothing to do.";
/// `cx restore --prepare`: told to each agent at work.
const PAUSE: &str = "This device is about to restart. Bring your work to a safe checkpoint within the next few minutes: save what matters to files, let what is nearly done finish and stop the other background commands and subagents, say in a line where you stopped and what comes next, then end your turn. After the restart this conversation is resumed and you are told to continue.";
/// `cx restore --cancel`: told to each agent `--prepare` stopped.
const UNPAUSE: &str = "The restart is not happening now. Continue where you stopped.";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Saved {
    session: Session,
    yolo: bool,
    /// The folder it was launched in (an agent's conversation belongs to it).
    launched_in: Option<String>,
    /// cx started it inside its container.
    in_container: bool,
    /// The name its user chose, if any.
    chosen: Option<String>,
    /// What a shell ran in the foreground.
    command: Option<Vec<String>>,
    /// `SOCKET:%N`, as `--detach` records name their owner.
    pane: Option<String>,
    owned: Option<crate::agent_control::Owned>,
    /// An idle Claude with background commands running.
    #[serde(default)]
    background: bool,
    /// `cx restore --prepare` asked it to stop for the restart.
    #[serde(default)]
    paused: bool,
    /// Its conversation's transcript was seen on disk (one never written to has none).
    #[serde(default)]
    logged: bool,
    /// Its conversation could not be read at the last look: it is the last one known.
    #[serde(default)]
    unread: bool,
    /// Its last restore, when the session ended right after it.
    #[serde(default)]
    failed_at: Option<u64>,
    /// Restored a moment ago: what is here is still from before the restart until the
    /// session has shown that it came back.
    #[serde(default)]
    back: Option<Back>,
    saved_at: u64,
    /// When the saver saw it gone while the server ran on.
    #[serde(default)]
    ended: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Back {
    at: u64,
    boot_id: String,
    terminal: Option<TerminalIdentity>,
    /// It was told to continue: if it ends at once, it still has to be.
    working: bool,
}
impl Saved {
    /// Whether the tmux server it runs under (now, for a restored one) still does.
    fn up(&self) -> bool {
        let (boot, terminal) = match &self.back {
            Some(b) => (&b.boot_id, &b.terminal),
            None => (&self.session.boot_id, &self.session.terminal),
        };
        terminal
            .as_ref()
            .is_some_and(|t| crate::sessions::server_alive(boot, t))
    }
}
/// A session that can be restored, as `cx restore` and the UI list it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lost {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub directory: String,
    #[serde(default)]
    pub container: Option<String>,
    /// It was at work (an agent mid-turn): restored, it is told to continue.
    #[serde(default)]
    pub working: bool,
    /// The program a shell ran, by name.
    #[serde(default)]
    pub command: Option<String>,
    /// It was restored then, and ended right after.
    #[serde(default)]
    pub failed_at: Option<u64>,
    pub saved_at: u64,
}
/// How `failed_at` is said.
pub const FAILED: &str = "ended right after it was restored";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn private_dir(p: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    Ok(())
}
fn root() -> Result<PathBuf> {
    let root = crate::store::ensure()?.join("restore");
    for d in [
        "live",
        "lost",
        "shown",
        "dismissed",
        "stopped",
        "unreadable",
    ] {
        private_dir(&root.join(d))?;
    }
    Ok(root)
}
fn lock(root: &Path) -> Result<crate::store::PrivateLock> {
    crate::store::private_lock(root, "restore.lock", true)?.context("restore lock unavailable")
}
/// Replace a file whole, without fsync: the saver must add no disk waits to a busy
/// machine, and a clean restart flushes it anyway.
fn put(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let tmp = dir.join(format!(".{name}.tmp"));
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    f.write_all(bytes)?;
    fs::rename(&tmp, dir.join(name))?;
    Ok(())
}
fn read(dir: &Path) -> Option<Saved> {
    serde_json::from_slice(&fs::read(dir.join("session.json")).ok()?).ok()
}
/// `read`, setting aside a record that can't be understood (cut short by a power loss,
/// or another cx version's), rather than losing it.
fn read_or_shelve(root: &Path, id: &str, dir: &Path) -> Option<Saved> {
    match fs::read(dir.join("session.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .inspect_err(|_| {
                let to = root.join("unreadable").join(format!("{id}-{}", now()));
                let _ = fs::rename(dir, to);
            })
            .ok(),
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let _ = fs::remove_dir_all(dir);
            }
            None
        }
    }
}
/// Move a saved session to `dismissed`, from where `undo` brings it back; by its id only
/// when `aside`: cx put it out of the way, no user dismissed it.
fn shelve(root: &Path, id: &str, dir: &Path, at: u64, aside: bool) -> Result<()> {
    put(dir, "dismissed", at.to_string().as_bytes())?;
    if aside {
        put(dir, "aside", b"")?;
    }
    replace_dir(dir, &root.join("dismissed").join(id))
}
fn replace_dir(from: &Path, to: &Path) -> Result<()> {
    let _ = fs::remove_dir_all(to);
    Ok(fs::rename(from, to)?)
}
fn dismissed_at(dir: &Path) -> u64 {
    fs::read_to_string(dir.join("dismissed"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}
/// Held while `dir`'s session is being restored (it moves with the folder).
fn claim(dir: &Path) -> Option<crate::store::PrivateLock> {
    crate::store::private_lock(dir, "claim", false)
        .ok()
        .flatten()
}
fn valid_id(id: &str) -> bool {
    id.len() == 67 && id.starts_with("cx-") && id[3..].bytes().all(|b| b.is_ascii_hexdigit())
}
fn entries(dir: &Path) -> Vec<(String, PathBuf)> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .filter(|(id, _)| valid_id(id))
        .collect()
}

/// Whether a saved session whose server is gone went with it. `beat`: the saver's last look.
fn went_down(ended: Option<u64>, beat: u64) -> bool {
    ended.is_none_or(|at| at + TOGETHER >= beat)
}
/// Move the saved sessions of servers that are gone to `lost`.
fn roll(root: &Path) -> Result<()> {
    let beat = fs::read_to_string(root.join("beat"))
        .ok()
        .and_then(|b| b.trim().parse().ok())
        .unwrap_or(0);
    for (id, dir) in entries(&root.join("live")) {
        let Some(saved) = read_or_shelve(root, &id, &dir) else {
            continue;
        };
        if saved.up() {
            continue;
        }
        if went_down(saved.ended, beat) {
            lose(root, &id, &dir, saved, false)?;
        } else {
            let _ = fs::remove_dir_all(&dir);
        }
    }
    Ok(())
}
/// Offer the session saved in `dir` (under `live`) to be restored. `alone`: it ended while
/// its server ran on.
fn lose(root: &Path, id: &str, dir: &Path, mut saved: Saved, alone: bool) -> Result<()> {
    let back = saved.back.take();
    if back.is_some() || saved.ended.take().is_some() {
        // Told to continue a moment ago: it still has to be.
        saved.paused |= back.as_ref().is_some_and(|b| b.working);
        saved.failed_at = back.filter(|_| alone).map(|b| b.at);
        put(dir, "session.json", &serde_json::to_vec(&saved)?)?;
    }
    let to = root.join("lost").join(id);
    if to.exists() {
        shelve(root, id, &to, now(), true)?;
    }
    replace_dir(dir, &to)
}
/// Whether the tmux server `s` was listed under still runs.
fn served(s: &Session) -> bool {
    s.terminal
        .as_ref()
        .is_none_or(|t| crate::sessions::server_alive(&s.boot_id, t))
}
/// Restored, and gone from `listed`, a listing begun at `before`: one restored since then
/// may only be missing from it.
fn gone_again(saved: &Saved, listed: &[Session], before: u64) -> bool {
    saved.back.as_ref().is_some_and(|b| b.at < before)
        && !listed.iter().any(|s| s.id == saved.session.id)
}
/// A session stopped on purpose: nothing to restore.
pub fn forget(id: &str) {
    if let (true, Ok(root)) = (valid_id(id), root()) {
        if let Ok(_lock) = lock(&root) {
            // A save that listed it before the stop must not bring it back.
            let _ = put(&root.join("stopped"), id, b"");
            let _ = fs::remove_dir_all(root.join("live").join(id));
            // (A restore that was cut off leaves its record there.)
            let waiting = root.join("lost").join(id);
            if waiting.exists() && claim(&waiting).is_some() {
                let _ = shelve(&root, id, &waiting, now(), true);
            }
        }
    }
}

/// Start the saver under the managed server unless one runs. Called on every listing:
/// looks at most every 30 s, so a saver that died is replaced while cx stays open.
pub fn ensure_saver() {
    static LOOKED: Mutex<Option<Instant>> = Mutex::new(None);
    if cfg!(test) {
        return;
    }
    {
        let mut looked = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
        if looked.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        *looked = Some(Instant::now());
    }
    let free = root().and_then(|r| crate::store::private_lock(&r, "saver.lock", false));
    if matches!(free, Ok(Some(_))) {
        drop(free);
        let _ = crate::sessions::spawn_in_server("session-saver");
    }
}
/// `cx session-saver`: save every session of the managed server until it ends.
pub fn saver() -> Result<()> {
    let root = root()?;
    let Some(_only) = crate::store::private_lock(&root, "saver.lock", false)? else {
        return Ok(());
    };
    let mut captured = BTreeMap::new();
    let mut idle = 0;
    loop {
        match save(&root, &mut captured) {
            // No session for a while: the next one starts a saver again.
            Ok(0) => idle += 1,
            Ok(_) => idle = 0,
            // (A full disk, tmux too busy to answer): the next look may do better.
            Err(e) => {
                let _ = put(&root, "saver.log", format!("{} {e:#}\n", now()).as_bytes());
            }
        }
        if idle > 2 {
            return Ok(());
        }
        std::thread::sleep(EVERY);
        // An update replaced this binary: go on as the new one, or as this one if it
        // can't start. (Its lock closes on exec.)
        if std::env::current_exe().is_ok_and(|e| e.to_string_lossy().ends_with(" (deleted)")) {
            use std::os::unix::process::CommandExt;
            if let Ok(next) = crate::self_exe() {
                let e = std::process::Command::new(next).arg("session-saver").exec();
                let _ = put(&root, "saver.log", format!("{} {e}\n", now()).as_bytes());
            }
        }
    }
}
/// `cx restore --save`: save now. How many sessions.
pub fn save_now() -> Result<usize> {
    let root = root()?;
    let n = save(&root, &mut BTreeMap::new())?;
    // On disk before anyone cuts the power: one flush of its file system.
    use std::os::fd::AsRawFd;
    let dir = fs::File::open(&root)?;
    if unsafe { libc::syncfs(dir.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("saved, but not flushed to disk");
    }
    Ok(n)
}
fn save(root: &Path, captured: &mut BTreeMap<String, u64>) -> Result<usize> {
    let before = now();
    let mut listed = crate::sessions::list()?;
    let panes = crate::sessions::shown_panes().unwrap_or_default();
    let _lock = lock(root)?;
    roll(root)?;
    // Those of a server that ended since are what `roll` just moved.
    listed.retain(served);
    let at = now();
    let paused = marks_now(root, &listed, at)?;
    for (id, mark) in entries(&root.join("stopped")) {
        if !listed.iter().any(|s| s.id == id) {
            let _ = fs::remove_file(mark);
        }
    }
    let mut kept = std::collections::BTreeSet::new();
    for s in listed
        .iter()
        .filter(|s| !s.external && valid_id(&s.id) && s.terminal.is_some())
    {
        let dir = root.join("live").join(&s.id);
        if s.successor.is_some() {
            // Handed off: its successor is the one to restore.
            continue;
        }
        if root.join("stopped").join(&s.id).exists() {
            continue;
        }
        let waiting = root.join("lost").join(&s.id);
        if waiting.exists() {
            // Being restored: what was saved is kept until it is known to have started.
            if claim(&waiting).is_none() {
                continue;
            }
            shelve(root, &s.id, &waiting, at, true)?;
        }
        kept.insert(s.id.clone());
        let old = read(&dir);
        let back = old.as_ref().and_then(|o| o.back.clone());
        if let (Some(o), Some(b)) = (&old, &back) {
            if !came_back(o, b, s, at) {
                continue;
            }
        }
        let pane = panes.iter().find(|p| p.session == s.id);
        let launched = crate::sessions::launched_as(&s.id);
        let mut yolo = launched.yolo;
        let mut session = s.clone();
        // `docker exec` typed into a shell: that shell is what can be started again.
        if s.container.is_some() && !launched.in_container {
            session.provider = "shell".into();
            session.container = None;
            session.process = None;
            session.conversation = None;
        }
        let shell = session.provider == "shell";
        if let (Some(p), Some(a)) = (&session.process, crate::model::agent(&session.provider)) {
            // Started by hand in a shell: by its own arguments.
            let args = crate::sessions::process_arguments(p.pid).unwrap_or_default();
            yolo |= !a.yolo.is_empty() && a.yolo.iter().all(|y| args.iter().any(|x| x == y));
        }
        // (A terminal moved into cx runs cx's relay in its pane: its folder is as listed.)
        if let (true, None, None, Some(p)) = (shell, &session.container, &s.origin, pane) {
            session.directory = p.cwd.clone();
        }
        let unread = session.conversation.is_none();
        if unread {
            session.conversation = known_conversation(old.as_ref(), &session, launched.resume_id);
        }
        let unread = unread && session.conversation.is_some();
        let logged = session.conversation.as_ref().is_some_and(|c| {
            old.as_ref()
                .is_some_and(|o| o.logged && o.session.conversation.as_ref() == Some(c))
                || logged(&session.provider, c)
        });
        let background = in_background(s);
        let begun = background || s.activity.as_deref() == Some("running");
        // An age changes on every look; the rest is written when it changes.
        let last_output = at.saturating_sub(s.idle_seconds.unwrap_or(0));
        session.idle_seconds = None;
        session.agent_tasks.clear();
        let mut saved = Saved {
            chosen: crate::sessions::chosen_name(&s.id),
            command: shell
                .then(|| match &s.origin {
                    Some(o) => Some(o.leader.pid),
                    None => pane.map(|p| p.pid),
                })
                .flatten()
                .and_then(crate::sessions::foreground_arguments),
            pane: pane
                .zip(s.socket.as_ref())
                .map(|(p, k)| format!("{k}:{}", p.pane)),
            owned: crate::agent_control::owned_here(&s.id),
            session,
            yolo,
            launched_in: launched.directory,
            in_container: launched.in_container,
            background,
            paused: paused.contains_key(&s.id),
            logged,
            unread,
            failed_at: None,
            back: back
                .filter(|b| !shell && at < b.at + SETTLED)
                .map(|b| Back {
                    // Its turn began: from here on, what it does is the truth.
                    working: b.working && !begun,
                    ..b
                }),
            saved_at: 0,
            ended: None,
        };
        private_dir(&dir)?;
        let same = old.is_some_and(|mut old| {
            old.saved_at = 0;
            serde_json::to_vec(&old).ok() == serde_json::to_vec(&saved).ok()
        });
        if !same {
            saved.saved_at = at;
            put(&dir, "session.json", &serde_json::to_vec(&saved)?)?;
        }
        // An agent redraws its own conversation; a shell's screen is all there is.
        if shell && captured.get(&s.id).is_none_or(|c| last_output + 1 >= *c) {
            if let Some(text) = pane.and_then(|p| crate::sessions::styled_history(p).ok()) {
                put(
                    &dir,
                    "screen",
                    tail(&styles_only(&text), SCREEN_MAX).as_bytes(),
                )?;
                captured.insert(s.id.clone(), at);
            }
        }
    }
    for (id, dir) in entries(&root.join("live")) {
        if kept.contains(&id) {
            continue;
        }
        let saved = read(&dir);
        let gone = saved
            .as_ref()
            .is_some_and(|s| gone_again(s, &listed, before));
        let listed = listed.iter().any(|s| s.id == id);
        match saved {
            // Its server ended just now: for the next `roll`.
            Some(saved) if !saved.up() => {}
            Some(saved) if !listed && saved.back.is_some() => {
                if gone {
                    lose(root, &id, &dir, saved, true)?
                }
            }
            Some(mut saved) if !listed && saved.ended.is_none() => {
                saved.ended = Some(at);
                put(&dir, "session.json", &serde_json::to_vec(&saved)?)?;
            }
            Some(saved) if saved.ended.is_some_and(|e| e + 2 * EVERY.as_secs() > at) => {}
            _ => {
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }
    captured.retain(|id, _| kept.contains(id));
    put(root, "beat", at.to_string().as_bytes())?;
    Ok(kept.len())
}
/// Whether restored `s` shows that it came back, so what it is now replaces `old`: an
/// agent by its conversation, or by having lasted a minute.
fn came_back(old: &Saved, back: &Back, s: &Session, at: u64) -> bool {
    old.session.provider == "shell" || s.conversation.is_some() || at >= back.at + 60
}
/// The conversation of an agent whose own can't be read just now: its last known one
/// while it is the same process, else the one it was started to resume. None for a Codex
/// seen on other threads.
fn known_conversation(old: Option<&Saved>, s: &Session, resumed: Option<String>) -> Option<String> {
    let process = |s: &Session| s.process.as_ref().map(|p| (p.pid, p.start_ticks.clone()));
    old.filter(|o| process(&o.session).is_some() && process(&o.session) == process(s))
        .and_then(|o| o.session.conversation.clone())
        .or(resumed)
        .filter(|id| match (s.provider.as_str(), &s.process) {
            ("claude", _) => true,
            ("codex", Some(p)) => !crate::session_titles::codex_left(p.pid, id),
            _ => false,
        })
}
/// An idle Claude with background commands running.
fn in_background(s: &Session) -> bool {
    s.provider == "claude"
        && s.process
            .as_ref()
            .is_some_and(|p| crate::session_titles::claude_in_background(p.pid))
}
/// `--prepare` asked this session to stop.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    /// When it was first seen stopped since.
    stopped: Option<u64>,
}
fn paused_list(root: &Path) -> BTreeMap<String, Mark> {
    fs::read(root.join("paused"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
/// The marks that still hold. One goes when its session ends, or when a person gives it
/// work after it stopped; not when it only works again (a background command's end wakes
/// an agent for a turn).
fn marks_now(root: &Path, listed: &[Session], at: u64) -> Result<BTreeMap<String, Mark>> {
    let mut marks = paused_list(root);
    let before = marks.clone();
    marks.retain(|id, mark| {
        let Some(s) = listed.iter().find(|s| s.id == *id) else {
            return false;
        };
        match mark.stopped {
            Some(since) => !asked_since(s, since),
            None => {
                if s.activity.as_deref() != Some("running") {
                    mark.stopped = Some(at);
                }
                true
            }
        }
    });
    if marks != before {
        put(root, "paused", &serde_json::to_vec(&marks)?)?;
    }
    Ok(marks)
}
/// Whether a person's message reached agent `s` after `since`, by its log.
fn asked_since(s: &Session, since: u64) -> bool {
    use crate::session_log as log;
    let Some(path) = s
        .conversation
        .as_ref()
        .and_then(|c| log::locate(&s.provider, c).ok())
    else {
        return false;
    };
    let Ok((lines, _)) = log::lines_from(&path, None) else {
        return false;
    };
    persons_message_after(&log::digest_lines(&s.provider, &lines, 200).entries, since)
}
fn persons_message_after(entries: &[crate::session_log::Entry], since: u64) -> bool {
    entries.iter().any(|e| {
        let text = e.text.trim_start();
        e.kind == "prompt"
            && e.at
                .as_deref()
                .and_then(crate::session_log::epoch)
                .is_some_and(|t| t > since)
            // cx's own, another session's, Claude's own notes.
            && !["This device is about to restart", "(from ", "<task-notification", "(interrupted)"]
                .iter()
                .any(|own| text.starts_with(own))
    })
}
/// Terminal text with its colours (SGR) and no other control: printing it back can do
/// nothing but draw.
fn styles_only(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '\u{1b}' => match rest.next() {
                Some('[') => {
                    let mut seq = String::new();
                    for c in rest.by_ref() {
                        seq.push(c);
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                    if seq.strip_suffix('m').is_some_and(|p| {
                        p.bytes()
                            .all(|b| b.is_ascii_digit() || b == b';' || b == b':')
                    }) {
                        out.push_str("\u{1b}[");
                        out.push_str(&seq);
                    }
                }
                // OSC, DCS and the like, to their terminator (BEL or ST).
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while let Some(c) = rest.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            rest.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}
/// The last `max` bytes of `text`, from a line's start.
fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut from = text.len() - max;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let cut = &text[from..];
    cut.split_once('\n').map_or(cut, |(_, t)| t)
}

/// The sessions waiting to be restored, newest first: none whose id or conversation
/// runs again already.
pub fn list() -> Result<Vec<Lost>> {
    let root = root()?;
    let restored = |root: &Path| -> Vec<(String, PathBuf, Saved)> {
        entries(&root.join("live"))
            .into_iter()
            .filter_map(|(id, dir)| Some((id, read(&dir).filter(|s| s.back.is_some())?, dir)))
            .map(|(id, saved, dir)| (id, dir, saved))
            .collect()
    };
    {
        let _lock = lock(&root)?;
        roll(&root)?;
        if entries(&root.join("lost")).is_empty() && restored(&root).is_empty() {
            return Ok(vec![]);
        }
    }
    // Without the lock, which a stop waits for: containers may take long to answer.
    let before = now();
    let running = crate::sessions::list();
    let _lock = lock(&root)?;
    roll(&root)?;
    if let Ok(running) = &running {
        for (id, dir, saved) in restored(&root) {
            if saved.up() && gone_again(&saved, running, before) {
                lose(&root, &id, &dir, saved, true)?;
            }
        }
    }
    let mut running = running.unwrap_or_default();
    running.retain(served);
    let lost = entries(&root.join("lost"));
    let mut out: Vec<Lost> = Vec::new();
    for (id, dir) in lost {
        let Some(l) = read_or_shelve(&root, &id, &dir) else {
            continue;
        };
        // Being restored right now: that restore moves it.
        let claimed = claim(&dir).is_none();
        let elsewhere = l.session.conversation.is_some()
            && running.iter().any(|s| {
                s.provider == l.session.provider && s.conversation == l.session.conversation
            });
        if !claimed && elsewhere {
            // Not lost: only out of the way (`--undo ID`).
            shelve(&root, &id, &dir, now(), true)?;
            continue;
        }
        if !claimed && running.iter().any(|s| s.id == id) {
            // It runs: the next save puts this record aside.
            continue;
        }
        out.push(describe(&l));
    }
    out.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then(a.id.cmp(&b.id)));
    Ok(out)
}
fn describe(l: &Saved) -> Lost {
    Lost {
        id: l.session.id.clone(),
        name: l.session.name.clone(),
        provider: l.session.provider.clone(),
        directory: l.session.directory.clone(),
        container: l.session.container.as_ref().map(|c| c.name.clone()),
        working: at_work(l),
        command: l.command.as_ref().and_then(|c| {
            let name = Path::new(c.first()?).file_name()?.to_string_lossy();
            Some(name.trim_start_matches('-').to_string())
        }),
        failed_at: l.failed_at,
        saved_at: l.saved_at,
    }
}
/// An agent mid-turn (at work, or on a question its restart withdrew), or stopped by
/// `--prepare`.
fn at_work(l: &Saved) -> bool {
    l.session.provider != "shell"
        && (l.paused || matches!(l.session.activity.as_deref(), Some("running" | "waiting")))
}
/// What a restored agent is told, if anything.
fn told(l: &Saved) -> Option<&'static str> {
    if at_work(l) {
        Some(CONTINUE)
    } else {
        l.background.then_some(LOST_BACKGROUND)
    }
}
/// Drop these sessions from the list (every one when `ids` is empty), for `undo` to bring
/// back within [`DISMISSED_FOR`]. How many.
pub fn dismiss(ids: &[String]) -> Result<usize> {
    let root = root()?;
    let _lock = lock(&root)?;
    roll(&root)?;
    let at = now();
    for (_, dir) in entries(&root.join("dismissed")) {
        if dismissed_at(&dir) + DISMISSED_FOR < at {
            let _ = fs::remove_dir_all(&dir);
        }
    }
    let mut n = 0;
    for (id, dir) in entries(&root.join("lost")) {
        if (ids.is_empty() || ids.contains(&id)) && claim(&dir).is_some() {
            shelve(&root, &id, &dir, at, false)?;
            n += 1;
        }
    }
    Ok(n)
}
/// Put dismissed sessions back on the list: these, or the last ones dismissed together
/// when `ids` is empty. How many.
pub fn undo(ids: &[String]) -> Result<usize> {
    let root = root()?;
    let _lock = lock(&root)?;
    let dismissed = entries(&root.join("dismissed"));
    let by_user = |d: &Path| !d.join("aside").exists();
    let last = dismissed
        .iter()
        .filter(|(_, d)| by_user(d))
        .map(|(_, d)| dismissed_at(d))
        .max();
    let mut n = 0;
    for (id, dir) in &dismissed {
        let wanted = if ids.is_empty() {
            by_user(dir) && Some(dismissed_at(dir)) == last
        } else {
            ids.contains(id)
        };
        let to = root.join("lost").join(id);
        if wanted && !to.exists() {
            for mark in ["dismissed", "aside"] {
                let _ = fs::remove_file(dir.join(mark));
            }
            replace_dir(dir, &to)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Start lost session `id` again. Returns `{"session", "note"}`: what it could not bring
/// back, if anything.
pub fn restore(id: &str) -> Result<serde_json::Value> {
    anyhow::ensure!(valid_id(id), "not a cx session id: {id:?}");
    let root = root()?;
    let dir = root.join("lost").join(id);
    // The claim is held to the end; the lock, which stops and saves wait for, only
    // around the moves (a container may take long to start).
    let (saved, _claim) = {
        let _lock = lock(&root)?;
        roll(&root)?;
        let saved = read(&dir).with_context(|| format!("{id} is not waiting to be restored"))?;
        let claim = claim(&dir).with_context(|| format!("{id} is being restored already"))?;
        (saved, claim)
    };
    let old = &saved.session;
    let mut note = None;
    let mut request = CreateSession {
        key: id.to_string(),
        directory: old.directory.clone(),
        provider: old.provider.clone(),
        name: String::new(),
        resume: false,
        resume_pick: false,
        claude_account: None,
        model: saved.owned.as_ref().and_then(|o| o.model.clone()),
        effort: saved.owned.as_ref().and_then(|o| o.effort.clone()),
        resume_id: None,
    };
    let scope = match (&old.container, saved.in_container) {
        (Some(c), true) => Some(started(c)?),
        _ => None,
    };
    let agent = crate::model::agent(&old.provider);
    let mut prompt = None;
    if let (Some(c), Some(a)) = (&scope, agent) {
        request.directory = c.folder.clone();
        request.resume = a.resume_pick.is_some();
        note = Some("choose its conversation from the agent's own list".to_string());
    } else if let Some(a) = agent {
        match (&old.conversation, conversation(&saved)) {
            (_, Some((folder, id, account))) => {
                request.directory = folder;
                request.resume = true;
                request.resume_id = Some(id);
                request.claude_account = account;
                prompt = told(&saved);
                if saved.unread {
                    note = Some(
                        "cx could not read its conversation at the end: this is the last it saw"
                            .into(),
                    );
                }
            }
            (Some(c), None) if saved.logged => bail!(
                "conversation {c} was not found on this device, or its folder is gone; it \
                 stays on the list"
            ),
            // Nothing was ever said in it.
            (Some(_), None) => {
                note = Some("its conversation was empty: it started a new one".to_string());
                request.directory = saved.launched_in.clone().unwrap_or(request.directory);
            }
            // cx can't name its conversation: the agent's own list, never a guess.
            (None, None) => {
                request.directory = saved.launched_in.clone().unwrap_or(request.directory);
                if a.resume_pick.is_some() {
                    request.resume = true;
                    request.resume_pick = true;
                    note = Some("choose its conversation from the agent's own list".into());
                } else {
                    note = Some("cx can't tell which conversation it ran: a new one".into());
                }
            }
        }
    } else if let Some(c) = &scope {
        request.directory = c.folder.clone();
    }
    if scope.is_none() {
        let there = |f: &str| crate::files::decode_path(f).is_ok_and(|p| p.is_dir());
        if !there(&request.directory) {
            let gone = std::mem::take(&mut request.directory);
            request.directory = saved
                .launched_in
                .clone()
                .filter(|f| there(f))
                .or_else(|| std::env::var("HOME").ok())
                .context("its folder is gone, and there is no home folder")?;
            note = Some(format!("{gone} is gone: opened in {}", request.directory));
        }
    }
    // Claude takes the name as its own; an agent's title comes back with its conversation.
    if let Some(name) = saved.chosen.as_ref().filter(|_| agent.is_some()) {
        if crate::sessions::valid_session_name(name) {
            request.name = name.clone();
        }
    }
    let shown = root.join("shown").join(id);
    let screen = agent.is_none();
    if screen {
        let text = fs::read_to_string(dir.join("screen")).unwrap_or_default();
        put(&root.join("shown"), id, banner(&text, &saved).as_bytes())?;
    }
    let mut session = crate::sessions::relaunch(
        &request,
        saved.yolo && agent.is_some(),
        scope.as_ref(),
        &crate::sessions::Relaunch {
            id,
            screen: screen.then_some(shown.as_path()),
            prompt,
        },
    )
    .inspect_err(|_| {
        let _ = fs::remove_file(&shown);
    })?;
    if let Some(name) = saved
        .chosen
        .as_ref()
        .filter(|_| agent.is_none() || old.named)
    {
        if crate::sessions::record_name(id, name, old.named).is_ok() {
            session.name = name.clone();
        }
    }
    let key = crate::succession::runtime_key;
    let _ = crate::pins::move_pin(&key(old), &key(&session));
    if let Err(e) = hand_back(&root, &saved, &session) {
        note.get_or_insert(format!("its --detach record was not restored: {e:#}"));
    }
    // It runs. What was saved stays until a save has seen it come back.
    let kept = (|| -> Result<()> {
        let _lock = lock(&root)?;
        let live = root.join("live").join(id);
        let _ = fs::remove_file(root.join("stopped").join(id));
        replace_dir(&dir, &live)?;
        let mut again = saved.clone();
        again.back = Some(Back {
            at: now(),
            boot_id: session.boot_id.clone(),
            terminal: session.terminal.clone(),
            working: at_work(&saved),
        });
        put(&live, "session.json", &serde_json::to_vec(&again)?)?;
        // Told already: the mark of `--prepare` is spent.
        let mut paused = paused_list(&root);
        if paused.remove(id).is_some() {
            put(&root, "paused", &serde_json::to_vec(&paused)?)?;
        }
        Ok(())
    })();
    if let Err(e) = kept {
        note.get_or_insert(format!("restored, but its saved copy was not kept: {e:#}"));
    }
    Ok(serde_json::json!({"session": session, "note": note}))
}
/// The folder, conversation and design account that resume `l`'s agent, if its
/// transcript is there. The folder it was launched in first: an agent that changed
/// folder keeps its conversation where it began.
fn conversation(l: &Saved) -> Option<(String, String, Option<String>)> {
    let id = l.session.conversation.clone()?;
    let folders = [l.launched_in.clone(), Some(l.session.directory.clone())];
    // (Looked for everywhere only when it is in neither.)
    folders
        .into_iter()
        .chain(std::iter::once_with(|| {
            conversation_folder(&l.session.provider, &id)
        }))
        .flatten()
        .find_map(|f| {
            let path = fs::canonicalize(crate::files::decode_path(&f).ok()?).ok()?;
            let (_, account) =
                crate::sessions::resume_id_transcript(&l.session.provider, &id, &path).ok()?;
            Some((f.clone(), id.clone(), account))
        })
}
/// The folder conversation `id` belongs to, by its own transcript, wherever that is.
fn conversation_folder(provider: &str, id: &str) -> Option<String> {
    if provider != "claude" {
        let path = crate::session_log::locate(provider, id).ok()?;
        return crate::sessions::codex_rollout_cwd(&path);
    }
    claude_logs(id)
        .iter()
        .find_map(|log| project_folder(log, log.parent()?.file_name()?.to_str()?))
}
/// Whether anything was ever said in conversation `id`, wherever its transcript is.
fn logged(provider: &str, id: &str) -> bool {
    if provider == "claude" {
        !claude_logs(id).is_empty()
    } else {
        crate::session_log::locate(provider, id).is_ok()
    }
}
/// The transcripts of Claude conversation `id`, under any project.
fn claude_logs(id: &str) -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return vec![];
    };
    let name = format!("{id}.jsonl");
    crate::session_titles::claude_session_dirs(&home)
        .iter()
        .filter_map(|sessions| fs::read_dir(sessions.parent()?.join("projects")).ok())
        .flat_map(|projects| projects.flatten())
        .map(|project| project.path().join(&name))
        .filter(|log| fs::metadata(log).is_ok_and(|m| m.is_file() && m.len() > 0))
        .collect()
}
/// The folder Claude's project `name` stands for: the one in its log `log` that is
/// spelled so (an agent that moved on logs its later folders too).
fn project_folder(log: &Path, name: &str) -> Option<String> {
    use std::io::{BufRead, Read};
    std::io::BufReader::new(fs::File::open(log).ok()?.take(16 << 20))
        .split(b'\n')
        .map_while(std::result::Result::ok)
        .filter_map(|l| {
            let v: serde_json::Value = serde_json::from_slice(&l).ok()?;
            v["cwd"].as_str().map(str::to_owned)
        })
        .find(|cwd| crate::sessions::claude_project_name(Path::new(cwd)).as_deref() == Some(name))
}
/// The container a session ran in, running again: the same container by its full id.
fn started(old: &crate::model::ContainerScope) -> Result<crate::model::ContainerScope> {
    let c = crate::containers::inspect(&old.id)
        .with_context(|| format!("container {} is not here any more", old.name))?;
    if c.user != old.user {
        bail!("container {}'s user changed", old.name);
    }
    if c.state != "running" {
        crate::containers::lifecycle(&c.id, &c.engine, &c.started_at, "start")?;
    }
    let mut scope = crate::containers::inspect(&old.id)?.scope();
    scope.folder = old.folder.clone();
    Ok(scope)
}
/// A shell's old screen, ending in a rule that says so.
fn banner(text: &str, l: &Saved) -> String {
    let mut said = "before the restart".to_string();
    if let Some(c) = &l.command {
        let words: Vec<String> = c.iter().map(|w| crate::sessions::quote_plain(w)).collect();
        let line: String = styles_only(&words.join(" "))
            .replace(['\n', '\t', '\u{1b}'], " ")
            .chars()
            .take(200)
            .collect();
        said.push_str(&format!(" · was running: {line}"));
    }
    let text = text.trim_end();
    let gap = if text.is_empty() { "" } else { "\n" };
    format!("{text}\u{1b}[0m{gap}\u{1b}[2m── {said} ──\u{1b}[0m\n")
}
/// Give the session back its `--detach` record, and the workers it drove back to it.
/// Pane names start over with a new server, so an owner is only ever named by the pane
/// it came back as, or by one no terminal can have.
fn hand_back(root: &Path, l: &Saved, s: &Session) -> Result<()> {
    let boot = |pane: &str| format!("restarted {}:{pane}", l.session.boot_id);
    let mut panes: BTreeMap<String, String> = fs::read(root.join("panes"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let pane = crate::sessions::shown_panes()?
        .into_iter()
        .find(|p| p.session == s.id)
        .zip(s.socket.as_ref())
        .map(|(p, k)| format!("{k}:{}", p.pane));
    if let (Some(from), Some(to)) = (&l.pane, pane) {
        crate::agent_control::owner_moved(&boot(from), &to)?;
        panes.insert(boot(from), to);
        put(root, "panes", &serde_json::to_vec(&panes)?)?;
    }
    if let Some(o) = &l.owned {
        let owner = o.owner.as_ref().map(|p| {
            let gone = boot(p);
            panes.get(&gone).cloned().unwrap_or(gone)
        });
        crate::agent_control::own_again(o, s, owner)?;
    }
    Ok(())
}

/// `cx restore --prepare`: every agent at work here is asked to stop at a checkpoint;
/// once they have (or `timeout` ran out), the sessions are saved. Says who still works,
/// and what else the restart ends.
pub fn prepare(timeout: u64) -> Result<()> {
    let root = root()?;
    let own = std::env::var("CX_MANAGED_SESSION").ok();
    let label = |s: &Session| format!("{} ({})", s.name, s.provider);
    let mine = || -> Result<Vec<Session>> {
        let mut listed = crate::sessions::list()?;
        listed.retain(|s| !s.external && s.successor.is_none());
        Ok(listed)
    };
    let agent_runs = |s: &Session| {
        s.provider != "shell"
            && own.as_deref() != Some(&s.id)
            && s.activity.as_deref() == Some("running")
    };
    // Those asked, and how many looks in a row each was stopped. Twice counts: a turn's
    // end and the next queued one look idle in between.
    let mut asked: BTreeMap<String, u32> = BTreeMap::new();
    let mut refused = std::collections::BTreeSet::new();
    let start = Instant::now();
    loop {
        for s in mine()? {
            if let Some(seen) = asked.get_mut(&s.id) {
                if agent_runs(&s) {
                    if *seen >= 2 {
                        println!("{}: at work again", label(&s));
                    }
                    *seen = 0;
                } else {
                    *seen += 1;
                    if *seen == 2 {
                        println!("{}: stopped", label(&s));
                    }
                }
            } else if agent_runs(&s) && !refused.contains(&s.id) {
                // (Also one that went to work while cx waited for the others.)
                set_paused(&root, &s.id, true)?;
                match crate::agent_control::tell(&s, PAUSE) {
                    Ok(()) => {
                        println!("{}: asked to stop at a checkpoint", label(&s));
                        asked.insert(s.id, 0);
                    }
                    Err(e) => {
                        set_paused(&root, &s.id, false)?;
                        println!("{}: not asked: {e:#}", label(&s));
                        refused.insert(s.id);
                    }
                }
            }
        }
        let ids: std::collections::BTreeSet<String> = mine()?.into_iter().map(|s| s.id).collect();
        asked.retain(|id, _| ids.contains(id));
        if asked.values().all(|seen| *seen >= 2) || start.elapsed() >= Duration::from_secs(timeout)
        {
            break;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    let n = save_now()?;
    println!("saved {n} session{}", if n == 1 { "" } else { "s" });
    // As it is now, not as each was when it stopped.
    let mut working = Vec::new();
    let mut ends = 0;
    for s in mine()? {
        let name = label(&s);
        let what = if own.as_deref() == Some(&s.id) {
            "this session; not asked to stop"
        } else if agent_runs(&s) {
            working.push(name);
            continue;
        } else if s.provider == "shell" {
            match s.activity.as_deref() {
                Some("running") => "what it runs ends with the restart",
                _ => continue,
            }
        } else if in_background(&s) {
            "idle, but its background commands end with the restart"
        } else {
            match s.activity.as_deref() {
                Some("waiting") => "waits for your answer; restored, it asks again",
                Some("idle") => continue,
                _ => "cx can't tell whether it is at work; look at it first",
            }
        };
        ends += 1;
        println!("{name}: {what}");
    }
    anyhow::ensure!(
        working.is_empty(),
        "still at work: {}. Restarting now cuts them off mid-turn; restored, they are told to \
         check their work and continue. `cx restore --cancel` lets the others go on",
        working.join(", ")
    );
    println!(
        "ready to restart{}: open cx afterwards to restore them (`cx restore --cancel` if you \
         don't)",
        match ends {
            0 => "",
            1 => ", if the one named above may end",
            _ => ", if those named above may end",
        }
    );
    Ok(())
}
fn set_paused(root: &Path, id: &str, on: bool) -> Result<()> {
    let _lock = lock(root)?;
    let mut paused = paused_list(root);
    if on {
        paused.insert(id.into(), Mark { stopped: None });
    } else {
        paused.remove(id);
    }
    put(root, "paused", &serde_json::to_vec(&paused)?)
}
/// `cx restore --cancel`: the agents `--prepare` stopped go on.
pub fn cancel() -> Result<()> {
    let root = root()?;
    let listed = crate::sessions::list()?;
    let mut failed = 0;
    for id in paused_list(&root).into_keys() {
        if let Some(s) = listed.iter().find(|s| s.id == id) {
            if let Err(e) = crate::agent_control::tell(s, UNPAUSE) {
                failed += 1;
                eprintln!("{}: not told: {e:#}", s.name);
                continue;
            }
            println!("{}: told to continue", s.name);
        }
        set_paused(&root, &id, false)?;
    }
    anyhow::ensure!(failed == 0, "{failed} not told; run it again");
    Ok(())
}

/// `cx restore`.
pub fn cli(
    ids: Vec<String>,
    all: bool,
    dismiss: bool,
    device: Option<String>,
    save: bool,
    undo: bool,
    json: bool,
) -> Result<()> {
    use crate::{model::Operation, transport};
    if save {
        let n = save_now()?;
        println!("saved {n} session{}", if n == 1 { "" } else { "s" });
        return Ok(());
    }
    let d = crate::device(device)?;
    if d.target.is_some() {
        crate::agent_control::require_named_capability(&d, CAPABILITY, "cx restore")?;
    }
    if undo {
        let v = transport::request(&d, Operation::RestoreDismiss { ids, undo })?;
        println!("{} back on the list", v["back"].as_u64().unwrap_or(0));
        return Ok(());
    }
    let lost: Vec<Lost> = serde_json::from_value(transport::request(&d, Operation::RestoreList)?)?;
    if ids.is_empty() && !all {
        anyhow::ensure!(!dismiss, "name the sessions to dismiss, or --all");
        if json {
            println!("{}", serde_json::to_string(&lost)?);
            return Ok(());
        }
        if d.target.is_none() {
            let aside = root()?.join("unreadable");
            let n = fs::read_dir(&aside)?.count();
            if n > 0 {
                eprintln!("{n} saved but unreadable, kept in {}", aside.display());
            }
        }
        if lost.is_empty() {
            println!("nothing to restore on {}", d.name);
        }
        for l in &lost {
            let mut said = String::new();
            if l.working {
                said.push_str("  (was working)");
            }
            if let Some(c) = &l.command {
                said.push_str(&format!("  (was running {c})"));
            }
            if l.failed_at.is_some() {
                said.push_str(&format!("  ({FAILED})"));
            }
            println!(
                "{}  {}  {}  {}{said}",
                l.id, l.provider, l.name, l.directory
            );
        }
        return Ok(());
    }
    let ids = if all {
        lost.iter().map(|l| l.id.clone()).collect()
    } else {
        ids
    };
    if dismiss {
        let mut n = 0;
        if !ids.is_empty() {
            let v = transport::request(&d, Operation::RestoreDismiss { ids, undo })?;
            n = v["dismissed"].as_u64().unwrap_or(0);
        }
        println!("dismissed {n}; `cx restore --undo` brings them back");
        return Ok(());
    }
    let mut failed = 0;
    for id in &ids {
        match transport::request(&d, Operation::RestoreSession { id: id.clone() }) {
            Ok(v) => {
                let note = v["note"]
                    .as_str()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default();
                let name = v["session"]["name"].as_str().unwrap_or("");
                println!("restored {id} {name}{note}");
            }
            // It stays on the list.
            Err(e) => {
                failed += 1;
                eprintln!("not restored {id}: {e:#}");
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} not restored; they stay on the list");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_saved_screen_keeps_its_colours_and_no_other_control() {
        let raw = "\u{1b}[1;32muser\u{1b}[0m$ ls\n\u{1b}]52;c;aGk=\u{7}\u{1b}[2J\u{1b}[5n\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\\r\u{8}\tend\u{9b}";
        assert_eq!(styles_only(raw), "\u{1b}[1;32muser\u{1b}[0m$ ls\nlink\tend");
        assert_eq!(tail("one\ntwo\nthree", 8), "three");
        assert_eq!(tail("é\nb", 2), "b");
    }
    #[test]
    fn only_sessions_that_ended_with_their_server_are_offered() {
        assert!(went_down(None, 1000));
        // The saver's last look was the one that saw it go: a shutdown under way.
        assert!(went_down(Some(1000), 1000));
        // Its user ended it, and the server ran on.
        assert!(!went_down(Some(900), 1000));
    }
    #[test]
    fn an_unreadable_record_is_set_aside_not_deleted() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let id = format!("cx-{:064x}", 7);
        let dir = root.join("live").join(&id);
        private_dir(&dir).unwrap();
        private_dir(&root.join("unreadable")).unwrap();
        put(&dir, "session.json", b"{\"cut").unwrap();
        put(&dir, "screen", b"old").unwrap();
        roll(root).unwrap();
        assert!(!dir.exists());
        let kept: Vec<_> = fs::read_dir(root.join("unreadable"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(kept[0].path().join("screen")).unwrap(), b"old");
    }
    #[test]
    fn only_a_persons_message_takes_the_prepare_mark_back() {
        let line = |at: &str, text: &str| {
            serde_json::json!({"type": "user", "timestamp": at,
                "message": {"role": "user", "content": text}})
            .to_string()
        };
        let said = |text: &str| {
            let log = line("2026-12-21T10:00:05.000Z", text);
            let entries = crate::session_log::digest_lines("claude", log.as_bytes(), 9).entries;
            let since = crate::session_log::epoch("2026-12-21T10:00:00.000Z").unwrap();
            (
                persons_message_after(&entries, since),
                persons_message_after(&entries, since + 60),
            )
        };
        assert_eq!(said("do this instead"), (true, false));
        assert_eq!(said(PAUSE), (false, false));
        assert_eq!(
            said("<task-notification>done</task-notification>"),
            (false, false)
        );
    }
    #[test]
    fn a_projects_folder_is_the_one_its_log_spells() {
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("c.jsonl");
        fs::write(
            &log,
            "{\"type\":\"mode\"}\n{\"cwd\":\"/w/other\"}\n{\"cwd\":\"/w/my proj\"}\n",
        )
        .unwrap();
        assert_eq!(
            project_folder(&log, "-w-my-proj").as_deref(),
            Some("/w/my proj")
        );
        assert_eq!(project_folder(&log, "-w-nowhere"), None);
    }
}
