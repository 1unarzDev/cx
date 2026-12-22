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
use crate::model::{CreateSession, Session};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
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
    saved_at: u64,
    /// When the saver saw it gone while the server ran on.
    #[serde(default)]
    ended: Option<u64>,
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
    pub saved_at: u64,
}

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
    for d in ["live", "lost", "shown"] {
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
        let Some(saved) = read(&dir) else {
            let _ = fs::remove_dir_all(&dir);
            continue;
        };
        let up = saved
            .session
            .terminal
            .as_ref()
            .is_some_and(|t| crate::sessions::server_alive(&saved.session.boot_id, t));
        if up {
            continue;
        }
        if went_down(saved.ended, beat) {
            let to = root.join("lost").join(&id);
            let _ = fs::remove_dir_all(&to);
            fs::rename(&dir, &to)?;
        } else {
            let _ = fs::remove_dir_all(&dir);
        }
    }
    Ok(())
}
/// A session stopped on purpose: nothing to restore.
pub fn forget(id: &str) {
    if let (true, Ok(root)) = (valid_id(id), root()) {
        if let Ok(_lock) = lock(&root) {
            let _ = fs::remove_dir_all(root.join("live").join(id));
        }
    }
}

/// Start the saver under the managed server unless one runs.
pub fn ensure_saver() {
    if cfg!(test) {
        return;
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
    let Some(only) = crate::store::private_lock(&root, "saver.lock", false)? else {
        return Ok(());
    };
    let mut captured = BTreeMap::new();
    let mut idle = 0;
    loop {
        // No session for a while: the next one starts a saver again.
        idle = if save(&root, &mut captured)? == 0 {
            idle + 1
        } else {
            0
        };
        if idle > 2 {
            return Ok(());
        }
        std::thread::sleep(EVERY);
        // An update replaced this binary: go on as the new one.
        let exe = std::env::current_exe()?;
        if exe.to_string_lossy().ends_with(" (deleted)") {
            use std::os::unix::process::CommandExt;
            let next = crate::self_exe()?;
            drop(only);
            return Err(std::process::Command::new(next)
                .arg("session-saver")
                .exec()
                .into());
        }
    }
}
/// `cx restore --save`: save now. How many sessions.
pub fn save_now() -> Result<usize> {
    save(&root()?, &mut BTreeMap::new())
}
fn save(root: &Path, captured: &mut BTreeMap<String, u64>) -> Result<usize> {
    let listed = crate::sessions::list()?;
    let panes = crate::sessions::shown_panes().unwrap_or_default();
    let _lock = lock(root)?;
    roll(root)?;
    let at = now();
    let mut paused = paused_list(root);
    let before = paused.clone();
    paused.retain(|id, stopped| {
        let Some(s) = listed.iter().find(|s| s.id == *id) else {
            return false;
        };
        // At work again after it stopped: someone took it on, the restart did not come.
        let running = s.activity.as_deref() == Some("running");
        let resumed = *stopped && running;
        *stopped |= !running;
        !resumed
    });
    if paused != before {
        put(root, "paused", &serde_json::to_vec(&paused)?)?;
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
        kept.insert(s.id.clone());
        let pane = panes.iter().find(|p| p.session == s.id);
        let (mut yolo, launched_in, in_container) = crate::sessions::launched_as(&s.id);
        if let (Some(p), Some(a)) = (&s.process, crate::model::agent(&s.provider)) {
            // Started by hand in a shell: by its own arguments.
            let args = crate::sessions::process_arguments(p.pid).unwrap_or_default();
            yolo |= !a.yolo.is_empty() && a.yolo.iter().all(|y| args.iter().any(|x| x == y));
        }
        let mut session = s.clone();
        if let (true, Some(p)) = (s.provider == "shell" && s.container.is_none(), pane) {
            session.directory = p.cwd.clone();
        }
        // An age changes on every look; the rest is written when it changes.
        let last_output = at.saturating_sub(s.idle_seconds.unwrap_or(0));
        session.idle_seconds = None;
        session.agent_tasks.clear();
        let mut saved = Saved {
            chosen: crate::sessions::chosen_name(&s.id),
            command: (s.provider == "shell")
                .then(|| pane.and_then(|p| crate::sessions::foreground_arguments(p.pid)))
                .flatten(),
            pane: pane
                .zip(s.socket.as_ref())
                .map(|(p, k)| format!("{k}:{}", p.pane)),
            owned: crate::agent_control::owned_here(&s.id),
            session,
            yolo,
            launched_in,
            in_container,
            background: s.provider == "claude"
                && s.process
                    .as_ref()
                    .is_some_and(|p| crate::session_titles::claude_in_background(p.pid)),
            paused: paused.contains_key(&s.id),
            saved_at: 0,
            ended: None,
        };
        private_dir(&dir)?;
        let same = read(&dir).is_some_and(|mut old| {
            old.saved_at = 0;
            serde_json::to_vec(&old).ok() == serde_json::to_vec(&saved).ok()
        });
        if !same {
            saved.saved_at = at;
            put(&dir, "session.json", &serde_json::to_vec(&saved)?)?;
        }
        // An agent redraws its own conversation; a shell's screen is all there is.
        if s.provider == "shell" && captured.get(&s.id).is_none_or(|c| last_output + 1 >= *c) {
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
        let listed = listed.iter().any(|s| s.id == id);
        match read(&dir) {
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
/// The sessions `--prepare` asked to stop, and whether each was seen stopped since.
fn paused_list(root: &Path) -> BTreeMap<String, bool> {
    fs::read(root.join("paused"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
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
    let _lock = lock(&root)?;
    roll(&root)?;
    let lost = entries(&root.join("lost"));
    if lost.is_empty() {
        return Ok(vec![]);
    }
    let running = crate::sessions::list().unwrap_or_default();
    let mut out: Vec<Lost> = lost
        .into_iter()
        .filter_map(|(id, dir)| {
            let saved = read(&dir);
            let back = saved.as_ref().is_none_or(|l| {
                running.iter().any(|s| {
                    s.id == id
                        || (l.session.conversation.is_some()
                            && s.provider == l.session.provider
                            && s.conversation == l.session.conversation)
                })
            });
            if back {
                let _ = fs::remove_dir_all(&dir);
                return None;
            }
            saved.map(|l| describe(&l))
        })
        .collect();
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
/// Drop these sessions from the list (every one when `ids` is empty). How many.
pub fn dismiss(ids: &[String]) -> Result<usize> {
    let root = root()?;
    let _lock = lock(&root)?;
    roll(&root)?;
    let mut n = 0;
    for (id, dir) in entries(&root.join("lost")) {
        if ids.is_empty() || ids.contains(&id) {
            fs::remove_dir_all(&dir)?;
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
    let _lock = lock(&root)?;
    roll(&root)?;
    let dir = root.join("lost").join(id);
    let saved = read(&dir).with_context(|| format!("{id} is not waiting to be restored"))?;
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
        match conversation(&saved) {
            Some((folder, id, account)) => {
                request.directory = folder;
                request.resume = true;
                request.resume_id = Some(id);
                request.claude_account = account;
                prompt = told(&saved);
            }
            // cx can't name its conversation: the agent's own list, never a guess.
            None if a.resume_pick.is_some() && old.conversation.is_none() && a.id != "claude" => {
                request.resume = true;
                request.resume_pick = true;
                note = Some("choose its conversation from the agent's own list".into());
            }
            None => {
                request.directory = saved.launched_in.clone().unwrap_or(request.directory);
                note = Some("no saved conversation was found: it started a new one".into());
            }
        }
    } else if let Some(c) = &scope {
        request.directory = c.folder.clone();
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
    // Told already: the mark of `--prepare` is spent.
    let mut paused = paused_list(&root);
    if paused.remove(id).is_some() {
        let _ = put(&root, "paused", &serde_json::to_vec(&paused)?);
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(serde_json::json!({"session": session, "note": note}))
}
/// The folder, conversation and design account that resume `l`'s agent, if its
/// transcript is there. The folder it was launched in first: an agent that changed
/// folder keeps its conversation where it began.
fn conversation(l: &Saved) -> Option<(String, String, Option<String>)> {
    let id = l.session.conversation.clone()?;
    [l.launched_in.as_ref(), Some(&l.session.directory)]
        .into_iter()
        .flatten()
        .find_map(|f| {
            let path = fs::canonicalize(crate::files::decode_path(f).ok()?).ok()?;
            let (_, account) =
                crate::sessions::resume_id_transcript(&l.session.provider, &id, &path).ok()?;
            Some((f.clone(), id.clone(), account))
        })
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
/// once they have (or `timeout` ran out), the sessions are saved. Says who still works.
pub fn prepare(timeout: u64) -> Result<()> {
    let root = root()?;
    let own = std::env::var("CX_MANAGED_SESSION").ok();
    let mut asked: BTreeMap<String, String> = BTreeMap::new();
    let mut left: Vec<String> = Vec::new();
    for s in crate::sessions::list()?
        .iter()
        .filter(|s| !s.external && s.successor.is_none())
    {
        let name = format!("{} ({})", s.name, s.provider);
        let state = s.activity.as_deref();
        if s.provider == "shell" {
            if state == Some("running") {
                println!("{name}: what it runs ends with the restart");
            }
        } else if own.as_deref() == Some(&s.id) {
            println!("{name}: this session; not asked");
        } else if state == Some("waiting") {
            println!("{name}: waits for your answer; restored, it asks again");
        } else if state == Some("running") {
            set_paused(&root, &s.id, true)?;
            match crate::agent_control::tell(s, PAUSE) {
                Ok(()) => {
                    println!("{name}: asked to stop at a checkpoint");
                    asked.insert(s.id.clone(), name);
                }
                Err(e) => {
                    set_paused(&root, &s.id, false)?;
                    println!("{name}: not asked: {e:#}");
                    left.push(name);
                }
            }
        }
    }
    let start = std::time::Instant::now();
    // Twice in a row: a turn's end and the next queued one look idle in between.
    let mut stopped: BTreeMap<String, u32> = BTreeMap::new();
    while !asked.is_empty() && start.elapsed() < Duration::from_secs(timeout) {
        std::thread::sleep(Duration::from_secs(3));
        let listed = crate::sessions::list()?;
        asked.retain(|id, name| {
            let running = listed
                .iter()
                .any(|s| s.id == *id && s.activity.as_deref() == Some("running"));
            let seen = stopped.entry(id.clone()).or_default();
            *seen = if running { 0 } else { *seen + 1 };
            if *seen == 2 {
                println!("{name}: stopped");
            }
            *seen < 2
        });
    }
    left.extend(asked.into_values());
    let n = save_now()?;
    println!("saved {n} session{}", if n == 1 { "" } else { "s" });
    anyhow::ensure!(
        left.is_empty(),
        "still at work: {}. Restarting now cuts them off mid-turn; restored, they are told to \
         check their work and continue. `cx restore --cancel` lets the others go on",
        left.join(", ")
    );
    println!(
        "ready to restart: open cx afterwards to restore them (`cx restore --cancel` if you don't)"
    );
    Ok(())
}
fn set_paused(root: &Path, id: &str, on: bool) -> Result<()> {
    let _lock = lock(root)?;
    let mut paused = paused_list(root);
    if on {
        paused.insert(id.into(), false);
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
    let lost: Vec<Lost> = serde_json::from_value(transport::request(&d, Operation::RestoreList)?)?;
    if ids.is_empty() && !all {
        anyhow::ensure!(!dismiss, "name the sessions to dismiss, or --all");
        if json {
            println!("{}", serde_json::to_string(&lost)?);
            return Ok(());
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
        if !ids.is_empty() {
            transport::request(&d, Operation::RestoreDismiss { ids: ids.clone() })?;
        }
        println!("dismissed {}", ids.len());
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
}
