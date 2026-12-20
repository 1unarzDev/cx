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
//! started is over and the log is quiet again, records it ("carried over"), and the new
//! conversation is told to read the old transcript from where the request was made,
//! since the handoff does not hold it. Right before the first key of `/clear`, after any
//! wait for a person at the keyboard (`type_prompt`'s guard), it checks again that
//! nothing new was logged; from then on the record says `clearing` and a cancel is too
//! late.
//! Then it saves the pane's history (a `/clear` wipes tmux's history too), types the
//! agent's `/clear`, confirms the new conversation, records the chain (`clear-chain.json`:
//! per session, each old and new conversation with its saved history, oldest first), and
//! submits once the prompt to read the handoff (and where the old transcript is), or the
//! caller's own `--prompt`. Without a safe point within `SAFE_WAIT` it gives up having
//! typed nothing. `cx clear --self --status` prints the record.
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
/// After the clear, how long the handoff prompt may wait for a person at the keyboard
/// (assumed: 10 min), before the waiter records that it was not typed.
const HANDOFF_WAIT: Duration = Duration::from_secs(10 * 60);
/// Idle (by its own report) this long in a row before a turn counts as over: Claude can
/// report idle for a moment between a tool's result and its next step.
const SETTLE: Duration = Duration::from_secs(3);
/// No new entry in its log this long before the clear: a report or a message that just
/// came is taken in first (assumed: 5 s).
const QUIET: Duration = Duration::from_secs(5);
/// Idle this much longer with a log that still ends in a tool call or result: the turn
/// ended without a last word.
const TURN_GRACE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_secs(1);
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
/// Change the records under their lock.
fn change<T>(f: impl FnOnce(&mut Waiters) -> Result<T>) -> Result<T> {
    let dir = store::ensure()?;
    let _lock = store::private_lock(&dir, LOCK, true)?;
    let mut all = read_waiters()?;
    let out = f(&mut all)?;
    prune(&mut all, KEEP);
    store::write_state(STATE, &all, STATE_LIMIT)?;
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
    let size = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.is_file())
        .map_or(0, |m| m.len());
    anyhow::ensure!(size > 0, "{handoff} is missing or empty; nothing started");
    let handoff = path.display().to_string();
    anyhow::ensure!(
        !handoff.chars().any(char::is_control),
        "the handoff path holds control characters; nothing started"
    );
    // Where its log ends now: whatever a person (or a peer) says after this, the waiter
    // sees, and then clears nothing.
    let d = store::local_device();
    let cursor = ac::log_digest(&d, &s, None, Some(1))
        .ok()
        .and_then(|v| v["cursor"].as_str().map(str::to_owned))
        .context(
            "cannot read this session's own log (cx needs it to see whether someone speaks \
             after this request); nothing started",
        )?;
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
                     and the new conversation is told to read the old transcript from here; \
                     the handoff is read only then, so you may update it in place. \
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
            serde_json::json!({
                "id": id, "state": p.state, "why": p.why, "handoff": p.handoff,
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
/// from its cursor, each as (a key to see it once, what it was): a person's prompt, an
/// answer to a question (or its rejection), another session's message, an interruption,
/// a background task's or subagent's report. Claude's own words, tool calls and their
/// results are not.
fn carried_events(digest: &serde_json::Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for e in digest["entries"].as_array().into_iter().flatten() {
        let text = e["text"].as_str().unwrap_or("");
        let what = match e["kind"].as_str() {
            Some("prompt") if text.trim_start().starts_with("<task-notification") => {
                let body = text.trim_start().trim_start_matches("<task-notification>");
                format!(
                    "a background task's or subagent's report ({:?})",
                    crate::session_log::one_line(body, 40)
                )
            }
            Some("prompt") if text == "(interrupted)" => "an interruption".into(),
            Some("prompt") if text.starts_with("(from ") => "another session's message".into(),
            Some("prompt") => format!("a prompt ({:?})", crate::session_log::one_line(text, 40)),
            Some("result") if e["tool"] == "AskUserQuestion" => "an answer to a question".into(),
            _ => continue,
        };
        out.push((format!("{}|{}|{text}", e["at"], e["kind"]), what));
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

/// The prompt typed after the clear: the caller's own (`--prompt`) or the one to read the
/// handoff, then (unless it starts with `/`: a slash command stays one of its own) where
/// the old conversation's transcript is when it is known, and, when something was carried
/// over, from which byte on to read it first (that part is not in the handoff).
fn prompt_for(p: &Pending, transcript: Option<&str>, carried: &[String]) -> String {
    let base = p
        .prompt
        .clone()
        .unwrap_or_else(|| ac::handoff_prompt(&p.handoff));
    if base.starts_with('/') {
        return base;
    }
    let Some(t) = transcript.filter(|t| !t.is_empty() && !t.chars().any(char::is_control)) else {
        return base;
    };
    let mut out = format!("{base} The previous conversation's transcript is {t}.");
    let from = p
        .cursor
        .rsplit_once(':')
        .and_then(|(_, b)| b.parse::<u64>().ok());
    if let (Some(from), false) = (from, carried.is_empty()) {
        let mut what: Vec<&str> = Vec::new();
        for c in carried {
            let kind = c.split(" (").next().unwrap_or(c);
            if !what.contains(&kind) {
                what.push(kind);
            }
        }
        out += &format!(
            " It went on after the handoff was written ({}): read it from byte {from} on \
             (`tail -c +{} {t}`) before you act, since that is not in the handoff.",
            what.join(", "),
            from + 1
        );
    }
    out
}

/// Back to waiting after cx's own `/clear` did not go in after all (it was never
/// submitted and is not in the box); false, and the record cancelled, if a cancel came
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

/// Debug builds pause this long between the last check before `/clear` and typing it
/// (`CX_TEST_SELF_CLEAR_PAUSE`, tests/agent_control.py): the window in which `deliver`
/// may wait on a person at the keyboard.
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
    let carried: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let seen: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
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
    // Its turn over: idle by its own report, or busy only waiting on background subagents
    // with its log agreeing (`turn_over`).
    let ready = |s: &Session, log: &serde_json::Value| {
        s.activity.as_deref() == Some("idle")
            || (ac::turn_over(log)
                && ac::waiting_on_agents(s, ac::preview(&d, s, false).ok().as_ref()))
    };
    // Right before `/clear`'s first key, after any wait inside `type_prompt`: the whole
    // check again, nothing new in its log since the waiter's last look, its turn over, and
    // the record moved to `clearing` (a cancel is too late from here). Its error types
    // nothing; how the waiter ends then is left in `stop` (none: wait on).
    let stop: RefCell<Option<End>> = RefCell::new(None);
    let passed = Cell::new(false);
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
        anyhow::ensure!(ready(&s, &log), "{id} is working again; nothing sent");
        let clearing = change(|all| {
            Ok(
                match all
                    .get_mut(id)
                    .filter(|q| q.token == p.token && q.state == "waiting")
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
            Ok(true) => {
                passed.set(true);
                Ok(())
            }
            Ok(false) => {
                *stop.borrow_mut() = Some(End::Withdrawn);
                anyhow::bail!("the request was withdrawn; nothing sent")
            }
            Err(e) => {
                *stop.borrow_mut() = Some(End::Failed(format!(
                    "cannot record that /clear is being typed: {e:#}; nothing typed"
                )));
                anyhow::bail!("cannot record it; nothing sent")
            }
        }
    };
    // 1. The safe point, then the history, then the clear.
    loop {
        if Instant::now() >= deadline {
            return End::GaveUp(format!(
                "no safe point within {} s (last: {last}); nothing typed",
                left.as_secs()
            ));
        }
        std::thread::sleep(POLL);
        let (s, log) = match check() {
            Ok(x) => x,
            // A listing or a log read that failed once: read again (bounded).
            Err(End::GaveUp(why)) if why.starts_with("cannot ") => {
                last = why;
                continue;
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
        for (key, what) in carried_events(&log) {
            if seen.borrow_mut().insert(key) {
                carried.borrow_mut().push(what.clone());
                note(id, &p.token, |p| event(p, &format!("carried over: {what}")));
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
        let settled = turn_settled(idle_for, quiet, said_last) && log_quiet;
        if let Err(u) = ac::safe_point(Cycle::Clear, &s, view.as_ref(), settled) {
            let why = u.why();
            if why != last {
                note_why(&why);
                last = why;
            }
            continue;
        }
        let tmp = std::path::PathBuf::from(format!("{}.part", p.history));
        let text = private_dir(tmp.parent().unwrap_or(std::path::Path::new("/")))
            .and_then(|()| crate::sessions::pane_history(&p.pane, HISTORY_MAX, &tmp, HISTORY_TIME));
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
            Err(end) => return end,
        };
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
                end => return end,
            }
        }
        // `/clear` may have gone in though it was not confirmed (a slow machine): a new
        // conversation in the same agent process is its own, so it is not typed again.
        if passed.get() && renewed_within(&d, p, RENEW_LOOK) {
            break;
        }
        let why = format!("{e:#}");
        if !retry(&e) {
            return End::Failed(if passed.get() {
                format!("/clear was not submitted: {why}")
            } else {
                format!("the clear failed: {why}")
            });
        }
        if passed.get() {
            // cx's own /clear is not in the box and was not taken: wait on, a few times.
            if !reopen(id, &p.token) {
                return End::Withdrawn;
            }
            tries += 1;
            if tries >= 3 {
                return End::Failed(format!("/clear was not submitted {tries} times: {why}"));
            }
        }
        idle_since = None;
        last = why;
        note_why(&last);
    }
    // 2. The new conversation: the same agent process, another conversation id. A turn
    // that started just before may run first, with `/clear` queued behind it. While
    // subagents run, Claude's record stays busy after the clear: then its screen (no turn
    // at work) and the new log (nothing but commands, or a turn over) say it is ready.
    let transcript = p.conversation.as_deref().and_then(|c| {
        crate::session_log::locate(&p.provider, c)
            .ok()
            .map(|t| t.display().to_string())
    });
    let carried = carried.into_inner();
    let prompt = prompt_for(p, transcript.as_deref(), &carried);
    let fresh = |s: &Session| {
        s.activity.as_deref() == Some("idle")
            || (ac::between_turns(s, ac::preview(&d, s, false).ok().as_ref())
                && ac::log_digest(&d, s, None, Some(LOG_ENTRIES)).is_ok_and(|l| new_quiet(&l)))
    };
    let until = Instant::now() + CLEAR_WAIT;
    let s = loop {
        std::thread::sleep(POLL);
        let s = match ac::find(&d, id) {
            Ok(Some(s)) => s,
            Ok(None) => return End::Failed("the session ended after /clear was typed".into()),
            Err(_) if Instant::now() < until => continue,
            Err(e) => return End::Failed(format!("typed /clear, then cannot list it: {e:#}")),
        };
        let renewed = s.conversation.is_some() && s.conversation != p.conversation;
        if renewed && fresh(&s) {
            break s;
        }
        if let Some(why) = changed(p, &s, &s.conversation.clone()) {
            return End::Failed(format!("typed /clear, then {why}; no handoff prompt typed"));
        }
        if Instant::now() >= until {
            return End::Failed(format!(
                "typed /clear, but no new conversation showed within {} s; no handoff prompt \
                 typed (look at the session; send it with `cx resume {id} {}`)",
                CLEAR_WAIT.as_secs(),
                sh_quote(&prompt)
            ));
        }
    };
    let new = s.conversation.clone();
    record_chain(
        id,
        Cycled {
            from: p.conversation.clone(),
            to: new.clone(),
            history: p.history.clone(),
            transcript,
            at: transport::now(),
            after: Some(p.cursor.clone()),
            carried: carried.clone(),
            prompt: p.prompt.clone(),
        },
    );
    note(id, &p.token, |p| {
        event(p, "cleared; typing the handoff prompt")
    });
    // 3. The handoff prompt, once, when nobody is at the keyboard: a person typing in the
    // new conversation (or a draft that shows as it goes in) is waited for, within
    // `HANDOFF_WAIT`. Nothing withdraws it now: `/clear` went in. Before it is typed
    // again, the new conversation's log is read: the prompt there went in, and anything
    // else there (a person's prompt, a report's turn) means it is not typed again.
    let hint = format!("send it: `cx resume {id} {}`", sh_quote(&prompt));
    let base = ac::log_digest(&d, &s, None, Some(1))
        .ok()
        .and_then(|v| v["cursor"].as_str().map(str::to_owned));
    let guard = || -> Result<()> {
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
        Ok(())
    };
    let until = Instant::now() + HANDOFF_WAIT;
    let mut s = s;
    let mut tries = 0;
    loop {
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
                    let typed = e.downcast_ref::<NotSubmitted>().is_some();
                    match ac::log_digest(&d, &s, base.clone(), Some(LOG_ENTRIES))
                        .map(|l| ac::typed_in(&l, &prompt))
                    {
                        Ok(Some(true)) => return End::Cleared,
                        Ok(Some(false)) => {
                            return End::Failed(format!(
                                "cleared, but the handoff prompt was not confirmed ({last}) and \
                                 the new conversation went on without it; not typed again; \
                                 {hint}"
                            ))
                        }
                        Ok(None) => {}
                        Err(_) if !typed => {}
                        Err(r) => {
                            return End::Failed(format!(
                                "cleared, but the handoff prompt was not confirmed ({last}) and \
                                 its log cannot be read ({r}); not typed again; {hint}"
                            ))
                        }
                    }
                    if !retry(&e) {
                        return End::Failed(format!(
                            "cleared, but the handoff prompt was not submitted ({last}); {hint}"
                        ));
                    }
                    if typed {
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

/// How long the waiter looks for a new conversation after a `/clear` it typed was not
/// confirmed, before it takes it as not gone in (assumed: 5 s).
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
    log["entries"]
        .as_array()
        .is_none_or(|e| e.iter().all(|e| e["kind"] == "command"))
        || ac::turn_over(log)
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
    let path = std::path::Path::new(path);
    let dir = path.parent().context("no history directory")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("no history file name")?;
    private_dir(dir)?;
    store::atomic_write(dir, name, text.as_bytes())
}

fn record_chain(id: &str, c: Cycled) {
    let saved = (|| -> Result<Vec<String>> {
        let dir = store::ensure()?;
        let _lock = store::private_lock(&dir, LOCK, true)?;
        let mut chain: Chain = store::read_state(CHAIN, CHAIN_LIMIT as u64)
            .context("clear-chain.json is unreadable")?
            .unwrap_or_default();
        let dropped = add_cycle(&mut chain, id, c);
        store::write_state(CHAIN, &chain, CHAIN_LIMIT)?;
        Ok(dropped)
    })();
    match saved {
        // Histories the chain no longer names go with their entries.
        Ok(dropped) => {
            let root = store::state_dir().join(HISTORY_DIR);
            for h in dropped {
                let h = std::path::PathBuf::from(h);
                if h.starts_with(&root) {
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

    /// The new conversation is told where the old transcript is, when it is known, and
    /// from which byte to read it first when something was carried over; the caller's own
    /// prompt is typed instead, and a slash command as given.
    #[test]
    fn self_clear_prompt_names_the_old_transcript_and_what_was_carried() {
        let mut p = pending("waiting", 1);
        p.handoff = "/h.md".into();
        p.cursor = "c1:1234".into();
        let t = Some("/p/c1.jsonl");
        assert_eq!(
            prompt_for(&p, t, &[]),
            "Read /h.md and continue from it. The previous conversation's transcript is \
             /p/c1.jsonl."
        );
        assert_eq!(
            prompt_for(&p, None, &[]),
            "Read /h.md and continue from it."
        );
        assert_eq!(
            prompt_for(&p, Some("/p/\nc1"), &[]),
            "Read /h.md and continue from it.",
            "a path with control characters is not typed"
        );
        let carried = [
            "a background task's or subagent's report".to_string(),
            "a prompt (\"x\")".into(),
            "a prompt (\"y\")".into(),
        ];
        assert_eq!(
            prompt_for(&p, t, &carried),
            "Read /h.md and continue from it. The previous conversation's transcript is \
             /p/c1.jsonl. It went on after the handoff was written (a background task's or \
             subagent's report, a prompt): read it from byte 1234 on (`tail -c +1235 \
             /p/c1.jsonl`) before you act, since that is not in the handoff."
        );
        p.prompt = Some("/goal Continue from the handoff at /h.md. Done when x.".into());
        assert_eq!(
            prompt_for(&p, t, &carried),
            "/goal Continue from the handoff at /h.md. Done when x.",
            "a slash command stays one line of its own"
        );
        p.prompt = Some("Go on from /h.md.".into());
        assert_eq!(
            prompt_for(&p, t, &[]),
            "Go on from /h.md. The previous conversation's transcript is /p/c1.jsonl."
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
