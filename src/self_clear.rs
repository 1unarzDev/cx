//! `cx clear --self --handoff FILE`: an orchestrator cycles its own context in place.
//!
//! The caller is a Claude in a cx pane, running this as its last action mid-turn, so the
//! clear cannot happen now. `start` checks the caller and the handoff, notes where the
//! agent's own log ends, records what to do (`self-clear.json`, by session id) and starts a
//! detached waiter (`cx clear-wait`, its own session, outside the caller's process tree),
//! then returns one JSON line.
//!
//! The waiter (`wait`) types nothing until the session is at the shared safe point
//! (`agent_control::safe_point`): its turn over and settled (idle, or busy only waiting
//! on background subagents with its log showing the turn over), its log quiet for `QUIET`,
//! no draft, no question, `/btw` or other overlay. It clears only the conversation that
//! asked: a change of the session's process, agent or conversation, or a cancel (`cx
//! clear --self --cancel`), ends it having typed nothing. What is logged after the
//! request (a person's prompt, an answer, another session's message, a background task's
//! or subagent's report) does not end it: a busy session always has such events, and
//! giving up on each never let one cycle. The waiter waits until the turn that event
//! started is over and the log is quiet again, records its kind ("carried over"), and
//! writes what came in as readable text into a private file beside the pane's history
//! (`after`, `take_along`), which the new conversation is told to read; the handoff, which
//! can land in git, gets none of it. Right before the first key of `/clear`, after any wait
//! for a person at the keyboard (`type_prompt`'s guard), it only checks again that nothing
//! new was logged; from then on the record says `clearing` and a cancel is too late.
//! Then it saves the pane's history (a `/clear` wipes tmux's history too), types the
//! agent's `/clear`, confirms the new conversation, records the chain (`clear-chain.json`:
//! per session, each old and new conversation with its saved history, oldest first), and
//! submits once the prompt to read the handoff (with that file, where the old transcript is,
//! and how many helpers still run), or the caller's own `--prompt`. Without a safe point within
//! `SAFE_WAIT` it gives up having typed nothing. `cx clear --self --status` prints the
//! record.
//!
//! A `/clear` keeps the process, so background tasks and subagents keep running and
//! report to the new conversation once it is cleared (seen live with Claude Code 2.1.353);
//! a `--replace` is
//! for moving to another device or changing model, account or folder.
use crate::agent_control::{self as ac, Cycle, NotSubmitted};
use crate::model::{Session, TerminalIdentity};
use crate::{store, transport};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

mod after;

const STATE: &str = "self-clear.json";
const STATE_LIMIT: usize = 512 * 1024;
const CHAIN: &str = "clear-chain.json";
const CHAIN_LIMIT: usize = 1024 * 1024;
const LOCK: &str = "self-clear.lock";
/// Where saved pane histories go, under the state directory: `<dir>/<session id>/`.
const HISTORY_DIR: &str = "pane-history";
/// The most of a pane's history kept, its newest part (assumed: 8 MiB holds a full
/// default `history-limit` of wide rows).
const HISTORY_MAX: usize = 8 * 1024 * 1024;
/// How long tmux may take to give the history (assumed: 10 s).
const HISTORY_TIME: Duration = Duration::from_secs(10);
/// How long the waiter waits for a safe point before it gives up, typing nothing
/// (assumed: 30 min; a turn that runs longer is cycled by asking again).
const SAFE_WAIT: Duration = Duration::from_secs(30 * 60);
/// After typing `/clear`, how long a new conversation may take to show (assumed: 10 min;
/// a turn a background task started just then may run first and `/clear` waits in the
/// queue).
const CLEAR_WAIT: Duration = Duration::from_secs(10 * 60);
/// How long past `SAFE_WAIT` the waiter waits on while a question or permission dialog
/// holds the session (assumed: 12 h from the request, an overnight prompt; it types
/// nothing meanwhile, and anything else in the way still ends the wait at `SAFE_WAIT`).
const DIALOG_HOLD: Duration = Duration::from_secs(12 * 3600);
/// After the clear, how long the handoff prompt may wait for a person at the keyboard
/// (assumed: 10 min), before the waiter records that it was not typed.
const HANDOFF_WAIT: Duration = Duration::from_secs(10 * 60);
/// Idle (by its own report) this long in a row before a turn counts as over: Claude can
/// report idle for a moment between a tool's result and its next step.
const SETTLE: Duration = Duration::from_secs(3);
/// No new entry in its log this long before the clear: a report or a message that just
/// came is taken in first (assumed: 5 s).
const QUIET: Duration = Duration::from_secs(5);
/// After a person's prompt or answer logged after the request, nobody's input for this
/// long after the turn it started before the clear: the reply may ask them something, and
/// they are reading it (assumed: 30 s; it was 2 min, which the user found slow; typing
/// and drafts are waited for on their own).
const PERSON_QUIET: Duration = Duration::from_secs(30);
/// The note the waiter adds to the handoff right before `/clear` when the prompt is a
/// slash command, which says nothing of what else to read: where that is, between these
/// lines (replaced, never added twice; text outside them is the agent's and kept). An older
/// cx knows its own by the same lines, so they stay as they are.
const NOTE_START: &str = "<!-- cx self-clear: added after this handoff was written -->";
const NOTE_END: &str = "<!-- /cx self-clear -->";
/// Idle this much longer with a log that still ends in a tool call or result: the turn
/// ended without a last word.
const TURN_GRACE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_secs(1);
/// How long a request keeps trying to read its session's log: on a loaded machine one
/// read can fail and the next succeed (seen live 12-23, load 150: refused, then taken
/// 18 s later). Short enough for the agent's own command to wait for.
const LOG_WAIT: Duration = Duration::from_secs(20);
/// Log entries read after the request; more than this is not read through, so it counts
/// as something said.
const LOG_ENTRIES: usize = 200;
/// Records kept per file (oldest finished ones go first), events per record, and
/// conversations per session in the chain.
const KEEP: usize = 64;
const EVENTS: usize = 24;
const CHAIN_KEEP: usize = 64;

/// One self-clear, as `start` asked for it and as the waiter got on with it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pending {
    pub token: String,
    pub session: String,
    /// The session's runtime when asked: the waiter types into nothing else.
    pub pid: u32,
    pub started: String,
    pub boot_id: String,
    pub terminal: Option<TerminalIdentity>,
    pub pane: String,
    /// The agent (provider), its own process (pid, start ticks) and its conversation
    /// when asked: a quit, a restart or a `/resume` in the pane is not the one that asked.
    pub provider: String,
    pub process: Option<(u32, String)>,
    pub conversation: Option<String>,
    /// Where its log ended when asked (`cx read`'s cursor): what comes after is read.
    pub cursor: String,
    pub handoff: String,
    /// Typed after the clear instead of the prompt to read the handoff (`--prompt`).
    #[serde(default)]
    pub prompt: Option<String>,
    pub history: String,
    pub since: u64,
    pub deadline: u64,
    /// The waiter's pid and start ticks, once it runs.
    #[serde(default)]
    pub waiter: Option<(u32, String)>,
    /// waiting; clearing (from right before `/clear`'s first key: too late to cancel);
    /// then cleared, gave-up, cancelled or failed.
    pub state: String,
    /// A cancel that came while clearing: if `/clear` then did not go in after all,
    /// the waiter ends cancelled instead of waiting on.
    #[serde(default)]
    pub cancel_asked: bool,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub events: Vec<(u64, String)>,
}

/// One cycle of a pane's conversation, in `clear-chain.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cycled {
    pub from: Option<String>,
    pub to: Option<String>,
    /// The pane's history saved before the clear. Claude Code 2.1.353 draws in tmux's
    /// alternate screen, which keeps no history: then this holds its last screen only.
    pub history: String,
    /// The old conversation's own log (Claude keeps it after a `/clear`): the whole
    /// conversation, where it was found.
    #[serde(default)]
    pub transcript: Option<String>,
    pub at: u64,
    /// Where the old conversation's log stood at the request (`conversation:byte`): what
    /// comes after is not in the handoff.
    #[serde(default)]
    pub after: Option<String>,
    /// What was logged there after the request and carried over (a report, a prompt).
    #[serde(default)]
    pub carried: Vec<String>,
    /// The caller's own prompt typed after the clear, if it gave one.
    #[serde(default)]
    pub prompt: Option<String>,
}

type Waiters = BTreeMap<String, Pending>;
type Chain = BTreeMap<String, Vec<Cycled>>;

/// The bound on waiting for a safe point; debug builds take `CX_TEST_SELF_CLEAR_SECS`
/// (tests/agent_control.py).
/// The wait after a person's input; debug builds take `CX_TEST_SELF_CLEAR_PERSON_SECS`.
fn person_quiet() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(s) = std::env::var("CX_TEST_SELF_CLEAR_PERSON_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return Duration::from_secs(s);
    }
    PERSON_QUIET
}

fn dialog_hold() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(s) = std::env::var("CX_TEST_SELF_CLEAR_DIALOG_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return Duration::from_secs(s);
    }
    DIALOG_HOLD
}
fn safe_wait() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(s) = std::env::var("CX_TEST_SELF_CLEAR_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return Duration::from_secs(s);
    }
    SAFE_WAIT
}

fn start_ticks(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)
        .map(str::to_owned)
}
fn alive(w: &Option<(u32, String)>) -> bool {
    w.as_ref()
        .is_some_and(|(pid, start)| start_ticks(*pid).as_deref() == Some(start.as_str()))
}

/// The records; an unreadable file is an error, never taken as empty (that would drop
/// every other session's record on the next write).
fn read_waiters() -> Result<Waiters> {
    Ok(store::read_state(STATE, STATE_LIMIT as u64)
        .context("self-clear.json is unreadable")?
        .unwrap_or_default())
}
/// Change the records under their lock. Nothing the waiter writes waits for the disk: its
/// writes stand between the last look at the keyboard and `/clear`'s first key, and a slow
/// one there let a person start typing into it (seen live, 12-23).
fn change<T>(f: impl FnOnce(&mut Waiters) -> Result<T>) -> Result<T> {
    let dir = store::ensure()?;
    let _lock = store::private_lock(&dir, LOCK, true)?;
    let mut all = read_waiters()?;
    let out = f(&mut all)?;
    prune(&mut all, KEEP);
    store::write_state_quick(STATE, &all, STATE_LIMIT)?;
    Ok(out)
}
/// At most `keep` records: the oldest finished ones go first, waiting ones never.
fn prune(all: &mut Waiters, keep: usize) {
    while all.len() > keep {
        let oldest = all
            .iter()
            .filter(|(_, p)| !active(&p.state))
            .min_by_key(|(_, p)| p.since)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                all.remove(&k);
            }
            None => break,
        }
    }
}
/// Whether a record's waiter is still at work (waiting or clearing).
fn active(state: &str) -> bool {
    matches!(state, "waiting" | "clearing")
}
/// Update this waiter's own record (by `token`, while it is at work); a record that is no
/// longer its own, or was cancelled, is left alone.
fn note(id: &str, token: &str, f: impl FnOnce(&mut Pending)) {
    let _ = change(|all| {
        if let Some(p) = all
            .get_mut(id)
            .filter(|p| p.token == token && active(&p.state))
        {
            f(p);
        }
        Ok(())
    });
}
fn event(p: &mut Pending, what: &str) {
    if p.events.last().map(|e| e.1.as_str()) != Some(what) {
        p.events.push((transport::now(), what.to_owned()));
        let over = p.events.len().saturating_sub(EVENTS);
        p.events.drain(..over);
    }
}
/// Whether this waiter's request still stands (not cancelled, not replaced by another).
fn still_mine(id: &str, token: &str) -> bool {
    read_waiters()
        .ok()
        .and_then(|mut all| all.remove(id))
        .is_some_and(|p| p.token == token && p.state == "waiting")
}

/// The history file for a clear asked for at `since` (made private on first use).
fn history_path(session: &str, since: u64, token: &str) -> Result<std::path::PathBuf> {
    anyhow::ensure!(
        !session.is_empty()
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "not a session id"
    );
    Ok(store::state_dir()
        .join(HISTORY_DIR)
        .join(session)
        .join(format!("{since}-{token}.txt")))
}
/// How far before the request its log is read for what cx had typed by then.
const BEFORE: u64 = 8 * 1024 * 1024;
const AFTER_EXT: &str = ".after.md";
/// How long that file is kept (assumed: a week, for a new conversation that was not begun or
/// was interrupted right after its clear).
const AFTER_KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
/// The file on what came in after the handoff, beside the pane's history (`history`).
fn after_path(history: &str) -> std::path::PathBuf {
    std::path::Path::new(history).with_extension(&AFTER_EXT[1..])
}
fn private_dir(dir: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn process_of(s: &Session) -> Option<(u32, String)> {
    s.process.as_ref().map(|p| (p.pid, p.start_ticks.clone()))
}

/// `read` until it succeeds, `pause` apart, for at most about `wait`; else its last error.
fn read_again<T>(
    wait: Duration,
    pause: Duration,
    mut read: impl FnMut() -> std::result::Result<T, String>,
) -> std::result::Result<T, String> {
    let start = Instant::now();
    loop {
        match read() {
            Err(_) if start.elapsed() + pause < wait => std::thread::sleep(pause),
            done => return done,
        }
    }
}

/// `cx clear --self --handoff FILE [--prompt TEXT]`: check, record, start the waiter,
/// print one line.
pub fn start(handoff: &str, prompt: Option<&str>) -> Result<()> {
    if let Some(t) = prompt {
        ac::check_prompt(t)?;
    }
    let s = ac::own_session()?;
    anyhow::ensure!(
        s.provider == crate::model::CLAUDE.id,
        "cx clear --self cycles a Claude session in place; this one runs {} (use --replace)",
        s.provider
    );
    // `own_session` checked that this pane is one of the session's and that this process
    // runs in it.
    let pane = std::env::var("TMUX_PANE").context("$TMUX_PANE is not set")?;
    let path = std::path::Path::new(handoff);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    anyhow::ensure!(
        ac::has_text(&path),
        "{handoff} is missing or empty (no readable text in it); nothing started"
    );
    let handoff = path.display().to_string();
    anyhow::ensure!(
        !handoff.chars().any(char::is_control),
        "the handoff path holds control characters; nothing started"
    );
    // Where its log ends now: whatever a person (or a peer) says after this, the waiter
    // sees, and then clears nothing.
    let d = store::local_device();
    let cursor = read_again(LOG_WAIT, POLL, || {
        ac::log_digest(&d, &s, None, Some(1))?["cursor"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "it gave no position".to_owned())
    })
    .map_err(|e| {
        anyhow::anyhow!(
            "cannot read this session's own log: {e} (cx needs it to see whether someone \
             speaks after this request; tried for {} s); nothing started",
            LOG_WAIT.as_secs()
        )
    })?;
    let now = transport::now();
    let token = format!(
        "{:x}{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos()
    );
    let history = history_path(&s.id, now, &token)?;
    let wait = safe_wait();
    let pending = Pending {
        token: token.clone(),
        session: s.id.clone(),
        pid: s.pid,
        started: s.started.clone(),
        boot_id: s.boot_id.clone(),
        terminal: s.terminal.clone(),
        pane,
        provider: s.provider.clone(),
        process: process_of(&s),
        conversation: s.conversation.clone(),
        cursor,
        handoff: handoff.clone(),
        prompt: prompt.map(str::to_owned),
        history: history.display().to_string(),
        since: now,
        deadline: now + wait.as_secs(),
        waiter: None,
        state: "waiting".into(),
        cancel_asked: false,
        why: None,
        events: Vec::new(),
    };
    change(|all| {
        if let Some(p) = all.get(&s.id).filter(|p| active(&p.state)) {
            let starting = p.waiter.is_none() && now.saturating_sub(p.since) < 30;
            anyhow::ensure!(
                !(alive(&p.waiter) || starting),
                "a self-clear of this session is already waiting (since {}, handoff {}; it \
                 reads that file only when it types the prompt, so rewrite it in place, or \
                 `cx clear --self --cancel` first); nothing started",
                p.since,
                p.handoff
            );
        }
        all.insert(s.id.clone(), pending.clone());
        Ok(())
    })?;
    let child = match spawn(&s.id, &token) {
        Ok(c) => c,
        Err(e) => {
            let _ = change(|all| {
                if let Some(p) = all.get_mut(&s.id).filter(|p| p.token == token) {
                    p.state = "failed".into();
                    p.why = Some(format!("the waiter did not start: {e:#}"));
                }
                Ok(())
            });
            return Err(e.context("cannot start the waiter; nothing will be typed"));
        }
    };
    println!(
        "{}",
        serde_json::json!({
            "pending": true,
            "id": s.id,
            "handoff": handoff,
            "prompt": pending.prompt,
            "history": pending.history,
            "waiter": child,
            "timeout_seconds": wait.as_secs(),
            "state": store::state_dir().join(STATE),
            "chain": store::state_dir().join(CHAIN),
            "note": "end your turn now. Once it is over, this session is cleared and the new \
                     conversation reads the handoff. If someone writes to you, or a background \
                     task or subagent reports, first, the clear waits until that turn is over \
                     and the new conversation is given what came in to read too; you may \
                     still correct the handoff in place, it is read only then, but never copy \
                     a password or key into it. \
                     `cx clear --self --status` says where it is",
        })
    );
    Ok(())
}

/// `cx clear --self --cancel`: the caller's own waiting self-clear types nothing more.
/// Too late (an error) once `/clear` is being typed or was.
pub fn cancel() -> Result<()> {
    let s = ac::own_session()?;
    // A refusal is returned as a value, so what `withdraw` noted (a cancel asked while
    // clearing) is written before it is reported.
    let p = change(|all| Ok(withdraw(all, &s.id)))??;
    println!(
        "{}",
        serde_json::json!({"cancelled": true, "id": s.id, "handoff": p.handoff})
    );
    Ok(())
}

/// Cancel session `id`'s waiting self-clear in `all`; too late once it is clearing (noted,
/// so a `/clear` that did not go in after all ends there) or cleared.
fn withdraw(all: &mut Waiters, id: &str) -> Result<Pending> {
    let p = all
        .get_mut(id)
        .context("no self-clear of this session is waiting")?;
    match p.state.as_str() {
        "waiting" => {
            p.state = "cancelled".into();
            p.why = Some("cancelled (cx clear --self --cancel)".into());
            event(p, "cancelled");
            Ok(p.clone())
        }
        "clearing" => {
            p.cancel_asked = true;
            event(p, "cancel asked while /clear was being typed: too late");
            anyhow::bail!(
                "too late to cancel: /clear is already being typed; the new conversation \
                 reads the handoff {}",
                p.handoff
            )
        }
        "cleared" => anyhow::bail!(
            "too late to cancel: this session was already cleared, and the new conversation \
             was given the handoff {}",
            p.handoff
        ),
        other => anyhow::bail!("no self-clear of this session is waiting (the last one {other})"),
    }
}

/// `cx clear --self --status` (or `cx clear ID --status`): the session's self-clear
/// record as JSON (`{"state": "none"}` without one).
pub fn status(id: Option<&str>) -> Result<()> {
    let id = match id {
        Some(id) => id.to_owned(),
        None => ac::own_session()?.id,
    };
    let p = read_waiters()?.remove(&id);
    let out = match p {
        Some(mut p) => {
            if active(&p.state) && p.waiter.is_some() && !alive(&p.waiter) {
                p.state = "failed".into();
                p.why = Some("its waiter is no longer running; nothing more is typed".into());
            }
            let came = Some(after_path(&p.history)).filter(|f| f.is_file());
            serde_json::json!({
                "id": id, "state": p.state, "why": p.why, "handoff": p.handoff,
                "came_in": came,
                "prompt": p.prompt, "cancel_asked": p.cancel_asked,
                "history": p.history, "since": p.since, "deadline": p.deadline,
                "events": p.events,
            })
        }
        None => serde_json::json!({"id": id, "state": "none"}),
    };
    println!("{out}");
    Ok(())
}

/// Start `cx clear-wait ID TOKEN` in its own session, detached from this terminal and
/// its environment's tmux pointers (the waiter is not the caller: `deliver` refuses to
/// type into the caller's own pane). Its pid.
fn spawn(id: &str, token: &str) -> Result<u32> {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(crate::self_exe()?);
    c.args(["clear-wait", id, token])
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid is async-signal-safe and touches no memory of this process.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = c.spawn()?;
    let pid = child.id();
    // Reaped by a thread of this short-lived process if it ends first; else orphaned to
    // init, which reaps it.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// How a waiter ended.
#[derive(Debug, PartialEq)]
enum End {
    Cleared,
    /// Nothing typed: no safe point in time, or someone spoke after the request.
    GaveUp(String),
    /// Cancelled or replaced by another request: its record is not its own any more.
    Withdrawn,
    Failed(String),
}

/// `cx clear-wait ID TOKEN`: the detached waiter `start` began.
pub fn wait(id: &str, token: &str) -> Result<()> {
    let p = read_waiters()?
        .remove(id)
        .filter(|p| p.token == token && p.state == "waiting")
        .context("no such self-clear is waiting")?;
    let me = std::process::id();
    let mine = (me, start_ticks(me).unwrap_or_default());
    note(id, token, |p| {
        p.waiter = Some(mine);
        event(p, "waiting for the turn to end");
    });
    let end = run(&p);
    note(id, token, |p| match &end {
        End::Cleared => {
            p.state = "cleared".into();
            p.why = None;
            event(p, "cleared; handoff prompt submitted");
        }
        End::GaveUp(why) => {
            p.state = "gave-up".into();
            p.why = Some(why.clone());
            event(p, why);
        }
        End::Failed(why) => {
            p.state = "failed".into();
            p.why = Some(why.clone());
            event(p, why);
        }
        End::Withdrawn => {}
    });
    Ok(())
}

/// What changed about the session since it was asked (its conversation expected to be
/// `conversation`), if anything: the waiter then types nothing.
fn changed(p: &Pending, s: &Session, conversation: &Option<String>) -> Option<&'static str> {
    if s.successor.is_some() {
        return Some("it handed off with --replace");
    }
    if s.pid != p.pid || s.started != p.started || s.boot_id != p.boot_id {
        return Some("its process changed");
    }
    if s.terminal != p.terminal {
        return Some("its terminal changed");
    }
    if s.provider != p.provider || process_of(s) != p.process {
        return Some("its agent changed (it quit or another one runs there)");
    }
    if &s.conversation != conversation {
        return Some("its conversation changed (a /clear or /resume by someone else)");
    }
    None
}

/// What was said after the request that the handoff does not hold, by a log digest read
/// from its cursor, each as (a key to see it once, its kind, whether a person said it): a
/// person's prompt, an answer to a question (or its rejection), an interruption, another
/// session's message, a background task's or subagent's report. Claude's own words, tool
/// calls and their results are not. Only the kind goes into cx's records, which a `--status`
/// prints: the words may be a password.
fn carried_events(digest: &serde_json::Value) -> Vec<(String, &'static str, bool)> {
    let mut out = Vec::new();
    for e in digest["entries"].as_array().into_iter().flatten() {
        let text = e["text"].as_str().unwrap_or("");
        let (what, person) = match e["kind"].as_str() {
            Some("prompt") if text.trim_start().starts_with("<task-notification") => {
                ("a background task's or subagent's report", false)
            }
            Some("prompt") if text == "(interrupted)" => ("an interruption", true),
            Some("prompt") if text.starts_with("(from ") => ("another session's message", false),
            Some("prompt") => ("a prompt", true),
            Some("result") if e["tool"] == "AskUserQuestion" => ("an answer to a question", true),
            _ => continue,
        };
        out.push((format!("{}|{}|{text}", e["at"], e["kind"]), what, person));
    }
    out
}

/// Whether an idle agent's turn is over: idle `idle_for` in a row (at least `SETTLE`),
/// no output for a moment (`quiet`), and its log after the request ending in something it
/// said, or still idle `TURN_GRACE` after that when it ends in a tool call or result.
fn turn_settled(idle_for: Duration, quiet: bool, said_last: bool) -> bool {
    idle_for >= SETTLE && quiet && (idle_for >= SETTLE + TURN_GRACE || said_last)
}

/// Whether a `type_prompt` that failed left nothing of cx's in the box and had nothing
/// taken, so it may be typed again later: a refusal before typing (a person at the
/// keyboard, a draft, the waiter's own guard), or cx's own text cleared unsubmitted.
fn retry(e: &anyhow::Error) -> bool {
    match e.downcast_ref::<NotSubmitted>() {
        Some(n) => !n.draft_left,
        None => format!("{e:#}").contains("nothing sent"),
    }
}

/// The prompt typed after the clear: the caller's own (`--prompt`; one that starts with `/`
/// as it is, since a slash command stays one of its own), or the one to read the handoff.
/// Each names the file on what came in after the handoff was written (`came`), when there
/// is one, and the old conversation's transcript, when it is known; cx's own also says
/// which helpers still run (`helpers`, as the screen showed them at the clear).
fn prompt_for(
    p: &Pending,
    transcript: Option<&str>,
    came: Option<&str>,
    helpers: Option<Option<u32>>,
) -> String {
    if let Some(own) = &p.prompt {
        let mut out = own.clone();
        if own.starts_with('/') {
            return out;
        }
        if let Some(t) = transcript.filter(|t| typeable(t)) {
            out += &format!(" The previous conversation's transcript is {t}.");
        }
        if let Some(c) = came {
            out += &format!(
                " What came in after the handoff was written is in {c}: read it to its end too; \
                 where the two differ, it wins."
            );
        }
        return out;
    }
    let mut out = ac::handoff_prompt(&p.provider, &p.handoff);
    if let Some(c) = came {
        out += &format!(
            " Then read {c} the same way: it is what came in after the handoff was written, and \
             wins where the two differ."
        );
    }
    let running = match helpers {
        Some(Some(1)) => "The helper running at the clear still runs and reports to you".into(),
        Some(Some(n)) => {
            format!("The {n} helpers running at the clear still run and report to you")
        }
        Some(None) => "Helpers running at the clear still run and report to you".into(),
        None => String::new(),
    };
    if !running.is_empty() {
        out += &format!(" {running}; finished ones can't be messaged.");
    }
    ac::with_transcript(&out, transcript)
}
/// Whether a path can be typed or written on one line.
fn typeable(path: &str) -> bool {
    !path.is_empty() && !path.chars().any(char::is_control)
}

/// The kinds of what was carried over, each once, in order ("a prompt, an answer …").
fn kinds(carried: &[&str]) -> String {
    let mut what: Vec<&str> = Vec::new();
    for kind in carried {
        if !what.contains(kind) {
            what.push(kind);
        }
    }
    what.join(", ")
}

/// What a clear takes along, made ready before the last look at the keyboard.
#[derive(Debug, Default, PartialEq)]
struct Along {
    /// The file's text.
    text: Option<String>,
    /// The file on what came in, when something did.
    came: Option<String>,
    /// The note for the handoff (`handoff_note`).
    note: Option<String>,
    /// The old log as far as it was read for this: its path and the byte after that.
    read: Option<(String, u64)>,
}

/// The text of the file on what came into the old conversation's log at `transcript` from
/// byte `from` on (None: nothing did), and the byte after what was read of it.
fn what_came(
    p: &Pending,
    transcript: Option<&str>,
    from: u64,
    edited: Option<u64>,
) -> Result<(Option<String>, u64)> {
    let log = std::path::Path::new(transcript.context("its log was not found")?);
    let (later, cut_off, end) = crate::session_log::later(log, from)?;
    let mut typed = crate::typed::since(&p.session, p.since.saturating_sub(after::WAITED));
    // What cx typed before the request and Claude took before it is none of what came since.
    if typed.iter().any(|t| t.text.is_some() && t.at <= p.since) {
        let (before, _, _) = crate::session_log::later(log, from.saturating_sub(BEFORE))?;
        after::take_used(&mut typed, before.iter().filter(|l| l.byte < from));
    }
    let src = after::Source {
        handoff: &p.handoff,
        transcript: transcript.unwrap_or(""),
        offset: after::offset_at(p.since),
        edited,
        typed,
    };
    Ok((after::file(&later, &src, cut_off), end))
}

/// The old conversation's log read once more after `/clear` went in, when it is final: a
/// turn that began right before runs first, with `/clear` queued behind it, and what it was
/// about came in after `take_along`. The file is written again if it holds more (and the
/// handoff's note, when it names the file now); None when `had` is all. An error leaves
/// what there is.
fn last_read(
    p: &Pending,
    transcript: Option<&str>,
    had: &Along,
    edited: Option<u64>,
) -> Result<Option<Along>> {
    let from = p.cursor.rsplit_once(':');
    let from = from.map_or(0, |(_, b)| b.parse::<u64>().unwrap_or(0));
    let transcript = transcript.filter(|t| typeable(t));
    let (text, end) = what_came(p, transcript, from, edited)?;
    let Some(text) = text.filter(|t| had.text.as_ref() != Some(t)) else {
        return Ok(None);
    };
    let file = after_path(&p.history);
    save_private(&file, &text)?;
    let came = Some(file.display().to_string());
    let note = handoff_note(p, transcript, came.as_deref());
    if note != had.note {
        // (The new conversation is told of the file by its prompt or by this.)
        add_note(&p.handoff, note.as_deref()).with_context(|| {
            format!(
                "it is in {}, which the handoff could not be made to name",
                file.display()
            )
        })?;
    }
    Ok(Some(Along {
        came,
        text: Some(text),
        note,
        read: transcript.map(|t| (t.to_owned(), end)),
    }))
}

/// Write what came into the old conversation since the request into its private file (`after`;
/// nothing came: no file), and make the note for the handoff. `edited`: when the handoff was
/// last written.
fn take_along(
    p: &Pending,
    transcript: Option<&str>,
    carried: &[&str],
    edited: Option<u64>,
) -> Result<Along> {
    let (conversation, from) = match p.cursor.rsplit_once(':') {
        Some((c, b)) => (c, b.parse::<u64>().unwrap_or(0)),
        None => (p.cursor.as_str(), 0),
    };
    let transcript = transcript.filter(|t| typeable(t));
    let (text, end) = match what_came(p, transcript, from, edited) {
        Ok((text, end)) => (Ok(text), Some(end)),
        Err(e) => (Err(e), None),
    };
    let text = match text.and_then(|t| t.context("nothing in the log reads as that")) {
        Ok(text) => Some(text),
        // What the waiter saw come in is said, also when its text cannot be had.
        Err(e) if !carried.is_empty() => Some(format!(
            "{}\n\nSomething came in ({}), but cx could not read it ({e:#}). It is in the log of \
             conversation {conversation}{}, from byte {from} on.\n",
            after::heading(&p.handoff),
            kinds(carried),
            transcript.map(|t| format!(" ({t})")).unwrap_or_default(),
        )),
        Err(_) => None,
    };
    let file = after_path(&p.history);
    let came = match &text {
        Some(text) => {
            save_private(&file, text)?;
            Some(file.display().to_string())
        }
        None => {
            let _ = std::fs::remove_file(&file);
            None
        }
    };
    Ok(Along {
        note: handoff_note(p, transcript, came.as_deref()),
        came,
        text,
        read: transcript.map(str::to_owned).zip(end),
    })
}

/// An error when the old log holds anything more than `read` (`Along::read`): seen also in
/// what `log_mark` leaves out. Reads only what is new.
fn nothing_since(read: &Option<(String, u64)>) -> Result<()> {
    let Some((log, end)) = read else {
        return Ok(());
    };
    let (new, _, _) = crate::session_log::later(std::path::Path::new(log), *end)?;
    // (A hook's text or an entry of an unknown kind says nothing of a turn that began, which
    // `ready` sees; `last_read` takes it along.)
    use crate::session_log::Said;
    let own = |l: &crate::session_log::Later| {
        matches!(l.what, Said::Agent(_) | Said::Given { .. } | Said::Unread)
    };
    anyhow::ensure!(new.iter().all(own), "more came in just now");
    Ok(())
}

/// The note for the handoff: only for a caller's slash command, which is typed as given and
/// so says nothing of what else to read. The file on what came in and the old transcript, by
/// their paths: none of what people said goes into the handoff.
fn handoff_note(p: &Pending, transcript: Option<&str>, came: Option<&str>) -> Option<String> {
    p.prompt.as_deref().filter(|t| t.starts_with('/'))?;
    let mut line = String::new();
    if let Some(c) = came {
        line += &format!(
            "Before you act, read {c} too, with the Read tool and to its end: it is what came in \
             after this handoff was written, and wins where the two differ. "
        );
    }
    if let Some(t) = transcript {
        line += &format!(
            "The previous conversation is {t}: search it when you need something this handoff \
             lacks, don't read it through."
        );
    }
    (!line.is_empty()).then(|| format!("{NOTE_START}\n{}\n{NOTE_END}\n", line.trim_end()))
}

/// Where the waiter's note is in `text`: from the `NOTE_START` nearest the first
/// `NOTE_END` to the end of that line. A start with no end after it, or one before
/// another start, is the agent's text.
fn note_span(text: &str) -> Option<(usize, usize)> {
    let end = text.find(NOTE_END)?;
    let start = text[..end].rfind(NOTE_START)?;
    Some((start, end + NOTE_END.len()))
}

/// `text` without the waiter's note (and the blank line `with_note` put before it), the
/// agent's text around it kept.
fn without_note(text: &str) -> String {
    match note_span(text) {
        Some((a, b)) => {
            let before = &text[..a];
            let before = before
                .strip_suffix('\n')
                .filter(|b| b.ends_with('\n'))
                .unwrap_or(before);
            format!("{before}{}", text[b..].trim_start_matches('\n'))
        }
        None => text.to_owned(),
    }
}

/// `text` with the waiter's `note` after the agent's text, in place of an earlier one, so a
/// handoff used again never grows by it. An unclosed start is the agent's text, kept.
fn with_note(text: &str, note: Option<&str>) -> String {
    let base = without_note(text);
    match note {
        Some(note) => format!("{}\n\n{note}", base.trim_end()),
        None if base == text => base,
        None => format!("{}\n", base.trim_end()),
    }
}

/// The waiter's note in `text`, from its start marker to its end marker, if there is one.
fn note_in(text: &str) -> Option<&str> {
    note_span(text).map(|(a, b)| &text[a..b])
}

/// Edit the handoff `path` (`edit` gives its new text, or None to leave it): written to a
/// temporary in its directory (so that folder must be writable), given the handoff's mode
/// before it is renamed over it, so a failed write (a full disk) leaves the old file
/// whole, mode and all. A symlink's target is the file edited. Right before the rename the
/// file is read again: if someone wrote it since (the agent, a person's editor), the edit
/// is redone on what is there now (a few times). Owner, ACLs and hard links are not kept
/// (the file is a new one). Whether it was changed.
fn edit_handoff(path: &str, edit: impl Fn(&str) -> Option<String>) -> Result<bool> {
    edit_handoff_with(path, edit, |_| {})
}

/// `edit_handoff`, with `before_rename` called on the finished temporary right before
/// the file is read again and the temporary renamed (tests stand in a concurrent writer
/// there, and look at the temporary).
fn edit_handoff_with(
    path: &str,
    edit: impl Fn(&str) -> Option<String>,
    before_rename: impl Fn(&std::path::Path),
) -> Result<bool> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let target = std::fs::canonicalize(path).with_context(|| format!("cannot find {path}"))?;
    let (dir, name) = match (target.parent(), target.file_name().and_then(|n| n.to_str())) {
        (Some(d), Some(n)) => (d, n),
        _ => anyhow::bail!("{path} is not a file"),
    };
    for attempt in 0..3 {
        // A fresh name each attempt (pid, clock, attempt): a temporary left by a killed
        // waiter whose pid came back never blocks this one; `create_new` still refuses
        // to write over anything that is there.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = dir.join(format!(
            ".{name}.cx-note.{}.{nanos}.{attempt}.tmp",
            std::process::id()
        ));
        let text =
            std::fs::read_to_string(&target).with_context(|| format!("cannot read {path}"))?;
        let Some(new) = edit(&text).filter(|n| *n != text) else {
            return Ok(false);
        };
        let mode = std::fs::metadata(&target)?.permissions().mode() & 0o7777;
        let placed = (|| -> std::io::Result<bool> {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&tmp)?;
            f.write_all(new.as_bytes())?;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            before_rename(&tmp);
            if std::fs::read(&target)? != text.as_bytes() {
                return Ok(false);
            }
            std::fs::rename(&tmp, &target)?;
            Ok(true)
        })();
        match placed {
            Ok(true) => return Ok(true),
            Ok(false) => {
                let _ = std::fs::remove_file(&tmp);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e).with_context(|| {
                    format!(
                        "cannot write {path} (cx writes a temporary file next to it, so its \
                         folder must be writable)"
                    )
                });
            }
        }
    }
    anyhow::bail!("{path} kept changing while cx edited it")
}

/// Add the note, if there is one, to the handoff file (it is read only when the prompt is
/// typed). The note it replaced, if any (an earlier cycle's). A handoff that is gone or
/// holds no readable text is an error either way.
fn add_note(path: &str, note: Option<&str>) -> Result<Option<String>> {
    let before = std::cell::RefCell::new(None);
    let empty = Cell::new(false);
    edit_handoff(path, |text| {
        empty.set(!ac::readable(text));
        *before.borrow_mut() = note_in(text).map(|n| format!("{n}\n"));
        (!empty.get()).then(|| with_note(text, note))
    })?;
    anyhow::ensure!(!empty.get(), "{path} holds no readable text");
    Ok(before.into_inner())
}

/// Take the note this waiter wrote (`ours`, exactly; None: it only took one out) back out of
/// the handoff, putting back the one it replaced (`replaced`), whatever the agent wrote
/// around it meanwhile.
/// Any other note there is not this waiter's and stays.
fn take_note(path: &str, ours: Option<&str>, replaced: Option<&str>) -> Result<()> {
    edit_handoff(path, |text| {
        (note_in(text) == ours.map(str::trim_end)).then(|| match replaced {
            Some(old) => with_note(text, Some(old)),
            None => format!("{}\n", without_note(text).trim_end()),
        })
    })?;
    Ok(())
}

/// Right before `/clear`'s first key: the record moved from `waiting` to `clearing`
/// (from here a cancel is too late), and only then the note added to the handoff, so a
/// clear that a cancel withdrew leaves the handoff as it was. A handoff that cannot take
/// the note is not cleared away from. Its error is how the waiter ends; nothing is typed.
/// The note it replaced, if any.
fn begin_clear(
    id: &str,
    token: &str,
    handoff: &str,
    note: Option<&str>,
) -> std::result::Result<Option<String>, End> {
    let clearing = change(|all| {
        Ok(
            match all
                .get_mut(id)
                .filter(|q| q.token == token && q.state == "waiting")
            {
                Some(q) => {
                    q.state = "clearing".into();
                    event(q, "typing /clear");
                    true
                }
                None => false,
            },
        )
    });
    match clearing {
        Ok(true) => {}
        Ok(false) => return Err(End::Withdrawn),
        Err(e) => {
            return Err(End::Failed(format!(
                "cannot record that /clear is being typed: {e:#}; nothing typed"
            )))
        }
    }
    add_note(handoff, note)
        .map_err(|e| End::Failed(format!("cannot use the handoff: {e:#}; nothing typed")))
}

/// What this waiter wrote while `/clear` has not gone in: its note in the handoff (its text,
/// the note it replaced) and the file on what came in (`after`). The note is taken back out
/// (the replaced one put back) and the file removed when the waiter ends before `/clear` went
/// in, unless `keep` was called: `/clear` went in, or may have.
struct NoteBack<'a> {
    handoff: &'a str,
    after: std::path::PathBuf,
    wrote: RefCell<Option<(Option<String>, Option<String>)>>,
    kept: Cell<bool>,
    edited: Cell<Option<u64>>,
}
impl<'a> NoteBack<'a> {
    fn new(handoff: &'a str, history: &str) -> Self {
        NoteBack {
            handoff,
            after: after_path(history),
            wrote: RefCell::new(None),
            kept: Cell::new(false),
            edited: Cell::new(None),
        }
    }
    /// `begin_clear`, noting the note once it is written. What an earlier try of this
    /// waiter wrote is taken out first.
    fn begin(&self, id: &str, token: &str, note: Option<&str>) -> std::result::Result<(), End> {
        self.undo();
        let replaced = begin_clear(id, token, self.handoff, note)?;
        *self.wrote.borrow_mut() =
            (note.is_some() || replaced.is_some()).then(|| (note.map(str::to_owned), replaced));
        Ok(())
    }
    /// When the agent last wrote the handoff (before a note of this waiter's went in).
    fn edited(&self) -> Option<u64> {
        if self.wrote.borrow().is_none() {
            let at = std::fs::metadata(self.handoff).and_then(|m| m.modified());
            let at = at
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            self.edited.set(at.map(|t| t.as_secs()));
        }
        self.edited.get()
    }
    fn keep(&self) {
        self.wrote.borrow_mut().take();
        self.kept.set(true);
    }
    fn undo(&self) {
        if let Some((ours, replaced)) = self.wrote.borrow_mut().take() {
            let _ = take_note(self.handoff, ours.as_deref(), replaced.as_deref());
        }
    }
}
impl Drop for NoteBack<'_> {
    fn drop(&mut self) {
        self.undo();
        if !self.kept.get() {
            let _ = std::fs::remove_file(&self.after);
        }
    }
}

/// Back to waiting after cx's own `/clear` did not go in after all (it was never
/// submitted, or a person's typing met it); false, and the record cancelled, if a cancel came
/// meanwhile (or the record is gone).
fn reopen(id: &str, token: &str) -> bool {
    change(|all| {
        Ok(
            match all
                .get_mut(id)
                .filter(|q| q.token == token && q.state == "clearing")
            {
                Some(q) if q.cancel_asked => {
                    q.state = "cancelled".into();
                    q.why =
                        Some("cancelled (cx clear --self --cancel) before /clear went in".into());
                    event(q, "cancelled; /clear did not go in");
                    false
                }
                Some(q) => {
                    q.state = "waiting".into();
                    event(q, "/clear did not go in; waiting again");
                    true
                }
                None => false,
            },
        )
    })
    .unwrap_or(false)
}

/// Debug builds pause this long between the last check before `/clear` and typing it,
/// and at the start of the handoff prompt's guard (`CX_TEST_SELF_CLEAR_PAUSE`,
/// tests/agent_control.py): the window in which `deliver` may wait on a person at the
/// keyboard.
fn test_pause() {
    #[cfg(debug_assertions)]
    if let Some(s) = std::env::var("CX_TEST_SELF_CLEAR_PAUSE")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        std::thread::sleep(Duration::from_secs(s));
    }
}

fn run(p: &Pending) -> End {
    let d = store::local_device();
    let id = p.session.as_str();
    let left = Duration::from_secs(p.deadline.saturating_sub(transport::now()));
    let deadline = Instant::now() + left;
    let mut idle_since: Option<Instant> = None;
    let mut last = String::from("its turn had not ended");
    let mut tries = 0;
    let note_why = |why: &str| note(id, &p.token, |p| event(p, &format!("waiting: {why}")));
    // The log after the request as last seen (`log_mark`) and since when; what came in it
    // that the handoff does not hold, carried over to the new conversation.
    let mark: RefCell<(String, Instant)> = RefCell::new((String::new(), Instant::now()));
    let carried: RefCell<Vec<&'static str>> = RefCell::new(Vec::new());
    let seen: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    // A person's prompt or answer after the request: None, or since when the turn it
    // started is over (None while it runs). The clear waits `person_quiet` after that.
    let mut person: Option<Option<Instant>> = None;
    let back = NoteBack::new(&p.handoff, &p.history);
    // The log's path, looked for again at the clear when a loaded machine did not give it.
    let locate = || {
        let found = crate::session_log::locate(&p.provider, p.conversation.as_deref()?);
        found.ok().map(|t| t.display().to_string())
    };
    let transcript = RefCell::new(locate());
    // What the clear takes along (`take_along`). Reading the log and writing the file can
    // take long on a loaded machine, so it is done before the last look at the keyboard.
    let along = RefCell::new(Along::default());
    let get_ready = || -> Result<()> {
        if transcript.borrow().is_none() {
            *transcript.borrow_mut() = locate();
        }
        let got = take_along(
            p,
            transcript.borrow().as_deref(),
            &carried.borrow(),
            back.edited(),
        )?;
        *along.borrow_mut() = got;
        Ok(())
    };
    // The session as it is now, if it is still the one that asked, in the same
    // conversation; else how the waiter ends. Also its log after the request.
    let check = || -> std::result::Result<(Session, serde_json::Value), End> {
        if !still_mine(id, &p.token) {
            return Err(End::Withdrawn);
        }
        let s = match ac::find(&d, id) {
            Ok(Some(s)) => s,
            Ok(None) => return Err(End::Failed("the session ended; nothing typed".into())),
            Err(e) => return Err(End::GaveUp(format!("cannot list it: {e:#}"))),
        };
        if let Some(why) = changed(p, &s, &p.conversation) {
            return Err(End::Failed(format!("{why}; nothing typed")));
        }
        let log = ac::log_digest(&d, &s, Some(p.cursor.clone()), Some(LOG_ENTRIES))
            .map_err(|e| End::GaveUp(format!("cannot read its log: {e}")))?;
        if log["reset"] == true {
            return Err(End::GaveUp(
                "its conversation changed (its log is another one); nothing typed".into(),
            ));
        }
        Ok((s, log))
    };
    // Its turn over: idle by its own report, or busy only with background work
    // with its log agreeing (`turn_over`).
    let ready = |s: &Session, log: &serde_json::Value| {
        s.activity.as_deref() == Some("idle")
            || (ac::turn_over(log)
                && ac::waiting_on_agents(s, ac::preview(&d, s, false).ok().as_ref()))
    };
    // Right before `/clear`'s first key, after any wait inside `type_prompt`: the whole
    // check again, nothing new in its log since the waiter's last look and since `along` was
    // made ready, its turn over, and the record moved to `clearing` (a cancel is too late
    // from here), then the note, if there is one, added to the handoff (`begin_clear`;
    // `back` takes it out again if the waiter ends before `/clear` went in). Its error types nothing; how the waiter ends then is left in
    // `stop` (none: wait on).
    let stop: RefCell<Option<End>> = RefCell::new(None);
    // Where its log was right before `/clear`'s first key.
    let typed_at: RefCell<Option<String>> = RefCell::new(None);
    let passed = Cell::new(false);
    // The helpers its screen showed at the last look before `/clear`.
    let helpers: Cell<Option<Option<u32>>> = Cell::new(None);
    let guard = || -> Result<()> {
        let (s, log) = match check() {
            Ok(x) => x,
            Err(end) => {
                let why = match &end {
                    End::GaveUp(w) | End::Failed(w) => w.clone(),
                    _ => "the request was withdrawn".into(),
                };
                *stop.borrow_mut() = Some(end);
                anyhow::bail!("{why}; nothing sent");
            }
        };
        anyhow::ensure!(
            log_mark(&log) == mark.borrow().0,
            "more was logged in {id} just now; nothing sent"
        );
        nothing_since(&along.borrow().read).map_err(|e| anyhow::anyhow!("{e:#}; nothing sent"))?;
        anyhow::ensure!(ready(&s, &log), "{id} is working again; nothing sent");
        *typed_at.borrow_mut() = log["cursor"].as_str().map(str::to_owned);
        match back.begin(id, &p.token, along.borrow().note.as_deref()) {
            Ok(()) => {
                passed.set(true);
                Ok(())
            }
            Err(end) => {
                *stop.borrow_mut() = Some(end);
                anyhow::bail!("the clear did not begin; nothing sent")
            }
        }
    };
    // Whether the last thing in the way was a question or permission dialog: one a
    // subagent opened (Claude's "Dangerous rm" check asks even with permissions bypassed)
    // holds the whole session as `waiting` until someone answers it, which can be hours
    // overnight. Past the deadline the waiter waits on for that (up to `DIALOG_HOLD` from
    // the request), since it types nothing until the dialog is gone; a give-up there left
    // a session that believed its cycle queued and never cycled (12-21).
    let mut held_by_dialog = false;
    // When a dialog was last seen past the deadline: once it is answered, the turn it
    // held gets the waiter's own bound again from then to end and settle.
    // A `/clear` lost to a person's typing gets it again too.
    let mut bound_again: Option<Instant> = None;
    let mut told_hold = false;
    // An earlier `/clear` that cx took for lost went in after all: a new conversation with
    // nothing said in it yet.
    let went_in_late = |tries: u32| {
        tries > 0
            && renewed_within(&d, p, Duration::ZERO)
            && matches!(ac::find(&d, id), Ok(Some(s))
                if ac::log_digest(&d, &s, None, Some(LOG_ENTRIES)).is_ok_and(|l| only_commands(&l)))
    };
    // The new conversation ready for the prompt (2).
    let fresh = |s: &Session| {
        s.activity.as_deref() == Some("idle")
            || (ac::between_turns(s, ac::preview(&d, s, false).ok().as_ref())
                && ac::log_digest(&d, s, None, Some(LOG_ENTRIES)).is_ok_and(|l| new_quiet(&l)))
    };
    // `/clear` went in, or may have: what was taken along stays for the new conversation,
    // with what the old one's log got since.
    let take_last = || {
        let edited = back.edited();
        back.keep();
        let last = last_read(p, transcript.borrow().as_deref(), &along.borrow(), edited);
        let what = match last {
            Ok(None) => return,
            Ok(Some(more)) => {
                *along.borrow_mut() = more;
                "more was logged before /clear took effect; taken along too".to_string()
            }
            Err(e) => format!("what came in last could not be taken along: {e:#}"),
        };
        note(id, &p.token, |p| event(p, &what));
    };
    // 1 and 2 again when a person's typing took `/clear` with it (a few times).
    let s = 'clear: loop {
        // 1. The safe point, then the history, then the clear.
        loop {
            // (At least twice the quiet a person's answer to it is given.)
            let after_dialog =
                bound_again.is_some_and(|t| t.elapsed() < left.max(person_quiet() * 2));
            if Instant::now() >= deadline && !(after_dialog && !held_by_dialog) {
                let held_for = transport::now().saturating_sub(p.since);
                if held_by_dialog && held_for < dialog_hold().as_secs() {
                    bound_again = Some(Instant::now());
                    if !told_hold {
                        told_hold = true;
                        note_why(&format!(
                            "past {} s with a question or dialog open; waiting on until it is \
                         answered (at most {} min from the request)",
                            left.as_secs(),
                            dialog_hold().as_secs() / 60
                        ));
                    }
                } else {
                    return End::GaveUp(format!(
                        "no safe point within {} s (last: {last}); nothing typed",
                        held_for.max(left.as_secs())
                    ));
                }
            }
            std::thread::sleep(POLL);
            let (s, log) = match check() {
                Ok(x) => x,
                // A listing or a log read that failed once: read again (bounded).
                Err(End::GaveUp(why)) if why.starts_with("cannot ") => {
                    last = why;
                    continue;
                }
                Err(_) if went_in_late(tries) => {
                    if let Err(e) = get_ready() {
                        note_why(&format!("what came in could not be saved: {e:#}"));
                    }
                    match back.begin(id, &p.token, along.borrow().note.as_deref()) {
                        Ok(()) => break,
                        Err(end) => return end,
                    }
                }
                Err(end) => return end,
            };
            // Something logged after the request that the handoff does not hold: carried
            // over (the new conversation is told where it is), and the log must be quiet
            // again before the clear.
            let now_mark = log_mark(&log);
            if mark.borrow().0 != now_mark {
                *mark.borrow_mut() = (now_mark, Instant::now());
            }
            for (key, what, by_person) in carried_events(&log) {
                if seen.borrow_mut().insert(key) {
                    carried.borrow_mut().push(what);
                    let hold = if by_person {
                        person = Some(None);
                        format!(
                            "; clearing once no person has written for {} s after the reply",
                            person_quiet().as_secs()
                        )
                    } else {
                        String::new()
                    };
                    note(id, &p.token, |p| {
                        event(p, &format!("carried over: {what}{hold}"))
                    });
                }
            }
            let view = ac::preview(&d, &s, false).ok();
            if let Some(pane) = view.as_ref().and_then(|v| v["pane_id"].as_str()) {
                if pane != p.pane {
                    return End::Failed("its pane changed; nothing typed".into());
                }
            }
            let on_agents = ac::turn_over(&log) && ac::waiting_on_agents(&s, view.as_ref());
            if s.activity.as_deref() != Some("idle") && !on_agents {
                idle_since = None;
            } else if idle_since.is_none() {
                idle_since = Some(Instant::now());
            }
            let idle_for = idle_since.map_or(Duration::ZERO, |t| t.elapsed());
            let said_last = ac::turn_ended(&log) == Some(true);
            // Waiting on subagents, Claude's screen keeps changing (its spinner, their rows).
            let quiet = on_agents || ac::settled(&s, 2).is_some();
            let log_quiet = mark.borrow().1.elapsed() >= QUIET;
            let over = turn_settled(idle_for, quiet, said_last);
            if over && person == Some(None) {
                person = Some(Some(Instant::now()));
            }
            // A person wrote after the request: they may still be reading the reply.
            let person_done = match person {
                None => true,
                Some(None) => false,
                Some(Some(t)) => t.elapsed() >= person_quiet(),
            };
            if over && log_quiet && !person_done {
                let why =
                    "a person wrote after the request; waiting until no person has written for \
                       a while after the reply"
                        .to_string();
                if why != last {
                    note_why(&why);
                    last = why;
                }
                continue;
            }
            helpers.set(ac::helpers_running(view.as_ref()));
            let settled = over && log_quiet;
            let point = ac::safe_point(Cycle::Clear, &s, view.as_ref(), settled);
            held_by_dialog = matches!(point, Err(ac::Unsafe::Question));
            // cx's own `/clear`, left alone in the box by an earlier try: taken out.
            if tries > 0 && matches!(point, Err(ac::Unsafe::Draft)) {
                if let Some(v) = view.as_ref() {
                    ac::take_out(&d, &s, v, "/clear");
                }
            }
            if let Err(u) = point {
                let why = u.why();
                if why != last {
                    note_why(&why);
                    last = why;
                }
                continue;
            }
            let tmp = std::path::PathBuf::from(format!("{}.part", p.history));
            let text =
                private_dir(tmp.parent().unwrap_or(std::path::Path::new("/"))).and_then(|()| {
                    crate::sessions::pane_history(&p.pane, HISTORY_MAX, &tmp, HISTORY_TIME)
                });
            let _ = std::fs::remove_file(&tmp);
            let text = match text {
                Ok(t) => t,
                Err(e) => {
                    last = format!("its history could not be read: {e:#}");
                    note_why(&last);
                    continue;
                }
            };
            if let Err(e) = save_history(&p.history, &text) {
                return End::Failed(format!(
                    "its history could not be saved: {e:#}; nothing typed"
                ));
            }
            // Still its turn over, the same agent and conversation, nothing new logged (a
            // background task's report can start a turn on its own at any moment); the guard
            // checks it all again right before the first key.
            let s = match check() {
                Ok((s, log)) if log_mark(&log) == mark.borrow().0 && ready(&s, &log) => s,
                Ok(_) => {
                    idle_since = None;
                    continue;
                }
                Err(End::GaveUp(why)) if why.starts_with("cannot ") => continue,
                Err(_) if went_in_late(tries) => continue,
                Err(end) => return end,
            };
            if let Err(e) = get_ready() {
                return End::Failed(format!(
                    "what came in after the handoff could not be saved: {e:#}; nothing typed"
                ));
            }
            note(id, &p.token, |p| event(p, "history saved"));
            test_pause();
            passed.set(false);
            let e = match ac::type_prompt(&d, &s, "/clear", &guard) {
                Ok(()) => break,
                Err(e) => e,
            };
            if let Some(end) = stop.take() {
                match end {
                    End::GaveUp(why) if why.starts_with("cannot ") => {
                        last = why;
                        continue;
                    }
                    _ if went_in_late(tries) => continue,
                    end => return end,
                }
            }
            // `/clear` may have gone in though it was not confirmed (a slow machine): a new
            // conversation in the same agent process is its own, so it is not typed again.
            if passed.get() && renewed_within(&d, p, RENEW_LOOK) {
                break;
            }
            let why = format!("{e:#}");
            if !passed.get() && !retry(&e) {
                return End::Failed(format!("the clear failed: {why}"));
            }
            if passed.get() {
                // Not taken: cx's text is not in the box, or a person's typing met it there.
                // Wait on, a few times; a draft left in the box is waited out like any other.
                if !reopen(id, &p.token) {
                    return End::Withdrawn;
                }
                tries += 1;
                if tries >= CLEAR_TRIES {
                    return End::Failed(format!("/clear was not submitted {tries} times: {why}"));
                }
                bound_again = Some(Instant::now());
            }
            idle_since = None;
            last = why;
            note_why(&last);
        }
        // 2. The new conversation: the same agent process, another conversation id. A turn
        // that started just before may run first, with `/clear` queued behind it. While
        // subagents run, Claude's record stays busy after the clear: then its screen (no turn
        // at work) and the new log (nothing but commands, or a turn over) say it is ready.
        // Still in the old conversation, its turn over: `/clear` was lost, taken into a
        // person's message or dropped (seen live 12-23), and the waiter goes back to waiting.
        let until = Instant::now() + CLEAR_WAIT;
        let mut old_since: Option<Instant> = None;
        loop {
            std::thread::sleep(POLL);
            let s = match ac::find(&d, id) {
                Ok(Some(s)) => s,
                Ok(None) => {
                    take_last();
                    return End::Failed("the session ended after /clear was typed".into());
                }
                Err(_) if Instant::now() < until => continue,
                Err(e) => {
                    take_last();
                    return End::Failed(format!("typed /clear, then cannot list it: {e:#}"));
                }
            };
            let renewed = s.conversation.is_some() && s.conversation != p.conversation;
            if renewed && fresh(&s) {
                break 'clear s;
            }
            if let Some(why) = changed(p, &s, &s.conversation.clone()) {
                take_last();
                return End::Failed(format!("typed /clear, then {why}; no handoff prompt typed"));
            }
            let lost = if renewed {
                None
            } else {
                let log = ac::log_digest(&d, &s, typed_at.borrow().clone(), Some(LOG_ENTRIES)).ok();
                // (Its turn since: one that ran on after `/clear` was typed, or none at all.)
                let whole = ac::log_digest(&d, &s, Some(p.cursor.clone()), Some(LOG_ENTRIES)).ok();
                if !whole.as_ref().is_some_and(|l| ready(&s, l)) {
                    old_since = None;
                } else if old_since.is_none() {
                    old_since = Some(Instant::now());
                }
                if log.as_ref().is_some_and(swallowed) {
                    Some("a person's message took /clear with it")
                } else if old_since.is_some_and(|t| t.elapsed() >= LOST_HOLD) {
                    Some("/clear did nothing")
                } else if Instant::now() >= until {
                    // (Turn after turn there, so no rest to see it by.)
                    Some("no new conversation showed")
                } else {
                    None
                }
            };
            let Some(why) = lost else {
                if Instant::now() < until {
                    continue;
                }
                take_last();
                return End::Failed(format!(
                    "typed /clear, but no new conversation showed within {} s; no handoff prompt \
                 typed (look at the session; send it with `cx resume {id} {}`)",
                    CLEAR_WAIT.as_secs(),
                    sh_quote(&prompt_for(
                        p,
                        transcript.borrow().as_deref(),
                        along.borrow().came.as_deref(),
                        helpers.get()
                    ))
                ));
            };
            if !reopen(id, &p.token) {
                return End::Withdrawn;
            }
            tries += 1;
            if tries >= CLEAR_TRIES {
                return End::Failed(format!("/clear was lost {tries} times: {why}"));
            }
            bound_again = Some(Instant::now());
            idle_since = None;
            last = why.into();
            note_why(why);
            continue 'clear;
        }
    };
    take_last();
    let carried = carried.into_inner();
    let prompt = prompt_for(
        p,
        transcript.borrow().as_deref(),
        along.borrow().came.as_deref(),
        helpers.get(),
    );
    let new = s.conversation.clone();
    record_chain(
        id,
        Cycled {
            from: p.conversation.clone(),
            to: new.clone(),
            history: p.history.clone(),
            transcript: transcript.into_inner(),
            at: transport::now(),
            after: Some(p.cursor.clone()),
            carried: carried.iter().map(|c| c.to_string()).collect(),
            prompt: p.prompt.clone(),
        },
    );
    note(id, &p.token, |p| {
        event(p, "cleared; typing the handoff prompt")
    });
    // 3. The handoff prompt, once, when nobody is at the keyboard: a person typing in the
    // new conversation (or a draft that shows as it goes in) is waited for, within
    // `HANDOFF_WAIT`. Nothing withdraws it now: `/clear` went in. Before it is typed
    // again, the new conversation's log is read: the prompt there went in, and a person's
    // prompt there means it is not typed again. A report's turn (and, when nothing of
    // cx's was typed, another session's message) is waited out, then it is typed.
    let hint = format!("send it: `cx resume {id} {}`", sh_quote(&prompt));
    let base = ac::log_digest(&d, &s, None, Some(1))
        .ok()
        .and_then(|v| v["cursor"].as_str().map(str::to_owned));
    // Whether this try's guard passed (cx typed, or began to), and whether any try's did.
    let sent_now = Cell::new(false);
    let sent_ever = Cell::new(false);
    let guard = || -> Result<()> {
        test_pause();
        let now = match ac::find(&d, id) {
            Ok(Some(now)) => now,
            Ok(None) => {
                *stop.borrow_mut() = Some(End::Failed(
                    "cleared, but the session ended before the handoff prompt".into(),
                ));
                anyhow::bail!("the session ended; nothing sent")
            }
            Err(e) => anyhow::bail!("cannot list it: {e:#}; nothing sent"),
        };
        if let Some(why) = changed(p, &now, &new) {
            *stop.borrow_mut() = Some(End::Failed(format!(
                "cleared, but {why} before the handoff prompt; nothing more typed"
            )));
            anyhow::bail!("{why}; nothing sent");
        }
        anyhow::ensure!(fresh(&now), "{id} is working; nothing sent");
        // The keys follow at once: cx's text may be in the box or the log from here on.
        sent_now.set(true);
        sent_ever.set(true);
        Ok(())
    };
    let until = Instant::now() + HANDOFF_WAIT;
    let mut s = s;
    let mut tries = 0;
    loop {
        sent_now.set(false);
        let view = ac::preview(&d, &s, false).ok();
        // Busy only on subagents (`fresh`): as idle for the safe point.
        let mut at = s.clone();
        if at.activity.as_deref() != Some("idle") && fresh(&s) {
            at.activity = Some("idle".into());
        }
        let last = match ac::safe_point(Cycle::Clear, &at, view.as_ref(), true) {
            Ok(()) => match ac::type_prompt(&d, &at, &prompt, &guard) {
                Ok(()) => return End::Cleared,
                Err(e) => {
                    if let Some(end) = stop.take() {
                        return match end {
                            End::Failed(why) => End::Failed(format!("{why}; {hint}")),
                            end => end,
                        };
                    }
                    let last = format!("{e:#}");
                    let sent = sent_now.get();
                    let log = ac::log_digest(&d, &s, base.clone(), Some(LOG_ENTRIES));
                    match after_failed_try(&e, sent, sent_ever.get(), log, &prompt) {
                        Then::Cleared => return End::Cleared,
                        Then::Fail(why) => return End::Failed(format!("{why}; {hint}")),
                        Then::Again => {}
                    }
                    if sent {
                        tries += 1;
                        if tries >= 3 {
                            return End::Failed(format!(
                                "cleared, but the handoff prompt was not submitted {tries} \
                                 times ({last}); {hint}"
                            ));
                        }
                    }
                    last
                }
            },
            Err(u) => u.why(),
        };
        if Instant::now() >= until {
            return End::Failed(format!(
                "cleared, but the handoff prompt was never typed ({last}); {hint}"
            ));
        }
        std::thread::sleep(POLL);
        s = match ac::find(&d, id) {
            Ok(Some(now)) if changed(p, &now, &new).is_none() => now,
            Ok(_) => {
                return End::Failed(format!(
                    "cleared, but the session changed before the handoff prompt; {hint}"
                ))
            }
            Err(_) => continue,
        };
    }
}

/// What phase 3 does after a try at the handoff prompt failed (and its guard set no end).
#[derive(Debug, PartialEq)]
enum Then {
    Cleared,
    Again,
    Fail(String),
}

/// After a try at the handoff prompt failed with `e`: `sent`, this try's guard passed and
/// cx typed (or began to); `sent_ever`, some try's did; `log`, the new conversation's log
/// since the clear. The prompt found there went in. A person's prompt there means it is
/// not typed again, and so does another session's message once cx's text went into the
/// box (it may have been taken with it); a report's turn, or another session's message
/// while nothing of cx's was typed, is waited out. A log that cannot be read is waited
/// on only when this try typed nothing. A failure that may have left cx's text in the
/// box is not retried.
fn after_failed_try(
    e: &anyhow::Error,
    sent: bool,
    sent_ever: bool,
    log: Result<serde_json::Value, String>,
    prompt: &str,
) -> Then {
    let last = format!("{e:#}");
    match log.as_ref().map(|l| ac::typed_in(l, prompt, sent_ever)) {
        Ok(Some(true)) => return Then::Cleared,
        Ok(Some(false)) => {
            return Then::Fail(format!(
                "cleared, but the handoff prompt was not confirmed ({last}) and the new \
                 conversation went on without it; not typed again"
            ))
        }
        Ok(None) => {}
        Err(_) if !sent => {}
        Err(r) => {
            return Then::Fail(format!(
                "cleared, but the handoff prompt was not confirmed ({last}) and its log \
                 cannot be read ({r}); not typed again"
            ))
        }
    }
    if !retry(e) {
        return Then::Fail(format!(
            "cleared, but the handoff prompt was not submitted ({last})"
        ));
    }
    Then::Again
}

/// How long the waiter looks for a new conversation after a `/clear` it typed was not
/// confirmed, before it takes it as not gone in (assumed: 5 s).
/// Idle this long in the old conversation after `/clear` was submitted: it was lost
/// (assumed: 30 s; a clear took 24 s on a machine at load 100).
const LOST_HOLD: Duration = Duration::from_secs(30);
/// How often `/clear` is typed before the waiter ends as failed.
const CLEAR_TRIES: u32 = 5;
const RENEW_LOOK: Duration = Duration::from_secs(5);

/// Whether session `p` shows a new conversation in the same agent process within `look`.
fn renewed_within(d: &crate::model::Device, p: &Pending, look: Duration) -> bool {
    let end = Instant::now() + look;
    loop {
        if let Ok(Some(s)) = ac::find(d, &p.session) {
            let renewed = s.conversation.is_some() && s.conversation != p.conversation;
            if renewed && changed(p, &s, &s.conversation).is_none() {
                return true;
            }
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

/// A new conversation's log with no turn at work: nothing but commands (its `/clear`),
/// or a turn over.
fn new_quiet(log: &serde_json::Value) -> bool {
    only_commands(log) || ac::turn_over(log)
}
fn only_commands(log: &serde_json::Value) -> bool {
    log["entries"]
        .as_array()
        .is_none_or(|e| e.iter().all(|e| e["kind"] == "command"))
}

/// Whether the old conversation, by its log since `/clear` was typed, took it as part of
/// a prompt: a person's keys were in the box with it.
fn swallowed(log: &serde_json::Value) -> bool {
    log["entries"].as_array().is_some_and(|e| {
        e.iter().any(|e| {
            let text = e["text"].as_str().unwrap_or("").trim();
            e["kind"] == "prompt" && !text.starts_with('<') && text.contains("/clear")
        })
    })
}

/// What a log digest holds, to tell whether anything was logged since an earlier one:
/// its entry count, whether it was cut, and its last entry.
fn log_mark(log: &serde_json::Value) -> String {
    let entries = log["entries"].as_array();
    format!(
        "{}:{}:{}",
        log["truncated"] == true,
        entries.map_or(0, Vec::len),
        entries
            .and_then(|e| e.last())
            .map_or(String::new(), |e| e.to_string())
    )
}

/// One `'…'` shell word.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn save_history(path: &str, text: &str) -> Result<()> {
    save_private(std::path::Path::new(path), text)
}
/// Write a file of a clear's, readable by this user alone, in its session's folder under
/// `HISTORY_DIR`. A `.gitignore` there keeps git from ever taking in what those folders hold,
/// should the state directory stand inside a repository (a home kept in git).
fn save_private(path: &std::path::Path, text: &str) -> Result<()> {
    let dir = path.parent().context("no history directory")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("no history file name")?;
    private_dir(dir)?;
    if let Some(root) = dir.parent().filter(|r| r.ends_with(HISTORY_DIR)) {
        if !root.join(".gitignore").exists() {
            store::atomic_write_quick(root, ".gitignore", b"*\n")?;
        }
    }
    store::atomic_write_quick(dir, name, text.as_bytes())
}

fn record_chain(id: &str, c: Cycled) {
    let saved = (|| -> Result<Vec<String>> {
        let dir = store::ensure()?;
        let _lock = store::private_lock(&dir, LOCK, true)?;
        let mut chain: Chain = store::read_state(CHAIN, CHAIN_LIMIT as u64)
            .context("clear-chain.json is unreadable")?
            .unwrap_or_default();
        let dropped = add_cycle(&mut chain, id, c);
        store::write_state_quick(CHAIN, &chain, CHAIN_LIMIT)?;
        Ok(dropped)
    })();
    drop_old(&store::state_dir().join(HISTORY_DIR), AFTER_KEEP);
    match saved {
        // Histories the chain no longer names go with their entries, and what came in too.
        Ok(dropped) => {
            let root = store::state_dir().join(HISTORY_DIR);
            for h in dropped {
                let h = std::path::PathBuf::from(h);
                if h.starts_with(&root) {
                    let _ = std::fs::remove_file(after_path(&h.display().to_string()));
                    let _ = std::fs::remove_file(h);
                }
            }
        }
        Err(e) => {
            let why = format!("the chain was not recorded: {e:#}");
            let _ = change(|all| {
                if let Some(p) = all.get_mut(id) {
                    event(p, &why);
                }
                Ok(())
            });
        }
    }
}
/// Remove what came in (`after_path`) at clears more than `keep` ago, of every session, also
/// of a waiter that was killed: the new conversation reads it right after its clear.
fn drop_old(root: &std::path::Path, keep: Duration) {
    let list = |dir: &std::path::Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    for f in list(root).flat_map(|s| list(&s.path())) {
        let old = f
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > keep));
        if old && f.file_name().to_string_lossy().ends_with(AFTER_EXT) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}
/// Append a cycle to session `id`'s chain, oldest first, `CHAIN_KEEP` at most per
/// session and `KEEP * 2` sessions (the longest idle go first). The history files of
/// the entries dropped.
fn add_cycle(chain: &mut Chain, id: &str, c: Cycled) -> Vec<String> {
    let mut dropped = Vec::new();
    let list = chain.entry(id.to_owned()).or_default();
    list.push(c);
    let over = list.len().saturating_sub(CHAIN_KEEP);
    dropped.extend(list.drain(..over).map(|c| c.history));
    while chain.len() > KEEP * 2 {
        let oldest = chain
            .iter()
            .min_by_key(|(_, l)| l.last().map_or(0, |c| c.at))
            .map(|(k, _)| k.clone());
        match oldest.and_then(|k| chain.remove(&k)) {
            Some(l) => dropped.extend(l.into_iter().map(|c| c.history)),
            None => break,
        }
    }
    dropped
}

/// The cycles recorded for session `id`, oldest first (for a later History view).
#[allow(dead_code)]
pub fn chain_of(id: &str) -> Vec<Cycled> {
    store::read_state::<Chain>(CHAIN, CHAIN_LIMIT as u64)
        .ok()
        .flatten()
        .and_then(|mut c| c.remove(id))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_clear_a_log_read_that_failed_is_tried_again_and_its_reason_kept() {
        let ms = Duration::from_millis;
        let mut n = 0;
        let got = read_again(Duration::from_secs(20), ms(1), || {
            n += 1;
            if n < 3 {
                Err(format!("busy {n}"))
            } else {
                Ok(n)
            }
        });
        assert_eq!(got, Ok(3));
        let mut n = 0;
        let got: std::result::Result<(), _> = read_again(ms(30), ms(5), || {
            n += 1;
            Err(format!("no log {n}"))
        });
        assert!(n > 1);
        assert_eq!(got, Err(format!("no log {n}")));
    }

    #[test]
    fn self_clear_a_turn_is_over_only_after_settling_and_the_log_or_grace() {
        let s = Duration::from_secs;
        // Idle too briefly, or output just now: not over, whatever the log says.
        assert!(!turn_settled(s(2), true, true));
        assert!(!turn_settled(s(30), false, true));
        // Settled with the last word said: over.
        assert!(turn_settled(SETTLE, true, true));
        // A log that ends in a tool call (or nothing after the request yet): only after
        // the grace.
        assert!(!turn_settled(SETTLE, true, false));
        assert!(turn_settled(SETTLE + TURN_GRACE, true, false));
    }

    /// Each thing said after the request is carried over (seen once, by its key); the
    /// agent's own turn is not.
    #[test]
    fn self_clear_carries_over_what_anyone_said_after_the_request() {
        let digest = |entries: serde_json::Value| serde_json::json!({"entries": entries});
        let own = serde_json::json!([
            {"kind": "tool", "tool": "Bash", "text": "cx clear --self --handoff h.md"},
            {"kind": "result", "tool": "Bash", "text": "{\"pending\":true}"},
            {"kind": "command", "text": "/model"},
            {"kind": "said", "text": "Cycling now."},
        ]);
        assert!(carried_events(&digest(own)).is_empty());
        assert!(carried_events(&digest(serde_json::json!([]))).is_empty());
        for (what, entry) in [
            (
                "a prompt",
                serde_json::json!({"kind": "prompt", "text": "wait, also check X"}),
            ),
            (
                "an answer",
                serde_json::json!({"kind": "result", "tool": "AskUserQuestion", "text": "Red"}),
            ),
            (
                "an interruption",
                serde_json::json!({"kind": "prompt", "text": "(interrupted)"}),
            ),
            (
                "another session",
                serde_json::json!({"kind": "prompt", "text": "(from orch) go on"}),
            ),
            (
                "report",
                serde_json::json!({"kind": "prompt", "text": "  <task-notification>W1 done</task-notification>"}),
            ),
        ] {
            let got = carried_events(&digest(serde_json::json!([
                {"kind": "said", "text": "Cycling now."},
                entry,
            ])));
            assert_eq!(got.len(), 1, "{what}");
            assert!(got[0].1.contains(what), "{what}: {}", got[0].1);
            // Its kind alone: these go into cx's records, and the words may be a password.
            for word in ["also", "Red", "go on", "W1"] {
                assert!(!got[0].1.contains(word), "{}", got[0].1);
            }
        }
        // Two reports are two events; the same one read again has the same key.
        let two = digest(serde_json::json!([
            {"kind": "prompt", "at": "t1", "text": "<task-notification>a"},
            {"kind": "prompt", "at": "t2", "text": "<task-notification>a"},
        ]));
        let keys: HashSet<String> = carried_events(&two).into_iter().map(|e| e.0).collect();
        assert_eq!(keys.len(), 2);
        let again: HashSet<String> = carried_events(&two).into_iter().map(|e| e.0).collect();
        assert_eq!(keys, again);
    }

    /// A person's words hold the clear longer; reports and other sessions' messages do
    /// not.
    #[test]
    fn self_clear_tells_a_persons_words_from_reports() {
        let person = |entry: serde_json::Value| {
            carried_events(&serde_json::json!({ "entries": [entry] }))
                .first()
                .map(|e| e.2)
        };
        for p in [
            serde_json::json!({"kind": "prompt", "text": "why did W2 fail?"}),
            serde_json::json!({"kind": "prompt", "text": "(interrupted)"}),
            serde_json::json!({"kind": "result", "tool": "AskUserQuestion", "text": "Red"}),
        ] {
            assert_eq!(person(p.clone()), Some(true), "{p}");
        }
        for r in [
            serde_json::json!({"kind": "prompt", "text": "<task-notification>W1</task-notification>"}),
            serde_json::json!({"kind": "prompt", "text": "(from orch) go on"}),
        ] {
            assert_eq!(person(r.clone()), Some(false), "{r}");
        }
    }

    /// A log of the old conversation: what stood there at the request, then `lines`. The
    /// request's byte is in the cursor.
    fn old_log(lines: &[&str]) -> (tempfile::TempDir, String, Pending) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c1.jsonl");
        let before = r#"{"type":"user","timestamp":"2026-12-24T05:00:00.000Z","message":{"content":"before the handoff"}}"#;
        std::fs::write(&path, format!("{before}\n{}", lines.join("\n") + "\n")).unwrap();
        let mut p = pending("waiting", 1);
        p.cursor = format!("c1:{}", before.len() + 1);
        p.history = store::state_dir()
            .join("pane-history/cx-1/1-t.txt")
            .display()
            .to_string();
        (dir, path.display().to_string(), p)
    }
    const SAID: &str = r#"{"type":"user","timestamp":"2026-12-24T06:15:00.000Z","origin":{"kind":"human"},"message":{"content":"use the blue one"}}"#;

    /// What reached the old log after the file was written, up to `/clear` taking effect, is
    /// added to it; when it is the first to come, the handoff of a slash command gets the
    /// file's name too. A look that fails, or finds no more, leaves the file as it was.
    #[test]
    fn self_clear_what_came_in_last_is_added() {
        store::isolate_test_state();
        let more = |log: &str, text: &str| {
            use std::io::Write;
            let line = SAID.replace("use the blue one", text);
            let mut f = std::fs::OpenOptions::new().append(true).open(log).unwrap();
            writeln!(f, "{line}").unwrap();
        };
        let h = tempfile::NamedTempFile::new().unwrap();
        for prompt in [None, Some("/goal go on".to_string())] {
            for first in [&[][..], &[SAID]] {
                let (_dir, log, mut p) = old_log(first);
                std::fs::write(h.path(), "# handoff\n").unwrap();
                p.handoff = h.path().display().to_string();
                p.prompt = prompt.clone();
                let file = after_path(&p.history);
                let read = || std::fs::read_to_string(&file).unwrap_or_default();
                let had = take_along(&p, Some(&log), &[], None).unwrap();
                add_note(&p.handoff, had.note.as_deref()).unwrap();
                assert_eq!(last_read(&p, Some(&log), &had, None).unwrap(), None);
                assert_eq!(had.came.is_some(), !first.is_empty());
                more(&log, "and in time for noon");
                let got = last_read(&p, Some(&log), &had, None).unwrap().unwrap();
                assert_eq!(got.came.as_deref(), file.to_str());
                assert!(read().contains("> and in time for noon\n"));
                assert_eq!(read().contains("use the blue one"), !first.is_empty());
                let handoff = std::fs::read_to_string(h.path()).unwrap();
                assert_eq!(handoff.contains(file.to_str().unwrap()), prompt.is_some());
                assert_eq!(
                    handoff.matches(NOTE_START).count(),
                    usize::from(prompt.is_some())
                );
                let was = read();
                assert!(last_read(&p, None, &got, None).is_err());
                assert_eq!(read(), was);
                // The handoff cannot take the line that names the file: the error does.
                if prompt.is_some() && first.is_empty() {
                    std::fs::write(h.path(), "\0").unwrap();
                    let e = format!("{:#}", last_read(&p, Some(&log), &had, None).unwrap_err());
                    assert!(e.contains(file.to_str().unwrap()), "{e}");
                    assert_eq!(read(), was);
                }
                std::fs::remove_file(&file).unwrap();
            }
        }
    }

    /// Files on what came in go after `AFTER_KEEP`, of every session; histories and newer
    /// ones stay.
    #[test]
    fn self_clear_old_files_on_what_came_in_go() {
        let root = tempfile::tempdir().unwrap();
        let day = Duration::from_secs(24 * 3600);
        let now = std::time::SystemTime::now();
        let make = |name: &str, age: Duration| {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let f = std::fs::File::create(&path).unwrap();
            f.set_modified(now - age).unwrap();
            path
        };
        let old = make("cx-1/1-t.after.md", 8 * day);
        let kept = [
            make("cx-1/2-t.after.md", 6 * day),
            make("cx-1/1-t.txt", 90 * day),
            make(".gitignore", 90 * day),
        ];
        drop_old(root.path(), AFTER_KEEP);
        assert!(!old.exists() && kept.iter().all(|p| p.exists()));
    }

    /// What came in goes into the private file, whatever prompt follows, and none of it into
    /// the handoff: there a slash command gets one line naming the file and the old log.
    #[test]
    fn self_clear_what_came_in_goes_into_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        store::isolate_test_state();
        let goal = Some("/goal Continue from the handoff at /h.md. Done when x.".to_string());
        let own = Some("Go on from /h.md.".to_string());
        // Nothing came: no file, and a line only for the slash command.
        let (_dir, log, mut p) = old_log(&[]);
        let file = after_path(&p.history);
        for prompt in [None, own.clone(), goal.clone()] {
            p.prompt = prompt;
            let got = take_along(&p, Some(&log), &[], None).unwrap();
            assert!(got.came.is_none() && !file.exists());
            assert_eq!(got.note.is_some(), p.prompt == goal, "{:?}", got.note);
            let line = got.note.unwrap_or_default();
            assert!(line.is_empty() || line.contains(&format!("conversation is {log}: search it")));
        }
        let (_dir, log, mut p) = old_log(&[SAID]);
        for prompt in [None, own, goal.clone()] {
            p.prompt = prompt;
            let got = take_along(&p, Some(&log), &["a prompt"], None).unwrap();
            assert_eq!(got.came.as_deref(), file.to_str());
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                text.contains("The user\n\n> use the blue one\n") && !text.contains("before the")
            );
            assert_eq!(got.note.is_some(), p.prompt == goal);
            if let Some(note) = got.note {
                assert!(
                    note.contains(&format!("read {} too", file.display())),
                    "{note}"
                );
                assert!(
                    !note.contains("blue") && note.lines().count() == 3,
                    "{note}"
                );
            }
            // Read to the log's end: anything after that is new.
            assert_eq!(
                got.read,
                Some((log.clone(), std::fs::metadata(&log).unwrap().len()))
            );
        }
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        // An earlier try's file does not outlive a look that finds nothing.
        std::fs::write(&log, "").unwrap();
        p.cursor = "c1:0".into();
        assert_eq!(take_along(&p, Some(&log), &[], None).unwrap().came, None);
        assert!(!file.exists());
        // Its text cannot be had, or has a form cx does not know: that something came, and
        // where, is still said.
        let seen = ["a prompt", "a prompt"];
        take_along(&p, None, &seen, None).unwrap();
        let lost = std::fs::read_to_string(&file).unwrap();
        assert!(lost.contains("came in (a prompt), but") && lost.contains("conversation c1"));
        for (line, says) in [
            (r#"{"type":"new-kind","n":1}"#, "came in (a prompt), but"),
            (r#"{"type":"new-kind","text":"x"}"#, "not make out 1 entry"),
        ] {
            let (_dir, log, p) = old_log(&[line]);
            take_along(&p, Some(&log), &seen, None).unwrap();
            let odd = std::fs::read_to_string(&file).unwrap();
            assert!(odd.contains(says) && odd.contains(&log), "{odd}");
            assert!(odd.starts_with("# What came in"));
        }
        // A file that cannot be written: an error, so nothing is cleared away from it.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(take_along(&p, Some(&log), &seen, None).is_err());
    }

    /// Git never takes in what cx keeps of a clear, also in a home that is a repository.
    #[test]
    fn self_clear_files_stay_out_of_git() {
        store::isolate_test_state();
        let (_dir, log, p) = old_log(&[SAID]);
        take_along(&p, Some(&log), &[], None).unwrap();
        save_history(&p.history, "the pane").unwrap();
        let repo = store::state_dir();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        std::fs::write(repo.join("other"), "x").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        assert_eq!(git(&["ls-files"]), "other\n");
    }

    /// The check inside the guard reads only what is new, and sees also what the digest
    /// (`log_mark`) leaves out: a message queued while a turn ran.
    #[test]
    fn self_clear_nothing_that_came_since_is_missed() {
        use std::io::Write;
        store::isolate_test_state();
        let (_dir, log, p) = old_log(&[SAID]);
        let along = take_along(&p, Some(&log), &[], None).unwrap();
        let add = |line: &str| {
            let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
            writeln!(f, "{line}").unwrap();
        };
        assert!(nothing_since(&along.read).is_ok());
        add(r#"{"type":"file-history-snapshot"}"#);
        add(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}]}}"#);
        assert!(nothing_since(&along.read).is_ok());
        add(
            r#"{"type":"attachment","attachment":{"type":"queued_command","prompt":"wait","origin":{"kind":"human"}}}"#,
        );
        assert!(nothing_since(&along.read).is_err());
        assert!(nothing_since(&None).is_ok());
    }

    /// A handoff with nothing to read in it (what a power cut can leave) is no handoff.
    #[test]
    fn self_clear_refuses_a_handoff_without_text() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("h.md");
        for (text, good) in [
            ("", false),
            (" \n\t", false),
            ("\0\0\0\0", false),
            ("\0\0\n", false),
            ("# go", true),
            ("\0\0go", true),
            ("继续", true),
        ] {
            std::fs::write(&h, text).unwrap();
            assert_eq!(ac::has_text(&h), good, "{text:?}");
            assert_eq!(
                add_note(h.to_str().unwrap(), None).is_ok(),
                good,
                "{text:?}"
            );
        }
        assert!(!ac::has_text(dir.path()) && !ac::has_text(&dir.path().join("none")));
    }

    /// Written again, the note replaces itself, so a handoff used for clear after clear does
    /// not grow; the agent's own text around it is kept.
    #[test]
    fn self_clear_note_is_added_once_and_keeps_the_agents_text() {
        let line = |c: &str| {
            let mut p = pending("waiting", 1);
            p.prompt = Some("/goal go".into());
            handoff_note(
                &p,
                Some(&format!("/p/{c}.jsonl")),
                Some(&format!("/s/{c}.after.md")),
            )
            .unwrap()
        };
        let (old, went) = (line("c0"), line("c1"));
        let h = "# handoff\nnext: finish\n";
        assert_eq!(with_note(h, None), h, "nothing to say: as it was");
        let once = with_note(h, Some(&old));
        assert_eq!(once, format!("{h}\n{old}"));
        assert_eq!(with_note(&once, Some(&went)), format!("{h}\n{went}"));
        assert_eq!(with_note(&once, None), h);
        let mut again = once.clone();
        for i in 0..20 {
            again = with_note(&again, Some(&line(&format!("c{}", i % 10))));
            assert_eq!(again.len(), once.len());
        }
        // The agent edited the handoff after an earlier note: its text stays.
        let edited = format!("{once}\nmore from the agent\n");
        let again = with_note(&edited, Some(&went));
        assert!(again.contains("more from the agent") && again.matches(NOTE_START).count() == 1);
        // A start marker without its end is the agent's text: kept, the note added.
        let open = format!("{h}{NOTE_START}\nmine\n");
        assert!(with_note(&open, Some(&went)).contains("mine\n\n"));
        // An unclosed start the agent wrote before a real note: only the note goes.
        let both = format!("{h}{NOTE_START}\nmine, kept\n\n{old}more of mine\n");
        let replaced = with_note(&both, Some(&went));
        assert!(
            replaced.starts_with(&format!("{h}{NOTE_START}\nmine, kept\n"))
                && replaced.contains("more of mine")
                && replaced.ends_with(&went)
                && !replaced.contains("/p/c0.jsonl"),
            "{replaced}"
        );
        assert_eq!(
            without_note(&both),
            format!("{h}{NOTE_START}\nmine, kept\nmore of mine\n")
        );
        // An end marker with no start before it is the agent's too.
        let stray = format!("{h}{NOTE_END}\n");
        assert_eq!(without_note(&stray), stray);
        // An unreadable or empty handoff is an error (the waiter then clears nothing),
        // also when there is nothing to add.
        for note in [None, Some(went.as_str())] {
            assert!(add_note("/nonexistent/cx-h.md", note).is_err());
            let empty = tempfile::NamedTempFile::new().unwrap();
            assert!(add_note(empty.path().to_str().unwrap(), note).is_err());
        }
    }

    /// The note goes into the handoff only once the record says `clearing`: a request
    /// cancelled (or replaced) by then leaves the handoff as it was. The file is replaced
    /// whole, its mode kept and a symlink kept pointing at it; a handoff that cannot take
    /// the note ends the waiter Failed with the file untouched.
    #[test]
    fn self_clear_note_goes_in_only_once_clearing_is_recorded() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        store::isolate_test_state();
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("handoff.md");
        let path = h.to_str().unwrap();
        let orig = "# handoff\nnext: finish\n";
        std::fs::write(&h, orig).unwrap();
        std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o640)).unwrap();
        let set = |state: &str| {
            change(|all| {
                all.insert("cx-1".into(), pending(state, 1));
                Ok(())
            })
            .unwrap()
        };
        let state = || read_waiters().unwrap()["cx-1"].state.clone();
        let read = || std::fs::read_to_string(&h).unwrap();
        let note = format!("{NOTE_START}\nthe note\n{NOTE_END}\n");
        for gone in ["cancelled", "cleared"] {
            set(gone);
            assert_eq!(
                begin_clear("cx-1", "t1", path, Some(&note)),
                Err(End::Withdrawn),
                "{gone}"
            );
            assert_eq!(read(), orig);
            assert_eq!(state(), gone);
        }
        set("waiting");
        assert_eq!(
            begin_clear("cx-2", "t1", path, Some(&note)),
            Err(End::Withdrawn),
            "another session's record"
        );
        assert_eq!(
            begin_clear("cx-1", "t9", path, Some(&note)),
            Err(End::Withdrawn)
        );
        assert_eq!(read(), orig);
        assert_eq!(begin_clear("cx-1", "t1", path, Some(&note)), Ok(None));
        assert_eq!(state(), "clearing");
        let text = read();
        assert!(text.starts_with(orig) && text.ends_with(&note));
        let mode = std::fs::metadata(&h).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "no temporary left behind");
        // The agent wrote more meanwhile; the clear did not happen: its text stays.
        std::fs::write(&h, format!("{text}late words\n")).unwrap();
        take_note(path, Some(&note), None).unwrap();
        assert_eq!(read(), format!("{orig}late words\n"));
        // A symlinked handoff: its target takes the note, the link stays a link.
        let link = dir.path().join("link.md");
        symlink(&h, &link).unwrap();
        add_note(link.to_str().unwrap(), Some(&note)).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(read().ends_with(&note));
        take_note(link.to_str().unwrap(), Some(&note), None).unwrap();
        // A handoff that is gone, or whose folder takes no new file: Failed, untouched.
        set("waiting");
        let missing = dir.path().join("gone.md");
        let e = begin_clear("cx-1", "t1", missing.to_str().unwrap(), Some(&note));
        assert!(
            matches!(&e, Err(End::Failed(w)) if w.contains("cannot use the handoff")),
            "{e:?}"
        );
        // (root writes into a read-only folder anyway: that half needs a plain user.)
        if unsafe { libc::geteuid() } != 0 {
            set("waiting");
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
            let e = begin_clear("cx-1", "t1", path, Some(&note));
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(
                matches!(&e, Err(End::Failed(w)) if w.contains("must be writable")),
                "{e:?}"
            );
            assert_eq!(read(), format!("{orig}late words\n"));
        }
    }

    /// The temporary has the handoff's mode before it is renamed over it (a failure
    /// after the rename can never leave the handoff 0600); someone writing the handoff
    /// while cx edits it is not overwritten: the edit is redone on their text.
    #[test]
    fn self_clear_handoff_edit_keeps_mode_and_concurrent_writes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("h.md");
        let path = h.to_str().unwrap();
        std::fs::write(&h, "# handoff\n").unwrap();
        std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o644)).unwrap();
        let seen = Cell::new(0);
        let wrote = edit_handoff_with(
            path,
            |t| Some(format!("{t}cx\n")),
            |tmp| {
                let mode = std::fs::metadata(tmp).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o644, "the temporary has the handoff's mode");
                // The agent writes the handoff once, between cx's read and its rename.
                if seen.replace(seen.get() + 1) == 0 {
                    std::fs::write(&h, "# handoff\nthe agent's line\n").unwrap();
                }
            },
        )
        .unwrap();
        assert!(wrote);
        assert_eq!(
            std::fs::read_to_string(&h).unwrap(),
            "# handoff\nthe agent's line\ncx\n"
        );
        assert_eq!(seen.get(), 2, "redone once on the new text");
        // Someone who keeps writing: cx gives up, their text stands, no temporary left.
        let e = edit_handoff_with(
            path,
            |t| Some(format!("{t}cx\n")),
            |_| std::fs::write(&h, format!("{}", seen.replace(seen.get() + 1))).unwrap(),
        );
        assert!(e.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(!std::fs::read_to_string(&h).unwrap().contains("cx"));
    }

    /// A temporary left behind by a killed waiter (any name a waiter with this pid could
    /// have used) never blocks the edit, and is never written over.
    #[test]
    fn self_clear_handoff_edit_survives_a_leftover_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("h.md");
        std::fs::write(&h, "# handoff\n").unwrap();
        let stale = dir
            .path()
            .join(format!(".h.md.cx-note.{}.tmp", std::process::id()));
        std::fs::write(&stale, "left by a killed waiter").unwrap();
        let wrote = edit_handoff(h.to_str().unwrap(), |t| Some(format!("{t}cx\n"))).unwrap();
        assert!(wrote);
        assert_eq!(std::fs::read_to_string(&h).unwrap(), "# handoff\ncx\n");
        assert_eq!(
            std::fs::read_to_string(&stale).unwrap(),
            "left by a killed waiter"
        );
    }

    /// The waiter takes out only the note it wrote, and puts back the one it replaced: a
    /// note from an earlier cycle that the agent kept in a reused handoff stays when this
    /// waiter wrote nothing (a cancel before its note), and comes back when it did.
    #[test]
    fn self_clear_takes_out_only_its_own_note() {
        store::isolate_test_state();
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("h.md");
        let path = h.to_str().unwrap();
        let history = store::state_dir().join("pane-history/cx-1/1-t.txt");
        let history = history.display().to_string();
        let old = format!("{NOTE_START}\nan earlier cycle's\n{NOTE_END}\n");
        let kept = format!("# handoff\n\n{old}");
        let set = |state: &str| {
            change(|all| {
                all.insert("cx-1".into(), pending(state, 1));
                Ok(())
            })
            .unwrap()
        };
        let read = || std::fs::read_to_string(&h).unwrap();
        let ours = format!("{NOTE_START}\nthis cycle's\n{NOTE_END}\n");
        // Cancelled before the note: nothing of the handoff is touched at the end.
        std::fs::write(&h, &kept).unwrap();
        set("cancelled");
        let back = NoteBack::new(path, &history);
        assert_eq!(back.begin("cx-1", "t1", Some(&ours)), Err(End::Withdrawn));
        drop(back);
        assert_eq!(read(), kept);
        // Written twice (a /clear try that did not go in), then the waiter ends: the
        // earlier cycle's note is back, the agent's later text kept.
        set("waiting");
        let back = NoteBack::new(path, &history);
        back.begin("cx-1", "t1", Some(&ours)).unwrap();
        assert!(read().ends_with(&ours) && !read().contains("an earlier cycle's"));
        set("waiting");
        let ours2 = ours.replace("this cycle's", "this cycle's, again");
        back.begin("cx-1", "t1", Some(&ours2)).unwrap();
        std::fs::write(&h, read().replace("# handoff\n", "# handoff\nmore\n")).unwrap();
        drop(back);
        assert_eq!(read(), format!("# handoff\nmore\n\n{old}"));
        // Kept once /clear went in (or may have).
        set("waiting");
        let back = NoteBack::new(path, &history);
        back.begin("cx-1", "t1", Some(&ours)).unwrap();
        back.keep();
        drop(back);
        assert!(read().ends_with(&ours));
        // The file on what came in goes with the waiter, unless `/clear` went in.
        let file = after_path(&history);
        for kept in [false, true] {
            let back = NoteBack::new(path, &history);
            save_private(&file, "x").unwrap();
            if kept {
                back.keep();
            }
            drop(back);
            assert_eq!(file.exists(), kept);
        }
        // Nothing came: the handoff is as the agent left it, whatever becomes of the clear.
        set("waiting");
        std::fs::write(&h, "# handoff\n").unwrap();
        let back = NoteBack::new(path, &history);
        back.begin("cx-1", "t1", None).unwrap();
        assert_eq!(read(), "# handoff\n");
        drop(back);
        assert_eq!(read(), "# handoff\n");
        // An earlier cycle's note taken out for that is put back, and cx's own edit is not
        // taken for the agent's.
        set("waiting");
        std::fs::write(&h, &kept).unwrap();
        let back = NoteBack::new(path, &history);
        let edited = back.edited();
        back.begin("cx-1", "t1", None).unwrap();
        assert!(!read().contains("an earlier cycle's"));
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        std::fs::File::open(&h)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(back.edited(), edited);
        drop(back);
        assert_eq!(read(), kept);
        // A note that is not this waiter's (the agent rewrote it) stays.
        set("waiting");
        std::fs::write(&h, &kept).unwrap();
        let back = NoteBack::new(path, &history);
        back.begin("cx-1", "t1", Some(&ours)).unwrap();
        std::fs::write(&h, format!("# handoff\n\n{NOTE_START}\nmine\n{NOTE_END}\n")).unwrap();
        drop(back);
        assert!(read().contains("\nmine\n"));
    }

    /// `/clear` inside a prompt logged after it was typed was lost to it; the command
    /// itself, a report's words or a person's own talk without it are not that.
    #[test]
    fn self_clear_swallowed_by_a_message() {
        let log =
            |kind: &str, text: &str| serde_json::json!({"entries": [{"kind": kind, "text": text}]});
        assert!(swallowed(&log(
            "prompt",
            "interact with the light well/clear"
        )));
        assert!(swallowed(&log("prompt", "/clearwhy does it wait")));
        assert!(!swallowed(&log("command", "/clear")));
        assert!(!swallowed(&log(
            "prompt",
            "<task-notification>/clear</task-notification>"
        )));
        assert!(!swallowed(&log("said", "typed /clear")));
        assert!(!swallowed(&log("prompt", "go on")));
        assert!(!swallowed(&serde_json::json!({})));
        assert!(only_commands(&log("command", "/clear")));
        assert!(!only_commands(&log("prompt", "go on")));
    }

    /// After a failed try at the handoff prompt: a person's draft refused before any key
    /// (nothing of cx's typed) is waited out even with another session's message in the
    /// new log; once cx's text went in, that message means it is not typed again; a
    /// person's prompt always does; the prompt found means it went in.
    #[test]
    fn self_clear_handoff_prompt_after_a_failed_try() {
        let prompt = "Read /h.md and continue from it.";
        let peer = serde_json::json!({"entries": [
            {"kind": "command", "text": "/clear"},
            {"kind": "prompt", "text": "(from w1) done"},
            {"kind": "said", "text": "ok"},
        ]});
        let draft = anyhow::Error::from(NotSubmitted {
            why: "cx-1 has a draft in its input box; nothing typed".into(),
            draft_left: false,
        });
        assert_eq!(
            after_failed_try(&draft, false, false, Ok(peer.clone()), prompt),
            Then::Again
        );
        let cleared = anyhow::Error::from(NotSubmitted {
            why: "not submitted; cx cleared its own text from the box.".into(),
            draft_left: false,
        });
        assert!(matches!(
            after_failed_try(&cleared, true, true, Ok(peer.clone()), prompt),
            Then::Fail(w) if w.contains("went on without it")
        ));
        // An earlier try typed: a peer message counts though this try typed nothing.
        assert!(matches!(
            after_failed_try(&draft, false, true, Ok(peer), prompt),
            Then::Fail(_)
        ));
        let person = serde_json::json!({"entries": [{"kind": "prompt", "text": "hi"}]});
        assert!(matches!(
            after_failed_try(&draft, false, false, Ok(person), prompt),
            Then::Fail(_)
        ));
        let went = serde_json::json!({"entries": [{"kind": "prompt", "text": prompt}]});
        assert_eq!(
            after_failed_try(&cleared, true, true, Ok(went), prompt),
            Then::Cleared
        );
        // An unreadable log: waited on only when this try typed nothing.
        assert_eq!(
            after_failed_try(&draft, false, false, Err("x".into()), prompt),
            Then::Again
        );
        assert!(matches!(
            after_failed_try(&cleared, true, true, Err("x".into()), prompt),
            Then::Fail(_)
        ));
        let left = anyhow::Error::from(NotSubmitted {
            why: "left there".into(),
            draft_left: true,
        });
        let quiet = serde_json::json!({"entries": []});
        assert!(matches!(
            after_failed_try(&left, true, true, Ok(quiet), prompt),
            Then::Fail(w) if w.contains("not submitted")
        ));
    }

    /// A new entry, a cut read or a different last entry changes the mark; the same log
    /// read again does not.
    #[test]
    fn self_clear_log_mark_changes_only_with_new_entries() {
        let log = |entries: serde_json::Value, truncated: bool| serde_json::json!({"entries": entries, "truncated": truncated, "cursor": "c:1"});
        let a = log(serde_json::json!([{"kind": "said", "text": "x"}]), false);
        let mut moved = a.clone();
        moved["cursor"] = "c:99".into();
        assert_eq!(
            log_mark(&a),
            log_mark(&moved),
            "bookkeeping lines are not entries"
        );
        for other in [
            log(
                serde_json::json!([{"kind": "said", "text": "x"}, {"kind": "said", "text": "y"}]),
                false,
            ),
            log(serde_json::json!([{"kind": "said", "text": "y"}]), false),
            log(serde_json::json!([{"kind": "said", "text": "x"}]), true),
        ] {
            assert_ne!(log_mark(&a), log_mark(&other));
        }
    }

    /// After its own clear while subagents run, a busy Claude is ready only when its new
    /// log shows no turn at work.
    #[test]
    fn self_clear_new_conversation_is_quiet_only_between_turns() {
        let log = |e: serde_json::Value| serde_json::json!({ "entries": e });
        assert!(new_quiet(&log(serde_json::json!([]))));
        assert!(new_quiet(&log(
            serde_json::json!([{"kind": "command", "text": "/clear"}])
        )));
        assert!(new_quiet(&log(serde_json::json!([
            {"kind": "command", "text": "/clear"},
            {"kind": "prompt", "text": "<task-notification>x"},
            {"kind": "said", "text": "noted"},
        ]))));
        for busy in [
            serde_json::json!([{"kind": "prompt", "text": "<task-notification>x"}]),
            serde_json::json!([{"kind": "prompt", "text": "p"}, {"kind": "tool", "text": "t", "pending": true}]),
            serde_json::json!([{"kind": "said", "text": "a"}, {"kind": "tool", "text": "t", "pending": true}, {"kind": "said", "text": "b"}]),
        ] {
            assert!(!new_quiet(&log(busy.clone())), "{busy}");
        }
    }

    fn pending(state: &str, since: u64) -> Pending {
        Pending {
            token: format!("t{since}"),
            session: format!("cx-{since}"),
            pid: 1,
            started: "1".into(),
            boot_id: "b".into(),
            terminal: None,
            pane: "%1".into(),
            provider: "claude".into(),
            process: Some((7, "70".into())),
            conversation: Some("c1".into()),
            cursor: "c1:10".into(),
            handoff: "/h".into(),
            prompt: None,
            history: "/x".into(),
            since,
            deadline: since + 1,
            waiter: None,
            state: state.into(),
            cancel_asked: false,
            why: None,
            events: Vec::new(),
        }
    }

    #[test]
    fn self_clear_records_drop_the_oldest_finished_never_a_waiting_one() {
        let mut all: Waiters = BTreeMap::new();
        for (i, state) in ["waiting", "cleared", "failed", "clearing", "gave-up"]
            .iter()
            .enumerate()
        {
            let p = pending(state, i as u64);
            all.insert(p.session.clone(), p);
        }
        prune(&mut all, 3);
        let kept: Vec<&str> = all.values().map(|p| p.state.as_str()).collect();
        assert_eq!(kept, ["waiting", "clearing", "gave-up"]);
        prune(&mut all, 1);
        assert_eq!(all.len(), 2, "records at work are never dropped");
    }

    /// A cancel withdraws only a waiting clear; from the first key of `/clear` on it is
    /// too late, and one that came while clearing is noted (if `/clear` did not go in
    /// after all, the waiter ends cancelled).
    #[test]
    fn self_clear_cancel_is_too_late_once_clear_is_typed() {
        let mut all: Waiters = BTreeMap::new();
        for (i, state) in ["waiting", "clearing", "cleared", "gave-up"]
            .iter()
            .enumerate()
        {
            let p = pending(state, i as u64);
            all.insert(p.session.clone(), p);
        }
        let p = withdraw(&mut all, "cx-0").unwrap();
        assert_eq!(p.state, "cancelled");
        assert_eq!(all["cx-0"].state, "cancelled");
        let e = withdraw(&mut all, "cx-1").unwrap_err().to_string();
        assert!(e.contains("too late"), "{e}");
        assert_eq!(
            all["cx-1"].state, "clearing",
            "the record goes on, never 'waiting'"
        );
        assert!(all["cx-1"].cancel_asked);
        let e = withdraw(&mut all, "cx-2").unwrap_err().to_string();
        assert!(
            e.contains("too late") && e.contains("already cleared"),
            "{e}"
        );
        assert_eq!(all["cx-2"].state, "cleared");
        let e = withdraw(&mut all, "cx-3").unwrap_err().to_string();
        assert!(e.contains("no self-clear") && e.contains("gave-up"), "{e}");
        assert!(withdraw(&mut all, "cx-9").is_err());
        assert_eq!(
            all["cx-0"].state, "cancelled",
            "a second cancel changes nothing"
        );
        assert!(withdraw(&mut all, "cx-0").is_err());
    }

    /// A failed typing is tried again (within the phase's bound) only when nothing of cx's
    /// is in the box and nothing was taken: in both the clear and the handoff prompt.
    #[test]
    fn self_clear_types_again_only_when_nothing_went_in() {
        let not = |draft_left| {
            anyhow::Error::from(NotSubmitted {
                why: "x".into(),
                draft_left,
            })
        };
        assert!(
            retry(&not(false)),
            "a draft refused before typing, or cx's text cleared"
        );
        assert!(!retry(&not(true)), "cx's own text may be in the box");
        assert!(retry(&anyhow::anyhow!(
            "someone typed into cx-1 2 s ago (waited 30 s): ...; nothing sent"
        )));
        assert!(retry(&anyhow::anyhow!(
            "cx-1 is working again; nothing sent"
        )));
        assert!(!retry(&anyhow::anyhow!("the session shows no pane")));
    }

    /// cx's own prompt: the file on what came in only when there is one, the helpers only
    /// when some ran, the old transcript when it is known; short enough to be seen whole in
    /// the box.
    #[test]
    fn self_clear_prompt_says_only_what_holds() {
        let mut p = pending("waiting", 1);
        p.handoff = "/h.md".into();
        let t = Some("/p/c1.jsonl");
        let c = Some("/s/1.after.md");
        let read =
            "Read /h.md and continue from it. Open it with the Read tool and read to its end.";
        let too =
            " Then read /s/1.after.md the same way: it is what came in after the handoff was \
                   written, and wins where the two differ.";
        let old = " The previous conversation is /p/c1.jsonl: search it when you need something \
                   the handoff lacks (an exact command, a helper's report, the user's wording), \
                   don't read it through.";
        assert_eq!(prompt_for(&p, t, None, None), format!("{read}{old}"));
        assert_eq!(prompt_for(&p, None, None, None), read);
        assert_eq!(
            prompt_for(&p, Some("/p/\nc1"), None, None),
            read,
            "a path with control characters is not typed"
        );
        assert_eq!(prompt_for(&p, t, c, None), format!("{read}{too}{old}"));
        for (helpers, say) in [
            (
                Some(1),
                "The helper running at the clear still runs and reports to you",
            ),
            (
                Some(3),
                "The 3 helpers running at the clear still run and report to you",
            ),
            (
                None,
                "Helpers running at the clear still run and report to you",
            ),
        ] {
            assert_eq!(
                prompt_for(&p, t, c, Some(helpers)),
                format!("{read}{too} {say}; finished ones can't be messaged.{old}")
            );
        }
        // Another agent has no Read tool.
        p.provider = "codex".into();
        assert_eq!(
            prompt_for(&p, None, None, None),
            "Read /h.md and continue from it."
        );
        // With paths as long as real ones get (assumed: the handoff's and the log's 230
        // bytes together, over the longest of 257 clears; cx's own as it is under a home of
        // 12) it is still seen whole, the transcript's use said in fewer words.
        p.provider = "claude".into();
        p.handoff = format!("/{}.md", "h".repeat(96));
        let t = format!("/{}.jsonl", "p".repeat(124));
        let id = format!("cx-{}", "a".repeat(64));
        let c = format!(
            "/home/person/.local/state/cx/pane-history/{id}/1798101900-d17f632048afb.after.md"
        );
        let got = prompt_for(&p, Some(&t), Some(&c), Some(Some(12)));
        assert!(got.len() <= ac::PROMPT_SHOWN, "{}", got.len());
        assert!(got.ends_with("don't read it through."));
    }

    /// The caller's own prompt stays: a slash command as given, another with where the old
    /// transcript is and, when there is one, the file on what came in.
    #[test]
    fn self_clear_callers_prompt_stays() {
        let mut p = pending("waiting", 1);
        let t = Some("/p/c1.jsonl");
        let c = Some("/s/1.after.md");
        let goal = "/goal Continue from the handoff at /h.md. Done when x.";
        p.prompt = Some(goal.into());
        assert_eq!(prompt_for(&p, t, c, Some(Some(2))), goal);
        p.prompt = Some("Go on from /h.md.".into());
        let old = "Go on from /h.md. The previous conversation's transcript is /p/c1.jsonl.";
        assert_eq!(prompt_for(&p, t, None, Some(Some(2))), old);
        assert_eq!(
            prompt_for(&p, t, c, None),
            format!(
                "{old} What came in after the handoff was written is in /s/1.after.md: read it to \
                 its end too; where the two differ, it wins."
            )
        );
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn self_clear_chain_keeps_each_sessions_cycles_in_order_and_bounded() {
        let mut chain: Chain = BTreeMap::new();
        let mut dropped = Vec::new();
        for at in 0..(CHAIN_KEEP as u64 + 3) {
            let c = Cycled {
                from: Some(format!("c{at}")),
                to: Some(format!("c{}", at + 1)),
                history: format!("/h/{at}"),
                transcript: None,
                at,
                after: None,
                carried: Vec::new(),
                prompt: None,
            };
            dropped.extend(add_cycle(&mut chain, "cx-a", c));
        }
        let list = &chain["cx-a"];
        assert_eq!(list.len(), CHAIN_KEEP);
        assert_eq!(list[0].at, 3, "the oldest go first");
        assert!(
            list.windows(2).all(|w| w[0].to == w[1].from),
            "a chain, in order"
        );
        assert_eq!(
            dropped,
            ["/h/0", "/h/1", "/h/2"],
            "their histories go with them"
        );
    }

    #[test]
    fn self_clear_history_paths_take_only_session_ids() {
        assert!(history_path("cx-0a1b", 5, "t").is_ok());
        for bad in ["", "../x", "cx/a", "a b"] {
            assert!(history_path(bad, 5, "t").is_err(), "{bad}");
        }
    }

    /// The waiter types into nothing but the agent and conversation that asked.
    #[test]
    fn self_clear_changed_sees_any_other_process_agent_or_conversation() {
        let p = pending("waiting", 1);
        let base: Session = serde_json::from_value(serde_json::json!({
            "id": "cx-1", "name": "n", "directory": "/", "provider": "claude", "host": "h",
            "account": "a", "pid": 1, "started": "1", "boot_id": "b", "external": false,
            "process": {"pid": 7, "start_ticks": "70", "native_id": null},
            "conversation": "c1",
        }))
        .unwrap();
        let c1 = Some("c1".to_string());
        assert_eq!(changed(&p, &base, &c1), None);
        type Change = Box<dyn Fn(&mut Session)>;
        let cases: Vec<(&str, Change)> = vec![
            ("process", Box::new(|s| s.pid = 2)),
            ("handed off", Box::new(|s| s.successor = Some("x".into()))),
            ("agent", Box::new(|s| s.provider = "shell".into())),
            ("agent", Box::new(|s| s.process = None)),
            (
                "agent",
                Box::new(|s| s.process.as_mut().unwrap().start_ticks = "71".into()),
            ),
            (
                "conversation",
                Box::new(|s| s.conversation = Some("c2".into())),
            ),
            ("conversation", Box::new(|s| s.conversation = None)),
        ];
        for (what, f) in cases {
            let mut s = base.clone();
            f(&mut s);
            let why = changed(&p, &s, &c1).unwrap_or_default();
            assert!(why.contains(what), "{what}: {why}");
        }
        // After its own /clear, the new conversation is the expected one.
        let mut s = base.clone();
        s.conversation = Some("c2".into());
        assert_eq!(changed(&p, &s, &Some("c2".into())), None);
    }
}
