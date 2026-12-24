//! Driving sessions from scripts and agents: `cx send|read|wait|clear|compact|handoff`
//! and the `--detach` launches that start what they drive.
//!
//! Writes reach only a session this caller started with `--detach` (the owned list in
//! `agent-sessions.json`), by exact id, still the terminal and process it was when it
//! started, and never the caller's own terminal; `cx send|clear|compact` also reach a
//! named worker (`-n`) that another of this user's terminals started. Reads and waits take
//! any managed session by exact id. Text is never typed twice; a lost reply is resolved by `cx read`.
//! The one repeat: Enter, while the prompt cx typed into Claude still sits in its input
//! box (`submit`).
use crate::model::{Device, Operation, Session, TerminalIdentity};
use crate::{store, transport};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
/// Between polls: a local observe is a few tmux calls, a remote one an SSH round trip.
pub(crate) fn poll(d: &Device) -> Duration {
    if d.target.is_none() {
        Duration::from_millis(150)
    } else {
        Duration::from_millis(300)
    }
}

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
    /// How it was launched, so `cx move` can start the same thing elsewhere and the
    /// owner can address it by name.
    #[serde(default)]
    pub name: String,
    /// Started with `-n`: any of this user's terminals may send to, clear or compact it.
    #[serde(default)]
    pub named: bool,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub yolo: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// The launch settings `own` records with a session.
#[derive(Clone, Debug, Default)]
pub struct Launch {
    pub yolo: bool,
    /// Started with `-n NAME`.
    pub named: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// A device by the id an owned record holds.
fn device_by_id(id: &str) -> Result<Device> {
    let local = store::local_device();
    if local.id == id {
        return Ok(local);
    }
    crate::device(Some(id.to_string()))
}

/// What a command's ID argument names: an exact session id (on `-d DEVICE`, else this
/// device, unless this terminal owns it, or it is a named worker, elsewhere), or the name
/// of a session this terminal started with `--detach`, else of a named worker (`-n`) any
/// of this user's terminals started. Names select only among those, and only when exactly
/// one has it; a name never picks a session nobody started with `--detach`, nor an
/// unnamed one another terminal started. Which commands then take it is `checked`'s.
pub fn target(arg: &str, device: Option<String>) -> Result<(Device, String)> {
    let me = caller();
    let mine: Vec<Owned> = owned_list()?
        .into_iter()
        .filter(|o| o.owner == me)
        .collect();
    let wanted_device = match &device {
        Some(_) => Some(crate::device(device.clone())?),
        None => None,
    };
    let found = owned_target(
        &mine,
        arg,
        wanted_device.as_ref().map(|d| d.id.as_str()),
        device_name,
    )?;
    if let Some(o) = found {
        return Ok((started_device(o)?, o.id.clone()));
    }
    // Else a named worker (`-n`) another of this user's terminals started: by its exact
    // id, or (not for id-shaped arguments) by its name when exactly one has it.
    let on_device = |o: &Owned| wanted_device.as_ref().is_none_or(|d| d.id == o.device);
    let all = owned_list()?;
    if let Some(o) = all.iter().find(|o| o.named && o.id == arg && on_device(o)) {
        return Ok((device_by_id(&o.device)?, o.id.clone()));
    }
    if !id_shaped(arg) {
        let workers: Vec<&Owned> = all
            .iter()
            .filter(|o| o.named && !o.name.is_empty() && o.name == arg && on_device(o))
            .collect();
        match workers.as_slice() {
            [o] => return Ok((device_by_id(&o.device)?, o.id.clone())),
            [] => {}
            _ => bail!(
                "{arg} names {} workers: use its id (`cx sessions`)",
                workers.len()
            ),
        }
    }
    Ok((
        wanted_device.unwrap_or_else(store::local_device),
        arg.to_string(),
    ))
}

/// A device's name for messages, its id if it is not enrolled.
fn device_name(id: &str) -> String {
    let local = store::local_device();
    store::devices()
        .unwrap_or_default()
        .into_iter()
        .chain([local])
        .find(|d| d.id == id)
        .map_or_else(|| id.to_string(), |d| d.name)
}

/// The device a session this terminal started runs on. A record whose device is no
/// longer enrolled is forgotten, so it stops shadowing the same name elsewhere.
fn started_device(o: &Owned) -> Result<Device> {
    let local = store::local_device();
    // Without an inventory file every remote device reads as missing: forget nothing.
    let enrolled = store::state_dir().join("devices.json").exists();
    if enrolled && o.device != local.id && !store::devices()?.iter().any(|d| d.id == o.device) {
        forget(&o.device, &o.id);
        bail!(
            "{} was started on {}, which is no longer enrolled (forgotten)",
            started_label(o),
            crate::ui::safe_label(&o.device)
        );
    }
    device_by_id(&o.device)
}

/// `W5 (cx-2ce1)`, or the bare id of an unnamed session.
fn started_label(o: &Owned) -> String {
    crate::ui::safe_label(&if o.name.is_empty() {
        o.id.clone()
    } else {
        format!("{} ({})", o.name, o.id)
    })
}

/// The record of a session this terminal started, with this id on this device.
pub(crate) fn started(device: &str, id: &str) -> Option<Owned> {
    let me = caller();
    owned_list()
        .ok()?
        .into_iter()
        .find(|o| o.owner == me && o.device == device && o.id == id)
}

/// The error for an id not found on `d`: a session this terminal started there has
/// ended (its record is forgotten, so it stops shadowing the name); anything else was
/// never there.
pub(crate) fn gone(d: &Device, id: &str) -> anyhow::Error {
    match started(&d.id, id) {
        Some(o) => {
            forget(&d.id, id);
            anyhow::anyhow!(
                "{} has ended (started here on {})",
                started_label(&o),
                crate::ui::safe_label(&d.name)
            )
        }
        None => anyhow::anyhow!(
            "no session {} on {} (exact ids: `cx sessions`)",
            crate::ui::safe_label(id),
            crate::ui::safe_label(&d.name)
        ),
    }
}

/// An argument shaped like a session id (`cx-…` managed, `ext-…` outside CX): matched
/// against ids only, never a name, so a copied id can't pick a session named like it.
pub(crate) fn id_shaped(arg: &str) -> bool {
    arg.starts_with("cx-") || arg.starts_with("ext-")
}

/// The session among this terminal's own that `arg` names exactly, by id or (not for
/// id-shaped `cx-`/`ext-` arguments) by name, on `device` when given. `None` when none does; several are
/// refused with the candidates listed, never picked by order.
fn owned_target<'a>(
    mine: &'a [Owned],
    arg: &str,
    device: Option<&str>,
    device_name: impl Fn(&str) -> String,
) -> Result<Option<&'a Owned>> {
    let on_device = |o: &&Owned| device.is_none_or(|d| d == o.device);
    let mut hits: Vec<&Owned> = mine
        .iter()
        .filter(on_device)
        .filter(|o| o.id == arg)
        .collect();
    let by_id = !hits.is_empty();
    if !by_id && !id_shaped(arg) {
        hits = mine
            .iter()
            .filter(on_device)
            .filter(|o| !o.name.is_empty() && o.name == arg)
            .collect();
    }
    match hits.as_slice() {
        [] => Ok(None),
        [o] => Ok(Some(o)),
        _ => bail!(
            "{} names {} sessions you started: {} ({})",
            crate::ui::safe_label(arg),
            hits.len(),
            hits.iter()
                .map(|o| crate::ui::safe_label(&format!("{} on {}", o.id, device_name(&o.device))))
                .collect::<Vec<_>>()
                .join(", "),
            if by_id {
                "use -d DEVICE"
            } else {
                "use -d DEVICE or the id"
            }
        ),
    }
}

/// Whether this device's records hold `id` on device `device` as a named worker.
pub fn named_worker(device: &str, id: &str) -> bool {
    owned_list().is_ok_and(|l| {
        l.iter()
            .any(|o| o.device == device && o.id == id && o.named)
    })
}

fn owned_list() -> Result<Vec<Owned>> {
    Ok(store::read_state(OWNED, OWNED_LIMIT as u64)?.unwrap_or_default())
}
/// Record a session as started by this terminal (tests only).
#[cfg(test)]
pub(crate) fn record_owned_for_test(device: &str, id: &str, name: &str) {
    change_owned(|l| {
        l.push(Owned {
            device: device.into(),
            id: id.into(),
            provider: "claude".into(),
            pid: 1,
            started: "1:2".into(),
            boot_id: "b".into(),
            terminal: TerminalIdentity {
                server_pid: 1,
                server_start: "9".into(),
                session_id: "$1".into(),
                created: "1".into(),
            },
            process: None,
            owner: caller(),
            name: name.into(),
            named: false,
            directory: "/p".into(),
            yolo: false,
            model: None,
            effort: None,
        });
        Ok(())
    })
    .unwrap();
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
/// This device's `--detach` record of session `id`, for its restart (`restore`).
pub(crate) fn owned_here(id: &str) -> Option<Owned> {
    let device = store::local_device().id;
    owned_list()
        .ok()?
        .into_iter()
        .find(|o| o.device == device && o.id == id)
}
/// Session `s`, started again after a restart, keeps its `--detach` record; `owner` is
/// the pane that may write to it now.
pub(crate) fn own_again(old: &Owned, s: &Session, owner: Option<String>) -> Result<()> {
    let terminal = s.terminal.clone().context("no terminal identity")?;
    let record = Owned {
        pid: s.pid,
        started: s.started.clone(),
        boot_id: s.boot_id.clone(),
        terminal,
        process: s.process.as_ref().map(|p| (p.pid, p.start_ticks.clone())),
        owner,
        ..old.clone()
    };
    change_owned(|l| {
        l.retain(|o| !(o.device == record.device && o.id == record.id));
        anyhow::ensure!(
            l.len() < OWNED_MAX,
            "too many sessions started with --detach"
        );
        l.push(record);
        Ok(())
    })
}
/// The workers written down as `from`'s are `to`'s (a pane that came back after a restart).
pub(crate) fn owner_moved(from: &str, to: &str) -> Result<()> {
    change_owned(|l| {
        for o in l.iter_mut().filter(|o| o.owner.as_deref() == Some(from)) {
            o.owner = Some(to.into());
        }
        Ok(())
    })
}
/// Forget a session (it ended or was stopped). Not owned: nothing to do.
pub fn forget(device: &str, id: &str) {
    let _ = change_owned(|l| {
        l.retain(|o| !(o.device == device && o.id == id));
        Ok(())
    });
}

/// On a hand-off (`--replace`): the workers `old`'s panes started pass to `new` (its
/// pane), so the successor drives them (`cx send`, `cx kill`, by name too); the
/// successor's own record stays with the caller. Both run on this device. How many.
pub fn pass_workers(old: &Session, new: &Session) -> Result<usize> {
    let (socket, _, _) = tmux_env().context("not in a cx session")?;
    let panes = |s: &Session| -> Result<Vec<String>> {
        let id = &s
            .terminal
            .as_ref()
            .context("no terminal identity")?
            .session_id;
        Ok(crate::sessions::session_panes(id)?
            .into_iter()
            .map(|(pane, _)| pane)
            .collect())
    };
    let from = panes(old)?;
    let to = panes(new)?
        .into_iter()
        .next()
        .context("the successor has no pane")?;
    let here = store::local_device().id;
    change_owned(|l| Ok(rehome(l, &socket, &from, &to, (&here, &new.id))))
}
/// Owners `socket:pane` for `from` panes become `socket:to`, except the record `except`
/// (device, id). How many changed.
fn rehome(l: &mut [Owned], socket: &str, from: &[String], to: &str, except: (&str, &str)) -> usize {
    let owners: Vec<String> = from.iter().map(|p| format!("{socket}:{p}")).collect();
    let mut n = 0;
    for o in l.iter_mut() {
        if (o.device.as_str(), o.id.as_str()) != except
            && o.owner.as_ref().is_some_and(|x| owners.contains(x))
        {
            o.owner = Some(format!("{socket}:{to}"));
            n += 1;
        }
    }
    n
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

/// The cx session the caller runs in, on this device: the managed session of `$TMUX`
/// (its socket and session number, this boot), by runtime identity alone.
pub fn own_session() -> Result<Session> {
    let (socket, pid, number) =
        tmux_env().context("run this inside a cx session; $TMUX is not set here")?;
    let boot = crate::sessions::boot_id();
    let mine: Vec<Session> = crate::sessions::list()?
        .into_iter()
        .filter(|s| {
            !s.external
                && s.boot_id == boot
                && s.socket
                    .as_deref()
                    .is_some_and(|sock| same_path(sock, &socket))
                && s.terminal
                    .as_ref()
                    .is_some_and(|t| t.session_id == format!("${number}"))
        })
        .collect();
    let s = match <[Session; 1]>::try_from(mine) {
        Ok([s]) => s,
        Err(_) => bail!("this terminal is not a cx session (its tmux is not cx's own)"),
    };
    // $TMUX alone is only an environment variable: the caller must run inside that
    // session's own panes, on that server.
    let panes = crate::sessions::session_panes(&format!("${number}"))?;
    let pane = std::env::var("TMUX_PANE").ok();
    if let Err(why) = runs_in(&s, &pid, &panes, pane.as_deref(), &ancestors()) {
        bail!("this terminal is not a cx session ({why})");
    }
    Ok(s)
}

/// Whether the caller runs in `s`: `$TMUX`'s server pid is its server's, `$TMUX_PANE`
/// is one of its panes, and that pane's process is one of the caller's ancestors.
fn runs_in(
    s: &Session,
    server_pid: &str,
    panes: &[(String, u32)],
    pane: Option<&str>,
    ancestors: &[u32],
) -> std::result::Result<(), &'static str> {
    let server = s.terminal.as_ref().map(|t| t.server_pid.to_string());
    if server.as_deref() != Some(server_pid) {
        return Err("$TMUX names another tmux server");
    }
    let pane = pane.ok_or("$TMUX_PANE is not set")?;
    let (_, pid) = panes
        .iter()
        .find(|(id, _)| id == pane)
        .ok_or("$TMUX_PANE is not one of its panes")?;
    if !ancestors.contains(pid) {
        return Err("this process does not run in its pane");
    }
    Ok(())
}

/// This process and its ancestors, nearest first (bounded; init excluded).
fn ancestors() -> Vec<u32> {
    let parent = |pid: u32| -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    let mut out = vec![std::process::id()];
    while out.len() < 128 {
        match parent(out[out.len() - 1]) {
            Some(p) if p > 1 && !out.contains(&p) => out.push(p),
            _ => break,
        }
    }
    out
}

/// `cx exit`: end the caller's own cx session, only once it handed off (`--replace`) and,
/// unless `force`, only with no background work on its Claude's screen (it would end too).
/// A Claude's screen that cannot be read, or shows no input box, holds it back too.
/// The stop runs in a process outside the session's tree (`--now`, started in its own
/// session once this one has gone), so the hang-up it sends never cuts it short.
pub fn exit_own(now: bool, force: bool) -> Result<()> {
    let checked = own_session().and_then(|s| {
        anyhow::ensure!(
            s.successor.is_some(),
            "cx exit ends a session that handed off with --replace; this one has not (`cx kill` \
             stops others you started)"
        );
        Ok(s)
    });
    let s = match checked {
        Ok(s) => s,
        Err(e) if now => {
            // The starting cx reads the one line.
            println!("{}", format!("{e:#}").replace('\n', " "));
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    const FAILED: &str = "exit-failed.json";
    if !now && !force {
        let view = preview(&store::local_device(), &s, false).ok();
        // Unknown is not none: a wrong refusal costs a retry, a wrong exit the work.
        anyhow::ensure!(
            s.provider != "claude"
                || view
                    .as_ref()
                    .is_some_and(|v| box_frame(&plain_rows(v)).is_some()),
            "cannot see whether {} still runs background work, which would end with it: its \
             screen could not be read, or a dialog or menu hides its input box. Run `cx exit` \
             again once that is gone; `cx exit --force` ends it anyway",
            label(&s)
        );
        if let Some(what) = running_background(&s, view.as_ref()) {
            bail!(
                "{} still runs background work that would end with it: {what}. Wait for it and \
                 run `cx exit` again, or stop what is not needed (a server, a watcher, a wake timer); `cx exit \
                 --force` ends it all",
                label(&s)
            );
        }
    }
    if !now {
        // A stop that failed after an earlier `cx exit` here returned: say why now.
        let last: Option<(String, String)> = store::read_state(FAILED, 16 * 1024).ok().flatten();
        if let Some((_, why)) = last.filter(|(id, _)| *id == s.id) {
            eprintln!("the last cx exit here did not end it: {why}");
            let _ = std::fs::remove_file(store::state_dir().join(FAILED));
        }
    }
    if !now {
        use std::io::BufRead;
        use std::os::unix::process::CommandExt;
        let mut c = std::process::Command::new(crate::self_exe()?);
        c.args(["exit", "--now"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        // SAFETY: setsid is async-signal-safe and touches no memory of this process.
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = c.spawn().context("cannot start the stop")?;
        // The stop checks the caller for itself while this, its parent, still runs in
        // the session's pane, and answers one line, within 10 s.
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut said = String::new();
                std::io::BufReader::new(out).read_line(&mut said).ok();
                let _ = tx.send(said);
            });
        }
        let Ok(said) = rx.recv_timeout(Duration::from_secs(10)) else {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "cannot end {}: its stop did not answer within 10 s (stopped it; nothing ended)",
                label(&s)
            );
        };
        if said.trim() != "ok" {
            let _ = child.wait();
            bail!("cannot end {}: {}", label(&s), said.trim());
        }
        eprintln!(
            "ending {} (handed off); if it keeps running, cx exit again says why",
            label(&s)
        );
        return Ok(());
    }
    // Debug builds only: a stop that never answers, for tests/succession_pty.py.
    #[cfg(debug_assertions)]
    if let Some(secs) = std::env::var("CX_TEST_EXIT_HANG")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        std::thread::sleep(Duration::from_secs(secs));
    }
    // Checked above, with the caller alive: say so, then let it exit.
    {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        writeln!(out, "ok")?;
        out.flush()?;
    }
    // SAFETY: closes this process's own stdout descriptor; nothing else holds it.
    unsafe {
        libc::close(1);
    }
    // Wait for the starting cx to exit, so the stop's process tree no longer holds this.
    let parent = std::os::unix::process::parent_id();
    let until = Instant::now() + Duration::from_secs(2);
    while std::os::unix::process::parent_id() == parent && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let stopped = crate::sessions::stop_operation(&s).and_then(|(op, _)| {
        // Debug builds only: a failed stop, for tests/succession_pty.py.
        #[cfg(debug_assertions)]
        if std::env::var_os("CX_TEST_EXIT_FAIL").is_some() {
            bail!("stop failed (CX_TEST_EXIT_FAIL)");
        }
        transport::request(&store::local_device(), op)
    });
    if let Err(e) = &stopped {
        // Nobody reads this process's output any more: keep the reason for the next look.
        let why: String = format!("{e:#}")
            .chars()
            .filter(|c| !c.is_control())
            .take(400)
            .collect();
        store::write_state(FAILED, &(s.id.clone(), why), 16 * 1024)?;
    }
    stopped.map(|_| ())
}

/// What changed between the session as owned and as it is now, if anything.
pub(crate) fn changed(o: &Owned, s: &Session) -> Option<&'static str> {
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
/// The managed session with exactly this id (names never select): observed alone where
/// the helper can (`session-observe-v2`), else picked from the full listing.
pub(crate) fn find(d: &Device, id: &str) -> Result<Option<Session>> {
    if d.target.is_none() || capabilities(d)?.iter().any(|c| c == "session-observe-v2") {
        let reply = transport::request(d, Operation::SessionObserve { id: id.into() })?;
        return Ok(serde_json::from_value(reply["session"].clone())?);
    }
    Ok(sessions(d)?.into_iter().find(|s| s.id == id))
}
fn label(s: &Session) -> String {
    crate::ui::safe_label(&format!("{} · {} · {}", s.id, s.name, s.provider))
}

/// A session this caller may write to, as it is now. Refuses
/// anything not started by this caller with `--detach`, or changed since.
fn checked(d: &Device, id: &str) -> Result<Session> {
    checked_as(d, id, false)
}
/// `checked`, but a named worker (`-n`) is also any of this user's terminals' to drive
/// (`cx send|clear|compact`); the input checks (`deliver`, `require_idle`) are the same.
fn checked_worker(d: &Device, id: &str) -> Result<Session> {
    checked_as(d, id, true)
}
/// Whether `caller` may write to `o`: its starter, or anyone of this user for a named
/// worker when `workers`.
fn may_drive(o: &Owned, caller: Option<&str>, workers: bool) -> Result<()> {
    if o.owner.as_deref() == caller || (workers && o.named) {
        return Ok(());
    }
    if o.named {
        bail!(
            "{} was started from {}; only that terminal may do this to it (any of your \
             sessions may send to, clear or compact a named worker)",
            o.id,
            o.owner.as_deref().unwrap_or("outside tmux")
        );
    }
    bail!(
        "{} was started from {}; only that terminal drives it (owner-only: named workers, \
         started with -n NAME, can be driven by any of your sessions)",
        o.id,
        o.owner.as_deref().unwrap_or("outside tmux")
    )
}
fn checked_as(d: &Device, id: &str, workers: bool) -> Result<Session> {
    let owned = owned_list()?
        .into_iter()
        .find(|o| o.device == d.id && o.id == id)
        .with_context(|| {
            format!(
                "{id} was not started with --detach here: cx writes only to sessions you \
                 started for this (attach to type into others yourself)"
            )
        })?;
    may_drive(&owned, caller().as_deref(), workers)?;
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

/// The one session of `all` called `name`: now, else before (`former`, the names one had
/// earlier). None when none is, or several are.
fn once_called<'a>(
    all: &'a [Session],
    name: &str,
    former: impl Fn(&Session) -> Vec<String>,
) -> Option<&'a Session> {
    let one = |hits: Vec<&'a Session>| (hits.len() == 1).then(|| hits[0]);
    let now: Vec<_> = all.iter().filter(|s| s.name == name).collect();
    if !now.is_empty() {
        return one(now);
    }
    one(all
        .iter()
        .filter(|s| former(s).iter().any(|f| f == name))
        .collect())
}
/// `cx send NAME` for a name no `--detach` record holds: an agent's session is renamed as
/// it works, by Claude or a hook. The session on `d` with that name now, or before (this
/// device's Claudes only: their records are here), as `may` allows it; else the refusal
/// says what it is called now. `e`: why the name itself was refused.
fn renamed(
    d: &Device,
    name: &str,
    e: anyhow::Error,
    may: impl Fn(&str) -> Result<Session>,
) -> Result<Session> {
    if id_shaped(name) {
        return Err(e);
    }
    let all = sessions(d).unwrap_or_default();
    let former = |s: &Session| match &s.process {
        Some(p) if d.target.is_none() && s.provider == crate::model::CLAUDE.id => {
            crate::session_titles::claude_former_names(p.pid)
        }
        _ => Vec::new(),
    };
    let Some(s) = once_called(&all, name, former) else {
        return Err(e);
    };
    may(&s.id).map_err(|e| {
        e.context(crate::ui::safe_label(&format!(
            "{name:?} is {}{}",
            s.id,
            if s.name == name {
                String::new()
            } else {
                format!(", now called {:?}", s.name)
            }
        )))
    })
}

/// Capabilities a device's helper reported, kept this long so each agent command (its
/// own process) need not ask again. A feature found missing is asked again before cx
/// refuses it, so an update is seen at once; a helper that lost a feature fails that
/// request explicitly (old helpers refuse unknown operations).
const CAPS_TTL: u64 = 600;
const CAPS_FILE: &str = "helper-capabilities.json";
type CapsCache = HashMap<String, (String, u64, Vec<String>)>;

fn fresh_capabilities(d: &Device) -> Result<Vec<String>> {
    let info = transport::request(d, Operation::Info)?;
    let caps: Vec<String> = info["capabilities"]
        .as_array()
        .map(|c| {
            c.iter()
                .filter_map(|c| c.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let target = d.target.clone().unwrap_or_default();
    let mut cache: CapsCache = store::read_state(CAPS_FILE, 64 * 1024)
        .ok()
        .flatten()
        .unwrap_or_default();
    let now = transport::now();
    cache.retain(|_, (_, at, _)| now.saturating_sub(*at) < CAPS_TTL);
    cache.insert(d.id.clone(), (target, now, caps.clone()));
    let _ = store::write_state(CAPS_FILE, &cache, 64 * 1024);
    Ok(caps)
}

/// The helper capabilities of a remote device: the recent record for this device and
/// target, else asked now.
pub fn capabilities(d: &Device) -> Result<Vec<String>> {
    let cache: CapsCache = store::read_state(CAPS_FILE, 64 * 1024)
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Some((target, at, caps)) = cache.get(&d.id) {
        if Some(target) == d.target.as_ref() && transport::now().saturating_sub(*at) < CAPS_TTL {
            return Ok(caps.clone());
        }
    }
    fresh_capabilities(d)
}

pub fn require_capability(d: &Device) -> Result<()> {
    require_named_capability(d, "session-preview-v1", "reading or driving sessions")
}

/// Refuse a feature a remote helper doesn't have (a local device always has it): an
/// older helper would ignore the new fields and do something else.
pub fn require_named_capability(d: &Device, cap: &str, what: &str) -> Result<()> {
    if d.target.is_none() {
        return Ok(());
    }
    if capabilities(d)?.iter().any(|c| c == cap) {
        return Ok(());
    }
    anyhow::ensure!(
        fresh_capabilities(d)?.iter().any(|c| c == cap),
        "{} needs a newer cx for {what} (`cx update --device {}`)",
        d.name,
        d.name
    );
    Ok(())
}

/// How long a screen read that tmux was too slow for is read again: each tmux call of a
/// read is bounded at 750 ms, and on a loaded machine some go past that now and then.
const READ_WAIT: Duration = Duration::from_secs(10);

/// The session's screen, read again while tmux answers too slowly (`READ_WAIT`); any
/// other failure is returned at once.
pub(crate) fn preview(d: &Device, s: &Session, scrollback: bool) -> Result<serde_json::Value> {
    preview_within(d, s, scrollback, READ_WAIT)
}
fn preview_within(
    d: &Device,
    s: &Session,
    scrollback: bool,
    wait: Duration,
) -> Result<serde_json::Value> {
    let end = Instant::now() + wait;
    loop {
        match preview_once(d, s, scrollback) {
            Err(e) if Instant::now() < end && slow(&e) => std::thread::sleep(poll(d)),
            r => return r,
        }
    }
}
/// A read that failed only because tmux answered too slowly (older helpers say "preview
/// timed out").
fn slow(e: &anyhow::Error) -> bool {
    let e = format!("{e:#}");
    e.contains("did not answer in time") || e.contains("preview timed out")
}
fn preview_once(d: &Device, s: &Session, scrollback: bool) -> Result<serde_json::Value> {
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
pub(crate) fn is_bidi(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
}
pub(crate) fn lines_of(v: &serde_json::Value) -> Vec<String> {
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

/// Whether the pane takes a bracketed paste. A tmux before 3.5 (Ubuntu 24.04's) cannot
/// say; Claude and Codex always ask for one, so theirs do.
fn takes_paste(provider: &str, view: &serde_json::Value) -> bool {
    view["bracketed_paste"] == true
        || (view["bracketed_paste_unknown"] == true && matches!(provider, "claude" | "codex"))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Input for one checked session: text, then keys, then Enter. Never into the caller's
/// own terminal. (A split or respawned pane changes the session's process: `changed`.)
struct Input {
    text: Option<String>,
    keys: Vec<String>,
    enter: bool,
    /// Type even though a person typed into it in the last `TYPING` seconds.
    force: bool,
}
/// Someone who typed into a session this recently may still be writing there.
pub(crate) const TYPING: u64 = 5;
/// How long `cx send` waits for a person's typing or draft to clear.
const DRAFT_WAIT: Duration = Duration::from_secs(30);

/// The start of Claude's live input row.
const INPUT_ROW: &str = "❯\u{a0}";
/// Whether Claude's input box holds text (`input_box`).
pub fn has_draft(view: &serde_json::Value) -> bool {
    input_box(Some(view)) == InputBox::Text
}

/// Deliver input to a checked session. Returns the bytes sent (for `--dry-run`, the
/// bytes it would send).
fn deliver(d: &Device, s: &Session, input: &Input, dry_run: bool) -> Result<Vec<u8>> {
    deliver_guarded(d, s, input, dry_run, &|| Ok(()))
}

/// `deliver`, with `guard` called right before the first key goes in, after every wait
/// for a person (its error ends it, nothing typed): the self-clear waiter's own check
/// that the session is still idle and nobody spoke since its request.
fn deliver_guarded(
    d: &Device,
    s: &Session,
    input: &Input,
    dry_run: bool,
    guard: &dyn Fn() -> Result<()>,
) -> Result<Vec<u8>> {
    // Nothing is typed yet: a loaded machine's slow reads are waited out as long as a
    // person's draft is, for every provider (a launch prompt must not fail on them).
    let mut view = preview_within(d, s, false, DRAFT_WAIT)?;
    let pane = view["pane_id"]
        .as_str()
        .context("the session shows no pane")?
        .to_string();
    anyhow::ensure!(
        !is_caller(s, &pane),
        "{} is this terminal itself; nothing sent",
        s.id
    );
    // A person typing, or a draft they left in Claude's input box: wait (bounded) for
    // it to clear rather than typing into or submitting what they wrote.
    let busy = |view: &serde_json::Value| -> Option<String> {
        if in_mode(view) {
            // Keys would go to tmux's scroll view, not the program; even with --force.
            return Some(format!(
                "the pane is in scroll/copy mode (someone scrolled back in {})",
                s.id
            ));
        }
        if input.force {
            return None;
        }
        if let Some(age) = view["typed_seconds"].as_u64().filter(|a| *a < TYPING) {
            return Some(format!("someone typed into {} {age} s ago", s.id));
        }
        (s.provider == "claude" && s.activity.as_deref() != Some("waiting") && has_draft(view))
            .then(|| format!("{} has a draft in its input box", s.id))
    };
    if !dry_run {
        let start = Instant::now();
        while let Some(why) = busy(&view) {
            anyhow::ensure!(
                start.elapsed() < DRAFT_WAIT,
                "{why} (waited {} s): the person there may still be {}; nothing sent",
                DRAFT_WAIT.as_secs(),
                if in_mode(&view) {
                    "reading; retry once they leave it"
                } else {
                    "writing; retry later, or --force"
                }
            );
            std::thread::sleep(Duration::from_secs(1));
            view = preview_within(d, s, false, DRAFT_WAIT)?;
            anyhow::ensure!(
                view["pane_id"].as_str() == Some(pane.as_str()),
                "{}: its pane changed; nothing sent",
                s.id
            );
        }
    }
    let pastes = takes_paste(&s.provider, &view);
    let mut parts: Vec<Vec<u8>> = Vec::new();
    if let Some(text) = &input.text {
        anyhow::ensure!(
            s.activity.as_deref() != Some("waiting"),
            "{} is waiting on a question: read it (`cx read {}`) and answer with --key; \
             nothing sent",
            s.id,
            s.id
        );
        parts.push(text_bytes(text, pastes)?);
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
    // A prompt for Claude: typed, then submitted and confirmed (`submit`).
    if let (Some(text), "claude", true, true) = (
        &input.text,
        s.provider.as_str(),
        input.enter,
        input.keys.is_empty(),
    ) {
        // A prompt over one request goes as one paste, so Claude takes its parts as one
        // (else the first is a `[Pasted text #N]` and the rest typed after it).
        let bytes = if pastes && parts[0].len() > CHUNK && !parts[0].starts_with(PASTE.0) {
            [PASTE.0, &parts[0], PASTE.1].concat()
        } else {
            parts[0].clone()
        };
        submit(d, s, &pane, text, &bytes, input.force, guard)?;
        return Ok(all);
    }
    guard()?;
    let last = parts.len() - 1;
    for (i, part) in parts.iter().enumerate() {
        let enter = input.enter && i == last;
        if i > 0 && enter {
            std::thread::sleep(ENTER_DELAY);
        }
        // What is cx's own typing, for whoever reads Claude's log (`typed`).
        let sent = match &input.text {
            _ if s.provider != crate::model::CLAUDE.id || (enter && i > 0) => None,
            Some(text) if i == 0 => {
                (!crate::session_log::own_command(text)).then(|| crate::typed::fingerprint(text))
            }
            _ => Some(String::new()),
        };
        let chunks = part.chunks(CHUNK).count();
        for (n, chunk) in part.chunks(CHUNK).enumerate() {
            transport::request(
                d,
                Operation::SessionPaneInput {
                    session: s.clone(),
                    pane_id: pane.clone(),
                    hex: hex(chunk),
                    typing: false,
                    sent: sent.clone().filter(|_| n + 1 == chunks),
                },
            )?;
        }
    }
    Ok(all)
}

/// A prompt cx typed that did not become a turn. `draft_left`: cx's own text may still be
/// in the input box. It is false only on evidence: cx cleared its text and saw the box
/// empty, or typed nothing, or read the box empty after typing that surely went in.
#[derive(Debug)]
pub struct NotSubmitted {
    pub why: String,
    pub draft_left: bool,
}
impl std::fmt::Display for NotSubmitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}
impl std::error::Error for NotSubmitted {}

/// How long a Claude that says it is ready may take to draw its input box, and how long
/// cx re-reads the screen for one that shows the box empty with the typing state known.
const BOX_WAIT: Duration = Duration::from_secs(5);
/// After each Enter, how long the box may still hold the prompt before Enter is pressed
/// again: Claude drops an Enter while it starts up, and a loaded machine lags.
/// The first wait is long enough that a Claude starved of CPU after the first Enter
/// does not get a second one with it (both could submit).
const ENTER_WAITS: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(5),
    Duration::from_secs(8),
    Duration::from_secs(15),
];
/// Other rows in the box after an Enter, read again this much later, before cx takes
/// them as other text (not a frame caught mid-redraw).
const CHANGED_HOLD: Duration = Duration::from_millis(300);
/// How long Claude's log may lag the screen before cx says a prompt may not be in it.
const LOG_LAG: Duration = Duration::from_secs(3);
/// A box read empty for this long after an Enter took the prompt (not a redraw caught
/// midway).
const EMPTY_HOLD: Duration = Duration::from_secs(1);
/// A look at the keyboard older than this is taken again before the first key.
const GUARD_QUICK: Duration = Duration::from_millis(200);
/// Input that goes on this long there, while the box keeps showing only cx's text and the
/// program keeps drawing, is a mouse or focus, not typing: keys would have shown by now
/// (assumed: 3 s). Without it a mouse moved over the window held every Enter back.
const INPUT_HOLD: Duration = Duration::from_secs(3);
/// How long after that input began the program must have drawn, so a key would show.
const DRAWN_AFTER: Duration = Duration::from_secs(1);
/// All of `submit`'s typing and waiting; clearing cx's own text after it is bounded apart.
const SUBMIT_DEADLINE: Duration = Duration::from_secs(60);
/// After this long, `submit` says on stderr that it is still at it.
const SUBMIT_NOTE: Duration = Duration::from_secs(10);
/// One read of more bytes than this, not bracketed, Claude shows as a collapsed
/// `[Pasted text #N]` (it goes by timing; seen live with Claude Code 2.1, as the submit
/// fixture's stand-in has it). Assumed for other versions.
const COLLAPSED: usize = 800;
/// A bracketed paste's start and end.
const PASTE: (&[u8], &[u8]) = (b"\x1b[200~", b"\x1b[201~");

/// Claude's input box on one screen read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputBox {
    /// The screen could not be read now: it proves nothing.
    Unread,
    /// No input box shows (a question or a menu, or a box not drawn yet).
    Hidden,
    Empty,
    /// It holds text, whoever's: what it is does not matter, only who typed since it was
    /// empty (Claude scrolls a long prompt and collapses pastes to `[Pasted text #N]`).
    Text,
}

/// Claude's input box as `view` shows it: the live input row (`❯` and a no-break space;
/// echoed prompts above use a plain space) and the rows under it down to the box's bottom
/// rule. A dim placeholder leaves the cursor at the prompt; that box is empty. A box
/// scrolled past its first row says so in its top rule (`─── ↑ 3 more ───`).
fn input_box(view: Option<&serde_json::Value>) -> InputBox {
    let Some(view) = view else {
        return InputBox::Unread;
    };
    let lines = lines_of(view);
    let rule = |l: &str| l.starts_with('\u{2500}');
    let Some(row) = lines.iter().rposition(|l| l.starts_with(INPUT_ROW)) else {
        let scrolled = lines
            .iter()
            .any(|l| rule(l) && l.trim_start_matches('\u{2500}').trim().starts_with('↑'));
        return if scrolled {
            InputBox::Text
        } else {
            InputBox::Hidden
        };
    };
    let first = lines[row][INPUT_ROW.len()..].trim();
    let below = &lines[row + 1..];
    let more = below
        .iter()
        .position(|l| rule(l))
        .is_some_and(|end| below[..end].iter().any(|l| !l.trim().is_empty()));
    let (x, y) = (view["cursor_x"].as_u64(), view["cursor_y"].as_u64());
    let cursor_at_prompt = y == Some(row as u64) && x.is_some_and(|x| x <= 2);
    if more || (!first.is_empty() && !cursor_at_prompt) {
        InputBox::Text
    } else {
        InputBox::Empty
    }
}

/// The rows of Claude's input box as `view` shows them (from its `❯` row, or from a
/// scrolled box's top rule, down to its bottom rule), to tell whether it changed.
fn box_rows(view: &serde_json::Value) -> Vec<String> {
    let lines = lines_of(view);
    let rule = |l: &str| l.starts_with('\u{2500}');
    let top = lines.iter().rposition(|l| {
        l.starts_with(INPUT_ROW)
            || (rule(l) && l.trim_start_matches('\u{2500}').trim().starts_with('↑'))
    });
    let Some(top) = top else {
        return Vec::new();
    };
    let end = lines[top + 1..]
        .iter()
        .position(|l| rule(l))
        .map_or(lines.len(), |e| top + 1 + e);
    lines[top..end]
        .iter()
        .map(|l| l.trim_end().to_string())
        .collect()
}

/// What Claude's input box shows (`box_rows`), without its `❯`, its rules' lines or any
/// whitespace: the same when the box only re-wraps (the pane was resized), different once
/// someone types. A scrolled box keeps its `↑ N more`, so it never equals a whole prompt.
fn box_text(view: &serde_json::Value) -> String {
    let rows: Vec<String> = box_rows(view)
        .into_iter()
        // The `❯` row, its no-break space trimmed off when it holds nothing.
        .map(|r| match r.strip_prefix('\u{276f}') {
            Some(rest) => rest.to_string(),
            None => r.replace('\u{2500}', ""),
        })
        .collect();
    squeeze(&rows.concat())
}

/// What `box_text` gives a box scrolled past its first rows whose visible rows end cx's
/// text (`mine`, squeezed): the same however far it scrolled or how the pane re-wraps.
fn scrolled_mine(mine: &str) -> String {
    format!("\u{2191}{mine}")
}

/// `box_text`, except that a box scrolled past its first rows whose visible rows end cx's
/// text (`mine`) gives `scrolled_mine(mine)`: what it hides is not known, what it shows is
/// cx's. Text typed after cx's shows at the end, so it never gives that.
fn box_seen(view: &serde_json::Value, mine: &str) -> String {
    let rows = box_rows(view);
    let scrolled = rows.first().is_some_and(|r| {
        r.starts_with('\u{2500}') && r.trim_start_matches('\u{2500}').trim().starts_with('↑')
    });
    if scrolled {
        let shown = squeeze(&rows[1..].concat());
        if !shown.is_empty() && mine.ends_with(&shown) {
            return scrolled_mine(mine);
        }
    }
    box_text(view)
}

/// Whether a box's text (`box_text`) is one collapsed paste and nothing else
/// (`[Pasted text #1 +3 lines]`).
fn one_paste(seen: &str) -> bool {
    seen.starts_with("[Pastedtext#")
        && seen.ends_with(']')
        && seen.matches('[').count() == 1
        && seen.matches(']').count() == 1
}

/// What kept `submit` from pressing Enter, and for how long: said when it gives up, since
/// nobody can tell afterwards (a `/clear` that sat 86 s in a box, 12-24).
#[derive(Default)]
struct Held {
    why: Vec<(&'static str, Duration)>,
    slowest: Duration,
}
impl Held {
    fn add(&mut self, why: &'static str, by: Duration) {
        match self.why.iter_mut().find(|h| h.0 == why) {
            Some(h) => h.1 += by,
            None => self.why.push((why, by)),
        }
    }
}
impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let long: Vec<String> = self
            .why
            .iter()
            .filter(|h| h.1 >= Duration::from_secs(1))
            .map(|(why, by)| format!("{why}, {} s", by.as_secs()))
            .collect();
        if !long.is_empty() {
            write!(f, " (Enter held back: {}", long.join("; "))?;
            write!(f, "; slowest look {:.1} s)", self.slowest.as_secs_f32())?;
        }
        Ok(())
    }
}

/// Whether input that every look since `since` showed there, over a box that kept showing
/// only cx's text, is a mouse or focus: it went on for `INPUT_HOLD`, and the program drew
/// (`drawn`: its screen's last change) well after it began, so typed keys would show. A
/// program that draws nothing may hold unread keys, so there it stays unknown.
fn mouse_only(since: Option<Instant>, drawn: Option<Instant>, now: Instant) -> bool {
    since.is_some_and(|s| now - s >= INPUT_HOLD && drawn.is_some_and(|d| d >= s + DRAWN_AFTER))
}

/// Whether the pane is in tmux's scroll/copy mode (a person scrolled back): keys typed
/// there go to tmux, not the program, and a `q` in them ends the person's view.
fn in_mode(view: &serde_json::Value) -> bool {
    view["in_mode"] == true
}

/// Whether a person typed into the session (by `view`) in the last `secs` seconds; None:
/// unknown (tmux did not list its clients in time), so read again.
fn typed_within(view: &serde_json::Value, secs: u64) -> Option<bool> {
    (view["typed_unknown"] != true)
        .then(|| view["typed_seconds"].as_u64().is_some_and(|a| a <= secs))
}

/// Whether a pane input's reply shows no client input within `secs` seconds, by the
/// clients tmux listed with its keys (`typing`); false when that is unknown, also from an
/// old helper, which replies without it.
fn untyped_after(reply: &serde_json::Value, secs: u64) -> bool {
    let t = &reply["typing"];
    t["typed_unknown"] == false && typed_within(t, secs) == Some(false)
}

/// What cycling a session's context does to the process: `Clear` types the agent's clear
/// into the same process (background tasks and subagents survive it, seen live with
/// Claude Code 2.1.353), `Replace` moves the viewers to a new session while the old process
/// runs on until its own `cx exit`, which waits for its background work (`exit_own`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cycle {
    Clear,
    Replace,
}

/// Why a session is not at a safe point to cycle its context (`safe_point`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unsafe {
    /// Not idle and settled (its activity, or "unknown").
    Working(String),
    /// A question or another dialog of the agent's is open.
    Question,
    /// A `/btw` side chat is open over the prompt.
    SideChat,
    /// No input box shows and nothing cx recognises does: an overlay or menu.
    Overlay,
    /// The input box holds text (a person's draft, or a command being typed).
    Draft,
    /// A person typed into it this many seconds ago.
    Typing(u64),
    /// Whether a person typed lately is unknown (tmux did not list its clients in time).
    TypingUnknown,
    /// A person scrolled back in the pane (tmux's copy mode).
    ScrollMode,
    /// Its screen could not be read.
    Unread,
}
impl Unsafe {
    /// The reason, for a refusal or a waiter's record.
    pub(crate) fn why(&self) -> String {
        match self {
            Unsafe::Working(a) => format!("it is {a}, not idle and settled"),
            Unsafe::Question => "a question or dialog is open on its screen".into(),
            Unsafe::SideChat => "a /btw side chat is open on its screen".into(),
            Unsafe::Overlay => {
                "its input box does not show (an overlay or menu cx does not recognise)".into()
            }
            Unsafe::Draft => "its input box holds a draft".into(),
            Unsafe::Typing(age) => format!("someone typed into it {age} s ago"),
            Unsafe::TypingUnknown => "cannot tell whether someone is typing into it".into(),
            Unsafe::ScrollMode => "someone scrolled back in its pane (copy mode)".into(),
            Unsafe::Unread => "its screen could not be read".into(),
        }
    }
    /// A person at the keyboard (typing, a draft, scrolled back): `deliver` waits a
    /// while for these to clear rather than refusing at once.
    fn person(&self) -> bool {
        matches!(
            self,
            Unsafe::Draft | Unsafe::Typing(_) | Unsafe::TypingUnknown | Unsafe::ScrollMode
        )
    }
}

/// Whether `s` (its screen `view`, read just now) is at a safe point to cycle its
/// context, the one check `cx clear`, the self-clear waiter and `--replace` share.
/// `settled`: the caller's evidence that its turn ended (unused for `Replace`, whose
/// caller is the agent's own turn running the command). Safe only on evidence:
/// - `Clear`: idle (its own report) and settled; never waiting on a question. A Claude
///   whose own record says busy counts as idle when its turn is over and it waits only
///   on background subagents: `settled` (the caller's evidence from its log: the turn
///   ended, `turn_over`) and its screen agreeing (`only_background`);
///   a `/clear` keeps the subagents, and the new conversation gets their reports;
/// - the pane is not scrolled back (tmux's copy mode);
/// - Claude: its input box shows and is empty, no question dialog and no `/btw` side
///   chat are open; a hidden box with nothing recognised is an unknown overlay. Its box
///   is the evidence of typing: client input with the box empty is a click, a wheel or
///   focus, not typing (the rule `submit` keeps, which checks typing again before it
///   types anything);
/// - other agents (their box is unknown to cx): nobody typed within `TYPING` seconds,
///   and that is known;
///
/// Background tasks and subagents hold back neither: a `/clear` keeps them, and a replaced
/// session runs on with them until its own `cx exit`, which refuses while they run.
///
/// `Replace` checks nothing for other agents and shells (a shell's caller typed the
/// command into it; other agents' screens are unknown).
pub(crate) fn safe_point(
    cycle: Cycle,
    s: &Session,
    view: Option<&serde_json::Value>,
    settled: bool,
) -> std::result::Result<(), Unsafe> {
    if cycle == Cycle::Replace && s.provider != "claude" {
        return Ok(());
    }
    let mut on_agents = false;
    if cycle == Cycle::Clear {
        match s.activity.as_deref() {
            Some("waiting") => return Err(Unsafe::Question),
            Some("idle") if settled => {}
            Some("running") if settled && s.provider == "claude" => on_agents = true,
            Some("idle") => return Err(Unsafe::Working("finishing its turn".into())),
            other => {
                return Err(Unsafe::Working(
                    other.unwrap_or("of unknown activity").into(),
                ))
            }
        }
    }
    let Some(view) = view else {
        return Err(Unsafe::Unread);
    };
    if in_mode(view) {
        return Err(Unsafe::ScrollMode);
    }
    if s.provider != "claude" {
        return match typed_within(view, TYPING.saturating_sub(1)) {
            None => Err(Unsafe::TypingUnknown),
            Some(true) => Err(Unsafe::Typing(view["typed_seconds"].as_u64().unwrap_or(0))),
            Some(false) => Ok(()),
        };
    }
    if cycle == Cycle::Replace && s.activity.as_deref() == Some("waiting") {
        return Err(Unsafe::Question);
    }
    let rows = plain_rows(view);
    if on_agents && !only_background(&rows) {
        return Err(Unsafe::Working("running".into()));
    }
    if side_chat(&rows) {
        return Err(Unsafe::SideChat);
    }
    match input_box(Some(view)) {
        InputBox::Empty => {}
        InputBox::Text => return Err(Unsafe::Draft),
        InputBox::Unread => return Err(Unsafe::Unread),
        InputBox::Hidden if rows.iter().any(|r| r.contains("esc to cancel")) => {
            return Err(Unsafe::Question)
        }
        InputBox::Hidden => return Err(Unsafe::Overlay),
    }
    Ok(())
}

/// A screen's rows without control or bidi characters. Not trimmed: an empty input row
/// ends in its no-break space (`INPUT_ROW`).
fn plain_rows(view: &serde_json::Value) -> Vec<String> {
    lines_of(view)
        .iter()
        .map(|l| {
            l.chars()
                .filter(|c| !c.is_control() && !is_bidi(*c))
                .collect()
        })
        .collect()
}

/// The glyphs Claude Code's spinner row starts with (2.1.353; `●` starts its messages,
/// never a spinner row).
const SPINNER: &[char] = &['·', '✢', '✳', '✶', '✻', '✽', '*'];

/// Whether a screen row is the notice of Claude Code's updater, which it draws at the
/// right of the row over its input box: `✔ Update installed · Restart to update` (2.1.355,
/// seen live), or `Auto-update failed · …` (in its strings, not seen live).
fn update_notice(row: &str) -> bool {
    row.trim()
        .strip_prefix(['✔', '✓', '✘', '✗'])
        .map(str::trim_start)
        .is_some_and(|r| r.starts_with("Update installed") || r.starts_with("Auto-update failed"))
}

/// How many background subagents Claude waits on with its turn over, only where Claude
/// draws that state (Claude Code 2.1.353, seen live): the row `✻ Waiting for N background
/// agent(s) to finish` is the nearest one above its input box's top rule, with only blank
/// rows, rows Claude draws under its spinner (`⎿ Tip: …`, seen live under a working
/// spinner; a todo list, `⎿  ☐ first` and then rows `☐ …`, `☒ …` or `◼ …`, not seen live
/// in this state), its `◎ /goal active (…)` row and its updater's notice (`update_notice`)
/// between, and the status line under the box does not say `esc to interrupt` (it does
/// while a turn works). The same words in the transcript, or with anything else between
/// them and the box (list rows with no `⎿` row over them too), are not that state; nor is
/// `Waiting for background work to finish` or any other "Waiting for" text (in Claude's
/// strings, not seen in this state).
fn waits_on_agents(rows: &[String]) -> Option<u32> {
    let (top, _, bottom) = box_frame(rows)?;
    if rows[bottom + 1..]
        .iter()
        .any(|r| r.contains("esc to interrupt"))
    {
        return None;
    }
    // Upward from the box: blank rows, one goal row, rows under the spinner (`⎿ …`) and
    // the list rows that follow one (its todo list: `☐`, `☒`, `◼`, held until the `⎿`
    // row over them shows).
    let mut goal = false;
    let mut list = false;
    let mut row = None;
    for r in rows[..top].iter().rev().map(|r| r.trim()) {
        if r.is_empty() || update_notice(r) {
            continue;
        }
        if r.starts_with(['☐', '☒', '◼']) {
            list = true;
        } else if r.starts_with('⎿') {
            list = false;
        } else if !list && !goal && r.starts_with("◎ /goal active") {
            goal = true;
        } else {
            row = (!list).then_some(r);
            break;
        }
    }
    let row = row?;
    let mut chars = row.chars();
    if !chars.next().is_some_and(|c| SPINNER.contains(&c)) {
        return None;
    }
    let rest = chars.as_str().trim_start().strip_prefix("Waiting for ")?;
    let (n, rest) = rest.split_once(' ')?;
    let n = n.parse::<u32>().ok().filter(|n| *n > 0)?;
    let rest = rest.strip_prefix("background ")?;
    let rest = rest
        .strip_prefix("agents")
        .or_else(|| rest.strip_prefix("agent"))?;
    let rest = rest.strip_prefix(" to finish")?;
    (rest.is_empty() || rest.starts_with(" (") || rest.starts_with(" ·")).then_some(n)
}

/// Whether Claude's screen shows its turn over with only background work left: the
/// spinner row that says so (`waits_on_agents`), or, since Claude does not always draw
/// that row (2.1.355, seen live: a turn over with 9 background tasks and nothing over the
/// box, for as long as it lasted), its input box with no turn at work under it
/// (`box_back`) or over it (`spinner_at_work`) and background work counted there
/// (`background`). Only a screen's half of the evidence: callers ask its log too
/// (`turn_over`).
fn only_background(rows: &[String]) -> bool {
    waits_on_agents(rows).is_some()
        || (box_back(rows) == Some(true) && !spinner_at_work(rows) && background(rows).is_some())
}

/// Whether the nearest row over Claude's input box (past blank rows, rows under a
/// spinner and its updater's notice) is the spinner of a turn at work: a glyph, then a
/// word ending in `…` (`✽ Garnishing… (3m 56s · ↓ 4.5k tokens)`, seen live).
fn spinner_at_work(rows: &[String]) -> bool {
    let Some((top, _, _)) = box_frame(rows) else {
        return false;
    };
    rows[..top]
        .iter()
        .rev()
        .map(|r| r.trim())
        .find(|r| !r.is_empty() && !update_notice(r) && !r.starts_with(['⎿', '☐', '☒', '◼', '◎']))
        .is_some_and(|r| r.starts_with(SPINNER) && r.contains('…'))
}

/// Whether Claude `s` (its record says busy) shows its turn over and waits only on
/// background work (`only_background`). Whether its log agrees is the caller's
/// (`turn_over`). Its activity is not changed: `cx sessions` and `cx wait` still show it
/// at work, so an orchestrator waiting on it does not take it for done.
pub(crate) fn waiting_on_agents(s: &Session, view: Option<&serde_json::Value>) -> bool {
    s.provider == "claude"
        && s.activity.as_deref() == Some("running")
        && view.is_some_and(|v| only_background(&plain_rows(v)))
}

/// Whether busy Claude `s` shows no turn at work: its input box shows and its status
/// line does not say `esc to interrupt`. After a `/clear` while subagents run, Claude's
/// record stays busy and the spinner row is gone until a turn ends (seen live, Claude
/// Code 2.1.353); the caller pairs this with its log (`turn_over`, or nothing but
/// commands logged).
pub(crate) fn between_turns(s: &Session, view: Option<&serde_json::Value>) -> bool {
    s.provider == "claude"
        && s.activity.as_deref() == Some("running")
        && view.is_some_and(|v| box_back(&plain_rows(v)) == Some(true))
}

/// Claude's input box on screen rows: None when it does not show; Some(true) with no turn
/// at work (its status line does not say `esc to interrupt`), Some(false) with one.
fn box_back(rows: &[String]) -> Option<bool> {
    let (_, _, bottom) = box_frame(rows)?;
    Some(
        !rows[bottom + 1..]
            .iter()
            .any(|r| r.contains("esc to interrupt")),
    )
}

/// Claude's input box during a compact, by its screen (`compact_box`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompactBox {
    /// No box recognised.
    Hidden,
    /// A turn at work: `esc to interrupt` under the box, or the compact's spinner row
    /// (`✻ Compacting conversation…`) over it (Claude Code 2.1.353, seen live; in a pane
    /// narrowed to 50 or 60 columns it drops `(shift+tab to cycle)` and keeps `esc to
    /// interrupt`).
    Working,
    /// Back, nothing at work.
    Back,
    /// Back with `/compact` in it: Claude puts the command back there when Esc
    /// interrupts the compact (seen live).
    PutBack,
}

/// What Claude's screen rows show of its box during a compact.
fn compact_box(rows: &[String]) -> CompactBox {
    let Some((top, input, bottom)) = box_frame(rows) else {
        return CompactBox::Hidden;
    };
    let esc = rows[bottom + 1..]
        .iter()
        .any(|r| r.contains("esc to interrupt"));
    // The spinner row, with its tip (wrapped over several rows in a narrow pane) under it.
    let spinner = rows[..top]
        .iter()
        .rev()
        .map(|r| r.trim())
        .filter(|r| !r.is_empty())
        .take(6)
        .any(|r| r.starts_with(SPINNER) && r.contains("Compacting conversation"));
    if esc || spinner {
        CompactBox::Working
    } else if rows[input][INPUT_ROW.len()..]
        .trim_start()
        .starts_with("/compact")
    {
        CompactBox::PutBack
    } else {
        CompactBox::Back
    }
}

/// Whether a log digest shows a turn over: its last entry is something the agent said
/// and no tool call in it waits for its result. Background reports logged after that
/// (`<task-notification>`) do not count: some start no turn (Claude Code 2.1.355, seen
/// live: `Agent "…" is working again: another agent sent it a message`), and one that
/// does shows on the screen, which callers check too.
pub(crate) fn turn_over(log: &serde_json::Value) -> bool {
    let entries = log["entries"].as_array().map_or(&[][..], Vec::as_slice);
    let report = |e: &serde_json::Value| {
        e["kind"] == "prompt"
            && e["text"]
                .as_str()
                .is_some_and(|t| t.trim_start().starts_with("<task-notification"))
    };
    entries
        .iter()
        .rfind(|e| !report(e))
        .is_some_and(|e| e["kind"] == "said")
        && !entries
            .iter()
            .any(|e| e["kind"] == "tool" && e["pending"] == true)
}

/// Whether text cx typed shows in a log digest: Some(true) when a prompt or command
/// there is it (whitespace aside, by its first 48 characters); Some(false) when it is
/// not, but someone else's prompt is (a person's: they took over; another session's
/// message too when `typed`, cx's text having gone into the box); None otherwise. A
/// background task's or subagent's report and the turn it starts are not someone taking
/// over (with subagents running across a clear, one is likely before the prompt goes
/// in), nor is another session's message when nothing of cx's was typed (a worker's
/// SendMessage can land in the seconds after a clear): the caller waits that turn out
/// and types it then. Commands alone, such as the `/clear` that started the
/// conversation, are nothing.
pub(crate) fn typed_in(log: &serde_json::Value, text: &str, typed: bool) -> Option<bool> {
    let want: String = squeeze(text).chars().take(48).collect();
    let mut other = false;
    for e in log["entries"].as_array().into_iter().flatten() {
        let kind = e["kind"].as_str().unwrap_or("");
        let t = e["text"].as_str().unwrap_or("");
        if matches!(kind, "prompt" | "command") && squeeze(t).contains(&want) {
            return Some(true);
        }
        let t = t.trim_start();
        other |= kind == "prompt"
            && !t.starts_with("<task-notification")
            && (typed || !t.starts_with("(from "));
    }
    other.then_some(false)
}

/// Claude's input box on screen rows: its top rule, its live input row and its bottom
/// rule (rows that start with `─`), when all three show.
fn box_frame(rows: &[String]) -> Option<(usize, usize, usize)> {
    let rule = |r: &String| r.starts_with('\u{2500}');
    let input = rows.iter().rposition(|r| r.starts_with(INPUT_ROW))?;
    let top = rows[..input].iter().rposition(rule)?;
    let bottom = input + 1 + rows[input + 1..].iter().position(rule)?;
    Some((top, input, bottom))
}

/// Whether Claude's `/btw` side chat shows, only where Claude draws it (Claude Code
/// 2.1.353): in place of the input box, a row of `▔` as the panel's top with no live
/// input row under it and `esc to close` on the screen's last row; or, while Claude works,
/// beside the chat, its hint (`/btw to hide`, `ctrl+x x to close`) in the status line
/// under the input box (that form is known from Claude's own strings, not seen live).
/// The same words anywhere else (the transcript) are not a side chat.
fn side_chat(rows: &[String]) -> bool {
    let last = rows.iter().rposition(|r| !r.trim().is_empty());
    let panel = rows.iter().rposition(|r| {
        let t = r.trim();
        t.chars().count() >= 8 && t.chars().all(|c| c == '\u{2594}')
    });
    if let (Some(top), Some(last)) = (panel, last) {
        if top < last
            && rows[last].contains("esc to close")
            && !rows[top..].iter().any(|r| r.starts_with(INPUT_ROW))
        {
            return true;
        }
    }
    box_frame(rows).is_some_and(|(_, _, bottom)| {
        rows[bottom + 1..]
            .iter()
            .any(|r| r.contains("/btw to hide") || r.contains("ctrl+x x to close"))
    })
}

/// What Claude's status line counts as work that ends with its process. (Not its cloud
/// sessions, which run elsewhere.)
const WORK: &[&str] = &[
    "shell",
    "monitor",
    "background",
    "local",
    "agent",
    "task",
    "workflow",
    "teammate",
];

/// Background work Claude's screen shows, only where Claude draws it (Claude Code
/// 2.1.353 and 2.1.354, seen live): its status line, under the input box's bottom rule,
/// counts `1 shell, 1 monitor` or `N background tasks`; each running subagent has a `◯`
/// row under that, which goes when it ends, and during a turn that row is the only sign
/// of subagents alone; and a turn that waits on them has its spinner row just above the
/// box's top rule: a glyph, then `Waiting for N background…`. `← N agents` and `/tasks to
/// see subagents` are ways to another view, shown with nothing running. The same words in
/// the transcript are not background work.
fn background(rows: &[String]) -> Option<String> {
    if let Some(n) = waits_on_agents(rows) {
        return Some(format!("waiting for {n} background agent(s)"));
    }
    let (top, _, bottom) = box_frame(rows)?;
    let spinner = rows[..top]
        .iter()
        .rev()
        .filter(|r| !update_notice(r))
        .take(3)
        .find(|r| !r.trim().is_empty())
        .map(|r| r.trim());
    if let Some(row) = spinner {
        let mut chars = row.chars();
        let glyph = chars
            .next()
            .is_some_and(|c| !c.is_alphanumeric() && !c.is_ascii());
        let rest = chars.as_str().trim_start();
        let counted = rest
            .strip_prefix("Waiting for ")
            .and_then(|r| r.split_whitespace().next())
            .is_some_and(|n| n.parse::<u32>().is_ok_and(|n| n > 0));
        if glyph && counted && rest.contains("background") {
            return Some(rest.to_string());
        }
    }
    let mut agents = 0;
    for row in &rows[bottom + 1..] {
        // `1 shell, 1 monitor`: one pill counts several kinds.
        for pill in row.split('\u{b7}').map(str::trim) {
            let work = pill.split(',').any(|part| {
                let mut words = part.split_whitespace();
                let n = words.next().and_then(|n| n.parse::<u32>().ok());
                n.is_some_and(|n| n > 0)
                    && words
                        .next()
                        .is_some_and(|w| WORK.contains(&w.trim_end_matches('s')))
            });
            if work {
                return Some(pill.to_string());
            }
        }
        agents += usize::from(row.trim_start().starts_with("\u{25ef} "));
    }
    (agents > 0).then(|| format!("{agents} subagent(s)"))
}

/// Whether subagents run in the Claude whose screen is `view`, and how many when it says so
/// surely (Some(None): some, their number unknown). Background commands are not counted.
pub(crate) fn helpers_running(view: Option<&serde_json::Value>) -> Option<Option<u32>> {
    helpers_in(&plain_rows(view?))
}
/// Two places say it: the row over the box, written when the turn ended, and a `◯` row for
/// each under it, the rest of a long list as `↓ N more`. They differed in 62 of 144
/// screens saved at clears (a helper that ended since, a helper's own helpers).
fn helpers_in(rows: &[String]) -> Option<Option<u32>> {
    let (_, _, bottom) = box_frame(rows)?;
    let mut listed = 0;
    for r in rows[bottom + 1..].iter().map(|r| r.trim_start()) {
        if r.starts_with("\u{25ef} ") {
            listed += u32::from(!r.starts_with("\u{25ef} main"));
        } else if let Some(n) = r
            .strip_prefix(['↓', '↑'])
            .and_then(|r| r.trim().strip_suffix(" more")?.parse::<u32>().ok())
        {
            listed += n;
        }
    }
    match (waits_on_agents(rows), listed) {
        (None, 0) => None,
        (Some(n), 0) | (None, n) => Some(Some(n)),
        (Some(a), b) => Some((a == b).then_some(a)),
    }
}

/// Text without whitespace, to find a prompt in Claude's log however it was wrapped.
fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Type `text` (as `bytes`) into Claude's input box and submit it, on evidence:
/// - before typing, a read must show the box empty and nobody typing (within `TYPING`
///   seconds unless `force`); a draft is never typed into, even with `force`;
/// - the text is typed once; a part that fails stops the rest and no Enter is pressed;
/// - from then on the box holds only cx's text as long as no person typed since: client
///   input (known; an unknown read is read again) counts as typing only with the box's
///   text changed (a re-wrap or scroll is no change), or, before it settled, with the box
///   holding anything but cx's text alone (`box_seen`: all of it, or, when the clients
///   listed with its last part show no input since step 1, so no key can be hidden before
///   or inside it, its end in a scrolled box or, for a paste, one collapsed paste), since
///   a wheel, a click or focus is input too. Input before or while cx typed, with a box
///   that does not show all of it, is not known to be harmless: no Enter. Enter goes only on a read
///   that shows cx's text settled and no input newer than the last read (or input that went
///   on for `INPUT_HOLD` over a box that did not change, in a program that kept drawing:
///   `mouse_only`); it repeats with backoff
///   (`ENTER_WAITS`), never the text, and only while the box shows what it showed at the
///   last Enter (other text there is not known to be cx's: it is neither submitted nor
///   cleared);
/// - nothing is typed or pressed while the pane is in scroll/copy mode;
/// - submitted: Claude's log gains this prompt (the strongest evidence), or the box is
///   empty again for `EMPTY_HOLD` after an Enter;
/// - otherwise cx clears its own text (Ctrl+C) on the same evidence, Claude idle, and
///   says whether anything is left (`NotSubmitted`).
fn submit(
    d: &Device,
    s: &Session,
    pane: &str,
    text: &str,
    bytes: &[u8],
    force: bool,
    guard: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let started = Instant::now();
    let deadline = started + SUBMIT_DEADLINE;
    let id = &s.id;
    let print = (!crate::session_log::own_command(text)).then(|| crate::typed::fingerprint(text));
    // Keys into the pane; `typing` (the text's last): the reply also says who typed up to
    // right after them, and its device notes that cx typed it.
    let input = |b: &[u8], typing: bool| {
        transport::request(
            d,
            Operation::SessionPaneInput {
                session: s.clone(),
                pane_id: pane.to_string(),
                hex: hex(b),
                typing,
                sent: print.clone().filter(|_| typing),
            },
        )
    };
    let key = |b: &[u8]| input(b, false);
    let noted = std::cell::Cell::new(false);
    // One screen read: the box, and the raw view for the typing state.
    let read = || {
        if !noted.get() && started.elapsed() >= SUBMIT_NOTE {
            noted.set(true);
            eprintln!(
                "{id}: still making sure Claude takes the prompt (a loaded machine is slow; \
                 at most {} s more)",
                SUBMIT_DEADLINE.saturating_sub(started.elapsed()).as_secs()
            );
        }
        let v = preview_once(d, s, false)
            .ok()
            .filter(|v| v["pane_id"].as_str() == Some(pane));
        (input_box(v.as_ref()), v)
    };
    let not = |why: String, draft_left: bool| -> Result<()> {
        Err(NotSubmitted { why, draft_left }.into())
    };
    // A line break typed as a key is Enter: the lines before it would be submitted one by
    // one and the rest left in the box. Only a bracketed paste carries one into the box.
    if text.trim_end_matches('\n').contains('\n') && !bytes.starts_with(PASTE.0) {
        return not(
            format!("{id}: its pane does not take a bracketed paste, so a prompt of several lines would go in as separate prompts; nothing typed"),
            false,
        );
    }

    // Claude's log, where a submitted prompt shows (before typing: only what comes after
    // counts; no log yet on a first prompt: one written from now on, on this device). Read
    // before step 1, so cx types right after the read that saw nobody typing.
    let baseline = log_of(d, s, None, Some(1))
        .ok()
        .and_then(|v| v["cursor"].as_str().map(str::to_owned));
    let since = transport::now().saturating_sub(2);

    // 1. Before typing: the box empty, nobody typing and the pane not scrolled back, by
    // evidence. A person typing or reading scrollback is waited for (as `deliver` does),
    // a draft refused.
    let box_end = started + BOX_WAIT;
    let person_end = started + DRAFT_WAIT;
    let began = loop {
        let at = Instant::now();
        let (b, v) = read();
        let typed = v
            .as_ref()
            .and_then(|v| typed_within(v, if force { 0 } else { TYPING - 1 }));
        let scrolled = v.as_ref().is_some_and(in_mode);
        match (b, typed) {
            _ if scrolled => {}
            (InputBox::Text, _) => {
                let how = if force {
                    " (--force never types into a draft)"
                } else {
                    ""
                };
                return not(
                    format!("{id} has a draft in its input box{how}; nothing typed"),
                    false,
                );
            }
            // The caller's guard last, right before the keys (its error: nothing typed).
            (InputBox::Empty, Some(false)) => {
                guard()?;
                // A slow guard (a loaded machine) leaves time to start typing: look again.
                if at.elapsed() < GUARD_QUICK {
                    break at;
                }
                let at = Instant::now();
                let (b, v) = read();
                let typed = v
                    .as_ref()
                    .and_then(|v| typed_within(v, if force { 0 } else { TYPING - 1 }));
                if b == InputBox::Text || typed == Some(true) {
                    return not(
                        format!("{id}: someone began typing there just now; nothing typed"),
                        false,
                    );
                }
                break at;
            }
            _ => {}
        }
        let person = scrolled || (b == InputBox::Empty && typed == Some(true));
        let (end, wait) = if person {
            (person_end, DRAFT_WAIT)
        } else {
            (box_end, BOX_WAIT)
        };
        if Instant::now() >= end {
            let why = if scrolled {
                "the pane is in scroll/copy mode (someone scrolled back to read)"
            } else if person {
                "someone was typing there"
            } else if b == InputBox::Empty {
                "cx could not tell whether someone is typing there (tmux answered slowly)"
            } else if b == InputBox::Unread {
                "its screen could not be read"
            } else {
                "its input box did not show"
            };
            return not(
                format!("{id}: {why} for {} s; nothing typed", wait.as_secs()),
                false,
            );
        }
        std::thread::sleep(poll(d));
    };
    // Client input since cx's first read of the empty box: None when unknown. tmux counts
    // a wheel, a click or focus as input too, so it means a person typed only together
    // with the box's text changing (a printable key changes it). Ages are whole
    // seconds, so one more is allowed: input just after `began` must never read as before
    // it (step 1 saw none for `TYPING` s, so nothing older is taken in).
    let typed_since = |v: &Option<serde_json::Value>| {
        v.as_ref()
            .and_then(|v| typed_within(v, began.elapsed().as_secs() + 1))
    };

    let want: String = squeeze(text).chars().take(48).collect();
    // The user turns since then: (any, one of them this prompt).
    let turns = || {
        if baseline.is_none() && d.target.is_some() {
            return (false, false);
        }
        let Ok(v) = log_of(d, s, baseline.clone(), Some(20)) else {
            return (false, false);
        };
        let new: Vec<&serde_json::Value> = v["entries"]
            .as_array()
            .map(|e| {
                e.iter()
                    .filter(|e| {
                        (e["kind"] == "prompt" || e["kind"] == "command")
                            && (baseline.is_some()
                                || e["at"]
                                    .as_str()
                                    .and_then(crate::session_log::epoch)
                                    .is_some_and(|at| at >= since))
                    })
                    .collect()
            })
            .unwrap_or_default();
        // (A command inside someone's words did not run: `… well/clear`, seen live.)
        let ours = new.iter().any(|e| {
            e["text"].as_str().map(squeeze).is_some_and(|t| {
                if want.starts_with('/') {
                    t.starts_with(&want)
                } else {
                    t.contains(&want)
                }
            })
        });
        (!new.is_empty(), ours)
    };
    // The log can lag the screen on a loaded machine: read it a few times.
    let logged = || {
        let end = Instant::now() + LOG_LAG;
        loop {
            if turns().1 {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    };

    // 2. Type it, once. A paste's end marker goes in its own request when the paste takes
    // several, so it is never split across two (a lone ESC could read as Escape).
    let (body, end_marker) = if bytes.len() > CHUNK && bytes.ends_with(PASTE.1) {
        (&bytes[..bytes.len() - PASTE.1.len()], Some(PASTE.1))
    } else {
        (bytes, None)
    };
    let mut failed: Option<String> = None;
    // Whether no key of anyone else's can be before or inside cx's text unseen: the
    // clients listed with its last part (in the same tmux command list, right after its
    // keys) show no input since `began`. A key that reached the pane before that part
    // shows there (tmux stamps a client's activity before it passes the key on); keys
    // before or among cx's are hidden by a scrolled box or inside a collapsed paste, and
    // tmux tells a key from a wheel, a click or focus by nothing. An old helper that does
    // not list them leaves it false. This sees keys from terminals attached to tmux only:
    // keys sent through cx's own view (its control client or `send-keys`) stamp no client
    // activity, so they are not seen (a known gap, as in every typing check here).
    let parts = body.chunks(CHUNK).count() + usize::from(end_marker.is_some());
    let mut clean = false;
    for (i, chunk) in body.chunks(CHUNK).chain(end_marker).enumerate() {
        if Instant::now() >= deadline {
            failed = Some(format!(
                "gave up typing after {} s",
                SUBMIT_DEADLINE.as_secs()
            ));
            break;
        }
        match input(chunk, i == parts - 1) {
            Ok(v) if i == parts - 1 => clean = untyped_after(&v, began.elapsed().as_secs() + 1),
            Ok(_) => {}
            Err(e) => {
                failed = Some(format!("{e:#}"));
                break;
            }
        }
    }
    if failed.is_some() && bytes.starts_with(PASTE.0) {
        // Ends a paste cut short, so what went in lands in the box to be cleared.
        let _ = key(PASTE.1);
    }

    // 3. Enter, until the prompt is taken. The box must first hold still with cx's text
    // (`settled`); the first Enter goes then, a repeat only after `ENTER_WAITS` while it
    // still shows exactly what it showed at the last Enter (that Enter was lost) and the
    // log has no new turn (a starved Claude could take two Enters at once). Text that
    // differs from the last Enter's for `CHANGED_HOLD` ends it: other text there is not
    // known to be cx's, so it is neither submitted nor cleared. No Enter while the pane is
    // scrolled back (it would go to tmux).
    let mut presses = 0;
    let mut waits = ENTER_WAITS.iter();
    let mut next = Instant::now() + ENTER_DELAY;
    let mut empty_since: Option<Instant> = None;
    let mut scrolled_since: Option<Instant> = None;
    let mut person = false;
    // Input came before or while cx typed its text, so cx cannot tell whether a person's
    // keys are before or inside it (a box that does not show all of it).
    let mut during = false;
    let mut unknown = false;
    let mut changed = false;
    // The box's text (`box_seen`) as cx saw it: a re-wrap or a scroll is no change.
    let mine = squeeze(text);
    // What may be cx's text when the box does not show all of it: its end in a scrolled
    // box, or one collapsed paste when Claude collapses cx's text: a paste, or one
    // request of over `COLLAPSED` bytes, which Claude takes as a paste by its timing.
    // A short prompt never collapses, so a lone collapsed paste then is someone else's.
    let collapses = bytes.starts_with(PASTE.0) || (bytes.len() <= CHUNK && bytes.len() > COLLAPSED);
    let ours_hidden = |r: &str| r == scrolled_mine(&mine) || (collapses && one_paste(r));
    // A box that holds only cx's text: all of it, or, when no key can be hidden before
    // or inside it (`clean`), what may be cx's text in a box that does not show it all.
    let alone = |r: &str| r == mine || (clean && ours_hidden(r));
    let mut read_at: Option<Instant> = None;
    let mut seen: Option<String> = None;
    let mut settled: Option<String> = None;
    let mut at_enter: Option<String> = None;
    let mut other: Option<(String, Instant)> = None;
    // Since when every read showed new input and only cx's settled text; when the screen
    // last changed.
    let mut input_since: Option<Instant> = None;
    let mut drawn: (Vec<String>, Option<Instant>) = (Vec::new(), None);
    let mut held = Held::default();
    let mut last_look = Instant::now();
    if failed.is_none() {
        loop {
            let (any_turn, ours) = if presses > 0 { turns() } else { (false, false) };
            if ours {
                return Ok(());
            }
            let at = Instant::now();
            let (b, v) = read();
            let now = Instant::now();
            // Input newer than the last read: the screen is read before the clients are,
            // so a key just before this read's client list may not show on its screen yet.
            // No Enter on this read.
            let fresh = v.as_ref().and_then(|v| {
                typed_within(v, read_at.map_or(u64::MAX, |r| (at - r).as_secs() + 1))
            }) != Some(false);
            read_at = Some(at);
            held.slowest = held.slowest.max(now - at);
            if let Some(v) = &v {
                let lines = lines_of(v);
                if lines != drawn.0 {
                    let first = drawn.0.is_empty();
                    drawn = (lines, (!first).then_some(now));
                }
            }
            if presses > 0 && b == InputBox::Empty {
                if now - *empty_since.get_or_insert(now) >= EMPTY_HOLD {
                    return Ok(());
                }
            } else {
                empty_since = None;
            }
            let typed = typed_since(&v);
            unknown = v.is_some() && typed.is_none();
            if v.as_ref().is_some_and(in_mode) {
                if now - *scrolled_since.get_or_insert(now) >= DRAFT_WAIT {
                    break;
                }
            } else {
                scrolled_since = None;
            }
            let rows = v.as_ref().map(|v| box_seen(v, &mine));
            let still = rows.is_some() && rows == seen;
            seen = rows.clone();
            if presses == 0 && b == InputBox::Text && still && typed.is_some() && rows != settled {
                // Input since cx typed, and the box changed, or, settling now, holds
                // anything but cx's text alone (a wheel, a click or focus leaves it so;
                // keys before, among or after cx's do not): a person typed. Input before
                // or while cx typed, with a box that does not show all of it, cannot be
                // told from keys hidden in it.
                if typed == Some(true) && (settled.is_some() || !rows.as_deref().is_some_and(alone))
                {
                    let ours_shown = rows.as_deref().is_some_and(ours_hidden);
                    if settled.is_none() && !clean && ours_shown {
                        during = true;
                    } else {
                        person = true;
                    }
                    break;
                }
                settled = rows.clone();
            }
            if presses > 0 && b == InputBox::Text && rows.is_some() && rows != at_enter {
                match &other {
                    Some((r, t)) if rows.as_ref() == Some(r) => {
                        if now - *t >= CHANGED_HOLD {
                            if typed == Some(true) {
                                person = true;
                            } else {
                                changed = true;
                            }
                            break;
                        }
                    }
                    _ => other = rows.clone().map(|r| (r, now)),
                }
            } else {
                other = None;
            }
            let shown = b == InputBox::Text
                && still
                && typed.is_some()
                && scrolled_since.is_none()
                && settled.is_some()
                && rows == *(if presses == 0 { &settled } else { &at_enter });
            if shown && fresh {
                input_since.get_or_insert(now);
            } else {
                input_since = None;
            }
            let quiet = !fresh || mouse_only(input_since, drawn.1, now);
            if !(shown && quiet && !any_turn) && now >= next {
                let why = if scrolled_since.is_some() {
                    "the pane was scrolled back"
                } else if typed.is_none() {
                    "its screen or who typed there could not be read"
                } else if any_turn {
                    "a new turn had begun"
                } else if shown {
                    "there was input in its window (the mouse, focus or keys)"
                } else {
                    "its input box was changing"
                };
                held.add(why, now - last_look);
            }
            last_look = now;
            if shown && quiet && !any_turn && now >= next {
                let Some(wait) = waits.next() else { break };
                let _ = key(b"\r");
                presses += 1;
                at_enter = rows.clone();
                next = Instant::now() + *wait;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(poll(d));
        }
    }

    let why = if let Some(e) = &failed {
        format!("{id}: only part of the prompt went in ({e}), so cx pressed no Enter")
    } else if person {
        format!("{id}: someone typed into it while cx was submitting, so cx pressed no more Enter")
    } else if during {
        format!("{id}: there was input there (a key, the mouse or focus) just before or while cx typed its prompt, and its input box does not show all of it, so cx cannot tell whether it holds someone's keys and pressed no Enter")
    } else if changed {
        format!("{id}: after cx pressed Enter its input box showed other text, so cx pressed no more Enter")
    } else if scrolled_since.is_some() {
        format!("{id}: the pane is in scroll/copy mode (someone scrolled back to read), so cx pressed no more Enter")
    } else if presses > 0 {
        format!(
            "{id}: the prompt is in its input box but {presses} Enter presses did not submit it{held}"
        )
    } else if unknown {
        format!("{id}: cx could not tell whether someone was typing there (tmux answered slowly), so it pressed no Enter")
    } else {
        format!(
            "{id}: the prompt did not show alone and settled in its input box within {} s; not \
             submitted{held}",
            SUBMIT_DEADLINE.as_secs()
        )
    };
    if presses > 0 && logged() {
        return Ok(());
    }
    if changed {
        // Not known to be cx's text: neither submitted nor cleared.
        return not(
            format!("{why}: the prompt may have been submitted and that text be someone else's; check `cx read {id} --screen` before sending it again"),
            true,
        );
    }
    // 4. Not submitted: a fresh read decides what is left, right before any Ctrl+C.
    let (mut now, mut v) = read();
    for _ in 0..8 {
        if now != InputBox::Unread && typed_since(&v).is_some() {
            break;
        }
        std::thread::sleep(poll(d));
        (now, v) = read();
    }
    let unsure = failed.is_some();
    let late = if unsure {
        format!(" A typing request's outcome is unknown, so text may still arrive (`cx read {id} --screen`).")
    } else {
        String::new()
    };
    // Someone else's words may be there: a person typed, or there was input (or it is
    // unknown) and the box differs from what cx last saw of its own text.
    let ours = at_enter.as_ref().or(settled.as_ref());
    let theirs = person
        || during
        || match typed_since(&v) {
            None => true,
            Some(false) => false,
            Some(true) => ours.is_none() || v.as_ref().map(|v| box_seen(v, &mine)).as_ref() != ours,
        };
    if v.as_ref().is_some_and(in_mode) && now != InputBox::Empty {
        return not(
            format!("{why}; left there (the pane is in scroll/copy mode: Ctrl+C would go to tmux){late}"),
            true,
        );
    }
    match now {
        InputBox::Empty if presses > 0 => not(
            format!("{why}, yet its input box is empty now: it may have been submitted; check `cx read {id}` before sending it again"),
            unsure,
        ),
        InputBox::Empty => not(format!("{why}; its input box is empty.{late}"), unsure),
        InputBox::Hidden => not(
            format!("{why}; no input box shows now (a question or a menu may be up): check `cx read {id} --screen`"),
            true,
        ),
        InputBox::Unread => not(
            format!("{why}, and its input box cannot be read now (`cx read {id} --screen`)"),
            true,
        ),
        InputBox::Text if theirs => not(
            format!("{why}; left there (it may hold someone else's words too)"),
            true,
        ),
        InputBox::Text => {
            let activity = find(d, id).ok().flatten().and_then(|l| l.activity);
            if activity.as_deref() != Some("idle") {
                return not(
                    format!(
                        "{why}; left there (Claude is {}: Ctrl+C would interrupt it)",
                        activity.as_deref().unwrap_or("in an unknown state")
                    ),
                    true,
                );
            }
            let _ = key(key_bytes("c-c")?);
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end {
                if read().0 == InputBox::Empty {
                    std::thread::sleep(poll(d));
                    if read().0 == InputBox::Empty {
                        return not(format!("{why}; cx cleared its own text from the box.{late}"), unsure);
                    }
                }
                std::thread::sleep(poll(d));
            }
            not(
                format!("{why}, and clearing it failed: it is still there (`cx send {id} --key c-c --force`)"),
                true,
            )
        }
    }
}

fn show_bytes(b: &[u8]) -> String {
    String::from_utf8_lossy(b).escape_debug().to_string()
}

/// `cx send ID [TEXT] [--file F] [--key K]… [--no-enter] [--dry-run] [--force]`
#[allow(clippy::too_many_arguments)]
pub fn send(
    id: &str,
    text: Option<String>,
    file: Option<std::path::PathBuf>,
    keys: Vec<String>,
    no_enter: bool,
    device: Option<String>,
    dry_run: bool,
    force: bool,
) -> Result<()> {
    let (d, name) = target(id, device)?;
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
    // --force skips the draft and typing checks, so it stays the starter's even for a
    // named worker: another terminal never types over someone's draft.
    let may = |id: &str| {
        if force {
            checked(&d, id)
                .map_err(|e| e.context("--force is only for the terminal that started it"))
        } else {
            checked_worker(&d, id)
        }
    };
    let s = may(&name).or_else(|e| renamed(&d, &name, e, may))?;
    let sent = deliver(
        &d,
        &s,
        &Input {
            text,
            keys,
            enter,
            force,
        },
        dry_run,
    )?;
    if dry_run {
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
    } else {
        eprintln!("sent {} bytes to {}", sent.len(), label(&s));
    }
    Ok(())
}

/// Type a message into agent `s` of this device, at work or not, as `cx send` does (after
/// a person's typing or draft, or not at all): for `cx restore --prepare`, which the
/// device's user runs over every session.
pub(crate) fn tell(s: &Session, text: &str) -> Result<()> {
    let input = Input {
        text: Some(text.into()),
        keys: Vec::new(),
        enter: true,
        force: false,
    };
    deliver(&store::local_device(), s, &input, false).map(|_| ())
}

/// What `cx resume` types when given no text.
pub const RESUME_TEXT: &str = "continue where you stopped";

/// Why `cx resume` must not type into `s` (the screen `view` shows), if anything. Unlike
/// `cx send` it needs no ownership: any idle Claude session of this user's managed server,
/// except the caller's own terminal (`own`). `managed`: it runs on this boot's managed
/// server; `same_user`: its processes are this user's. Never into a busy agent, a question,
/// someone's typing or their draft; there is no --force.
/// `waiting`: the session must be on a question instead (`cx answer`), its input box is
/// the question's, not a draft, and which providers can be answered is the asker's call.
fn resume_refusal(
    s: &Session,
    view: &serde_json::Value,
    own: bool,
    managed: bool,
    same_user: bool,
    waiting: bool,
    on_agents: bool,
) -> Option<String> {
    let id = &s.id;
    if !managed {
        return Some(format!("{id} is not a session of this device's cx"));
    }
    // `cx answer` asks its provider table instead (`questions::ASKERS`).
    if !waiting && s.provider != "claude" {
        return Some(format!("{id} is a {}, not Claude", s.provider));
    }
    if !same_user {
        return Some(format!("{id} is not run by this user"));
    }
    if own {
        return Some(format!("{id} is this terminal itself"));
    }
    // Before the activity: a person's key echoes, which makes the pane's output new, so
    // an idle Claude someone just typed into reads as "only just went idle". With the
    // input box empty it was a click, a wheel, the mouse or focus (`safe_point`'s rule):
    // someone looking at the session, which `deliver` waits out rather than refuse.
    let recent = view["typed_seconds"].as_u64().filter(|a| *a < TYPING);
    let looking = recent.is_some() && !waiting && input_box(Some(view)) == InputBox::Empty;
    if let Some(age) = recent.filter(|_| !looking) {
        return Some(format!("someone typed into {id} {age} s ago"));
    }
    match (s.activity.as_deref(), settled(s, 1)) {
        // A dialog redraws as it is answered: no quiet wait; `cx answer` checks the
        // dialog itself before every key.
        (Some("waiting"), _) if waiting => {}
        (Some(other), _) if waiting => {
            return Some(format!("{id} is not waiting on a question ({other})"))
        }
        (None, _) if waiting => {
            return Some(format!("{id} reports no activity; unknown is not waiting"))
        }
        (Some("idle"), Some("idle")) => {}
        // Claude redraws when its terminal gets the focus: new output, but no new turn.
        (Some("idle"), _) if looking => {}
        (Some("idle"), _) => return Some(format!("{id} only just went idle; retry")),
        (Some("waiting"), _) => {
            return Some(format!(
                "{id} is waiting on a question (`cx read {id} --screen`); text would answer it"
            ))
        }
        // Its turn is over: a prompt starts the next one, and the subagents run on.
        (Some("running"), _) if on_agents => {}
        (Some(other), _) => return Some(format!("{id} is busy ({other})")),
        (None, _) => return Some(format!("{id} reports no activity; unknown is not idle")),
    }
    if !waiting && has_draft(view) {
        return Some(format!("{id} has a draft in its input box"));
    }
    None
}

/// Whether the session's processes (its pane, its agent, its tmux server) belong to this
/// user, by /proc: a session of another user is never typed into.
fn run_by_this_user(s: &Session) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    let me = unsafe { libc::geteuid() };
    let mine = |pid: u32| std::fs::metadata(format!("/proc/{pid}")).is_ok_and(|m| m.uid() == me);
    mine(s.pid)
        && s.process.as_ref().is_none_or(|p| mine(p.pid))
        && s.terminal.as_ref().is_some_and(|t| mine(t.server_pid))
}

/// `cx resume ID [TEXT]`: type TEXT (then Enter) into an idle Claude session of this
/// device's cx, by exact id, whoever started it. Prints `{"sent", "why"}`, with `draft_left`
/// when not sent; exits 1 when refused. Delivery is `cx send`'s.
///
/// `check`: only say whether it would be typed now (`{"ready", "why"}`, exit 1 when not).
pub fn resume(id: &str, text: Option<String>, check: bool) -> Result<()> {
    if check {
        let why = drivable(id, false).err().map(|e| format!("{e:#}"));
        println!(
            "{}",
            serde_json::json!({"ready": why.is_none(), "why": why})
        );
        if why.is_some() {
            std::process::exit(1);
        }
        return Ok(());
    }
    let text = text.unwrap_or_else(|| RESUME_TEXT.to_string());
    match resume_into(id, &text) {
        Ok(()) => println!("{}", serde_json::json!({"sent": true, "why": null})),
        Err(e) => {
            // draft_left: cx's own text may still be in the box (a refusal typed nothing).
            let draft_left = e
                .downcast_ref::<NotSubmitted>()
                .is_some_and(|n| n.draft_left);
            println!(
                "{}",
                serde_json::json!({"sent": false, "why": format!("{e:#}"), "draft_left": draft_left})
            );
            std::process::exit(1);
        }
    }
    Ok(())
}
fn resume_into(id: &str, text: &str) -> Result<()> {
    text_bytes(text, false)?;
    let (d, s, _) = drivable(id, false)?;
    // Checked again right before the keys: `deliver` may have waited for a person, who can
    // have started a turn meanwhile.
    deliver_guarded(
        &d,
        &s,
        &Input {
            text: Some(text.to_string()),
            keys: Vec::new(),
            enter: true,
            force: false,
        },
        false,
        &|| drivable(id, false).map(|_| ()),
    )?;
    Ok(())
}

/// A session of this device's cx that `cx resume` (`waiting` false) or `cx answer`
/// (`waiting` true) may type into, by exact id, with its screen: refused, with nothing
/// typed, by `resume_refusal`.
pub(crate) fn drivable(id: &str, waiting: bool) -> Result<(Device, Session, serde_json::Value)> {
    let d = store::local_device();
    let Some(s) = find(&d, id)? else {
        bail!("{id} is not a session on this device; nothing sent");
    };
    let view = preview(&d, &s, false)?;
    let pane = view["pane_id"]
        .as_str()
        .context("the session shows no pane")?;
    let managed_socket = crate::sessions::socket()?;
    let managed = !s.external
        && s.boot_id == crate::sessions::boot_id()
        && s.socket
            .as_deref()
            .is_some_and(|p| same_path(p, &managed_socket.to_string_lossy()));
    // Claude's record says busy while its subagents run, its turn over or not: its screen
    // and its own log say which. Not by the `Waiting for N background agents` row: it is
    // gone once Claude answered a background command's report (seen live, 2.1.354).
    let on_agents = !waiting
        && between_turns(&s, Some(&view))
        && log_of(&d, &s, None, Some(20)).is_ok_and(|log| turn_over(&log));
    if let Some(why) = resume_refusal(
        &s,
        &view,
        is_caller(&s, pane),
        managed,
        run_by_this_user(&s),
        waiting,
        on_agents,
    ) {
        bail!("{why}; nothing sent");
    }
    Ok((d, s, view))
}

/// The sessions listing of `d` with `launched_by` on each: who started it with
/// `--detach`, by this user's own record, while the session is still what was started
/// (`changed`), else `null`. `{"pane": "SOCKET:%N" (null: from outside tmux), "session":
/// the cx session holding that pane, if it is on this device's managed server and was
/// there before the session started, else null}`.
pub fn with_launchers(d: &Device, mut listing: serde_json::Value) -> serde_json::Value {
    let owned = owned_list().unwrap_or_default();
    let managed = crate::sessions::socket()
        .map(|p| p.to_string_lossy().into_owned())
        .ok();
    let Some(rows) = listing.as_array_mut() else {
        return listing;
    };
    for row in rows {
        let launched = serde_json::from_value::<Session>(row.clone())
            .map_or(serde_json::Value::Null, |s| {
                launched_by(&owned, &d.id, &s, managed.as_deref())
            });
        if let Some(obj) = row.as_object_mut() {
            obj.insert("launched_by".into(), launched);
        }
    }
    listing
}
/// `launched_by` for `s` on device `device`, by the owned records.
fn launched_by(
    owned: &[Owned],
    device: &str,
    s: &Session,
    managed: Option<&str>,
) -> serde_json::Value {
    owned
        .iter()
        .find(|o| o.device == device && o.id == s.id)
        .filter(|o| changed(o, s).is_none())
        .map_or(serde_json::Value::Null, |o| launcher_of(o, managed))
}
fn launcher_of(o: &Owned, managed: Option<&str>) -> serde_json::Value {
    let session = o.owner.as_deref().and_then(|owner| {
        let (socket, pane) = owner.rsplit_once(':')?;
        if !managed.is_some_and(|m| same_path(socket, m)) {
            return None;
        }
        let (name, created) = crate::sessions::pane_session(pane)?;
        // Pane ids restart with a server: a pane created after the session started is
        // not the one that started it.
        let started: u64 = o.terminal.created.parse().ok()?;
        (created <= started).then_some(name)
    });
    serde_json::json!({"pane": o.owner, "session": session})
}

/// Whether this terminal started `id` on `d` with `--detach` (it may read its log).
fn owns(d: &Device, id: &str) -> bool {
    let me = caller();
    owned_list().is_ok_and(|l| {
        l.iter()
            .any(|o| o.device == d.id && o.id == id && o.owner == me)
    })
}

/// The digest of an owned agent's own log, or why there is none (then the screen is
/// read instead).
fn session_log(
    d: &Device,
    s: &Session,
    since: Option<String>,
    limit: Option<usize>,
) -> std::result::Result<serde_json::Value, String> {
    if !owns(d, &s.id) {
        return Err("not started here with --detach".into());
    }
    log_of(d, s, since, limit)
}
/// `session_log` for any session: only `submit` uses it unowned, to see whether the
/// prompt it typed became a turn (`cx resume`), never to show the log.
fn log_of(
    d: &Device,
    s: &Session,
    since: Option<String>,
    limit: Option<usize>,
) -> std::result::Result<serde_json::Value, String> {
    if !matches!(s.provider.as_str(), "claude" | "codex") {
        return Err(format!("{} keeps no log", s.provider));
    }
    if d.target.is_some() {
        let has = |caps: Vec<String>| caps.iter().any(|c| c == "session-log-v1");
        if !capabilities(d).is_ok_and(has) && !fresh_capabilities(d).is_ok_and(has) {
            return Err(format!("{} needs a newer cx to read logs", d.name));
        }
    }
    transport::request(
        d,
        Operation::SessionLog {
            id: s.id.clone(),
            since,
            limit,
        },
    )
    .map_err(|e| format!("{e:#}"))
}

/// How long ago an RFC 3339 time was, when it parses and is recent.
fn age(at: Option<&str>) -> Option<u64> {
    let then = crate::session_log::epoch(at?)?;
    let age = transport::now().checked_sub(then)?;
    (age < 86_400).then_some(age)
}
fn ago(seconds: u64) -> String {
    match seconds {
        s if s < 120 => format!("{s}s"),
        s if s < 7200 => format!("{}m", s / 60),
        s => format!("{}h", s / 3600),
    }
}

/// The digest as text: a header (state, and the call still running), one line per
/// entry, the last thing said in full, and the cursor for `--since`.
pub fn log_text(name: &str, s: &Session, log: &serde_json::Value) -> Vec<String> {
    use crate::session_log::one_line;
    let entries = log["entries"].as_array().cloned().unwrap_or_default();
    let text = |e: &serde_json::Value| e["text"].as_str().unwrap_or("").to_owned();
    let mut header = format!(
        "{name} · {} · {}",
        s.provider,
        s.activity.as_deref().unwrap_or("unknown")
    );
    if let Some(p) = entries.iter().rev().find(|e| e["pending"] == true) {
        header += &format!(
            " · {}: {}",
            p["tool"].as_str().unwrap_or("tool"),
            one_line(&text(p), 80)
        );
        if let Some(a) = age(p["at"].as_str()) {
            header += &format!(" ({})", ago(a));
        }
    }
    let mut out = vec![header];
    if log["reset"] == true {
        out.push("(a new conversation started since that cursor)".into());
    }
    if log["truncated"] == true {
        out.push("(older entries left out)".into());
    }
    if entries.is_empty() {
        out.push("(nothing new)".into());
    }
    let last_said = entries.iter().rposition(|e| e["kind"] == "said");
    for (i, e) in entries.iter().enumerate() {
        let t = text(e);
        let tool = e["tool"].as_str().unwrap_or("tool");
        match e["kind"].as_str().unwrap_or("") {
            "prompt" => out.push(format!("> {}", one_line(&t, 200))),
            "said" if Some(i) == last_said => {
                out.extend(
                    t.lines()
                        .enumerate()
                        .map(|(n, l)| format!("{}{l}", if n == 0 { "• " } else { "  " })),
                );
            }
            "said" => out.push(format!("• {}", one_line(&t, 200))),
            "tool" => out.push(format!(
                "$ {tool}: {}{}",
                one_line(&t, 160),
                if e["pending"] == true {
                    "  (running)"
                } else {
                    ""
                }
            )),
            "result" => {
                let mark = match e["ok"].as_bool() {
                    Some(true) => "ok",
                    Some(false) => "error",
                    None => "done",
                };
                let body = t.replace('\n', " ⏎ ");
                out.push(format!(
                    "  {mark}{}{}",
                    if body.is_empty() { "" } else { ": " },
                    one_line(&body, 160)
                ));
            }
            _ => {}
        }
    }
    out.push(format!("cursor {}", log["cursor"].as_str().unwrap_or("")));
    out
}

/// `cx read ID [-n N] [--screen [--scrollback]] [--json] [--since CURSOR]`: a session
/// this terminal started, from its agent's own log; any other managed session (or with
/// --screen) its screen, by exact id.
#[allow(clippy::too_many_arguments)]
pub fn read(
    id: &str,
    lines: Option<usize>,
    scrollback: bool,
    screen: bool,
    json: bool,
    since: Option<String>,
    device: Option<String>,
) -> Result<()> {
    let (d, id) = target(id, device)?;
    let id = id.as_str();
    let Some(s) = find(&d, id)? else {
        return Err(gone(&d, id));
    };
    let name = if s.name.is_empty() {
        s.id.clone()
    } else {
        crate::ui::safe_label(&s.name)
    };
    let why = if screen || scrollback {
        "--screen".to_owned()
    } else {
        match session_log(&d, &s, since.clone(), lines) {
            Ok(log) => {
                if json {
                    let mut v = log;
                    v["id"] = serde_json::json!(s.id);
                    v["name"] = serde_json::json!(s.name);
                    v["activity"] = serde_json::json!(s.activity);
                    v["source"] = serde_json::json!("log");
                    println!("{v}");
                } else {
                    for line in log_text(&name, &s, &log) {
                        println!("{line}");
                    }
                }
                return Ok(());
            }
            Err(why) => why,
        }
    };
    anyhow::ensure!(
        since.is_none() || screen,
        "--since reads a log, and {id} has none here ({why})"
    );
    require_capability(&d)?;
    let window = shell_read(&s.provider, screen, scrollback, lines);
    if let (Some(n), Some(asked)) = (window, lines.filter(|&n| n > SHELL_READ_MAX)) {
        eprintln!("cx: -n {asked} reads at most {n} lines of a screen and its scrollback");
    }
    let (screen_lines, with_history) = match window {
        Some(want) => last_lines(
            &|scrollback, history_start| {
                transport::request(
                    &d,
                    Operation::SessionPreview {
                        session: s.clone(),
                        scrollback,
                        history_start,
                    },
                )
            },
            want,
        )?,
        None => (
            screen_text(&lines_of(&preview(&d, &s, scrollback)?), lines),
            scrollback,
        ),
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "id": s.id, "name": s.name, "activity": s.activity,
                "source": "screen", "scrollback": with_history, "why": why,
                "lines": screen_lines,
            })
        );
        return Ok(());
    }
    // Only an agent that keeps a log says why its screen came instead; a shell's
    // screen is what it is.
    if !screen && !scrollback && matches!(s.provider.as_str(), "claude" | "codex") {
        println!(
            "{name} · {} · {} (screen: {why})",
            s.provider,
            s.activity.as_deref().unwrap_or("unknown")
        );
    }
    for line in screen_lines {
        println!("{line}");
    }
    Ok(())
}

/// Lines a plain `cx read` of a shell shows: its screen and the scrollback above it,
/// so output that scrolled off (a command's first lines) is still read. `-n` may ask
/// for up to `SHELL_READ_MAX` (the helper's scrollback window).
const SHELL_READ_LINES: usize = 120;
const SHELL_READ_MAX: usize = 500;

/// How many of the newest lines (scrollback included) a read keeps, or `None` to read
/// the screen alone: a plain read of a shell keeps `SHELL_READ_LINES`, `--scrollback`
/// up to `SHELL_READ_MAX` (`-n` changes either); `--screen`, and an agent's screen
/// (read when its log can't be), are the screen.
fn shell_read(
    provider: &str,
    screen: bool,
    scrollback: bool,
    lines: Option<usize>,
) -> Option<usize> {
    let default = if scrollback {
        SHELL_READ_MAX
    } else if !screen && provider == "shell" {
        SHELL_READ_LINES
    } else {
        return None;
    };
    Some(lines.unwrap_or(default).clamp(1, SHELL_READ_MAX))
}

/// A styled screen line as plain text: escape sequences dropped.
fn plain_line(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']' | 'P' | '_' | '^') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// A preview's screen rows as plain text, trailing blank rows dropped: from its
/// `styled_lines` (the whole screen), else from `lines` (a helper's top 60 rows).
fn screen_rows(view: &serde_json::Value) -> Vec<String> {
    let rows = match view["styled_lines"].as_array() {
        Some(styled) => styled
            .iter()
            .map(|l| plain_line(l.as_str().unwrap_or("")))
            .collect(),
        None => lines_of(view),
    };
    screen_text(&rows, None)
}

/// What one history page gave.
enum Page {
    /// History and screen from one snapshot: the page reached the screen's last row.
    Whole(Vec<String>),
    /// The `k` history rows just above the screen already read (checked against it).
    Above(Vec<String>),
    /// Output moved the history since the screen was read: read both again.
    Moved,
    /// No page to be had (an older helper): the screen alone.
    None,
}

/// The `k` history rows above the screen (`screen`, read just before), as the exact
/// window starting at row `history - k` (`history_start`), from its `styled_lines`:
/// the helper's plain `lines` keep only the top of a capture. A window that reaches
/// the screen's end is taken whole, history and screen from one snapshot; one that
/// stops inside the screen must show the screen read before, or output moved it (a
/// full `history-limit` scrolls without growing). A window that fails or comes back
/// cut short (the helper's size limits) is asked again half as long.
fn history_page(
    fetch: &dyn Fn(bool, Option<u32>) -> Result<serde_json::Value>,
    history: u64,
    k: u64,
    screen: &[String],
) -> Page {
    // At least one screen row in the window, to check it against.
    let mut k = k.min(SHELL_READ_MAX as u64 - 1);
    while k > 0 {
        let start = history - k.min(history);
        let page = match fetch(true, Some(start as u32)) {
            Ok(page) => page,
            // The helper's own size or time bound: half the window may fit. Anything
            // else (a dropped link) is not asked again.
            Err(e) if is_size_bound(&e) => {
                k /= 2;
                continue;
            }
            Err(_) => return Page::None,
        };
        if page["line_start"].as_u64() != Some(start) {
            return Page::None;
        }
        if page["history_total"].as_u64() != Some(history) {
            return Page::Moved;
        }
        let Some(styled) = page["styled_lines"].as_array() else {
            return Page::None;
        };
        let lines: Vec<String> = styled
            .iter()
            .map(|l| plain_line(l.as_str().unwrap_or("")))
            .collect();
        let need = (history - start) as usize;
        if lines.len() <= need {
            k /= 2;
            continue;
        }
        let rows = page["rows"].as_u64().unwrap_or(u64::MAX);
        if start + lines.len() as u64 >= history.saturating_add(rows) {
            return Page::Whole(lines);
        }
        if !screen.starts_with(&screen_text(&lines[need..], None)) {
            return Page::Moved;
        }
        return Page::Above(lines[..need].to_vec());
    }
    Page::None
}

/// Whether a preview failed on the helper's capture bounds (`preview exceeds screen
/// limit`, `preview timed out`), not on the way there.
fn is_size_bound(e: &anyhow::Error) -> bool {
    let text = format!("{e:#}");
    text.contains("preview exceeds screen limit") || text.contains("preview timed out")
}

/// The last `want` lines of a pane, newest last: its screen down to the last row
/// written, and the history rows above it, and whether history came.
/// `fetch(scrollback, history_start)` is one preview. Whatever goes wrong with the
/// history (an older helper that ignores `history_start`, page errors, output that
/// keeps arriving), the read is the screen alone, never older or repeated lines.
fn last_lines(
    fetch: &dyn Fn(bool, Option<u32>) -> Result<serde_json::Value>,
    want: usize,
) -> Result<(Vec<String>, bool)> {
    let mut tries = 0;
    loop {
        let view = fetch(false, None)?;
        let screen = screen_rows(&view);
        let history = view["history_total"].as_u64().unwrap_or(0);
        let k = want.saturating_sub(screen.len()) as u64;
        if history == 0 || k == 0 {
            return Ok((screen_text(&screen, Some(want)), false));
        }
        tries += 1;
        match history_page(fetch, history, k, &screen) {
            Page::Whole(lines) => return Ok((screen_text(&lines, Some(want)), true)),
            Page::Above(mut lines) => {
                lines.extend(screen);
                return Ok((screen_text(&lines, Some(want)), true));
            }
            Page::Moved if tries < 3 => continue,
            Page::Moved | Page::None => return Ok((screen_text(&screen, Some(want)), false)),
        }
    }
}

/// Whether a session has settled: not running, and no output for `quiet` seconds
/// (or, from a helper without output ages, idle or waiting by its own evidence). An
/// agent that reports itself idle or waiting needs only 1 s without output (its report
/// may lag the start of a turn by a moment); one that reports nothing needs `quiet`.
pub fn settled(s: &Session, quiet: u64) -> Option<&'static str> {
    let activity = s.activity.as_deref();
    if activity == Some("running") {
        return None;
    }
    let (state, quiet) = match activity {
        Some("idle") => ("idle", quiet.min(1)),
        Some("waiting") => ("waiting", quiet.min(1)),
        _ => ("quiet", quiet),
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
/// Poll until the session settles: at once on the agent's own idle or waiting report,
/// on two polls in a row when only output ages say so.
fn wait_settled(d: &Device, id: &str, quiet: u64, timeout: Duration) -> Result<Waited> {
    let start = Instant::now();
    let mut streak = 0;
    loop {
        let Some(s) = find(d, id)? else {
            return Ok(Waited::Gone);
        };
        match settled(&s, quiet) {
            Some(state) if state != "quiet" || streak >= 1 => return Ok(Waited::Done(s, state)),
            Some(_) => streak += 1,
            None => streak = 0,
        }
        if start.elapsed() >= timeout {
            return Ok(Waited::Timeout(Some(s)));
        }
        std::thread::sleep(poll(d));
    }
}

/// After typing a command that starts work: wait (at most 3 s) until the agent reports it
/// running, so the settle that follows is the end of that work, not the moment before it.
fn wait_started(d: &Device, id: &str) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        match find(d, id) {
            Ok(Some(s)) if s.activity.as_deref() == Some("running") => return,
            Ok(Some(_)) => {}
            _ => return,
        }
        std::thread::sleep(poll(d));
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

/// How one wait ended.
#[derive(Debug)]
pub struct Outcome {
    pub id: String,
    pub name: Option<String>,
    /// idle, waiting, quiet, matched, gone, timeout, or error.
    pub state: String,
    pub matched: Option<String>,
    pub session: Option<Session>,
    pub error: Option<String>,
    /// The last thing the agent said, from its own log (sessions started here).
    pub last: Option<String>,
}
impl Outcome {
    fn json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({
            "id": self.id,
            "name": self.name,
            "state": self.state,
            "activity": self.session.as_ref().and_then(|s| s.activity.clone()),
            "idle_seconds": self.session.as_ref().and_then(|s| s.idle_seconds),
        });
        if let Some(m) = &self.matched {
            v["matched"] = serde_json::json!(m);
        }
        if let Some(e) = &self.error {
            v["error"] = serde_json::json!(e);
        }
        if let Some(l) = &self.last {
            v["last"] = serde_json::json!(l);
        }
        v
    }
    fn code(&self) -> i32 {
        match self.state.as_str() {
            "timeout" => 2,
            "gone" => 3,
            "error" => 1,
            _ => 0,
        }
    }
}

/// How long an agent reporting idle may still be finishing its turn in its log.
const TURN_GRACE: Duration = Duration::from_secs(5);

/// Whether a log digest ends a turn: its last entry is something the agent said.
/// None when it holds no entries.
pub fn turn_ended(log: &serde_json::Value) -> Option<bool> {
    let last = log["entries"].as_array()?.last()?;
    Some(last["kind"] == "said")
}

/// [`wait_settled`], and for an agent this caller started, a turn its own log shows
/// ended. Claude can report idle for a moment around a tool's result, before its
/// next step is written: an idle whose log still ends in a tool call or result gets
/// [`TURN_GRACE`] to finish, and waits again if the agent reports running.
fn settled_turn(
    d: &Device,
    id: &str,
    quiet: u64,
    timeout: Duration,
    start: Instant,
) -> Result<Waited> {
    loop {
        let left = timeout.saturating_sub(start.elapsed());
        let (s, state) = match wait_settled(d, id, quiet, left)? {
            Waited::Done(s, state) => (s, state),
            other => return Ok(other),
        };
        if state != "idle" {
            return Ok(Waited::Done(s, state));
        }
        let grace = Instant::now();
        loop {
            let ended = session_log(d, &s, None, Some(1))
                .ok()
                .and_then(|log| turn_ended(&log));
            if ended != Some(false) || grace.elapsed() >= TURN_GRACE {
                return Ok(Waited::Done(s, state));
            }
            std::thread::sleep(poll(d));
            match find(d, id)? {
                None => return Ok(Waited::Gone),
                Some(now) if now.activity.as_deref() == Some("running") => break,
                Some(_) => {}
            }
            if start.elapsed() >= timeout {
                return Ok(Waited::Timeout(Some(s)));
            }
        }
    }
}

/// Wait for one session: until it settles, or until TEXT is on its screen.
fn wait_one(d: &Device, id: &str, quiet: u64, timeout: Duration, text: Option<&str>) -> Outcome {
    let mut out = Outcome {
        id: id.to_string(),
        name: None,
        state: String::new(),
        matched: None,
        session: None,
        error: None,
        last: None,
    };
    let result = (|| -> Result<()> {
        let Some(text) = text else {
            let start = Instant::now();
            match settled_turn(d, id, quiet, timeout, start)? {
                Waited::Done(s, state) => {
                    out.state = state.into();
                    out.last = session_log(d, &s, None, Some(50))
                        .ok()
                        .and_then(|log| log["last_said"].as_str().map(str::to_owned));
                    out.session = Some(s);
                }
                Waited::Gone => out.state = "gone".into(),
                Waited::Timeout(s) => {
                    out.state = "timeout".into();
                    out.session = s;
                }
            }
            return Ok(());
        };
        require_capability(d)?;
        let start = Instant::now();
        loop {
            let Some(s) = find(d, id)? else {
                out.state = "gone".into();
                return Ok(());
            };
            let view = match preview(d, &s, false) {
                Ok(v) => v,
                // It closed between the two reads.
                Err(_) if find(d, id)?.is_none() => {
                    out.state = "gone".into();
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            let screen = screen_text(&lines_of(&view), None);
            if let Some(line) = screen.iter().find(|l| l.contains(text)) {
                out.state = "matched".into();
                out.matched = Some(line.clone());
                out.session = Some(s);
                return Ok(());
            }
            if start.elapsed() >= timeout {
                out.state = "timeout".into();
                out.session = Some(s);
                return Ok(());
            }
            std::thread::sleep(poll(d));
        }
    })();
    if let Err(e) = result {
        out.state = "error".into();
        out.error = Some(format!("{e:#}"));
    }
    out.name = out.session.as_ref().map(|s| s.name.clone());
    out
}

/// `cx wait ID… [--all] [--quiet S] [--timeout S] [--for TEXT]`. One session: its state
/// as JSON (or, with --for, the matching line), exit 0 settled or matched, 2 on timeout,
/// 3 when the session is gone. Several: one waiter each, on any device; prints the first
/// to settle, match or end (with --all, every one as a JSON array once all are done).
pub fn wait(
    ids: Vec<String>,
    all: bool,
    quiet: u64,
    timeout: u64,
    text: Option<String>,
    device: Option<String>,
) -> Result<()> {
    let timeout = Duration::from_secs(timeout);
    let mut targets = Vec::new();
    for arg in &ids {
        targets.push(target(arg, device.clone())?);
    }
    if targets.len() == 1 {
        let (d, id) = &targets[0];
        let out = wait_one(d, id, quiet, timeout, text.as_deref());
        match (&out.matched, out.state.as_str()) {
            (Some(line), _) => println!("{line}"),
            (None, "error") => bail!("{}", out.error.unwrap_or_default()),
            _ => println!("{}", out.json()),
        }
        if out.code() != 0 {
            std::process::exit(out.code());
        }
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    for (d, id) in targets.clone() {
        let tx = tx.clone();
        let text = text.clone();
        std::thread::spawn(move || {
            let _ = tx.send(wait_one(&d, &id, quiet, timeout, text.as_deref()));
        });
    }
    drop(tx);
    if !all {
        let out = rx.recv().context("no waiter answered")?;
        println!("{}", out.json());
        if out.code() != 0 {
            std::process::exit(out.code());
        }
        return Ok(());
    }
    let mut outs: Vec<Outcome> = rx.iter().collect();
    outs.sort_by_key(|o| {
        ids.iter()
            .position(|i| *i == o.id || o.name.as_deref() == Some(i))
    });
    println!(
        "{}",
        serde_json::Value::Array(outs.iter().map(Outcome::json).collect())
    );
    let code = outs.iter().map(Outcome::code).max().unwrap_or(0);
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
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
/// Whether `text` holds anything to read: not only white space, nor the NUL bytes a power
/// cut can leave of a file.
pub(crate) fn readable(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && !c.is_control() && c != '\u{fffd}')
}
/// Whether the local file `path` does (its first 64 KiB, or as far as it goes).
pub(crate) fn has_text(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
        && std::fs::File::open(path)
            .and_then(|f| f.take(64 * 1024).read_to_end(&mut head))
            .is_ok()
        && readable(&String::from_utf8_lossy(&head))
}
/// A handoff file on `d`, by its path there: it must exist and hold something (on this
/// device, something readable).
pub fn handoff_file(d: &Device, file: &str) -> Result<String> {
    let (path, size) = device_file(d, file)?;
    let path = crate::files::decode_path(&path)?;
    anyhow::ensure!(
        size > 0 && (d.target.is_some() || has_text(&path)),
        "{file} is missing or empty"
    );
    Ok(path.display().to_string())
}
/// Copy a small local file (a handoff, notes) to a remote device's `/tmp`, private to its
/// user, and return the path there. Sent in chunks over the helper and checked by SHA-256
/// on arrival; the same content always lands at the same name.
pub fn push_file(d: &Device, local: &std::path::Path) -> Result<String> {
    const MAX: u64 = 16 * 1024 * 1024;
    let meta = std::fs::metadata(local).with_context(|| format!("{}", local.display()))?;
    anyhow::ensure!(meta.is_file(), "{} is not a file", local.display());
    anyhow::ensure!(
        meta.len() <= MAX,
        "{} is over 16 MiB: use `cx copy`",
        local.display()
    );
    let bytes = std::fs::read(local)?;
    push_bytes(d, &local.display().to_string(), &bytes)
}

/// `push_file` for bytes already read; `name` gives the landed file its name.
pub fn push_bytes(d: &Device, name: &str, bytes: &[u8]) -> Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    let local = std::path::Path::new(name);
    let sha: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let name: String = local
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let dest = format!("/tmp/cx-in-{}-{name}", &sha[..12]);
    let key: String = Sha256::digest(format!("{sha}\0{dest}"))
        .iter()
        .take(20)
        .map(|b| format!("{b:02x}"))
        .collect();
    let key = format!("cx-push-{key}");
    let prepared = transport::request(
        d,
        Operation::ReceivePrepare {
            path: crate::files::encode_path(std::path::Path::new(&dest)),
            key: key.clone(),
            source_identity: format!("cx-push:{sha}"),
            total: bytes.len() as u64,
            conflict: "overwrite".into(),
            mode: 0o600,
        },
    )?;
    let mut offset = prepared["bytes"].as_u64().unwrap_or(0) as usize;
    if prepared["status"] == "receiving" {
        while offset < bytes.len() {
            let end = (offset + 96 * 1024).min(bytes.len());
            transport::request(
                d,
                Operation::ReceiveChunk {
                    key: key.clone(),
                    offset: offset as u64,
                    data: STANDARD.encode(&bytes[offset..end]),
                },
            )?;
            offset = end;
        }
    }
    let done = transport::request(d, Operation::ReceiveFinalize { key, sha256: sha })?;
    let path = done["path"]
        .as_str()
        .context("the device reported no path")?;
    Ok(crate::files::decode_path(path)?.display().to_string())
}

/// The prompt that has an agent (`provider`) go on from the handoff at `path`. Its first
/// sentence is fixed: tools that read transcripts know cx's own prompt by it. Claude shows
/// only part of a long file it reads through its shell, so it is told which tool to use.
pub fn handoff_prompt(provider: &str, path: &str) -> String {
    let mut prompt = format!("Read {path} and continue from it.");
    if provider == crate::model::CLAUDE.id {
        prompt += " Open it with the Read tool and read to its end.";
    }
    prompt
}

/// The most bytes of a prompt cx types in one piece that stays readable in Claude's input
/// box, so cx sees all of its text there before it presses Enter.
pub(crate) const PROMPT_SHOWN: usize = COLLAPSED;

/// `prompt` with where the conversation before it is logged, and what that is good for:
/// shorter when the whole would pass `PROMPT_SHOWN`. Unchanged for a path that cannot be
/// typed.
pub(crate) fn with_transcript(prompt: &str, transcript: Option<&str>) -> String {
    let Some(t) = transcript.filter(|t| !t.is_empty() && !t.chars().any(char::is_control)) else {
        return prompt.to_owned();
    };
    let whole = format!(
        "{prompt} The previous conversation is {t}: search it when you need something the \
         handoff lacks (an exact command, a helper's report, the user's wording), don't read it \
         through."
    );
    if whole.len() <= PROMPT_SHOWN {
        return whole;
    }
    format!("{prompt} The previous conversation is {t}: search it, don't read it through.")
}

/// `cx clear ID (--handoff FILE | --discard)`: the agent's clear, then (with a handoff)
/// the prompt to read it. Only an idle owned agent at a safe point (`safe_point`);
/// confirmed by its conversation id changing where the agent reports one.
/// `cx clear --self --handoff FILE` (or the caller's own session id): the same for the
/// caller's own session, by a detached waiter once its turn is over (`self_clear`).
pub fn clear(
    id: Option<String>,
    own: bool,
    handoff: Option<String>,
    prompt: Option<String>,
    discard: bool,
    device: Option<String>,
    dry_run: bool,
) -> Result<()> {
    anyhow::ensure!(
        handoff.is_some() != discard,
        "give --handoff FILE (what it continues from) or --discard (lose its context)"
    );
    if let Some(p) = &prompt {
        check_prompt(p)?;
    }
    // The caller's own session, by --self or by its id: it is cleared once its turn ends.
    let own = own
        || (device.is_none()
            && tmux_env().is_some()
            && id
                .as_deref()
                .is_some_and(|id| id_shaped(id) && own_session().is_ok_and(|s| s.id == id)));
    if own {
        anyhow::ensure!(
            !dry_run && device.is_none(),
            "--self clears this terminal's own session (no --device or --dry-run)"
        );
        let handoff = handoff.context(
            "clearing your own session needs --handoff FILE: the new conversation reads it",
        )?;
        return crate::self_clear::start(&handoff, prompt.as_deref());
    }
    let id = id.context("give the session to clear (ID), or --self")?;
    let id = id.as_str();
    let (d, id) = target(id, device)?;
    let id = id.as_str();
    require_capability(&d)?;
    let s = checked_worker(&d, id)?;
    let agent = agent_of(&s)?;
    let command = agent
        .clear
        .with_context(|| format!("cx cannot clear {} sessions", agent.label))?;
    let handoff = match handoff {
        Some(f) => Some(handoff_file(&d, &f).map_err(|e| anyhow::anyhow!("{e:#}; nothing sent"))?),
        None => None,
    };
    let (s, on_agents) = cycle_ready(&d, s, "clear")?;
    let input = |text: String| Input {
        text: Some(text),
        keys: Vec::new(),
        enter: true,
        force: false,
    };
    let text = handoff.as_deref().map(|path| {
        prompt
            .clone()
            .unwrap_or_else(|| handoff_prompt(&s.provider, path))
    });
    if dry_run {
        let sent = deliver(&d, &s, &input(command.into()), true)?;
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
        if let Some(text) = &text {
            println!("then: {text}");
        }
        return Ok(());
    }
    let confirmed = clear_in_place(&d, &s, command, on_agents)?;
    if !confirmed {
        eprintln!("cx: {id} reports no conversation id: the clear is sent but unconfirmed");
    }
    if let Some(text) = text {
        let s = checked_worker(&d, id)?;
        deliver(&d, &s, &input(text), false)?;
    }
    println!(
        "{}",
        serde_json::json!({"cleared": true, "confirmed": confirmed, "handoff": handoff})
    );
    Ok(())
}

/// Whether checked session `s` is ready for the agent's context command `what` (`clear`
/// or `compact`, typed into the same process), the one check both share: idle by its own
/// report and settled (a moment's wait for a turn just ending), or its turn over and
/// waiting only on background subagents (seen twice, `AGENTS_HOLD` apart); then the
/// shared safe point (`safe_point`, `Cycle::Clear`). A person at its keyboard is left to
/// `deliver`, which waits for them. Returns the session as last read and whether it waits
/// on subagents (its record then stays busy after the command).
fn cycle_ready(d: &Device, s: Session, what: &str) -> Result<(Session, bool)> {
    let id = s.id.clone();
    let id = id.as_str();
    let doing = format!("{what}ing");
    let (s, on_agents) = match on_agents(d, &s) {
        true => {
            std::thread::sleep(AGENTS_HOLD);
            let s = checked_worker(d, id)?;
            let again = on_agents(d, &s);
            (s, again)
        }
        false => (s, false),
    };
    let s = if on_agents {
        s
    } else {
        require_idle(&s, &doing)?;
        let s = if settled(&s, 2).is_some() {
            s
        } else {
            match wait_settled(d, id, 2, Duration::from_secs(3))? {
                Waited::Done(s, _) | Waited::Timeout(Some(s)) => s,
                Waited::Gone | Waited::Timeout(None) => bail!("{id} ended"),
            }
        };
        require_idle(&s, &doing)?;
        s
    };
    let view = preview(d, &s, false).ok();
    if let Err(u) = safe_point(Cycle::Clear, &s, view.as_ref(), true) {
        anyhow::ensure!(
            u.person(),
            "{id} is not at a safe point to {what}: {}; nothing sent",
            u.why()
        );
    }
    Ok((s, on_agents))
}

/// How long a Claude waiting only on background subagents must still show it before
/// `cx clear` or `cx compact` takes its turn as over (assumed: 2 s, two reads of its
/// screen and log).
const AGENTS_HOLD: Duration = Duration::from_secs(2);

/// Whether checked Claude `s`'s turn is over and it waits only on background subagents:
/// its screen (`waiting_on_agents`) and its own log (`turn_over`) agree.
fn on_agents(d: &Device, s: &Session) -> bool {
    let view = preview(d, s, false).ok();
    session_log(d, s, None, Some(20)).is_ok_and(|log| agents_only(s, view.as_ref(), &log))
}

/// Right before the first key of a context command (`deliver_guarded`'s guard, after any
/// wait for a person): checked session `id` is still ready: idle by its own report (its
/// subagents may have finished meanwhile), or (`on_agents_before`, as `cycle_ready` found
/// it) its turn over with only subagents running. A person who submitted their draft meanwhile, or a report that started a
/// turn, ends it with nothing typed.
fn still_ready(d: &Device, id: &str, on_agents_before: bool, what: &str) -> Result<()> {
    let s = find(d, id)?.with_context(|| format!("{id} ended; nothing sent"))?;
    let ready = s.activity.as_deref() == Some("idle") || (on_agents_before && on_agents(d, &s));
    anyhow::ensure!(
        ready,
        "{id} is {} now: a turn started (a person's prompt or a report) or a question \
         opened while cx waited to {what} it; nothing sent (retry once it is idle)",
        s.activity.as_deref().unwrap_or("of unknown activity")
    );
    Ok(())
}

/// The decision `on_agents` makes on what it read: the screen shows Claude's turn over
/// with background subagents running (`waiting_on_agents`) and its log agrees
/// (`turn_over`).
fn agents_only(s: &Session, view: Option<&serde_json::Value>, log: &serde_json::Value) -> bool {
    waiting_on_agents(s, view) && turn_over(log)
}

/// The most of a custom prompt typed after a clear (`--prompt`; assumed: 4 KiB, a long
/// `/goal` line fits).
const PROMPT_MAX: usize = 4096;

/// A custom prompt to type after a clear: one line of printable text.
pub(crate) fn check_prompt(text: &str) -> Result<()> {
    anyhow::ensure!(
        !text.trim().is_empty(),
        "--prompt is empty; nothing started"
    );
    anyhow::ensure!(
        !text.chars().any(|c| c.is_control() || is_bidi(c)),
        "--prompt must be one line of printable text (a line break would be typed as \
         Enter); nothing started"
    );
    anyhow::ensure!(
        text.len() <= PROMPT_MAX,
        "--prompt is over {PROMPT_MAX} bytes; nothing started"
    );
    Ok(())
}

/// Type the agent's clear `command` into checked session `s` (by `deliver`, which waits
/// for a person at its keyboard and never types over a draft), wait for it to settle,
/// and confirm a new conversation: Err when the conversation id stayed the same.
/// `on_agents`: Claude waits on background subagents, so its record stays busy after the
/// clear; the new conversation id is the evidence then.
fn clear_in_place(d: &Device, s: &Session, command: &str, on_agents: bool) -> Result<bool> {
    let id = s.id.as_str();
    let before = s.conversation.clone();
    let input = Input {
        text: Some(command.into()),
        keys: Vec::new(),
        enter: true,
        force: false,
    };
    deliver_guarded(d, s, &input, false, &|| {
        still_ready(d, id, on_agents, "clear")
    })?;
    if on_agents && before.is_some() {
        let start = Instant::now();
        loop {
            match find(d, id)? {
                None => bail!("{id} ended while clearing"),
                Some(now) if now.conversation.is_some() && now.conversation != before => {
                    return Ok(true)
                }
                Some(_) if start.elapsed() >= Duration::from_secs(60) => bail!(
                    "{id}: {command} did not start a new conversation within 60 s; check it \
                     with `cx read {id}`"
                ),
                Some(_) => std::thread::sleep(poll(d)),
            }
        }
    }
    let s = match wait_settled(d, id, 2, Duration::from_secs(60))? {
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
    Ok(confirmed)
}

/// Type `text` and Enter into checked session `s` (for Claude, submitted and confirmed
/// by `submit`); a person's draft or typing is waited for, then refused.
/// `guard` runs right before the first key, after any wait (`deliver_guarded`).
pub(crate) fn type_prompt(
    d: &Device,
    s: &Session,
    text: &str,
    guard: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let input = Input {
        text: Some(text.into()),
        keys: Vec::new(),
        enter: true,
        force: false,
    };
    deliver_guarded(d, s, &input, false, guard).map(|_| ())
}

/// Take cx's own `text` back out of Claude's input box (Ctrl+U, which never interrupts a
/// turn), when the box (`view`) holds it, or its beginning, alone and nobody is typing.
pub(crate) fn take_out(d: &Device, s: &Session, view: &serde_json::Value, text: &str) {
    let seen = box_text(view);
    let Some(pane) = view["pane_id"].as_str() else {
        return;
    };
    if s.provider != "claude"
        || seen.is_empty()
        || !squeeze(text).starts_with(&seen)
        || in_mode(view)
        || typed_within(view, TYPING) != Some(false)
    {
        return;
    }
    let _ = transport::request(
        d,
        Operation::SessionPaneInput {
            session: s.clone(),
            pane_id: pane.to_string(),
            hex: hex(b"\x15"),
            typing: false,
            sent: None,
        },
    );
}

/// A digest of the agent's own log after `since` (a cursor from an earlier digest), for
/// any session: the self-clear waiter reads what was said after its request.
pub(crate) fn log_digest(
    d: &Device,
    s: &Session,
    since: Option<String>,
    limit: Option<usize>,
) -> std::result::Result<serde_json::Value, String> {
    log_of(d, s, since, limit)
}

/// `--replace` from the caller's own session `old`: refused (with the reason) unless it
/// is at a safe point to be replaced (`safe_point`). Returns the background work its
/// Claude's screen shows, which runs on in it: the successor is told, `cx exit` waits.
/// A person at the keyboard (a draft, scrolled back) is waited for up to `DRAFT_WAIT`,
/// as `deliver` waits, before the refusal: a successor already started is not given up
/// over a moment's scroll. Anything else refuses at once.
pub(crate) fn replace_safe(old: &Session) -> Result<Option<String>> {
    let d = store::local_device();
    let start = Instant::now();
    let checked = loop {
        let s = find(&d, &old.id)?.context("this session ended")?;
        let view = preview(&d, &s, false).ok();
        match safe_point(Cycle::Replace, &s, view.as_ref(), false) {
            Err(u) if u.person() && start.elapsed() < DRAFT_WAIT => {
                std::thread::sleep(Duration::from_secs(1))
            }
            other => break other.map(|()| running_background(&s, view.as_ref())),
        }
    };
    checked.map_err(|u| {
        anyhow::anyhow!(
            "this session is not at a safe point to be replaced: {}; nothing handed off (retry \
             once it clears)",
            u.why()
        )
    })
}

/// The background shells, tasks or subagents a Claude's screen shows (`background`);
/// none for other agents, whose screens are unknown to cx.
fn running_background(s: &Session, view: Option<&serde_json::Value>) -> Option<String> {
    (s.provider == "claude")
        .then(|| background(&plain_rows(view?)))
        .flatten()
}

/// `cx compact ID [FOCUS…]`: the agent's compact, then wait until it ended. For a Claude
/// whose log cx reads, its log and screen say whether the compact was done, failed or was
/// interrupted (`wait_compact`); an idle one then waits to settle, one waiting on
/// background subagents ends at once (`background`). Otherwise it waits until the agent
/// settles.
pub fn compact(
    id: &str,
    focus: Vec<String>,
    timeout: u64,
    device: Option<String>,
    dry_run: bool,
) -> Result<()> {
    let (d, id) = target(id, device)?;
    let id = id.as_str();
    require_capability(&d)?;
    let s = checked_worker(&d, id)?;
    let agent = agent_of(&s)?;
    let command = agent
        .compact
        .with_context(|| format!("cx cannot compact {} sessions", agent.label))?;
    let (s, on_agents) = cycle_ready(&d, s, "compact")?;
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
        force: false,
    };
    // Claude's log from here on says how the compact ended (its record says busy through
    // it, and stays busy after while subagents run).
    let cursor = match s.provider == "claude" && !dry_run {
        true => session_log(&d, &s, None, Some(1))
            .ok()
            .and_then(|v| v["cursor"].as_str().map(str::to_owned)),
        false => None,
    };
    anyhow::ensure!(
        dry_run || !on_agents || cursor.is_some(),
        "{id}: its log cannot be read; nothing sent"
    );
    let sent = deliver_guarded(&d, &s, &input, dry_run, &|| {
        still_ready(&d, id, on_agents, "compact")
    })?;
    if dry_run {
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
        return Ok(());
    }
    let timeout = Duration::from_secs(timeout);
    let start = Instant::now();
    let ended = |state: &str, s: Option<&Session>, why: String, code: i32| -> ! {
        println!("{}", report(state, s));
        if !why.is_empty() {
            eprintln!("cx: {why}");
        }
        std::process::exit(code)
    };
    if let Some(cursor) = cursor {
        let s = match wait_compact(&d, id, cursor, timeout)? {
            CompactEnd::Done(s) => s,
            CompactEnd::Failed(s) => ended(
                "failed",
                Some(&s),
                format!(
                    "{id}: Claude took {command} but wrote no summary (for one, too few \
                     messages to compact); its context is as it was (`cx read {id}`)"
                ),
                1,
            ),
            CompactEnd::Unlogged(s, put_back) => ended(
                "interrupted",
                Some(&s),
                if put_back {
                    format!(
                        "{id}: the compact was interrupted (as by Esc) and its context is as \
                         it was; Claude put {command} back in its input box, where it blocks \
                         the next cx send, clear or compact until it is cleared or sent \
                         (`cx read {id} --screen`)"
                    )
                } else {
                    format!(
                        "{id}: the compact ended without Claude logging it (interrupted) and \
                         its context is as it was; if Claude put {command} back in its input \
                         box, it blocks the next cx send, clear or compact until it is \
                         cleared or sent (`cx read {id} --screen`)"
                    )
                },
                1,
            ),
            CompactEnd::Gone => bail!("{id} ended while compacting"),
            CompactEnd::Timeout(s, unread) => ended(
                "timeout",
                s.as_ref(),
                match unread {
                    true => format!(
                        "{id}: its log could not be read, so how the compact ended is unknown \
                         (`cx read {id} --screen`)"
                    ),
                    false => String::new(),
                },
                2,
            ),
        };
        if on_agents {
            let state = settled(&s, 1)
                .filter(|st| *st != "quiet")
                .unwrap_or("background");
            println!("{}", report(state, Some(&s)));
            return Ok(());
        }
        // Done by its log: an idle agent gets a short settle (its record going idle after
        // the compact), not a turn that starts after it; one that runs out is still done.
        let settle = COMPACTED_SETTLE.min(timeout.saturating_sub(start.elapsed()));
        match wait_settled(&d, id, 3, settle)? {
            Waited::Done(s, state) => println!("{}", report(state, Some(&s))),
            Waited::Gone => bail!("{id} ended after compacting"),
            Waited::Timeout(now) => println!("{}", report("compacted", now.as_ref().or(Some(&s)))),
        }
        return Ok(());
    }
    // It starts work: wait for that, then for the end.
    wait_started(&d, id);
    match wait_settled(&d, id, 3, timeout.saturating_sub(start.elapsed()))? {
        Waited::Done(s, state) => println!("{}", report(state, Some(&s))),
        Waited::Gone => bail!("{id} ended while compacting"),
        Waited::Timeout(s) => ended("timeout", s.as_ref(), String::new(), 2),
    }
    Ok(())
}

/// How a compact typed into Claude ended (`wait_compact`).
enum CompactEnd {
    /// Logged with its summary.
    Done(Session),
    /// Logged without a summary (Claude Code 2.1.353, seen live: `Not enough messages to
    /// compact.` on a conversation with nothing in it).
    Failed(Session),
    /// Its work gone from the screen with nothing logged (seen live: Esc during
    /// `Compacting conversation…` logs nothing and puts `/compact` back in the box);
    /// whether `/compact` was seen put back.
    Unlogged(Session, bool),
    Gone,
    /// Out of time; whether its log could not be read at the last look.
    Timeout(Option<Session>, bool),
}

/// How long an idle agent's compact, done by its log, waits for the agent to report
/// itself settled before it is reported `compacted` (assumed: 5 s; a turn that starts
/// right after the compact is not waited out).
const COMPACTED_SETTLE: Duration = Duration::from_secs(5);

/// How long the box must be back, nothing at work and nothing logged, before a compact
/// counts as ended unlogged (`compact_seen`): after its work was seen on the screen
/// (assumed: 3 s, for the log to be written), or when it never was (assumed: 10 s, for
/// the compact to start).
const UNLOGGED_AFTER_WORK: Duration = Duration::from_secs(3);
const UNLOGGED_UNSEEN: Duration = Duration::from_secs(10);

/// What one look at a compact shows (`compact_seen`).
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Pending,
    Done,
    Failed,
    /// Whether `/compact` was seen put back in the box.
    Unlogged(bool),
}

/// The decision `wait_compact` makes on what it saw: `logged`, the compact's outcome in
/// Claude's log since the caller's cursor (`compact_logged`, kept once seen); `now`, the
/// box on this look (`compact_box`); `back_for`, how long the box has been back with
/// nothing at work; `worked`, whether the screen showed the compact (or a turn) at work
/// since it was typed. A logged compact ends at once, done or failed, whatever the screen
/// shows (a turn a report starts right after it is not waited out). One with nothing
/// logged ends only on a positive sign that its work is gone: `/compact` put back in the
/// box after its work was seen (an Esc), or the box back with nothing at work for
/// `UNLOGGED_AFTER_WORK` (its work seen) or `UNLOGGED_UNSEEN`.
fn compact_seen(
    logged: Option<bool>,
    now: CompactBox,
    back_for: Option<Duration>,
    worked: bool,
) -> Seen {
    match logged {
        Some(true) => return Seen::Done,
        Some(false) => return Seen::Failed,
        None => {}
    }
    let put_back = now == CompactBox::PutBack;
    match back_for {
        _ if put_back && worked => Seen::Unlogged(true),
        Some(t) if t >= UNLOGGED_AFTER_WORK && worked => Seen::Unlogged(put_back),
        Some(t) if t >= UNLOGGED_UNSEEN => Seen::Unlogged(put_back),
        _ => Seen::Pending,
    }
}

/// Wait for the compact typed into Claude `id` to end, by its log since `cursor` (taken
/// before typing) and its screen (`compact_seen`; its own idle report only where no box
/// shows), not by its busy report: busy all along while subagents run, and not the
/// evidence of how a compact ended. Once the compact is in the log it is kept, so a
/// later read that no longer holds it changes nothing.
fn wait_compact(d: &Device, id: &str, cursor: String, timeout: Duration) -> Result<CompactEnd> {
    let start = Instant::now();
    let mut watch = CompactWatch::default();
    loop {
        let Some(s) = find(d, id)? else {
            return Ok(CompactEnd::Gone);
        };
        let log = match watch.logged.is_none() {
            true => session_log(d, &s, Some(cursor.clone()), Some(200)).ok(),
            false => None,
        };
        let shown = preview(d, &s, false)
            .ok()
            .map_or(CompactBox::Hidden, |v| compact_box(&plain_rows(&v)));
        // With no box recognised, Claude's own idle report stands for it being back.
        let shown = match shown {
            CompactBox::Hidden if s.activity.as_deref() == Some("idle") => CompactBox::Back,
            other => other,
        };
        match watch.look(log.as_ref(), shown, Instant::now()) {
            Seen::Done => return Ok(CompactEnd::Done(s)),
            Seen::Failed => return Ok(CompactEnd::Failed(s)),
            Seen::Unlogged(put_back) => return Ok(CompactEnd::Unlogged(s, put_back)),
            Seen::Pending => {}
        }
        if start.elapsed() >= timeout {
            return Ok(CompactEnd::Timeout(Some(s), watch.unread));
        }
        std::thread::sleep(poll(d));
    }
}

/// What `wait_compact` saw of a compact so far, one look at a time (`look`).
#[derive(Default)]
struct CompactWatch {
    /// Its outcome in the log (`compact_logged`), kept once seen.
    logged: Option<bool>,
    /// The screen showed it (or a turn) at work since it was typed.
    worked: bool,
    /// Since when the box has been back with nothing at work, counted only on looks whose
    /// log read showed no compact.
    back_since: Option<Instant>,
    /// The log was needed and could not be read at the last look.
    unread: bool,
}
impl CompactWatch {
    /// One look: the log read since the caller's cursor (None: it could not be read, or
    /// is not needed any more), the box (`compact_box`), and the time of the look. A look
    /// whose log could not be read says nothing about an interrupt: it ends the hold
    /// (`back_since`), so a stalled read never reads as one.
    fn look(&mut self, log: Option<&serde_json::Value>, shown: CompactBox, now: Instant) -> Seen {
        if self.logged.is_none() {
            self.logged = log.and_then(compact_logged);
        }
        self.unread = self.logged.is_none() && log.is_none();
        self.worked |= shown == CompactBox::Working;
        self.back_since = match shown {
            _ if self.unread => None,
            CompactBox::Back | CompactBox::PutBack => self.back_since.or(Some(now)),
            _ => None,
        };
        if self.unread {
            return Seen::Pending;
        }
        let back_for = self.back_since.map(|t| now.saturating_duration_since(t));
        compact_seen(self.logged, shown, back_for, self.worked)
    }
}

/// The start of the summary a compact leaves in Claude's log (a user entry, so a `prompt`
/// in the digest; Claude Code 2.1.353, seen live).
const COMPACT_SUMMARY: &str = "This session is being continued from a previous conversation";

/// A compact's outcome in a log digest: None until Claude logs the `/compact` command
/// (with its focus), which it does only once the compact ended (Claude Code 2.1.353, seen
/// live: after its boundary and the summary when it compacted; with `Not enough messages
/// to compact.` and no summary when it did not); then whether its summary came before it.
fn compact_logged(log: &serde_json::Value) -> Option<bool> {
    let entries = log["entries"].as_array()?;
    let at = entries.iter().rposition(|e| {
        e["kind"] == "command"
            && e["text"]
                .as_str()
                .is_some_and(|t| t == "/compact" || t.starts_with("/compact "))
    })?;
    Some(entries[..at].iter().any(|e| {
        e["kind"] == "prompt"
            && e["text"]
                .as_str()
                .is_some_and(|t| t.trim_start().starts_with(COMPACT_SUMMARY))
    }))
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
    let (d, id) = target(id, device)?;
    match write_handoff(&d, &id, out, Duration::from_secs(timeout), dry_run)? {
        Handoff::Written(path) => println!("{path}"),
        Handoff::DryRun => {}
        Handoff::Timeout(path) => {
            println!("{}", report("timeout", None));
            eprintln!("cx: {path} not written yet; check `cx read {id}`");
            std::process::exit(2)
        }
    }
    Ok(())
}

pub enum Handoff {
    Written(String),
    DryRun,
    Timeout(String),
}

/// Have an idle owned agent write its handoff to `out` (default: a new file in the
/// device's temp folder); wait until the file holds something and the agent settles.
pub fn write_handoff(
    d: &Device,
    id: &str,
    out: Option<String>,
    timeout: Duration,
    dry_run: bool,
) -> Result<Handoff> {
    require_capability(d)?;
    let s = checked(d, id)?;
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
    let (path, size) = device_file(d, &out)?;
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
        force: false,
    };
    let sent = deliver(d, &s, &input, dry_run)?;
    if dry_run {
        println!("would send to {}: {}", label(&s), show_bytes(&sent));
        return Ok(Handoff::DryRun);
    }
    wait_started(d, id);
    let start = Instant::now();
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        match wait_settled(d, id, 3, remaining)? {
            Waited::Done(..) if device_file(d, &path)?.1 > 0 => return Ok(Handoff::Written(path)),
            Waited::Done(..) if start.elapsed() < timeout => {
                std::thread::sleep(poll(d) * 3);
            }
            Waited::Gone => bail!("{id} ended before writing {path}"),
            _ => return Ok(Handoff::Timeout(path)),
        }
    }
}

/// A small file's bytes from a device (16 MiB at most), read in checked chunks.
pub fn fetch_file(d: &Device, path: &str) -> Result<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if d.target.is_none() {
        return std::fs::read(path).with_context(|| path.to_string());
    }
    let encoded = crate::files::encode_path(std::path::Path::new(path));
    let info = transport::request(
        d,
        Operation::FileInfo {
            path: encoded.clone(),
            follow: false,
        },
    )?;
    anyhow::ensure!(info["kind"] == "file", "{path} is not a file on {}", d.name);
    let size = info["size"].as_u64().unwrap_or(0);
    anyhow::ensure!(size <= 16 * 1024 * 1024, "{path} is over 16 MiB");
    let identity = info["identity"]
        .as_str()
        .context("no file identity")?
        .to_string();
    let mut bytes = Vec::with_capacity(size as usize);
    while (bytes.len() as u64) < size {
        let chunk = transport::request(
            d,
            Operation::ReadChunk {
                path: encoded.clone(),
                offset: bytes.len() as u64,
                limit: 96 * 1024,
                identity: identity.clone(),
            },
        )?;
        let data = STANDARD.decode(chunk["data"].as_str().context("no chunk data")?)?;
        anyhow::ensure!(!data.is_empty(), "{path} ended early");
        bytes.extend(data);
    }
    Ok(bytes)
}

/// A device's path as another device should see it: under the local home it becomes
/// `~/…` (another device's user may have another home); anything else stays.
pub fn portable_path(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// `cx move ID -d DEVICE [--dir DIR] [--sync PATH]…`: continue an owned agent on another
/// device. Each step prints one JSON line; a failed step stops the move and the old
/// session keeps running. The old one is stopped only after the new one has its prompt.
pub fn move_session(
    id: &str,
    to: String,
    dir: Option<String>,
    sync: Vec<String>,
    from: Option<String>,
    timeout: u64,
) -> Result<()> {
    let step = |name: &str, extra: serde_json::Value| {
        let mut v = serde_json::json!({"step": name});
        if let (Some(m), serde_json::Value::Object(e)) = (v.as_object_mut(), extra) {
            m.extend(e);
        }
        println!("{v}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    };
    let (src, id) = target(id, from)?;
    let dest = crate::device(Some(to))?;
    anyhow::ensure!(src.id != dest.id, "{id} already runs on {}", dest.name);
    anyhow::ensure!(
        src.target.is_none() || dest.target.is_none() || sync.is_empty(),
        "--sync runs between this device and one other: run the move on {} or {}",
        src.name,
        dest.name
    );
    let s = checked(&src, &id)?;
    let agent = agent_of(&s)?;
    require_idle(&s, "moving")?;
    let view = preview(&src, &s, false).ok();
    if let Some(what) = running_background(&s, view.as_ref()) {
        bail!(
            "{} still runs background work that would end with the move: {what}. Wait for it, \
             or have it stop what is not needed, then move it",
            label(&s)
        );
    }
    let owned = owned_list()?
        .into_iter()
        .find(|o| o.device == src.id && o.id == id)
        .context("not owned")?;
    let source_dir = if owned.directory.is_empty() {
        crate::files::decode_path(&s.directory)?
            .display()
            .to_string()
    } else {
        owned.directory.clone()
    };
    let there = dir.unwrap_or_else(|| {
        if src.target.is_none() {
            portable_path(&source_dir)
        } else {
            source_dir.clone()
        }
    });
    // 1. Files first: nothing changes for the agent if a sync fails.
    for p in &sync {
        let local = if src.target.is_none() {
            let p = std::path::Path::new(p);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                std::path::Path::new(&source_dir).join(p)
            }
        } else {
            std::path::PathBuf::from(p)
        };
        let local_s = local.display().to_string();
        let remote = if src.target.is_none() {
            portable_path(&local_s)
        } else {
            local_s.clone()
        };
        let (from_arg, to_arg) = if src.target.is_none() {
            (local_s.clone(), format!("{}:{remote}", dest.name))
        } else {
            (format!("{}:{local_s}", src.name), portable_path(&local_s))
        };
        crate::sync::run(
            &from_arg,
            &to_arg,
            crate::sync::Options {
                delete: false,
                exclude: Vec::new(),
                dry_run: false,
            },
        )?;
        step("sync", serde_json::json!({"from": from_arg, "to": to_arg}));
    }
    // An absolute folder is checked now; `~/…` resolves on the device at launch (a
    // missing one fails the launch, and the old session keeps running).
    if there.starts_with('/') {
        let info = transport::request(
            &dest,
            Operation::FileInfo {
                path: there.clone(),
                follow: true,
            },
        )?;
        anyhow::ensure!(
            info["kind"] == "directory",
            "{there} is not a folder on {}: --sync it, clone it there, or give --dir",
            dest.name
        );
    }
    // 2. The handoff, written where the agent runs, then copied to the new device.
    let path = match write_handoff(&src, &id, None, Duration::from_secs(timeout), false)? {
        Handoff::Written(p) => p,
        Handoff::Timeout(p) => bail!("{id} did not write {p} in time; nothing moved"),
        Handoff::DryRun => unreachable!(),
    };
    step("handoff", serde_json::json!({"path": path}));
    let bytes = fetch_file(&src, &path)?;
    let landed = if dest.target.is_none() {
        let local = std::env::temp_dir().join(format!(
            "cx-in-{}",
            std::path::Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("handoff.md")
        ));
        std::fs::write(&local, &bytes)?;
        local.display().to_string()
    } else {
        push_bytes(&dest, &path, &bytes)?
    };
    step(
        "copied",
        serde_json::json!({"path": landed, "device": dest.name}),
    );
    // 3. The same agent, name, model and permissions there.
    let launched = crate::cli::start_detached(
        agent.id,
        crate::cli::LaunchArgs {
            dir: Some(there.clone()),
            device: Some(dest.id.clone()),
            yolo: owned.yolo,
            normal: !owned.yolo,
            detach: true,
            prompt: Some(handoff_prompt(agent.id, &landed)),
            // A named worker keeps its name, and so stays named; an unnamed one's name was
            // derived, and passing it would make the new one named (peer-drivable).
            name: (owned.named && !owned.name.is_empty()).then(|| owned.name.clone()),
            model: owned.model.clone(),
            effort: owned.effort.clone(),
            ..Default::default()
        },
    )?;
    step("started", launched.clone());
    if launched.get("error").is_some() || launched["id"].as_str().is_none() {
        bail!(
            "the new session did not take its handoff ({}); {id} keeps running on {}",
            launched["error"].as_str().unwrap_or("no id"),
            src.name
        );
    }
    // 4. Only now the old one stops.
    crate::cli::kill(&id, Some(src.id.clone()), true)?;
    step("stopped", serde_json::json!({"id": id, "device": src.name}));
    Ok(())
}

/// What cx does about a startup question an agent asks before its first prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Move the menu cursor to the option holding this text, then Enter.
    Choose(&'static str),
    /// Enter, accepting what the screen offers (a theme, a notice).
    Enter,
    /// Escape, declining (an update menu whose Enter would install).
    Escape,
    /// Never answered by cx: a person signs in.
    Never,
}
pub struct Dialog {
    pub name: &'static str,
    /// Any of these (lower case) on screen means this dialog.
    pub seen: &'static [&'static str],
    pub answer: Answer,
}
/// Startup questions, first match wins: sign-in first (never answered), then the
/// permission and trust prompts, then notices. A detached worker answers these itself;
/// anything else on screen is not a dialog and gets no keys.
pub const DIALOGS: &[Dialog] = &[
    Dialog {
        name: "login",
        seen: &["select login method", "sign in with chatgpt"],
        answer: Answer::Never,
    },
    Dialog {
        name: "update",
        seen: &["update now", "skip until next version"],
        answer: Answer::Escape,
    },
    Dialog {
        name: "bypass",
        seen: &["bypass permissions mode", "yes, i accept"],
        answer: Answer::Choose("yes, i accept"),
    },
    // Codex 0.174 (captured 2026-12-18): "Trust this folder? Codex can read, edit, and
    // run files here…", "› 1. Trust and continue", "2. Back to Agent Command Center".
    // Before Claude's entry, whose "trust this folder" it also shows.
    Dialog {
        name: "codex-trust",
        seen: &["trust and continue"],
        answer: Answer::Choose("trust and continue"),
    },
    Dialog {
        name: "trust",
        seen: &[
            "quick safety check",
            "do you trust",
            "trust the files",
            "trust this folder",
            "trust the contents",
            "yes, i trust",
        ],
        answer: Answer::Choose("yes, i trust"),
    },
    Dialog {
        name: "codex-trust",
        seen: &["allow codex to work"],
        answer: Answer::Choose("yes"),
    },
    Dialog {
        name: "theme",
        seen: &["choose the text style"],
        answer: Answer::Enter,
    },
    Dialog {
        name: "notice",
        seen: &["press enter to continue"],
        answer: Answer::Enter,
    },
];
pub fn startup_dialog(screen: &[String]) -> Option<&'static Dialog> {
    let lower: Vec<String> = screen.iter().map(|l| l.to_lowercase()).collect();
    DIALOGS
        .iter()
        .find(|d| lower.iter().any(|l| d.seen.iter().any(|w| l.contains(w))))
}
/// The menu line under the cursor (`❯`, `›` or `>` starting the line), lower case.
pub fn selected_option(screen: &[String]) -> Option<String> {
    screen.iter().find_map(|l| {
        let t = l.trim_start();
        ['❯', '›', '>']
            .iter()
            .find_map(|m| t.strip_prefix(*m))
            .filter(|rest| rest.starts_with(' ') && !rest.trim().is_empty())
            .map(|rest| rest.trim().to_lowercase())
    })
}

/// Ready for a first prompt: idle by its own report; or, from an agent that reports
/// nothing yet (a fresh Codex has no thread), quiet for 2 s with something on screen.
/// Never while running or waiting, never into a startup question (checked first).
pub fn ready(s: &Session, screen: &[String]) -> bool {
    match s.activity.as_deref() {
        Some("idle") => true,
        Some("running" | "waiting") => false,
        _ => s.idle_seconds.is_some_and(|a| a >= 2) && !screen.is_empty(),
    }
}

/// Record a session just started with `--detach` as owned by this caller.
pub fn own(d: &Device, s: &Session, launch: &Launch) -> Result<Owned> {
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
        name: s.name.clone(),
        named: launch.named,
        directory: crate::files::decode_path(&s.directory)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| s.directory.clone()),
        yolo: launch.yolo,
        model: launch.model.clone(),
        effort: launch.effort.clone(),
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

/// After a `--detach` launch: answer the agent's startup questions (`DIALOGS`), wait until
/// it is ready for its first prompt, then type it (when there is one). Returns the dialogs
/// answered (a trust question by the device itself where it does that,
/// `crate::trust_answer`). Keys go only to a screen that held still for one poll, and only for a
/// dialog in the table; the bypass prompt is accepted only for a launch that asked for it.
pub fn first_prompt(
    d: &Device,
    s: &Session,
    text: Option<&str>,
    yolo: bool,
) -> Result<Vec<&'static str>> {
    let start = Instant::now();
    let timeout = ready_timeout();
    let mut answered: Vec<&'static str> = Vec::new();
    let mut last: Option<Vec<String>> = None;
    let device_answers_trust = if d.target.is_none() {
        crate::trust_answer::enabled()
    } else {
        capabilities(d)?
            .iter()
            .any(|c| c == crate::trust_answer::CAPABILITY)
    };
    loop {
        let Some(live) = find(d, &s.id)? else {
            bail!("{} ended before its first prompt", s.id);
        };
        // A loaded machine's slow screen read is read again until the ready timeout, for
        // every provider: it is not a failed launch.
        let view = match preview(d, &live, false) {
            Err(e) if slow(&e) && start.elapsed() < timeout => {
                std::thread::sleep(poll(d));
                continue;
            }
            v => v?,
        };
        let screen = screen_text(&lines_of(&view), None);
        let still = last.as_ref() == Some(&screen);
        last = Some(screen.clone());
        if let Some(dialog) = startup_dialog(&screen) {
            if device_answers_trust
                && crate::trust_answer::answers(dialog)
                && start.elapsed() < crate::trust_answer::BOUND + Duration::from_secs(5)
            {
                // The device answers this one itself (`trust-answer-v1`): two answerers
                // would race on the cursor. Past its bound, it is answered here.
                if !answered.contains(&dialog.name) {
                    answered.push(dialog.name);
                }
            } else if still {
                anyhow::ensure!(
                    answered.len() < 8,
                    "{} keeps asking startup questions (`cx read {}`)",
                    s.id,
                    s.id
                );
                answer(d, &s.id, dialog, yolo)?;
                answered.push(dialog.name);
                last = None;
            }
        } else if still && ready(&live, &screen) {
            if let Some(text) = text {
                let live = checked(d, &s.id)?;
                deliver(
                    d,
                    &live,
                    &Input {
                        text: Some(text.to_string()),
                        keys: Vec::new(),
                        enter: true,
                        force: false,
                    },
                    false,
                )?;
            }
            return Ok(answered);
        }
        if start.elapsed() >= timeout {
            return Err(NotReady {
                id: s.id.clone(),
                secs: timeout.as_secs(),
            }
            .into());
        }
        std::thread::sleep(poll(d));
    }
}

/// A new session that did not report itself ready in time ([`first_prompt`]).
#[derive(Debug)]
pub struct NotReady {
    pub id: String,
    pub secs: u64,
}
impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} did not report itself ready within {} s (`cx read {}`); send the prompt with \
             `cx send` once it is",
            self.id, self.secs, self.id
        )
    }
}
impl std::error::Error for NotReady {}

/// How long a new session has to report itself ready: 90 s (debug builds take
/// `CX_TEST_READY_SECS`, so tests/succession_pty.py's never-ready agent stays fast).
fn ready_timeout() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(s) = std::env::var("CX_TEST_READY_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return Duration::from_secs(s);
    }
    Duration::from_secs(90)
}

fn keys(d: &Device, id: &str, names: &[&str]) -> Result<()> {
    let live = checked(d, id)?;
    deliver(
        d,
        &live,
        &Input {
            text: None,
            keys: names.iter().map(|k| k.to_string()).collect(),
            enter: false,
            force: false,
        },
        false,
    )?;
    Ok(())
}

/// Answer one startup dialog. A menu choice moves the cursor one step at a time and
/// checks the screen after each, so Enter lands only on the named option.
fn answer(d: &Device, id: &str, dialog: &Dialog, yolo: bool) -> Result<()> {
    match dialog.answer {
        Answer::Never => bail!(
            "{id} needs a sign-in on {} (`cx read {id}`): log in there once, then start it again",
            d.name
        ),
        Answer::Enter => keys(d, id, &["enter"]),
        Answer::Escape => keys(d, id, &["escape"]),
        Answer::Choose(option) => {
            anyhow::ensure!(
                dialog.name != "bypass" || yolo,
                "{id} asks to accept bypass mode, which this launch did not ask for"
            );
            choose(
                id,
                dialog,
                option,
                || {
                    let live = find(d, id)?.with_context(|| format!("{id} has ended"))?;
                    Ok(screen_text(&lines_of(&preview(d, &live, false)?), None))
                },
                |key| keys(d, id, &[key]),
                poll(d),
            )
        }
    }
}

/// Pick `option` in a dialog's menu: read the screen, step the cursor one line at a time
/// (`key("down")`/`key("up")`) and look again, and press `key("enter")` only once the
/// line under the cursor holds `option`. `screen` may refuse (an error stops the choice
/// before any further key).
pub(crate) fn choose(
    id: &str,
    dialog: &Dialog,
    option: &str,
    mut screen: impl FnMut() -> Result<Vec<String>>,
    mut key: impl FnMut(&str) -> Result<()>,
    pause: Duration,
) -> Result<()> {
    let mut direction = "down";
    let mut previous: Option<String> = None;
    for _ in 0..12 {
        let screen = screen()?;
        let Some(selected) = selected_option(&screen) else {
            bail!(
                "{id}: the {} question shows no menu cursor (`cx read {id}`)",
                dialog.name
            );
        };
        if selected.contains(option) {
            return key("enter");
        }
        // At the end of the list the cursor stops: go the other way.
        if previous.as_ref() == Some(&selected) {
            direction = if direction == "down" { "up" } else { "down" };
        }
        previous = Some(selected);
        key(direction)?;
        std::thread::sleep(pause);
    }
    bail!(
        "{id}: could not find {option:?} in the {} question (`cx read {id}`)",
        dialog.name
    )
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

    /// A scrolled box whose visible rows end cx's text is cx's however far it scrolled or
    /// how it re-wraps (N1, N2); anything typed or pasted after cx's text shows at its end
    /// and never is. One collapsed paste is told from a paste next to text or another.
    #[test]
    fn submit_takes_long_input_for_a_mouse_only_when_the_program_draws() {
        let t = Instant::now();
        let s = Duration::from_secs;
        assert!(!mouse_only(None, Some(t + s(9)), t + s(9)));
        // Too short; drew nothing; drew only at once (a key may be unread); drew since.
        assert!(!mouse_only(Some(t), Some(t + s(2)), t + s(2)));
        assert!(!mouse_only(Some(t), None, t + s(9)));
        assert!(!mouse_only(Some(t), Some(t), t + s(9)));
        assert!(mouse_only(Some(t), Some(t + s(2)), t + s(3)));
    }

    #[test]
    fn submit_says_what_held_enter_back() {
        let mut h = Held::default();
        h.add("a", Duration::from_millis(400));
        assert_eq!(h.to_string(), "");
        h.add("b", Duration::from_millis(700));
        h.add("b", Duration::from_millis(700));
        h.slowest = Duration::from_millis(250);
        assert_eq!(
            h.to_string(),
            " (Enter held back: b, 1 s; slowest look 0.2 s)"
        );
    }

    #[test]
    fn agent_control_box_seen_keeps_a_scrolled_box_of_cxs_text() {
        let mine = squeeze("one two three four five six seven eight nine ten");
        let seen = |l: &[&str]| box_seen(&serde_json::json!({"lines": l}), &mine);
        let at80 = seen(&[
            "earlier output",
            "─── ↑ 2 more ──────── name ─",
            "  six seven eight",
            "  nine ten",
            "────────",
            "  ⏵⏵ bypass permissions on",
        ]);
        assert_eq!(at80, scrolled_mine(&mine));
        // Resized: more hidden rows, others shown.
        assert_eq!(
            seen(&["─── ↑ 5 more ─ name ─", "  eight ni", "  ne ten", "──"]),
            at80
        );
        // Their keys or a paste after cx's text, or cx's text still going in: not cx's.
        for other in [
            ["─── ↑ 2 more ─", "  nine ten and mine", "──"],
            ["─── ↑ 2 more ─", "  nine ten[Pasted text #2]", "──"],
            ["─── ↑ 2 more ─", "  five six seven", "──"],
        ] {
            assert_ne!(seen(&other), at80, "{other:?}");
            assert_ne!(seen(&other), mine, "{other:?}");
        }
        // An unscrolled box is its text, as before.
        assert_eq!(
            seen(&[
                "❯\u{a0}one two three four five six",
                "  seven eight nine ten",
                "──"
            ]),
            mine
        );
        assert!(one_paste(&squeeze("[Pasted text #3 +12 lines]")));
        assert!(one_paste(&squeeze("[Pasted text #1]")));
        for not in [
            "[Pasted text #1][Pasted text #2]",
            "MINE[Pasted text #1]",
            "[Pasted text #1] and mine",
            "plain words",
        ] {
            assert!(!one_paste(&squeeze(not)), "{not}");
        }
    }

    /// After client input that came before cx's text settled, the box counts as cx's
    /// only if it shows cx's whole text (R1); a re-wrap keeps it the same (R2).
    #[test]
    fn agent_control_box_text_is_cxs_whole_text_however_wrapped() {
        let text = squeeze("a prompt for the box, ending in the words it ends in");
        let of = |l: &[&str]| box_text(&serde_json::json!({"lines": l}));
        let at80 = of(&[
            "❯\u{a0}a prompt for the box, ending in the",
            "  words it ends in",
            "────",
        ]);
        assert_eq!(at80, text);
        // Re-wrapped at another width: the same text.
        assert_eq!(
            of(&[
                "❯\u{a0}a prompt for the box,",
                "  ending in the words it",
                "  ends in",
                "──"
            ]),
            at80
        );
        // Their words after, before (keys between cx's read and its text) or a paste after.
        assert_ne!(
            of(&["❯\u{a0}a prompt for the box, ending in the words it ends in and mine"]),
            text
        );
        assert_ne!(
            of(&["❯\u{a0}MINEa prompt for the box, ending in the words it ends in"]),
            text
        );
        // A collapsed paste or a scrolled box is never cx's whole text.
        assert_ne!(of(&["❯\u{a0}[Pasted text #1]"]), text);
        assert_ne!(
            of(&[
                "─── ↑ 1 more ─── name ─",
                "  ending in the words it ends in",
                "──"
            ]),
            squeeze("ending in the words it ends in")
        );
        assert_eq!(of(&["❯\u{a0}"]), "");
    }

    /// `cx exit` and `--replace` act on the caller's session only when the caller runs
    /// in it: a forged `$TMUX` or `$TMUX_PANE` from outside is refused.
    #[test]
    fn the_callers_session_needs_its_server_pane_and_process_tree() {
        let s = session(None, None);
        let panes = vec![("%4".to_string(), 400), ("%5".to_string(), 500)];
        let here = [77, 60, 500];
        assert_eq!(runs_in(&s, "1", &panes, Some("%5"), &here), Ok(()));
        assert!(
            runs_in(&s, "2", &panes, Some("%5"), &here).is_err(),
            "server"
        );
        assert!(runs_in(&s, "1", &panes, None, &here).is_err(), "no pane");
        assert!(runs_in(&s, "1", &panes, Some("%9"), &here).is_err(), "pane");
        // Its pane named, but run from elsewhere (or from the session's other pane).
        assert!(
            runs_in(&s, "1", &panes, Some("%5"), &[77, 60]).is_err(),
            "tree"
        );
        assert!(
            runs_in(&s, "1", &panes, Some("%5"), &[77, 400]).is_err(),
            "pane tree"
        );
        assert!(ancestors().first() == Some(&std::process::id()));
    }

    /// Ids and names select only exactly, among this terminal's own sessions, on the
    /// given device when there is one; two that match are refused and both named.
    #[test]
    fn a_target_is_an_exact_owned_id_or_name_and_several_refuse() {
        let s = session(None, None);
        let at = |device: &str, id: &str, name: &str| Owned {
            device: device.into(),
            id: id.into(),
            name: name.into(),
            ..owned(&s)
        };
        let mine = [
            at("ody", "cx-2ce1", "W5"),
            at("ody", "cx-a", "W6"),
            at("tra", "cx-b", "W6"),
            at("ody", "cx-same", ""),
            at("tra", "cx-same", ""),
        ];
        let name = |d: &str| format!("<{d}>");
        let hit = |arg: &str, d: Option<&str>| {
            owned_target(&mine, arg, d, name)
                .unwrap()
                .map(|o| (o.device.clone(), o.id.clone()))
        };
        let pair = |d: &str, id: &str| Some((d.to_string(), id.to_string()));
        assert_eq!(hit("cx-2ce1", None), pair("ody", "cx-2ce1"));
        assert_eq!(hit("W5", None), pair("ody", "cx-2ce1"));
        assert_eq!(hit("cx-2ce", None), None, "a prefix is not an id");
        assert_eq!(hit("w5", None), None);
        assert_eq!(hit("cx-2ce1", Some("tra")), None);
        assert_eq!(hit("W6", Some("tra")), pair("tra", "cx-b"));
        assert_eq!(hit("cx-same", Some("tra")), pair("tra", "cx-same"));
        // An outside terminal's id copied from the hub never picks a worker named
        // like it (the terminal may have closed since).
        let named_ext = [at("ody", "cx-2ce1", "ext-0123456789abcdef")];
        let found = owned_target(&named_ext, "ext-0123456789abcdef", Some("ody"), name).unwrap();
        assert!(found.is_none(), "an ext- id matched a worker's name");
        for arg in ["W6", "cx-same"] {
            let e = owned_target(&mine, arg, None, name)
                .unwrap_err()
                .to_string();
            assert!(e.contains(" on <ody>") && e.contains(" on <tra>"), "{e}");
            // Two sessions with the typed id differ only by device.
            assert_eq!(e.ends_with("(use -d DEVICE)"), arg == "cx-same", "{e}");
        }
    }

    /// A plain read of a shell is its newest lines: the screen down to the prompt and
    /// the scrollback above it, through the helper's real preview (whose `lines` keep
    /// the top of a capture). A helper that ignores history pages gives the screen,
    /// never older lines in its place.
    #[test]
    fn a_shell_read_is_the_screen_and_the_scrollback_above_it() {
        assert_eq!(
            shell_read("shell", false, false, None),
            Some(SHELL_READ_LINES)
        );
        assert_eq!(shell_read("shell", false, false, Some(7)), Some(7));
        assert_eq!(
            shell_read("shell", false, false, Some(9000)),
            Some(SHELL_READ_MAX)
        );
        assert_eq!(shell_read("shell", true, false, None), None);
        assert_eq!(shell_read("shell", true, true, None), Some(SHELL_READ_MAX));
        assert_eq!(shell_read("claude", true, true, Some(40)), Some(40));
        assert_eq!(shell_read("claude", false, false, None), None);
        assert_eq!(shell_read("codex", false, false, Some(3)), None);

        let mut history: Vec<String> = (0..600).map(|i| format!("old {i}")).collect();
        history.push("| \x1b[1m0MiB / 24564MiB\x1b[0m |".into());
        history.extend((0..40).map(|i| format!("gpu {i}")));
        let screen: Vec<String> = ["$ uptime", " 10:00 up 3 days", "$ "]
            .into_iter()
            .map(String::from)
            .chain((0..21).map(|_| String::new()))
            .collect();
        let fake = crate::sessions::fake_shell_preview(history.clone(), screen.clone(), true);
        let (out, with_history) = last_lines(&fake, SHELL_READ_LINES).unwrap();
        assert!(with_history);
        assert_eq!(out.len(), SHELL_READ_LINES, "{out:?}");
        assert_eq!(out.last().unwrap(), "$", "{out:?}");
        assert!(out.contains(&"| 0MiB / 24564MiB |".to_string()), "{out:?}");
        assert!(out.contains(&"$ uptime".to_string()));
        let (out, _) = last_lines(&fake, 5).unwrap();
        assert_eq!(
            out,
            ["gpu 38", "gpu 39", "$ uptime", " 10:00 up 3 days", "$"]
        );

        // A short history comes whole.
        let fake =
            crate::sessions::fake_shell_preview(history[595..].to_vec(), screen.clone(), true);
        let (out, _) = last_lines(&fake, SHELL_READ_LINES).unwrap();
        assert_eq!(out.first().unwrap(), "old 595");
        assert_eq!(out.last().unwrap(), "$");

        let old = crate::sessions::fake_shell_preview(history, screen, false);
        let (out, with_history) = last_lines(&old, SHELL_READ_LINES).unwrap();
        assert!(!with_history);
        assert_eq!(out, ["$ uptime", " 10:00 up 3 days", "$"]);
    }

    /// A pane taller than the helper's 60 `lines` still reads down to its prompt: with
    /// `-n` under its height, with no history, on an old helper.
    #[test]
    fn a_tall_pane_reads_down_to_its_prompt() {
        use crate::sessions::fake_shell_preview as fake;
        let tall: Vec<String> = (0..79)
            .map(|i| format!("row {i}"))
            .chain(["$ PROMPT".to_string()])
            .collect();
        let history: Vec<String> = (0..300).map(|i| format!("old {i}")).collect();
        let cases = [
            (fake(history.clone(), tall.clone(), true), 40, 40),
            (fake(history.clone(), tall.clone(), true), 120, 120),
            (fake(vec![], tall.clone(), true), 120, 80),
            (fake(history.clone(), tall.clone(), false), 120, 80),
        ];
        for (fetch, want, len) in &cases {
            let (out, _) = last_lines(fetch, *want).unwrap();
            assert_eq!(
                (out.len(), out.last().unwrap().as_str()),
                (*len, "$ PROMPT")
            );
        }
    }

    /// `--scrollback` gives its full count with blank rows under the prompt.
    #[test]
    fn a_scrollback_read_gives_its_count_below_a_short_screen() {
        use crate::sessions::fake_shell_preview as fake;

        let history: Vec<String> = (0..900).map(|i| format!("old {i}")).collect();
        let short: Vec<String> = ["$ clear", "$ "]
            .into_iter()
            .map(String::from)
            .chain((0..22).map(|_| String::new()))
            .collect();
        let fetch = fake(history.clone(), short.clone(), true);
        let (out, with_history) = last_lines(&fetch, SHELL_READ_MAX).unwrap();
        assert!(with_history);
        assert_eq!(out.len(), SHELL_READ_MAX);
        assert_eq!(out[0], "old 402");
        assert_eq!(out.last().unwrap(), "$");
    }

    /// Output arriving between the screen read and the history page: a history that
    /// grew is read again; one at its limit (same size, content moved) never repeats
    /// or drops rows.
    #[test]
    fn history_that_moves_between_reads_is_never_joined_wrong() {
        use crate::sessions::fake_shell_preview as fake;
        let rows = |from: usize, to: usize| -> Vec<String> {
            (from..to).map(|i| format!("L{i}")).collect()
        };
        let calls = std::cell::Cell::new(0);
        let a = fake(rows(0, 600), rows(600, 624), true);
        let b = fake(rows(0, 610), rows(610, 634), true);
        let grows = |scrollback: bool, start: Option<u32>| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                a(scrollback, start)
            } else {
                b(scrollback, start)
            }
        };
        let (out, with_history) = last_lines(&grows, SHELL_READ_LINES).unwrap();
        assert!(with_history);
        assert_eq!(out.first().unwrap(), "L514");
        assert_eq!(out.last().unwrap(), "L633");

        // Blank rows under the prompt make the page stop inside the screen, where it is
        // checked against the screen read before.
        let screen = |from: usize, written: usize| -> Vec<String> {
            rows(from, from + written)
                .into_iter()
                .chain((written..24).map(|_| String::new()))
                .collect()
        };
        for (want, written) in [
            (SHELL_READ_LINES, 24),
            (SHELL_READ_MAX, 24),
            (SHELL_READ_MAX, 5),
        ] {
            let calls = std::cell::Cell::new(0);
            let a = fake(rows(0, 2000), screen(2000, written), true);
            let b = fake(rows(10, 2010), screen(2010, written), true);
            let scrolls = |scrollback: bool, start: Option<u32>| {
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    a(scrollback, start)
                } else {
                    b(scrollback, start)
                }
            };
            let (out, with_history) = last_lines(&scrolls, want).unwrap();
            assert!(
                with_history && out.len() == want.min(2000 + written),
                "{out:?}"
            );
            let mut seen = std::collections::HashSet::new();
            assert!(out.iter().all(|l| seen.insert(l.clone())), "{out:?}");
            for pair in out.windows(2) {
                let n = |l: &str| l[1..].parse::<u32>().unwrap();
                assert_eq!(n(&pair[1]), n(&pair[0]) + 1, "{out:?}");
            }
        }
    }

    /// A history page that fails is asked again half as long before the screen alone.
    #[test]
    fn a_failing_history_page_is_halved_first() {
        use crate::sessions::fake_shell_preview as fake;
        let history: Vec<String> = (0..900).map(|i| format!("old {i}")).collect();
        let screen: Vec<String> = (0..24).map(|i| format!("row {i}")).collect();
        let inner = fake(history, screen, true);
        let big_fails = |scrollback: bool, start: Option<u32>| {
            anyhow::ensure!(
                start.is_none_or(|s| s >= 850),
                "preview exceeds screen limit"
            );
            inner(scrollback, start)
        };
        let (out, with_history) = last_lines(&big_fails, SHELL_READ_LINES).unwrap();
        assert!(with_history);
        assert_eq!(out.len(), 24 + 48);
        assert_eq!(out.first().unwrap(), "old 852");
    }

    /// A history page lost on the way (not the helper's size bound) is not asked
    /// again: the screen comes at once.
    #[test]
    fn a_dropped_link_reads_the_screen_after_one_page() {
        use crate::sessions::fake_shell_preview as fake;
        let history: Vec<String> = (0..900).map(|i| format!("old {i}")).collect();
        let screen: Vec<String> = (0..24).map(|i| format!("row {i}")).collect();
        let inner = fake(history, screen, true);
        let pages = std::cell::Cell::new(0);
        let dropped = |scrollback: bool, start: Option<u32>| {
            if scrollback {
                pages.set(pages.get() + 1);
                anyhow::bail!("connection lost");
            }
            inner(scrollback, start)
        };
        let (out, with_history) = last_lines(&dropped, SHELL_READ_LINES).unwrap();
        assert!(!with_history);
        assert_eq!(out.len(), 24);
        assert_eq!(pages.get(), 1);
    }

    /// A failed history page leaves the screen already read.
    #[test]
    fn a_failed_history_page_reads_the_screen() {
        use crate::sessions::fake_shell_preview as fake;
        let history: Vec<String> = (0..900).map(|i| format!("old {i}")).collect();
        let short: Vec<String> = ["$ clear", "$ "]
            .into_iter()
            .map(String::from)
            .chain((0..22).map(|_| String::new()))
            .collect();
        let inner = fake(history, short, true);
        let failing = |scrollback: bool, start: Option<u32>| {
            anyhow::ensure!(!scrollback, "preview exceeds screen limit");
            inner(scrollback, start)
        };
        let (out, with_history) = last_lines(&failing, SHELL_READ_LINES).unwrap();
        assert!(!with_history);
        assert_eq!(out, ["$ clear", "$"]);
    }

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
    /// Claude Code 2.1.353's screens, seen live (2026-12-20): idle with its placeholder,
    /// its `/btw` side chat in place of the box, and status lines with background work.
    const IDLE: &[&str] = &[
        "❯ /btw say ok",
        "─────────────────────",
        "❯\u{a0}Try \"how do I log an error?\"",
        "─────────────────────",
        "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 3 agents",
    ];
    const BTW: &[&str] = &[
        "❯ earlier prompt",
        "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔",
        "  /btw say ok",
        "",
        "    ok",
        "",
        "  c to copy · f to fork · esc to close",
    ];
    fn screen(rows: &[&str], typed: Option<u64>) -> serde_json::Value {
        let input = rows.iter().rposition(|r| r.starts_with(INPUT_ROW));
        serde_json::json!({"lines": rows, "cursor_x": 2, "cursor_y": input.unwrap_or(0),
            "typed_seconds": typed, "typed_unknown": false, "pane_id": "%1"})
    }
    fn with_footer(footer: &str) -> Vec<&str> {
        let mut rows = IDLE.to_vec();
        rows[4] = footer;
        rows
    }

    #[test]
    fn a_name_finds_the_one_session_that_has_it_or_had_it() {
        let named = |id: &str, name: &str| Session {
            id: id.into(),
            name: name.into(),
            ..session(None, None)
        };
        let all = [
            named("cx-1", "drone-wiring"),
            named("cx-2", "drone-build"),
            named("cx-3", "drone-build"),
        ];
        let former = |s: &Session| match s.id.as_str() {
            "cx-1" => vec![
                "Wires clean layers".into(),
                "drone-build".into(),
                "Both".into(),
            ],
            "cx-2" => vec!["Both".to_owned()],
            _ => Vec::new(),
        };
        let id = |name: &str| once_called(&all, name, former).map(|s| s.id.as_str());
        assert_eq!(id("drone-wiring"), Some("cx-1"));
        assert_eq!(id("Wires clean layers"), Some("cx-1"));
        // Two have it now: never the third that once had it. Two had it: neither.
        assert_eq!(id("drone-build"), None);
        assert_eq!(id("Both"), None);
        assert_eq!(id("nobody-ever"), None);
    }

    /// The safe point blocks each thing it must, for each cycle, and passes an idle,
    /// settled Claude with an empty box, nobody typing and only the footer's own pills.
    #[test]
    fn agent_control_safe_point_decision_table() {
        let idle = session(Some("idle"), Some(5));
        let busy = session(Some("running"), Some(0));
        let ok = screen(IDLE, None);
        use Cycle::{Clear, Replace};
        assert_eq!(safe_point(Clear, &idle, Some(&ok), true), Ok(()));
        // The replaced caller runs the command itself: its own turn is no refusal.
        assert_eq!(safe_point(Replace, &busy, Some(&ok), false), Ok(()));
        // Clear: not idle, not settled, unknown, or waiting on a question.
        assert!(matches!(
            safe_point(Clear, &busy, Some(&ok), true),
            Err(Unsafe::Working(_))
        ));
        assert!(matches!(
            safe_point(Clear, &idle, Some(&ok), false),
            Err(Unsafe::Working(_))
        ));
        assert!(matches!(
            safe_point(Clear, &session(None, None), Some(&ok), true),
            Err(Unsafe::Working(_))
        ));
        let waiting = session(Some("waiting"), Some(5));
        for cycle in [Clear, Replace] {
            assert_eq!(
                safe_point(cycle, &waiting, Some(&ok), true),
                Err(Unsafe::Question)
            );
        }
        // Whoever is at the keyboard, for both. Claude's box is the evidence of typing:
        // client input with an empty box is a click, a wheel or focus (`submit` checks
        // typing again before it types).
        let typed = screen(IDLE, Some(1));
        let mut unknown = screen(IDLE, None);
        unknown["typed_unknown"] = true.into();
        let mut scrolled = screen(IDLE, None);
        scrolled["in_mode"] = true.into();
        let mut draft = screen(&["─", "❯\u{a0}half a thought", "─"], None);
        draft["cursor_x"] = 16.into();
        for cycle in [Clear, Replace] {
            let s = if cycle == Clear { &idle } else { &busy };
            assert_eq!(safe_point(cycle, s, Some(&typed), true), Ok(()));
            assert_eq!(safe_point(cycle, s, Some(&unknown), true), Ok(()));
            assert_eq!(
                safe_point(cycle, s, Some(&scrolled), true),
                Err(Unsafe::ScrollMode)
            );
            assert_eq!(safe_point(cycle, s, Some(&draft), true), Err(Unsafe::Draft));
            assert_eq!(safe_point(cycle, s, None, true), Err(Unsafe::Unread));
            // Overlays: the side chat, a question dialog, anything else without a box.
            assert_eq!(
                safe_point(cycle, s, Some(&screen(BTW, None)), true),
                Err(Unsafe::SideChat)
            );
            let side = screen(
                &[
                    "❯ a prompt",
                    "─",
                    "❯\u{a0}",
                    "─",
                    "  side chat · /btw to hide · esc to go back",
                ],
                None,
            );
            assert_eq!(
                safe_point(cycle, s, Some(&side), true),
                Err(Unsafe::SideChat)
            );
            // A side chat left above a live input box is not open there, nor are its
            // words or its rule in the transcript.
            let mut stale = BTW.to_vec();
            stale.extend(["─", "❯\u{a0}", "─"]);
            let prose = [
                "● The panel says /btw to hide, or ctrl+x x to close; esc to close it.",
                "▔▔▔▔▔▔▔▔▔▔▔▔",
                "  /btw is a side chat",
                "─",
                "❯\u{a0}",
                "─",
                "  ⏵⏵ bypass permissions on",
            ];
            for v in [stale.as_slice(), &prose] {
                assert_eq!(safe_point(cycle, s, Some(&screen(v, None)), true), Ok(()));
            }
            let dialog = screen(
                &[
                    "────",
                    "  Ask · Color",
                    "  Pick a color",
                    "  ❯ 1. Red",
                    "    2. Green",
                    "  ↑/↓ to navigate · enter to select · esc to cancel",
                ],
                None,
            );
            assert_eq!(
                safe_point(cycle, s, Some(&dialog), true),
                Err(Unsafe::Question)
            );
            let menu = screen(&["  Select model", "  ❯ 1. Default", "  2. Opus"], None);
            assert_eq!(
                safe_point(cycle, s, Some(&menu), true),
                Err(Unsafe::Overlay)
            );
        }
        // Background work holds back neither a clear nor a replace; it is seen, so the
        // successor is told and `cx exit` waits.
        for footer in [
            "  ⏵⏵ bypass permissions on · 1 shell · ← 3 agents · ↓ to manage",
            "  ⏵⏵ bypass permissions on · 2 background tasks · ← 3 agents · ↓ to manage",
            "  ⏵⏵ accept edits on · 3 shells",
            "  ⏵⏵ accept edits on · 1 local agent",
            // Mid-turn, as the caller of `cx exit` always is.
            "  ⏵⏵ bypass permissions on · 4 shells · /tasks to see subagents · esc to interrupt…",
            "  ⏵⏵ bypass permissions on · 1 shell, 1 monitor · esc to interrupt · ← 3 agents",
            "  ⏵⏵ bypass permissions on · 1 monitor · esc to interrupt",
        ] {
            let mut empty = with_footer(footer);
            empty[2] = "❯\u{a0}";
            for v in [screen(&with_footer(footer), None), screen(&empty, None)] {
                assert!(running_background(&busy, Some(&v)).is_some(), "{footer}");
                assert_eq!(
                    safe_point(Replace, &busy, Some(&v), false),
                    Ok(()),
                    "{footer}"
                );
                assert_eq!(safe_point(Clear, &idle, Some(&v), true), Ok(()), "{footer}");
            }
        }
        let mut waits = IDLE.to_vec();
        waits.insert(1, "✻ Waiting for 1 background agent to finish");
        assert!(running_background(&busy, Some(&screen(&waits, None))).is_some());
        // Subagents alone, mid-turn: only their rows show, and go when they end.
        let foot =
            "  ⏵⏵ bypass permissions on · /tasks to see subagents · esc to interrupt · ← 3 agents";
        let mut rows = with_footer(foot);
        assert_eq!(running_background(&busy, Some(&screen(&rows, None))), None);
        rows.extend([
            "",
            "  ● main",
            "  ◯ general-purpose  Reviewing   37s · ↓ 3k tokens",
        ]);
        assert_eq!(
            running_background(&busy, Some(&screen(&rows, None))).as_deref(),
            Some("1 subagent(s)")
        );
        // The same words in the transcript (not the spinner row over the box, not the
        // status line under it) are not background work.
        for prose in [
            &[
                "● Waiting for the background build; handing off now",
                "─",
                "❯\u{a0}",
                "─",
            ][..],
            &[
                "● Waiting for 1 background agent, I said.",
                "",
                "",
                "",
                "● Done.",
                "─",
                "❯\u{a0}",
                "─",
            ],
            &[
                "  3 shells and 2 background tasks ran earlier",
                "─",
                "❯\u{a0}",
                "─",
                "  ⏵⏵ on",
            ],
        ] {
            assert_eq!(
                safe_point(Replace, &busy, Some(&screen(prose, None)), false),
                Ok(()),
                "{prose:?}"
            );
        }
        // Other agents: activity and keyboard only for a clear; a replace checks nothing
        // (a shell's caller typed the command into it).
        let mut codex = idle.clone();
        codex.provider = "codex".into();
        let blank = screen(&["› "], None);
        assert_eq!(safe_point(Clear, &codex, Some(&blank), true), Ok(()));
        assert_eq!(
            safe_point(Clear, &codex, Some(&screen(&["› "], Some(0))), true),
            Err(Unsafe::Typing(0))
        );
        let mut shell = busy.clone();
        shell.provider = "shell".into();
        assert_eq!(
            safe_point(Replace, &shell, Some(&screen(&["$ cx"], Some(0))), false),
            Ok(())
        );
        // Only the keyboard reasons are left to `deliver`'s wait; the rest refuse.
        assert!(Unsafe::Draft.person() && Unsafe::Typing(1).person());
        assert!(!Unsafe::SideChat.person() && !Unsafe::Question.person());
        assert!(!Unsafe::Overlay.person());
    }

    /// Claude Code 2.1.353, seen live: a turn over while a background subagent runs (its
    /// record says busy), and the same with a `/goal` active (its row between).
    const ON_AGENTS: &[&str] = &[
        "● LAUNCHED",
        "",
        "✻ Waiting for 1 background agent to finish",
        "",
        "───────────────────────────────── live-sc4 ─",
        "❯\u{a0}",
        "────────────────────────────────────────────",
        "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 3 agents · ↓ to manage",
        "",
        "  ● main",
        "  ◯ general-purpose  Sleeping for 240 seconds             37s · ↓ 30.6k tokens",
    ];
    fn on_agents_with(above: &[&str], footer: &str) -> Vec<String> {
        let mut rows: Vec<String> = above.iter().map(|r| r.to_string()).collect();
        rows.extend(["─────", "❯\u{a0}", "─────", footer].map(String::from));
        rows
    }

    /// The background-wait state is that spinner row as the nearest row over the box (only
    /// blank rows and the `/goal` row between), any count and its plural, and no turn at
    /// work in the status line; the same words anywhere else are not it.
    #[test]
    fn agent_control_waits_on_agents_only_where_claude_draws_it() {
        let rows = |v: &[&str]| v.iter().map(|r| r.to_string()).collect::<Vec<_>>();
        assert_eq!(waits_on_agents(&rows(ON_AGENTS)), Some(1));
        let foot = "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 3 agents · ↓ to manage";
        let mut goal = vec![
            "✻ Waiting for 1 background agent to finish",
            "",
            "● GOALY",
            "",
            "✻ Waiting for 1 background agent to finish",
        ];
        goal.extend([""; 11]);
        goal.push("                                     ◎ /goal active (19s)");
        assert_eq!(waits_on_agents(&on_agents_with(&goal, foot)), Some(1));
        for (row, n) in [
            ("✻ Waiting for 2 background agents to finish", 2),
            ("✽ Waiting for 12 background agents to finish", 12),
            ("· Waiting for 3 background agents to finish (1m 2s)", 3),
        ] {
            assert_eq!(
                waits_on_agents(&on_agents_with(&[row, ""], foot)),
                Some(n),
                "{row}"
            );
        }
        // Rows Claude draws under its spinner (a tip, seen live under `✶ Cascading…`),
        // with the goal row too.
        let tip = [
            "✻ Waiting for 1 background agent to finish",
            "  ⎿  Tip: ctrl+v to paste images from your clipboard",
            "",
            "◎ /goal active (3s)",
        ];
        assert_eq!(waits_on_agents(&on_agents_with(&tip, foot)), Some(1));
        // Its todo list under the spinner: the first item on the `⎿` row, the rest after.
        let todos = [
            "✻ Waiting for 2 background agents to finish",
            "  ⎿  ☐ first",
            "     ☒ second",
            "     ◼ third",
            "     ☐ fourth",
            "",
            "◎ /goal active (3s)",
        ];
        assert_eq!(waits_on_agents(&on_agents_with(&todos, foot)), Some(2));
        // Its updater's notice, right-aligned on the row over the box (2.1.355, seen live;
        // it held back every `cx clear --self` with subagents running).
        for notice in [
            "                                    ✔ Update installed · Restart to update",
            "                                    ✘ Auto-update failed · Run claude doctor",
        ] {
            let row = "✻ Waiting for 3 background agents to finish";
            let shown = on_agents_with(&[row, notice], foot);
            assert_eq!(waits_on_agents(&shown), Some(3), "{notice}");
            let shown = on_agents_with(&["✻ Waiting for 2 background shells", notice], foot);
            assert_eq!(
                background(&shown).as_deref(),
                Some("Waiting for 2 background shells"),
                "{notice}"
            );
            let shown = on_agents_with(&[row, "● Done.", notice], foot);
            assert_eq!(waits_on_agents(&shown), None, "a message over {notice}");
        }
        for (why, above, footer) in [
            (
                "a message that says what the updater's notice does",
                vec![
                    "✻ Waiting for 1 background agent to finish",
                    "● Update installed · Restart to update",
                ],
                foot,
            ),
            (
                "a turn at work",
                vec!["✻ Waiting for 1 background agent to finish", ""],
                "  ⏵⏵ bypass permissions on · esc to interrupt · ↓ to manage",
            ),
            (
                "a message bullet, not a spinner",
                vec!["● Waiting for 1 background agent to finish"],
                foot,
            ),
            (
                "prose with no glyph",
                vec!["Waiting for 1 background agent to finish"],
                foot,
            ),
            (
                "not the nearest row",
                vec!["✻ Waiting for 1 background agent to finish", "", "● Done."],
                foot,
            ),
            (
                "two goal rows",
                vec![
                    "✻ Waiting for 1 background agent to finish",
                    "◎ /goal active (1s)",
                    "◎ /goal active (1s)",
                ],
                foot,
            ),
            (
                "no count",
                vec!["✻ Waiting for background work to finish"],
                foot,
            ),
            (
                "zero",
                vec!["✻ Waiting for 0 background agents to finish"],
                foot,
            ),
            (
                "other work",
                vec!["✻ Waiting for 1 background task to finish"],
                foot,
            ),
            (
                "other wording",
                vec!["✻ Waiting for 1 background agent to finish up the rest"],
                foot,
            ),
            ("other waits", vec!["✻ Waiting for your answer"], foot),
            (
                "a working spinner with its tip",
                vec![
                    "✶ Cascading… (3s · ↓ 12 tokens)",
                    "  ⎿  Tip: ctrl+v to paste images from your clipboard",
                ],
                foot,
            ),
            (
                "list rows with no `⎿` row over them",
                vec![
                    "✻ Waiting for 1 background agent to finish",
                    "☐ first",
                    "☐ second",
                ],
                foot,
            ),
            (
                "list rows over the `⎿` row, not after it",
                vec![
                    "✻ Waiting for 1 background agent to finish",
                    "☐ first",
                    "  ⎿  Tip: x",
                ],
                foot,
            ),
            (
                "a message between the todo list and the spinner row",
                vec![
                    "✻ Waiting for 1 background agent to finish",
                    "● Done.",
                    "  ⎿  ☐ first",
                    "     ☐ second",
                ],
                foot,
            ),
            (
                "a message between the spinner row and the tip",
                vec![
                    "✻ Waiting for 1 background agent to finish",
                    "● Done.",
                    "  ⎿  Tip: x",
                ],
                foot,
            ),
            ("in the box", vec![], foot),
        ] {
            assert_eq!(
                waits_on_agents(&on_agents_with(&above, footer)),
                None,
                "{why}"
            );
        }
        // The words typed into the box, or no box at all.
        let mut typed = rows(ON_AGENTS);
        typed[2] = "● ok".into();
        typed[5] = "❯\u{a0}✻ Waiting for 1 background agent to finish".into();
        assert_eq!(waits_on_agents(&typed), None);
        assert_eq!(waits_on_agents(&rows(&ON_AGENTS[..4])), None, "no box");
    }

    /// A busy Claude counts as idle for a clear only with the caller's log evidence
    /// (`settled`) and that screen; a replace takes it too, and sees its subagents.
    #[test]
    fn agent_control_a_clear_takes_a_turn_waiting_on_subagents_as_over() {
        let busy = session(Some("running"), Some(0));
        let view = |rows: &[&str]| {
            let input = rows.iter().rposition(|r| r.starts_with(INPUT_ROW));
            serde_json::json!({"lines": rows, "cursor_x": 2, "cursor_y": input.unwrap_or(0),
                "typed_seconds": null, "typed_unknown": false, "pane_id": "%1"})
        };
        let on = view(ON_AGENTS);
        assert_eq!(safe_point(Cycle::Clear, &busy, Some(&on), true), Ok(()));
        assert!(waiting_on_agents(&busy, Some(&on)));
        assert!(matches!(
            safe_point(Cycle::Clear, &busy, Some(&on), false),
            Err(Unsafe::Working(_))
        ));
        assert_eq!(safe_point(Cycle::Replace, &busy, Some(&on), false), Ok(()));
        assert!(running_background(&busy, Some(&on)).is_some());
        // At work (no spinner row over the box), or a draft in the box: not safe.
        let mut working = ON_AGENTS.to_vec();
        working[2] = "· Manifesting… (5s · ↓ 86 tokens)";
        assert!(matches!(
            safe_point(Cycle::Clear, &busy, Some(&view(&working)), true),
            Err(Unsafe::Working(_))
        ));
        let mut draft = view(ON_AGENTS);
        draft["lines"][5] = "❯\u{a0}half a thought".into();
        draft["cursor_x"] = 16.into();
        assert_eq!(
            safe_point(Cycle::Clear, &busy, Some(&draft), true),
            Err(Unsafe::Draft)
        );
        let mut codex = busy.clone();
        codex.provider = "codex".into();
        assert!(!waiting_on_agents(&codex, Some(&on)));
        assert!(!waiting_on_agents(
            &session(Some("idle"), Some(5)),
            Some(&on)
        ));
        // Claude Code 2.1.355, seen live (12-23): the turn over, 9 background tasks, and no
        // `Waiting for …` row; every `cx clear --self` there gave up after 30 minutes.
        let quiet = [
            "  odometry fixes as their owners finish them.",
            "",
            "─────",
            "❯\u{a0}",
            "─────",
            "  ⏵⏵ bypass permissions on · 9 background tasks · ← 3 agents · ↓ to manage",
            "",
            "  ● main",
            "  ◯ implementer  Running round.sh and tests_nav         6h 9m 19s · ↓ 199.7k tokens",
        ];
        assert!(waiting_on_agents(&busy, Some(&view(&quiet))));
        assert_eq!(
            safe_point(Cycle::Clear, &busy, Some(&view(&quiet)), true),
            Ok(())
        );
        // Without its log agreeing, or with any sign of a turn at work, it is not ready.
        assert!(safe_point(Cycle::Clear, &busy, Some(&view(&quiet)), false).is_err());
        let changed = |row: usize, text: &'static str| {
            let mut rows = quiet;
            rows[row] = text;
            waiting_on_agents(&busy, Some(&view(&rows)))
        };
        assert!(!changed(
            5,
            "  ⏵⏵ bypass permissions on · 9 background tasks · esc to interrupt · ↓ to manage"
        ));
        assert!(!changed(1, "✽ Garnishing… (3m 56s · ↓ 4.5k tokens)"));
        assert!(changed(
            1,
            "                 ✔ Update installed · Restart to update"
        ));
        // Busy with no background work to explain it: not known, so not ready.
        let mut bare = quiet;
        bare[5] = "  ⏵⏵ bypass permissions on · ← 3 agents · ↓ to manage";
        bare[8] = "";
        assert!(!waiting_on_agents(&busy, Some(&view(&bare))));
        // After its own /clear: busy, no spinner row, no turn at work.
        let cleared = [
            " ▝▝   ▝▝   /p",
            "",
            "─────",
            "❯\u{a0}",
            "─────",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 3 agents · ↓ to manage",
        ];
        assert!(between_turns(&busy, Some(&view(&cleared))));
        let mut at_work = cleared;
        at_work[5] =
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt · ↓ to manage";
        assert!(!between_turns(&busy, Some(&view(&at_work))));
        assert!(!between_turns(&busy, None));
    }

    /// `cx clear` and `cx compact` take a busy Claude as ready (`cycle_ready`) only with
    /// its turn over by both its screen and its log (`agents_only`), then the shared safe
    /// point; and how a compact typed then ended: done, failed (no summary) or interrupted
    /// (nothing logged), by its log and its box (`compact_logged`, `compact_box`,
    /// `compact_seen`), never by its record, which stays busy while the subagents run.
    /// The screens and logs are Claude Code 2.1.353's, seen live.
    #[test]
    fn agent_control_a_compact_goes_through_and_settles_while_subagents_run() {
        let busy = session(Some("running"), Some(0));
        let view = |rows: &[&str]| {
            let input = rows.iter().rposition(|r| r.starts_with(INPUT_ROW));
            serde_json::json!({"lines": rows, "cursor_x": 2, "cursor_y": input.unwrap_or(0),
                "typed_seconds": null, "typed_unknown": false, "pane_id": "%1"})
        };
        let log = |e: serde_json::Value| serde_json::json!({ "entries": e });
        let over = log(serde_json::json!([
            {"kind": "tool", "tool": "Agent", "text": "w"},
            {"kind": "result", "text": "Async agent launched"},
            {"kind": "said", "text": "STARTED"},
        ]));
        // Ready: the spinner row right over the box, the turn over in its log.
        let on = view(ON_AGENTS);
        assert!(agents_only(&busy, Some(&on), &over));
        assert_eq!(safe_point(Cycle::Clear, &busy, Some(&on), true), Ok(()));
        // Not ready: a call still waits for its result; a turn at work (`esc to
        // interrupt`, the compact's own spinner too); another agent; an idle record (the
        // plain idle path's).
        let pending = log(serde_json::json!([
            {"kind": "tool", "tool": "Agent", "text": "w", "pending": true},
            {"kind": "said", "text": "a"},
        ]));
        assert!(!agents_only(&busy, Some(&on), &pending));
        let mut working = ON_AGENTS.to_vec();
        working[7] =
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt · ← 3 agen…";
        assert!(!agents_only(&busy, Some(&view(&working)), &over));
        let mut between = ON_AGENTS.to_vec();
        // Its last words over the box instead of that row, a subagent running (`◯`): over.
        between[3] = "● Done.";
        assert!(agents_only(&busy, Some(&view(&between)), &over));
        assert!(!agents_only(&busy, Some(&view(&between)), &pending));
        let mut codex = busy.clone();
        codex.provider = "codex".into();
        assert!(!agents_only(&codex, Some(&on), &over));
        assert!(!agents_only(
            &session(Some("idle"), Some(5)),
            Some(&on),
            &over
        ));
        assert!(!agents_only(&busy, None, &over));
        // A draft in the box: ready otherwise, so `deliver` waits for the person (never
        // types over it).
        let mut draft = view(ON_AGENTS);
        draft["lines"][5] = "❯\u{a0}half a thought".into();
        draft["cursor_x"] = 16.into();
        assert!(agents_only(&busy, Some(&draft), &over));
        let refused = safe_point(Cycle::Clear, &busy, Some(&draft), true);
        assert_eq!(refused, Err(Unsafe::Draft));
        assert!(refused.unwrap_err().person());

        // How it ended, by its log: Claude logs the command only once the compact is
        // done, after its boundary and the summary (which reads as a prompt); with no
        // summary before it, it did not compact (`Not enough messages to compact.`).
        let done = log(serde_json::json!([
            {"kind": "prompt", "text": "This session is being continued from a previous conversation that ran out of context."},
            {"kind": "command", "text": "/compact keep the api"},
        ]));
        assert_eq!(compact_logged(&done), Some(true));
        let failed = log(serde_json::json!([{"kind": "command", "text": "/compact"}]));
        assert_eq!(compact_logged(&failed), Some(false));
        // A summary after the command is not that compact's.
        let late = log(serde_json::json!([
            {"kind": "command", "text": "/compact"},
            {"kind": "prompt", "text": "This session is being continued from a previous conversation"},
        ]));
        assert_eq!(compact_logged(&late), Some(false));
        for not in [
            serde_json::json!([]),
            serde_json::json!([{"kind": "prompt", "text": "This session is being continued from a previous conversation"}]),
            serde_json::json!([{"kind": "command", "text": "/clear"}]),
            serde_json::json!([{"kind": "command", "text": "/compaction"}]),
            serde_json::json!([{"kind": "prompt", "text": "/compact"}]),
            serde_json::json!([{"kind": "said", "text": "/compact"}]),
        ] {
            assert_eq!(compact_logged(&log(not.clone())), None, "{not}");
        }
        // The box, by the screen (Claude Code 2.1.353, seen live): back after the compact
        // (the spinner row back or not); `/compact` put back in it after an Esc; at work
        // while it compacts (`esc to interrupt`, or its spinner row even where the status
        // line lost those words), or while a turn runs; or not shown.
        let rows = |v: &[&str]| v.iter().map(|r| r.to_string()).collect::<Vec<_>>();
        let after = [
            "  ⎿  Compacted (ctrl+o to see full summary)",
            "",
            "● Task \"Run sleep 300 then reply DONE\" still running in background",
            "",
            "──────────────────────────────────────────────── compact-spike ─",
            "❯\u{a0}",
            "────────────────────────────────────────────────────────────────",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 3 agents · ↓ to manage",
            "",
            "  ● main",
            "  ◯ general-purpose  Sleeping for 300 seconds           1m 1s · ↓ 30.6k tokens",
        ];
        assert_eq!(compact_box(&rows(&after)), CompactBox::Back);
        assert_eq!(compact_box(&rows(ON_AGENTS)), CompactBox::Back);
        let mut put_back = after.to_vec();
        put_back[5] = "❯\u{a0}/compact  <optional custom summarization instructions>";
        put_back[7] = "  ⏵⏵ bypass permissions on (shift+tab to cycle)";
        assert_eq!(compact_box(&rows(&put_back)), CompactBox::PutBack);
        put_back[5] = "❯\u{a0}/compact focus on nothing";
        assert_eq!(compact_box(&rows(&put_back)), CompactBox::PutBack);
        let compacting = [
            "❯ /compact",
            "",
            "✽ Compacting conversation… (2s · ↓ 195 tokens)",
            "  ⎿  Tip: Say \"fan out subagents\" to run work in parallel",
            "",
            "──────────────────────────────────────────────── compact-spike ─",
            "❯\u{a0}",
            "────────────────────────────────────────────────────────────────",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt · ← 3 agen…",
        ];
        assert_eq!(compact_box(&rows(&compacting)), CompactBox::Working);
        // A 50-column pane: the tip wraps over rows of its own under the spinner row; the
        // status line cut short. Without `esc to interrupt` in it, the spinner row alone
        // still says at work.
        let mut narrow = vec![
            "· Compacting conversation… (0s)",
            "  ⎿  Tip: Use plan mode to prepare for a complex",
            "     request before making changes · shift+tab to",
            "     cycle to plan mode",
            "",
            "───────────────────────────────── compact-spike3 ─",
            "❯\u{a0}",
            "──────────────────────────────────────────────────",
            "  ⏵⏵ bypass permissions on · esc to interrupt ·…",
        ];
        assert_eq!(compact_box(&rows(&narrow)), CompactBox::Working);
        narrow[8] = "  ⏵⏵ bypass permissions on · …";
        assert_eq!(compact_box(&rows(&narrow)), CompactBox::Working);
        let mut turn = after.to_vec();
        turn[7] = "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt · ← 3 agen…";
        assert_eq!(compact_box(&rows(&turn)), CompactBox::Working);
        assert_eq!(compact_box(&rows(&["● GOT: x", ""])), CompactBox::Hidden);
        // The words in the transcript, or typed into the box by someone, are not it.
        let mut said = after.to_vec();
        said[2] = "● Compacting conversation… is what /compact shows";
        assert_eq!(compact_box(&rows(&said)), CompactBox::Back);

        // When it ended (`compact_seen`): logged, at once, whatever the screen shows (a
        // report's turn right after it is not waited out); nothing logged, only on a sign
        // its work is gone: `/compact` put back after its work was seen, or the box back
        // a while (sooner once its work was seen).
        use CompactBox::{Back, Hidden, PutBack, Working};
        let s = |n: u64| Some(Duration::from_secs(n));
        assert_eq!(compact_seen(Some(true), Working, None, true), Seen::Done);
        assert_eq!(compact_seen(Some(true), Hidden, None, false), Seen::Done);
        assert_eq!(compact_seen(Some(false), Working, None, true), Seen::Failed);
        assert_eq!(
            compact_seen(None, PutBack, s(0), true),
            Seen::Unlogged(true)
        );
        assert_eq!(compact_seen(None, Back, s(3), true), Seen::Unlogged(false));
        assert_eq!(
            compact_seen(None, Back, s(10), false),
            Seen::Unlogged(false)
        );
        for (now, back, worked) in [
            (Working, None, true), // compacting, however long (a narrow pane too)
            (Hidden, None, true),
            (Back, s(2), true),     // back a moment: the log may still come
            (Back, s(9), false),    // not started yet
            (PutBack, s(0), false), // `/compact` not yet taken: not an Esc
        ] {
            assert_eq!(
                compact_seen(None, now, back, worked),
                Seen::Pending,
                "{now:?} {back:?} {worked}"
            );
        }

        // Look by look (`CompactWatch`, the clock given): done as soon as the log has
        // it, a report's turn at work after it or not, and kept if a later read no longer
        // holds it; its work seen, then the box back 3 s with nothing logged, or
        // `/compact` put back: interrupted; never at work and nothing logged: only after
        // 10 s; a compact at work for minutes with its status line cut short stays
        // pending.
        let t0 = Instant::now();
        let at = |n: u64| t0 + Duration::from_secs(n);
        let empty = log(serde_json::json!([]));
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&empty), Working, at(0)), Seen::Pending);
        assert_eq!(w.look(Some(&done), Working, at(1)), Seen::Done);
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&empty), Working, at(0)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(2)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(4)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(5)), Seen::Unlogged(false));
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&empty), Working, at(0)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), PutBack, at(1)), Seen::Unlogged(true));
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&empty), Back, at(0)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Hidden, at(5)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(6)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(15)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(16)), Seen::Unlogged(false));
        let mut w = CompactWatch::default();
        for n in 0..300 {
            let shown = compact_box(&rows(&narrow));
            assert_eq!(w.look(Some(&empty), shown, at(n)), Seen::Pending, "{n}");
        }
        assert_eq!(w.look(Some(&done), Back, at(300)), Seen::Done);
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&failed), Working, at(0)), Seen::Failed);
        // A log that cannot be read (a stalled helper) never counts toward an interrupt,
        // `/compact` put back included; once read, it decides.
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&empty), Working, at(0)), Seen::Pending);
        for n in 1..=20 {
            assert_eq!(w.look(None, Back, at(n)), Seen::Pending, "{n}");
        }
        assert_eq!(w.look(None, PutBack, at(21)), Seen::Pending);
        assert!(w.unread);
        assert_eq!(w.look(Some(&done), Back, at(22)), Seen::Done);
        let mut w = CompactWatch::default();
        assert_eq!(w.look(Some(&empty), Working, at(0)), Seen::Pending);
        assert_eq!(w.look(Some(&empty), Back, at(1)), Seen::Pending);
        assert_eq!(w.look(None, Back, at(3)), Seen::Pending);
        assert_eq!(
            w.look(Some(&empty), Back, at(4)),
            Seen::Pending,
            "the hold restarts"
        );
        assert_eq!(w.look(Some(&empty), Back, at(7)), Seen::Unlogged(false));
        assert!(!w.unread);
    }

    /// A turn is over when its last entry is said and no call waits for its result.
    #[test]
    fn agent_control_turn_over_needs_the_last_word_and_no_pending_call() {
        let log = |e: serde_json::Value| serde_json::json!({ "entries": e });
        assert!(turn_over(&log(serde_json::json!([
            {"kind": "tool", "tool": "Agent", "text": "w"},
            {"kind": "result", "text": "launched"},
            {"kind": "said", "text": "LAUNCHED"},
        ]))));
        for not in [
            serde_json::json!([]),
            serde_json::json!([{"kind": "said", "text": "a"}, {"kind": "tool", "text": "t"}]),
            serde_json::json!([{"kind": "tool", "text": "t", "pending": true}, {"kind": "said", "text": "a"}]),
            serde_json::json!([{"kind": "said", "text": "a"}, {"kind": "result", "text": "r"}]),
            serde_json::json!([{"kind": "said", "text": "a"}, {"kind": "command", "text": "/model"}]),
            serde_json::json!([{"kind": "said", "text": "a"}, {"kind": "prompt", "text": "a person's words"}]),
            serde_json::json!([{"kind": "tool", "text": "t"}, {"kind": "prompt", "text": "<task-notification> W1"}]),
            serde_json::json!([{"kind": "prompt", "text": "<task-notification> W1"}]),
        ] {
            assert!(!turn_over(&log(not.clone())), "{not}");
        }
    }

    /// A report logged after the turn that starts no turn of its own (seen live 12-23: it
    /// held a finished session's clear back until the waiter gave up) leaves it over.
    #[test]
    fn agent_control_a_report_nobody_answers_leaves_the_turn_over() {
        let log = serde_json::json!({ "entries": [
            {"kind": "said", "text": "All nine suites pass."},
            {"kind": "prompt", "text": "<task-notification> <task-id>af64</task-id> <summary>Agent \"CALIB\" is working again: another agent sent it a message after it had stopped</summary>"},
        ]});
        assert!(turn_over(&log));
    }

    /// Text cx typed is found as a prompt or a command; anything else that happened says
    /// it may not be cx's turn; commands alone are nothing.
    #[test]
    fn agent_control_typed_in_finds_a_prompt_or_command() {
        let log = |e: serde_json::Value| serde_json::json!({ "entries": e });
        let goal = "/goal Continue from the handoff at /h.md. Done when x.";
        assert_eq!(typed_in(&log(serde_json::json!([])), goal, false), None);
        assert_eq!(
            typed_in(
                &log(serde_json::json!([{"kind": "command", "text": "/clear"}])),
                goal,
                false
            ),
            None
        );
        assert_eq!(
            typed_in(
                &log(serde_json::json!([{"kind": "command", "text": goal}])),
                goal,
                false
            ),
            Some(true)
        );
        let read = "Read /h.md and continue from it. The previous conversation's transcript is /p.";
        assert_eq!(
            typed_in(
                &log(
                    serde_json::json!([{"kind": "prompt", "text": "Read /h.md and continue\nfrom it. The previous conversation's transcript is /p."}])
                ),
                read,
                false
            ),
            Some(true),
            "however it was wrapped"
        );
        // A person's prompt: they took over, whether or not cx typed anything.
        let person = serde_json::json!([{"kind": "command", "text": "/clear"}, {"kind": "prompt", "text": "a person's words"}]);
        for typed in [false, true] {
            assert_eq!(typed_in(&log(person.clone()), read, typed), Some(false));
        }
        // Another session's message: someone else's turn only once cx's text went in;
        // with nothing of cx's typed it is waited out like a report.
        let peer = serde_json::json!([
            {"kind": "command", "text": "/clear"},
            {"kind": "prompt", "text": "<task-notification>x"},
            {"kind": "said", "text": "ok"},
            {"kind": "prompt", "text": "(from orch) go"},
            {"kind": "said", "text": "going"},
        ]);
        assert_eq!(typed_in(&log(peer.clone()), read, true), Some(false));
        assert_eq!(typed_in(&log(peer), read, false), None);
        // A report and its turn before the prompt went in: wait that turn out, type it then.
        for report in [
            serde_json::json!([{"kind": "said", "text": "ok"}]),
            serde_json::json!([
                {"kind": "command", "text": "/clear"},
                {"kind": "prompt", "text": "<task-notification>W2 done</task-notification>"},
                {"kind": "tool", "text": "t", "pending": true},
            ]),
        ] {
            for typed in [false, true] {
                assert_eq!(
                    typed_in(&log(report.clone()), read, typed),
                    None,
                    "{report}"
                );
            }
        }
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
            name: "w".into(),
            named: false,
            directory: "/p".into(),
            yolo: true,
            model: None,
            effort: None,
        }
    }

    /// Who may write: the starter always; for send/clear/compact (`workers`) also any of
    /// this user's terminals when it was started with `-n`; never anyone else.
    #[test]
    fn named_workers_take_input_from_any_caller_unnamed_only_from_the_starter() {
        let mut o = owned(&session(Some("idle"), Some(5)));
        o.owner = Some("/s:%1".into());
        assert!(may_drive(&o, Some("/s:%1"), false).is_ok());
        assert!(may_drive(&o, Some("/s:%1"), true).is_ok());
        for caller in [Some("/s:%2"), None] {
            let why = format!("{:#}", may_drive(&o, caller, true).unwrap_err());
            assert!(
                why.contains("owner-only") && why.contains("-n NAME"),
                "{why}"
            );
        }
        o.named = true;
        assert!(may_drive(&o, Some("/s:%2"), true).is_ok());
        assert!(may_drive(&o, None, true).is_ok());
        // handoff, move and the rest stay the starter's, and the refusal says so without
        // inviting a retry.
        let why = format!("{:#}", may_drive(&o, Some("/s:%2"), false).unwrap_err());
        assert!(
            why.contains("only that terminal may do this") && !why.contains("owner-only"),
            "{why}"
        );
        // A record from before `named` was kept: owner-only.
        let old: Owned = serde_json::from_value({
            let mut v = serde_json::to_value(&o).unwrap();
            v.as_object_mut().unwrap().remove("named");
            v
        })
        .unwrap();
        assert!(may_drive(&old, Some("/s:%2"), true).is_err());
    }

    /// On a hand-off the old session's workers (from any of its panes) pass to the
    /// successor's pane; the successor's own record, and others' workers, stay.
    #[test]
    fn a_hand_off_passes_the_old_sessions_workers_to_the_successor() {
        let base = owned(&session(None, None));
        let rec = |id: &str, owner: Option<&str>| Owned {
            id: id.into(),
            owner: owner.map(String::from),
            ..base.clone()
        };
        let mut l = vec![
            rec("cx-w1", Some("/s:%1")),
            rec("cx-w2", Some("/s:%2")),
            rec("cx-b", Some("/s:%1")),
            rec("cx-x", Some("/s:%9")),
            rec("cx-y", Some("/other:%1")),
            rec("cx-z", None),
        ];
        let from = ["%1".to_string(), "%2".to_string()];
        assert_eq!(rehome(&mut l, "/s", &from, "%7", ("local", "cx-b")), 2);
        let owners: Vec<_> = l.iter().map(|o| o.owner.as_deref()).collect();
        assert_eq!(
            owners,
            [
                Some("/s:%7"),
                Some("/s:%7"),
                Some("/s:%1"),
                Some("/s:%9"),
                Some("/other:%1"),
                None
            ]
        );
    }

    #[test]
    fn settled_needs_quiet_output_and_never_running() {
        assert_eq!(settled(&session(Some("running"), Some(99)), 3), None);
        assert_eq!(settled(&session(Some("idle"), Some(0)), 3), None);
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
        // tmux 3.4 does not say whether the pane takes a paste: the agents that always do.
        let old = serde_json::json!({"bracketed_paste": false, "bracketed_paste_unknown": true});
        assert!(takes_paste("claude", &old) && takes_paste("codex", &old));
        assert!(!takes_paste("shell", &old));
        let no = serde_json::json!({"bracketed_paste": false, "bracketed_paste_unknown": false});
        assert!(
            !takes_paste("claude", &no),
            "a tmux that says no is believed"
        );
        assert!(text_bytes("a\u{202e}b", true).is_err());
        assert!(text_bytes(&"x".repeat(TEXT_MAX + 1), true).is_err());
        assert_eq!(text_bytes("tab\there", true).unwrap(), b"tab\there");
    }

    #[test]
    fn a_draft_is_text_in_the_input_row_with_the_cursor_past_the_prompt() {
        let view = |row: &str, x: u64| {
            serde_json::json!({
                "lines": ["❯ Run the tests (an echoed prompt)", "", "─────", row, "─────"],
                "cursor_x": x, "cursor_y": 3,
            })
        };
        assert!(has_draft(&view("❯\u{a0}DRAFT typed by a person   ", 25)));
        assert!(!has_draft(&view("❯\u{a0}                ", 2)));
        // A dim placeholder: text, but the cursor waits at the prompt.
        assert!(!has_draft(&view("❯\u{a0}Try \"fix the tests\"", 2)));
        // A screen without Claude's input row (a shell, a menu).
        assert!(!has_draft(
            &serde_json::json!({"lines": ["$ ls"], "cursor_x": 4, "cursor_y": 0})
        ));
    }

    #[test]
    fn the_input_box_is_read_as_real_claude_draws_it() {
        let view = |rows: &[&str], cursor_y: u64| {
            let mut lines = vec!["❯ an echoed prompt", "──────── name ─"];
            lines.extend_from_slice(rows);
            lines.extend(["────────", "  ⏵⏵ bypass permissions on"]);
            input_box(Some(
                &serde_json::json!({"lines": lines, "cursor_x": 30, "cursor_y": cursor_y}),
            ))
        };
        assert_eq!(input_box(None), InputBox::Unread);
        assert_eq!(
            input_box(Some(&serde_json::json!({"lines": ["$ ls"]}))),
            InputBox::Hidden
        );
        let empty = serde_json::json!({"lines": ["❯\u{a0}"], "cursor_x": 2, "cursor_y": 0});
        assert_eq!(input_box(Some(&empty)), InputBox::Empty);
        // The box's rules and the footer under it are not text.
        assert_eq!(view(&["❯\u{a0}"], 2), InputBox::Empty);
        assert_eq!(view(&["❯\u{a0}one line"], 2), InputBox::Text);
        assert_eq!(
            view(&["❯\u{a0}[Pasted text #2]3 abc123"], 2),
            InputBox::Text
        );
        // A first row left empty, text on the next.
        assert_eq!(view(&["❯\u{a0}", "  more"], 3), InputBox::Text);
        // A long prompt scrolls the box past its `❯` row (N1).
        let scrolled = serde_json::json!({"lines": [
            "─── ↑ 3 more ──────── name ─", "  abc123 abc123", "  abc123", "────────",
        ], "cursor_x": 10, "cursor_y": 2});
        assert_eq!(input_box(Some(&scrolled)), InputBox::Text);
        assert!(has_draft(&scrolled), "the draft check sees it too (N7)");
        // The box's rows, to tell a lost Enter (same rows) from other text after it.
        assert_eq!(
            box_rows(&scrolled),
            [
                "─── ↑ 3 more ──────── name ─",
                "  abc123 abc123",
                "  abc123"
            ]
        );
        let rows = |l: &[&str]| box_rows(&serde_json::json!({"lines": l}));
        assert_eq!(
            rows(&[
                "❯ echoed",
                "── name ─",
                "❯\u{a0}cx's text  ",
                "────",
                "  footer"
            ]),
            ["❯\u{a0}cx's text"]
        );
        assert_eq!(rows(&["❯\u{a0}half a thought"]), ["❯\u{a0}half a thought"]);
        assert!(rows(&["$ ls"]).is_empty());
    }

    #[test]
    fn only_a_read_tmux_was_too_slow_for_is_read_again() {
        assert!(slow(&anyhow::anyhow!("tmux did not answer in time")));
        assert!(slow(
            &anyhow::anyhow!("preview timed out").context("cx-1 on old helper")
        ));
        assert!(!slow(&anyhow::anyhow!("preview pane changed")));
    }

    #[test]
    fn input_is_clean_only_on_clients_listed_with_it() {
        let v = |j: serde_json::Value| untyped_after(&j, 3);
        // An old helper's reply, or no listing: never clean.
        assert!(!v(serde_json::json!({"delivered": true})));
        assert!(!v(serde_json::json!({"delivered": true, "typing": null})));
        assert!(!v(
            serde_json::json!({"typing": {"typed_seconds": null, "typed_unknown": true}})
        ));
        // Input since: not clean.
        assert!(!v(
            serde_json::json!({"typing": {"typed_seconds": 2, "typed_unknown": false}})
        ));
        // Nobody attached, or nobody typed since.
        assert!(v(
            serde_json::json!({"typing": {"typed_seconds": null, "typed_unknown": false}})
        ));
        assert!(v(
            serde_json::json!({"typing": {"typed_seconds": 9, "typed_unknown": false}})
        ));
    }

    #[test]
    fn typing_unknown_is_neither_yes_nor_no() {
        let v = |j: serde_json::Value| typed_within(&j, 3);
        assert_eq!(v(serde_json::json!({"typed_seconds": null})), Some(false));
        assert_eq!(v(serde_json::json!({"typed_seconds": 9})), Some(false));
        assert_eq!(v(serde_json::json!({"typed_seconds": 2})), Some(true));
        assert_eq!(
            v(serde_json::json!({"typed_seconds": null, "typed_unknown": true})),
            None
        );
    }

    #[test]
    fn a_log_digest_reads_as_short_lines_with_the_running_call_up_top() {
        let mut s = session(Some("running"), Some(0));
        s.provider = "claude".into();
        let log = serde_json::json!({
            "cursor": "c:10",
            "entries": [
                {"kind": "prompt", "text": "Fix it"},
                {"kind": "said", "text": "Looking."},
                {"kind": "tool", "tool": "Bash", "text": "cargo test", "pending": false},
                {"kind": "result", "tool": "Bash", "ok": false, "text": "a\n… 3 lines …\nb"},
                {"kind": "said", "text": "Two lines\nof answer"},
                {"kind": "tool", "tool": "Edit", "text": "/r/a.rs", "pending": true},
            ],
        });
        let out = log_text("W1", &s, &log);
        assert_eq!(
            out,
            [
                "W1 · claude · running · Edit: /r/a.rs",
                "> Fix it",
                "• Looking.",
                "$ Bash: cargo test",
                "  error: a ⏎ … 3 lines … ⏎ b",
                "• Two lines",
                "  of answer",
                "$ Edit: /r/a.rs  (running)",
                "cursor c:10",
            ]
        );
    }

    #[test]
    fn a_turn_ends_with_what_the_agent_said_not_a_tool_result() {
        let log = |kinds: &[&str]| serde_json::json!({"entries": kinds.iter().map(|k| serde_json::json!({"kind": k})).collect::<Vec<_>>()});
        assert_eq!(turn_ended(&log(&["tool", "result", "said"])), Some(true));
        assert_eq!(turn_ended(&log(&["said", "tool", "result"])), Some(false));
        assert_eq!(turn_ended(&log(&["said", "tool"])), Some(false));
        assert_eq!(turn_ended(&log(&[])), None);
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
        let name = |s: &str| startup_dialog(&screen(s)).map(|d| d.name);
        assert_eq!(
            name(" Do you trust the files in this folder?"),
            Some("trust")
        );
        assert_eq!(name("❯ 1. Yes, I trust this folder"), Some("trust"));
        assert_eq!(
            name("WARNING: Claude Code running in Bypass Permissions mode"),
            Some("bypass")
        );
        assert_eq!(name("> Try \"refactor ui.rs\""), None);
        // The status line of a session already in bypass mode is not a question.
        assert_eq!(
            name("  ⏵⏵ bypass permissions on (shift+tab to cycle)"),
            None
        );
        assert_eq!(name(" Select login method:"), Some("login"));
        assert_eq!(name(" Press Enter to continue"), Some("notice"));
        assert_eq!(name("  1. Update now (runs `npm install`)"), Some("update"));
    }

    /// The trust screen as Claude Code 2.1 draws it (crane, 2026-12-14): the cursor starts
    /// on "No, exit", so a bare Enter would end the session.
    #[test]
    fn the_trust_answer_is_the_option_not_the_cursor() {
        let screen: Vec<String> = [
            " Quick safety check: Is this a project you created or one you trust? (Like your",
            " Saying yes trusts that whole repository, including anything added there later,",
            " ❯ No, exit",
            "   Yes, I trust this folder and its repository",
            " Enter to confirm · Esc to cancel",
        ]
        .map(String::from)
        .to_vec();
        let d = startup_dialog(&screen).unwrap();
        assert_eq!(d.name, "trust");
        assert_eq!(d.answer, Answer::Choose("yes, i trust"));
        assert_eq!(selected_option(&screen).as_deref(), Some("no, exit"));
        let moved: Vec<String> = screen
            .iter()
            .map(|l| match l.trim() {
                "❯ No, exit" => "   No, exit".to_string(),
                "Yes, I trust this folder and its repository" => {
                    " ❯ Yes, I trust this folder and its repository".to_string()
                }
                _ => l.clone(),
            })
            .collect();
        assert!(selected_option(&moved).unwrap().contains("yes, i trust"));
        // A prompt box is no menu line without text after the cursor.
        assert_eq!(selected_option(&["❯ ".to_string()]), None);
        assert_eq!(
            selected_option(&["› 1. Yes, continue".to_string()]).as_deref(),
            Some("1. yes, continue")
        );
    }

    #[test]
    fn an_agents_own_report_settles_after_a_second() {
        assert_eq!(settled(&session(Some("idle"), Some(1)), 3), Some("idle"));
        assert_eq!(settled(&session(Some("idle"), Some(0)), 3), None);
        assert_eq!(
            settled(&session(Some("waiting"), Some(1)), 3),
            Some("waiting")
        );
        // Without a report the full quiet still applies.
        assert_eq!(settled(&session(None, Some(2)), 3), None);
        assert_eq!(settled(&session(Some("output"), Some(2)), 3), None);
    }

    #[test]
    fn paths_under_home_travel_as_home_relative() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(portable_path(&format!("{home}/crane/repo")), "~/crane/repo");
        assert_eq!(portable_path(&home), "~");
        assert_eq!(portable_path("/data/crane"), "/data/crane");
        assert_eq!(portable_path(&format!("{home}x/y")), format!("{home}x/y"));
    }

    #[test]
    fn a_first_prompt_waits_for_evidence() {
        let screen = vec!["› Ask Codex to do anything".to_string()];
        assert!(ready(&session(Some("idle"), Some(2)), &screen));
        assert!(!ready(&session(Some("running"), Some(60)), &screen));
        assert!(!ready(&session(Some("waiting"), Some(60)), &screen));
        // Nothing reported: only a quiet screen with something on it.
        assert!(!ready(&session(None, Some(1)), &screen));
        assert!(ready(&session(None, Some(2)), &screen));
        assert!(!ready(&session(None, Some(9)), &[]));
        assert!(!ready(&session(None, None), &screen));
    }

    #[test]
    fn handoff_prompt_names_the_file() {
        assert_eq!(
            handoff_prompt("codex", "/tmp/h.md"),
            "Read /tmp/h.md and continue from it."
        );
        // Only Claude has a Read tool. The first sentence stays as other tools know it.
        assert_eq!(
            handoff_prompt("claude", "/tmp/h.md"),
            "Read /tmp/h.md and continue from it. Open it with the Read tool and read to its end."
        );
    }

    /// Where the old conversation is, with its use, within what Claude's box shows whole.
    #[test]
    fn a_prompt_names_the_old_transcript_and_stays_short() {
        let prompt = "Read /h.md and continue from it.";
        assert_eq!(with_transcript(prompt, None), prompt);
        assert_eq!(with_transcript(prompt, Some("")), prompt);
        assert_eq!(with_transcript(prompt, Some("/p/\nrm")), prompt);
        assert_eq!(
            with_transcript(prompt, Some("/p/c1.jsonl")),
            "Read /h.md and continue from it. The previous conversation is /p/c1.jsonl: search it \
             when you need something the handoff lacks (an exact command, a helper's report, the \
             user's wording), don't read it through."
        );
        // Too long to show whole: the use is said in fewer words.
        let long = format!("/{}.jsonl", "p".repeat(600));
        let got = with_transcript(prompt, Some(&long));
        assert!(got.ends_with(".jsonl: search it, don't read it through."));
        assert!(got.len() <= PROMPT_SHOWN, "{}", got.len());
    }

    /// How many helpers run, as Claude's screen shows them: by its row over the box, by
    /// their rows under it, and with no number when the two disagree.
    #[test]
    fn helpers_running_are_counted_only_when_the_screen_agrees() {
        let screen = |over: &str, under: &[&str]| -> Vec<String> {
            let mut rows = vec!["● done".to_string(), over.into(), "────".into()];
            rows.push(format!("{INPUT_ROW} "));
            rows.push("────".into());
            rows.extend(under.iter().map(|r| r.to_string()));
            rows
        };
        let two = "✻ Waiting for 2 background agents to finish";
        let status = "  ⏵⏵ bypass permissions on · 3 background tasks · ← 3 agents";
        let main = "  ● main";
        let a = "  ◯ reviewer     waiting on 1 shell";
        let b = "  ◯ implementer  Editing  5s";
        let known = |over, under: &[&str]| helpers_in(&screen(over, under));
        assert_eq!(known(two, &[status, main, a, b]), Some(Some(2)));
        assert_eq!(known(two, &[status]), Some(Some(2)));
        assert_eq!(known("", &[status, main, a]), Some(Some(1)));
        assert_eq!(known("", &[status, main, a, "  ↓ 4 more"]), Some(Some(5)));
        assert_eq!(known(two, &[status, main, a]), Some(None), "they disagree");
        // Background commands alone are no helpers, nor is the way to the agents' view.
        assert_eq!(known("", &[status]), None);
        assert_eq!(known("", &["  1 shell · ← 3 agents"]), None);
        assert_eq!(helpers_in(&["no box".into()]), None);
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

    /// `cx resume`: any idle Claude session of this user's cx, owned or not; nothing
    /// else, and never over a person's typing or draft.
    #[test]
    fn resume_types_only_into_an_idle_claude_nobody_is_writing_in() {
        let quiet = serde_json::json!({"lines": ["❯\u{a0}", ""], "cursor_x": 2, "cursor_y": 0});
        let idle = session(Some("idle"), Some(5));
        // Not owned by this caller (there is no owned record at all): allowed.
        assert_eq!(
            resume_refusal(&idle, &quiet, false, true, true, false, false),
            None
        );
        let why = |s: &Session, view: &serde_json::Value, own: bool, managed: bool, user: bool| {
            resume_refusal(s, view, own, managed, user, false, false).unwrap_or_default()
        };
        let mut shell = idle.clone();
        shell.provider = "shell".into();
        assert!(why(&shell, &quiet, false, true, true).contains("not Claude"));
        let mut codex = idle.clone();
        codex.provider = "codex".into();
        assert!(why(&codex, &quiet, false, true, true).contains("not Claude"));
        assert!(why(&idle, &quiet, false, false, true).contains("not a session of this device"));
        assert!(why(&idle, &quiet, false, true, false).contains("not run by this user"));
        assert!(why(&idle, &quiet, true, true, true).contains("this terminal itself"));
        let running = session(Some("running"), Some(9));
        assert!(why(&running, &quiet, false, true, true).contains("busy"));
        assert!(why(&session(Some("output"), Some(9)), &quiet, false, true, true).contains("busy"));
        let waiting = session(Some("waiting"), Some(9));
        assert!(why(&waiting, &quiet, false, true, true).contains("waiting on a question"));
        assert!(why(&session(None, Some(60)), &quiet, false, true, true).contains("unknown"));
        // Idle by its report, but output this second: the turn may be starting.
        assert!(why(&session(Some("idle"), Some(0)), &quiet, false, true, true).contains("just"));
        // Client input with the box empty is a click or focus: not refused (deliver waits
        // it out). With text in the box, or no box to see, it is someone typing.
        let mut looked = quiet.clone();
        looked["typed_seconds"] = 0.into();
        assert_eq!(why(&idle, &looked, false, true, true), "");
        // Claude redraws as it gets the focus.
        let redrawn = session(Some("idle"), Some(0));
        assert_eq!(why(&redrawn, &looked, false, true, true), "");
        assert!(why(
            &idle,
            &serde_json::json!({"lines": [""], "typed_seconds": 0}),
            false,
            true,
            true
        )
        .contains("someone typed"));
        // Busy only with subagents, its turn over: typed into; never over a draft.
        let on_agents = |view: &serde_json::Value| {
            resume_refusal(&running, view, false, true, true, false, true)
        };
        assert_eq!(on_agents(&quiet), None);
        let mut typed = serde_json::json!({"lines": ["❯\u{a0}half"], "cursor_x": 6, "cursor_y": 0});
        assert!(on_agents(&typed).unwrap_or_default().contains("draft"));
        typed["typed_seconds"] = 2.into();
        assert!(why(&idle, &typed, false, true, true).contains("someone typed"));
        // Their key's echo is output this second: still said to be someone typing.
        assert!(
            why(&session(Some("idle"), Some(0)), &typed, false, true, true)
                .contains("someone typed")
        );
        let draft =
            serde_json::json!({"lines": ["❯\u{a0}half a thought"], "cursor_x": 16, "cursor_y": 0});
        assert!(why(&idle, &draft, false, true, true).contains("draft"));
    }

    /// `cx answer` shares resume's guards but needs the session on a question;
    /// the question's own input row is not a draft.
    #[test]
    fn answer_types_only_into_a_waiting_session_nobody_is_writing_in() {
        let quiet = serde_json::json!({"lines": ["❯\u{a0}", ""], "cursor_x": 2, "cursor_y": 0});
        let waiting = session(Some("waiting"), Some(5));
        let why = |s: &Session, view: &serde_json::Value, own: bool, managed: bool, user: bool| {
            resume_refusal(s, view, own, managed, user, true, false).unwrap_or_default()
        };
        assert_eq!(
            resume_refusal(&waiting, &quiet, false, true, true, true, false),
            None
        );
        assert!(
            why(&session(Some("idle"), Some(9)), &quiet, false, true, true)
                .contains("not waiting on a question (idle)")
        );
        assert!(why(
            &session(Some("running"), Some(9)),
            &quiet,
            false,
            true,
            true
        )
        .contains("not waiting"));
        assert!(why(&session(None, Some(60)), &quiet, false, true, true).contains("unknown"));
        assert_eq!(
            resume_refusal(
                &session(Some("waiting"), Some(0)),
                &quiet,
                false,
                true,
                true,
                true,
                false,
            ),
            None
        );
        // The provider is the asker's to refuse ("not supported for codex").
        let mut codex = waiting.clone();
        codex.provider = "codex".into();
        assert_eq!(
            resume_refusal(&codex, &quiet, false, true, true, true, false),
            None
        );
        assert!(why(&waiting, &quiet, true, true, true).contains("this terminal itself"));
        assert!(why(&waiting, &quiet, false, false, true).contains("not a session of this device"));
        assert!(why(&waiting, &quiet, false, true, false).contains("not run by this user"));
        let mut typed = quiet.clone();
        typed["typed_seconds"] = 1.into();
        assert!(why(&waiting, &typed, false, true, true).contains("someone typed"));
        let row = serde_json::json!({"lines": ["❯\u{a0}1. Red"], "cursor_x": 9, "cursor_y": 0});
        assert_eq!(
            resume_refusal(&waiting, &row, false, true, true, true, false),
            None
        );
    }

    /// The pane processes cx observes are checked against this user by /proc.
    #[test]
    fn resume_checks_the_processes_belong_to_this_user() {
        let mut s = session(Some("idle"), Some(5));
        s.pid = std::process::id();
        s.terminal.as_mut().unwrap().server_pid = std::process::id();
        assert!(run_by_this_user(&s));
        let mut other = s.clone();
        other.terminal.as_mut().unwrap().server_pid = u32::MAX;
        assert!(!run_by_this_user(&other), "a process that is not there");
        let mut no_terminal = s.clone();
        no_terminal.terminal = None;
        assert!(!run_by_this_user(&no_terminal));
    }

    /// `launched_by`: the recorded starter, while the session is the one started.
    #[test]
    fn launched_by_names_the_starter_of_an_unchanged_session() {
        let s = session(Some("idle"), Some(5));
        let mut o = owned(&s);
        o.owner = Some("/elsewhere/sock:%7".into());
        let listing = serde_json::to_value(vec![s.clone()]).unwrap();
        let d = store::local_device();
        let launched = |o: &Owned, s: &Session| {
            launched_by(std::slice::from_ref(o), "local", s, Some("/managed.sock"))
        };
        // Another tmux than the managed server: the pane, no cx session.
        assert_eq!(
            launched(&o, &s),
            serde_json::json!({"pane": "/elsewhere/sock:%7", "session": null})
        );
        o.owner = None;
        assert_eq!(
            launched(&o, &s),
            serde_json::json!({"pane": null, "session": null})
        );
        let mut respawned = s.clone();
        respawned.pid += 1;
        assert_eq!(launched(&o, &respawned), serde_json::Value::Null);
        // The same id recorded for another device is not this one.
        assert_eq!(
            launched_by(std::slice::from_ref(&o), "odyssey", &s, None),
            serde_json::Value::Null
        );
        // A listing row nobody recorded gets null; other fields are kept as they were.
        let rows = with_launchers(
            &Device {
                id: "nowhere".into(),
                ..d
            },
            listing.clone(),
        );
        assert_eq!(rows[0]["launched_by"], serde_json::Value::Null);
        let mut kept = rows[0].clone();
        kept.as_object_mut().unwrap().remove("launched_by");
        assert_eq!(kept, listing[0]);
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
            "--since",
            "--screen",
            "SendMessage",
            "--replace",
            "cx exit",
            "cx resume",
            "launched_by",
        ] {
            assert!(SKILL.contains(verb), "{verb}");
        }
    }
}
