//! Plain-terminal session commands: `cx claude|codex|agy|opencode|shell` start a managed session
//! and attach, `cx kill` stops one, `cx adopt` moves an outside terminal into CX.
//! The same operations the UI sends; nothing here is UI-only.
use crate::model::{CreateSession, Device, Operation, Session};
use crate::{sessions, store, transport};
use anyhow::{bail, Context, Result};
use std::io::{BufRead, IsTerminal, Write};

#[derive(clap::Args, Debug, Default)]
pub struct LaunchArgs {
    /// Folder to start in: this folder by default (`~` on another device).
    pub dir: Option<String>,
    /// Start on this enrolled device.
    #[arg(short, long)]
    pub device: Option<String>,
    /// Bypass approvals (and Codex's sandbox); remembered as this agent's mode.
    #[arg(long, conflicts_with = "normal")]
    pub yolo: bool,
    /// Ask for approvals; remembered as this agent's mode.
    #[arg(long)]
    pub normal: bool,
    /// Continue the latest conversation in that folder.
    #[arg(short, long)]
    pub resume: bool,
    /// Choose which conversation to resume.
    #[arg(short, long, conflicts_with = "resume")]
    pub pick: bool,
    /// When the session ends or you detach, return to the shell instead of cx.
    #[arg(long)]
    pub no_ui: bool,
    /// Start it without attaching and print its id as JSON; `cx send`, `cx read` and
    /// `cx wait` then drive it (only from this terminal).
    #[arg(long, conflicts_with = "no_ui")]
    pub detach: bool,
    /// With --detach: once it is ready, type this as its first prompt.
    #[arg(long, requires = "detach", conflicts_with = "handoff")]
    pub prompt: Option<String>,
    /// With --detach: once it is ready, have it read this handoff file and continue.
    #[arg(long, requires = "detach")]
    pub handoff: Option<String>,
    /// Claude only: start with this claude.ai account through `cdesign` (`default`: the
    /// device's plain `claude`). Remembered for that folder on that device, except with
    /// --detach: an agent's launch (a worker, a --replace hand-off to a design session
    /// and back) uses it for that session only and leaves the folder's choice as it was.
    #[arg(long, value_name = "NAME")]
    pub account: Option<String>,
    /// Name the session, e.g. crane-architect: shown in `cx sessions` and the UI, accepted by
    /// `cx kill`, and for Claude also its own session name (prompt box, /resume, terminal title).
    #[arg(short = 'n', long, value_name = "NAME")]
    pub name: Option<String>,
    /// Claude and Codex: the model for this session only, e.g. claude-sonnet-5-5 or opus
    /// (the agent's settings are not changed).
    #[arg(short = 'm', long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Claude and Codex: the reasoning effort for this session only (low, medium, high, …).
    #[arg(short = 'e', long, value_name = "LEVEL")]
    pub effort: Option<String>,
    /// With -d, --detach and a prompt: copy this local file to that device too and tell the
    /// agent where it is (repeatable; small files; use `cx sync` for folders).
    #[arg(long, value_name = "FILE", requires = "detach")]
    pub with: Vec<String>,
    /// With --detach, from inside a cx session: the new session takes this one's place.
    /// It gets this session's name if you gave it one (else -n's, or its own); once it
    /// is ready every viewer of this session, on any device, moves to it. This session
    /// keeps running until it exits itself (`cx exit`).
    #[arg(long, requires = "detach")]
    pub replace: bool,
}

/// `cx claude …`: lend/revoke/list stay the gateway lending commands (docs/claude.md);
/// anything else starts Claude.
#[derive(clap::Parser)]
#[command(
    name = "cx claude",
    about = "Start Claude in this folder (or DIR, or on --device) and attach",
    after_help = "Lend your Claude Code gateway: cx claude lend|revoke|list (docs/claude.md); route Fable (or another model family) to one account for a while: cx claude route; a folder with one of those names is ./list"
)]
struct ClaudeCli {
    #[command(flatten)]
    launch: LaunchArgs,
}

pub fn claude(args: Vec<String>) -> Result<()> {
    if matches!(
        args.first().map(String::as_str),
        Some("lend" | "revoke" | "list" | "route")
    ) {
        return crate::mesh::run_claude(&args);
    }
    let cli = <ClaudeCli as clap::Parser>::try_parse_from(
        std::iter::once("cx claude".to_string()).chain(args),
    )
    .unwrap_or_else(|e| e.exit());
    launch(crate::model::CLAUDE.id, cli.launch)
}

/// Create a session on the device and attach to it. A remote attach whose connection
/// drops reattaches the same session (Ctrl+C gives up), as the viewer does. With
/// `--detach` every outcome is one JSON line on stdout, failures included.
pub fn launch(provider: &str, a: LaunchArgs) -> Result<()> {
    let detach = a.detach;
    let out = match launch_inner(provider, a) {
        Ok(None) => return Ok(()),
        Ok(Some(out)) => out,
        Err(e) if detach => serde_json::json!({"error": format!("{e:#}")}),
        Err(e) => return Err(e),
    };
    println!("{out}");
    std::io::stdout().flush()?;
    if out.get("error").is_some() {
        return Err(DetachFailed.into());
    }
    Ok(())
}

/// A detached start, as `cx move` uses it: the launch's JSON (with `error` when the
/// session started but its first prompt failed), or the error that kept it from starting.
pub fn start_detached(provider: &str, a: LaunchArgs) -> Result<serde_json::Value> {
    anyhow::ensure!(a.detach, "start_detached needs --detach");
    launch_inner(provider, a).map(|o| o.unwrap_or_default())
}

fn launch_inner(provider: &str, a: LaunchArgs) -> Result<Option<serde_json::Value>> {
    let d = crate::device(a.device.clone())?;
    // Refused before anything starts: outside a cx session, or a helper that predates it.
    let replacing = if a.replace {
        Some(crate::follow::Replacing::begin(&d)?)
    } else {
        None
    };
    let agent = crate::model::agent(provider).is_some();
    anyhow::ensure!(
        agent || !(a.yolo || a.normal || a.resume || a.pick),
        "--yolo, --normal, --resume and --pick apply only to agents"
    );
    if a.pick {
        if let Some(hint) = crate::model::agent(provider)
            .filter(|a| a.resume_pick.is_none())
            .and_then(|a| a.pick_hint)
        {
            bail!("{hint}");
        }
    }
    // A detached worker has nobody at its keyboard to approve tools, so it bypasses
    // approvals unless --normal says otherwise. Only an explicit flag is remembered.
    let yolo = if a.yolo || a.normal {
        let _ = store::set_launch_yolo(&d.id, provider, a.yolo);
        a.yolo
    } else if a.detach && agent {
        true
    } else {
        agent
            && store::launch_yolo()
                .unwrap_or_default()
                .contains(&(d.id.clone(), provider.to_string()))
    };
    let name = a
        .name
        .clone()
        .or_else(|| replacing.as_ref().and_then(|r| r.name()))
        .unwrap_or_default();
    anyhow::ensure!(
        name.is_empty() || crate::sessions::valid_session_name(&name),
        "--name takes 1-64 characters without control characters or quotes"
    );
    let folder = directory(&d, a.dir.as_deref())?;
    let claude_account = if provider == crate::model::CLAUDE.id {
        claude_account(&d, &folder, a.account.as_deref(), !a.detach)?
    } else {
        anyhow::ensure!(a.account.is_none(), "--account applies only to Claude");
        None
    };
    let spec = CreateSession {
        key: format!("{}-{}", std::process::id(), transport::now()),
        directory: folder,
        provider: provider.into(),
        name,
        resume: a.resume || a.pick,
        resume_pick: a.pick,
        claude_account,
        model: a.model.clone(),
        effort: a.effort.clone(),
    };
    if spec.model.is_some() || spec.effort.is_some() {
        for w in spec.model.iter().chain(spec.effort.iter()) {
            anyhow::ensure!(
                sessions::valid_model_word(w),
                "--model/--effort take a plain word such as claude-sonnet-5-5 or high, not {w:?}"
            );
        }
        anyhow::ensure!(
            provider == crate::model::CLAUDE.id || provider == "codex",
            "--model and --effort apply only to Claude and Codex"
        );
        if d.target.is_some() {
            crate::agent_control::require_named_capability(
                &d,
                "launch-model-v1",
                "--model/--effort",
            )?;
        }
    }
    let op = if yolo {
        Operation::CreateYolo(spec)
    } else {
        Operation::Create(spec)
    };
    if a.detach {
        crate::agent_control::require_capability(&d)?;
    }
    let mut first = match (&a.prompt, &a.handoff) {
        (Some(p), _) => Some(p.clone()),
        (None, Some(f)) => Some(handoff_prompt(&d, f)?),
        _ => None,
    };
    if let Some(text) = &mut first {
        for extra in &a.with {
            anyhow::ensure!(
                d.target.is_some(),
                "--with copies files to another device (-d)"
            );
            let there = crate::agent_control::push_file(&d, std::path::Path::new(extra))?;
            text.push_str(&format!("\n(Copied here for you: {extra} is at {there}.)"));
        }
    } else {
        anyhow::ensure!(a.with.is_empty(), "--with goes with --prompt or --handoff");
    }
    // A resume whose conversation is already open in cx gets that session back (the
    // device never starts a second copy): it is listed already.
    let before: Vec<String> = if a.resume && !a.pick {
        transport::request(&d, Operation::Sessions)
            .ok()
            .and_then(|v| serde_json::from_value::<Vec<Session>>(v).ok())
            .unwrap_or_default()
            .iter()
            .map(same_runtime)
            .collect()
    } else {
        Vec::new()
    };
    let session: Session = serde_json::from_value(transport::request(&d, op)?)?;
    if before.contains(&same_runtime(&session)) {
        if a.detach {
            let out = serde_json::json!({"id": session.id, "name": session.name,
                "provider": session.provider, "device": d.name, "already_open": true});
            return Ok(Some(out));
        }
        eprintln!(
            "cx: already open → {} ({}) · attaching it",
            crate::ui::safe_label(&session.name),
            session.id
        );
    }
    if !a.detach {
        return attach(&d, &session, !a.no_ui).map(|()| None);
    }
    crate::agent_control::own(
        &d,
        &session,
        &crate::agent_control::Launch {
            yolo,
            model: a.model.clone(),
            effort: a.effort.clone(),
        },
    )?;
    let mut out = serde_json::json!({"id": session.id, "name": session.name,
        "provider": session.provider, "device": d.name, "yolo": yolo,
        "model": a.model, "effort": a.effort,
        "directory": crate::files::decode_path(&session.directory)
            .map(|p| p.display().to_string()).unwrap_or(session.directory.clone())});
    if let Some(r) = &replacing {
        r.take_over(&d, &session, first.as_deref(), yolo, &mut out);
        return Ok(Some(out));
    }
    // An agent answers its startup questions before anything is typed; with no prompt
    // it is still made ready, so `cx send` reaches its prompt box.
    let started = if agent || first.is_some() {
        crate::agent_control::first_prompt(&d, &session, first.as_deref(), yolo)
    } else {
        Ok(Vec::new())
    };
    match started {
        Ok(answered) => {
            out["answered"] = serde_json::json!(answered);
            out["prompted"] = serde_json::json!(first.is_some());
        }
        Err(e) => out["error"] = serde_json::json!(format!("{e:#}")),
    }
    Ok(Some(out))
}

/// A running session's identity on its device (its tmux server and session, never its
/// name or folder).
fn same_runtime(s: &Session) -> String {
    serde_json::to_string(&(&s.id, &s.socket, s.pid, &s.started, &s.boot_id, &s.terminal))
        .unwrap_or_default()
}

/// A `--detach` failure already printed as JSON: exits 1 without repeating it.
#[derive(Debug)]
pub struct DetachFailed;
impl std::fmt::Display for DetachFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the detached launch failed (see its JSON)")
    }
}
impl std::error::Error for DetachFailed {}

/// The first prompt for `--handoff FILE`, checked before anything starts. A local file
/// for another device is copied there first (`push_file`); a path on that device is
/// used as it is. Either way it must exist and hold something.
fn handoff_prompt(d: &Device, file: &str) -> Result<String> {
    if d.target.is_some() && std::path::Path::new(file).is_file() {
        let there = crate::agent_control::push_file(d, std::path::Path::new(file))?;
        return Ok(crate::agent_control::handoff_prompt(&there));
    }
    handoff_prompt_on(d, file)
}

fn handoff_prompt_on(d: &Device, file: &str) -> Result<String> {
    let (path, size) = crate::agent_control::device_file(d, file)?;
    anyhow::ensure!(size > 0, "{file} is missing or empty");
    Ok(crate::agent_control::handoff_prompt(
        &crate::files::decode_path(&path)?.display().to_string(),
    ))
}

/// The account Claude starts with: `--account` (checked against the device, and
/// remembered for the folder when `remember`), else what the hub would use there
/// (`store::resolve_launch_account`). A remote device is asked only when an account
/// could apply, and one whose helper predates accounts is refused rather than started
/// plain.
fn claude_account(
    d: &Device,
    folder: &str,
    wanted: Option<&str>,
    remember: bool,
) -> Result<Option<String>> {
    let wanted = wanted.map(|w| if w == "default" { "" } else { w });
    let remembered = store::launch_accounts()
        .unwrap_or_default()
        .get(&store::account_folder_key(&d.id, folder))
        .cloned();
    let local = d.target.is_none();
    if wanted == Some("") {
        if remember {
            store::set_launch_account(&d.id, folder, None)?;
        }
        return Ok(None);
    }
    if !local && wanted.is_none() && remembered.as_deref().unwrap_or_default().is_empty() {
        return Ok(None);
    }
    let (accounts, default) = if local {
        sessions::claude_accounts()
    } else {
        let info = transport::request(d, Operation::Info)?;
        let caps = info["capabilities"].as_array().cloned().unwrap_or_default();
        anyhow::ensure!(
            caps.iter().any(|c| c == "claude-accounts-v1"),
            "{} needs an updated cx for Claude accounts (or pass --account default)",
            d.name
        );
        let names = info["claude_accounts"]
            .as_array()
            .map(|v| {
                v.iter()
                    .filter_map(|n| n.as_str())
                    .filter(|n| sessions::valid_account_name(n))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let default = info["claude_account_default"].as_str().map(str::to_owned);
        (names, default)
    };
    pick_account(d, folder, wanted, remember, &accounts, default.as_deref())
}
/// `claude_account` once the device's logged-in accounts are known.
fn pick_account(
    d: &Device,
    folder: &str,
    wanted: Option<&str>,
    remember: bool,
    accounts: &[String],
    default: Option<&str>,
) -> Result<Option<String>> {
    if let Some(name) = wanted {
        anyhow::ensure!(
            accounts.iter().any(|a| a == name),
            "account {name} isn't logged in on {} (there: cdesign @{name} auth login){}",
            d.name,
            if accounts.is_empty() {
                String::new()
            } else {
                format!("; logged in: {}", accounts.join(", "))
            }
        );
        if remember {
            store::set_launch_account(&d.id, folder, Some(name))?;
        }
        return Ok(Some(name.to_owned()));
    }
    Ok(store::resolve_launch_account(
        &d.id,
        folder,
        d.target.is_none(),
        accounts,
        default,
    ))
}

/// The folder to send: local paths resolve here (relative to this folder, `~` to
/// HOME); a remote device gets `~`, `~/…` or an absolute path as typed.
fn directory(d: &Device, dir: Option<&str>) -> Result<String> {
    if d.target.is_some() {
        let dir = dir.unwrap_or("~");
        anyhow::ensure!(
            dir == "~" || dir.starts_with("~/") || dir.starts_with('/'),
            "on another device give an absolute folder, ~ or ~/…"
        );
        return Ok(dir.into());
    }
    let cwd = std::env::current_dir().context("this folder is unavailable")?;
    let path = match dir {
        None => cwd,
        Some("~") => home()?,
        Some(p) if p.starts_with("~/") => home()?.join(&p[2..]),
        Some(p) => cwd.join(p),
    };
    let path = std::fs::canonicalize(&path)
        .with_context(|| format!("{} is not a folder", path.display()))?;
    anyhow::ensure!(path.is_dir(), "{} is not a folder", path.display());
    Ok(crate::files::encode_path(&path))
}
fn home() -> Result<std::path::PathBuf> {
    Ok(std::env::var_os("HOME").context("HOME unavailable")?.into())
}

/// The session `cx attach ID` means: the one with that id, else the one with that name.
/// Of a name that a handed-off session and its successor share, the successor (the
/// one that has not handed off); still more than one is refused, never a guess.
pub fn pick_attach<'a>(list: &'a [Session], id: &str) -> Result<&'a Session> {
    if let Some(s) = list.iter().find(|s| s.id == id) {
        return Ok(s);
    }
    let named: Vec<&Session> = list.iter().filter(|s| s.name == id).collect();
    let current: Vec<&Session> = named
        .iter()
        .copied()
        .filter(|s| s.successor.is_none())
        .collect();
    match (named.as_slice(), current.as_slice()) {
        ([], _) => bail!("session not found"),
        ([s], _) | (_, [s]) => Ok(s),
        (_, more) => {
            let ids: Vec<&str> = (if more.is_empty() { &named } else { more })
                .iter()
                .map(|s| s.id.as_str())
                .collect();
            bail!(
                "{} sessions are named {}; attach one by id: {}",
                ids.len(),
                crate::ui::safe_label(id),
                ids.join(", ")
            )
        }
    }
}

/// Attach, and once the session ends or you detach, open cx on its device (`ui`, on
/// a terminal), as if the attach had started there: the tile selected, or saying it
/// ended. `--no-ui` (or no terminal) returns to the shell, as before.
/// A session that handed off while attached (`--replace`) is followed to its successor
/// at once, on whichever device it runs.
pub fn attach(d: &Device, s: &Session, ui: bool) -> Result<()> {
    let (d, s, result) = following(d, s, attach_retrying);
    if ui && result.is_ok() && opens_ui() {
        return crate::ui::run_after(crate::ui::Returned {
            device: d.id.clone(),
            session: s,
            result,
        });
    }
    result
}
/// `cx attach --observe`: read-only, and following a handoff the same way.
pub fn observe(d: &Device, s: &Session) -> Result<()> {
    following(d, s, |d, s| sessions::attach(d, s, true)).2
}
/// Attach, and while the session attached hands off, its successor next: where it
/// ended and how.
fn following(
    d: &Device,
    s: &Session,
    attach: impl Fn(&Device, &Session) -> Result<()>,
) -> (Device, Session, Result<()>) {
    use crate::follow::Follow;
    let (mut d, mut s) = (d.clone(), s.clone());
    let mut seen = vec![crate::succession::runtime_key(&s)];
    loop {
        let result = attach(&d, &s);
        if result.is_err() {
            return (d, s, result);
        }
        match crate::follow::follow(&d, &s) {
            Follow::To(next_d, next) if !seen.contains(&crate::succession::runtime_key(&next)) => {
                eprintln!("cx: → {} (handed off)", crate::ui::safe_label(&next.name));
                seen.push(crate::succession::runtime_key(&next));
                (d, s) = (next_d, *next);
            }
            Follow::To(..) => {
                let name = crate::ui::safe_label(&s.name);
                eprintln!(
                    "cx: {}",
                    crate::follow::missing_notice(&name, crate::follow::LOOP)
                );
                return (d, s, result);
            }
            Follow::Missing(why) => {
                let name = crate::ui::safe_label(&s.name);
                eprintln!("cx: {}", crate::follow::missing_notice(&name, &why));
                return (d, s, result);
            }
            Follow::Stay => return (d, s, result),
        }
    }
}
/// cx's screen needs a terminal both ways, and never inside tmux (`$TMUX`: an attach
/// from there is refused anyway).
fn opens_ui() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::env::var_os("TMUX").is_none()
}
fn attach_retrying(d: &Device, s: &Session) -> Result<()> {
    let mut delay = 1;
    loop {
        match sessions::attach(d, s, false) {
            Err(e) if e.is::<sessions::Dropped>() => {
                eprintln!("cx: connection lost, reconnecting in {delay} s… (Ctrl+C gives up)");
                std::thread::sleep(std::time::Duration::from_secs(delay));
                delay = (delay * 2).min(8);
            }
            other => return other,
        }
    }
}

/// Every session on the device, managed and outside-CX agent terminals alike.
fn listed(d: &Device) -> Result<Vec<Session>> {
    let mut all: Vec<Session> =
        serde_json::from_value(transport::request(d, Operation::Sessions)?)?;
    if let Ok(v) = transport::request(d, Operation::ExternalSessions) {
        all.extend(serde_json::from_value::<Vec<Session>>(v).unwrap_or_default());
    }
    Ok(all)
}

fn label(s: &Session) -> String {
    let dir = crate::files::decode_path(&s.directory)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| s.directory.clone());
    let tty = s
        .origin
        .as_ref()
        .map(|o| format!(" {}", o.tty))
        .unwrap_or_default();
    crate::ui::safe_label(&format!("{} · {} · {}{tty}", s.name, s.provider, dir))
}

fn confirm(question: &str) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("not a terminal: pass --yes to confirm");
    }
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

/// `cx kill SESSION`: by id or name, the stop ⌫ sends, after a confirmation.
pub fn kill(session: &str, device: Option<String>, yes: bool) -> Result<()> {
    let d = crate::device(device)?;
    let all = listed(&d)?;
    let matches: Vec<&Session> = all
        .iter()
        .filter(|s| s.id == session || s.name == session)
        .collect();
    let s = match matches.as_slice() {
        [s] => *s,
        [] => bail!("no session {session:?} on {} (ids: `cx sessions`, or `cx adopt` for terminals outside cx)", d.name),
        _ => bail!("{session:?} names several sessions: use its id"),
    };
    if !yes && !confirm(&format!("stop {}?", label(s)))? {
        bail!("cancelled");
    }
    let (op, cap) = sessions::stop_operation(s)?;
    if d.target.is_some() {
        let info = transport::request(&d, Operation::Info)?;
        anyhow::ensure!(
            info["capabilities"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c == cap)),
            "{} needs a newer cx to stop this session (`cx update --device {}`)",
            d.name,
            d.name
        );
    }
    transport::request(&d, op)?;
    crate::agent_control::forget(&d.id, &s.id);
    eprintln!("stopped {}", label(s));
    Ok(())
}

/// `cx adopt [PID|TTY]`: move an agent terminal started outside CX into CX and attach.
/// Without an argument, choose from the list. A sudo password, if the move needs one,
/// is asked here with echo off.
pub fn adopt(terminal: Option<String>, device: Option<String>, no_ui: bool) -> Result<()> {
    let d = crate::device(device)?;
    let all: Vec<Session> =
        serde_json::from_value(transport::request(&d, Operation::ExternalSessions)?)?;
    let all: Vec<Session> = all.into_iter().filter(|s| s.origin.is_some()).collect();
    let s = match terminal {
        Some(t) => {
            let tty = if t.starts_with("/dev/") {
                t.clone()
            } else {
                format!("/dev/pts/{t}")
            };
            let mut found: Vec<Session> = all
                .into_iter()
                .filter(|s| {
                    let o = s.origin.as_ref().expect("filtered");
                    s.pid.to_string() == t || o.leader.pid.to_string() == t || o.tty == tty
                })
                .collect();
            match found.len() {
                1 => found.remove(0),
                0 => bail!("no terminal outside CX matches {t:?} (`cx adopt` lists them)"),
                _ => bail!("{t:?} matches several terminals: give its /dev/pts/N"),
            }
        }
        None => {
            anyhow::ensure!(!all.is_empty(), "no agent terminals outside CX");
            for (i, s) in all.iter().enumerate() {
                eprintln!("{:>3}  {}", i + 1, label(s));
            }
            if !std::io::stdin().is_terminal() {
                bail!("not a terminal: give a pid or tty");
            }
            eprint!("move which? ");
            std::io::stderr().flush()?;
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line)?;
            let i: usize = line.trim().parse().context("not a number")?;
            all.into_iter()
                .nth(i.wrapping_sub(1))
                .context("no such terminal")?
        }
    };
    let op = Operation::AdoptSession {
        id: s.id.clone(),
        origin: s.origin.clone().expect("filtered"),
        boot_id: s.boot_id.clone(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let target = d.clone();
    crate::auth::with_broker(
        move || {
            let _ = tx.send(transport::request(&target, op));
            Ok(())
        },
        |prompt| {
            let mut value = Vec::new();
            crate::secrets::prompt_no_echo(&format!("{} ", prompt.text.trim()), &mut value)?;
            Ok(crate::auth::Answer::Submit(String::from_utf8(value)?))
        },
    )?;
    let value = rx.recv().context("the move did not finish")??;
    let window = value["window"]
        .as_str()
        .and_then(crate::adoption::window_note);
    let moved: Session = serde_json::from_value(value)?;
    match window {
        Some(note) => eprintln!("moved {} into CX · {note}", label(&moved)),
        None => eprintln!("moved {} into CX", label(&moved)),
    }
    if moved.provider != "shell" {
        eprintln!("quitting the agent returns to its shell; `exit` there ends the session");
    }
    attach(&d, &moved, !no_ui)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(id: &str, name: &str, handed_off: bool) -> Session {
        let mut s: Session = serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "directory": "/", "provider": "shell",
            "host": "h", "account": "a", "pid": 1, "started": "1:2", "boot_id": "b",
            "external": false,
        }))
        .unwrap();
        s.successor = handed_off.then(|| "m:a/k".to_string());
        s
    }

    #[test]
    fn a_detached_launch_uses_its_account_once_and_leaves_the_folders_choice() {
        crate::store::isolate_test_state();
        let d: Device = serde_json::from_value(serde_json::json!({
            "id": "t", "name": "here", "target": null, "account": "a", "host": "h",
            "status": "", "observed_at": 0,
        }))
        .unwrap();
        let site = tempfile::tempdir().unwrap();
        let folder = crate::files::encode_path(site.path());
        let accounts = vec!["paxton".to_string()];
        let remembered = || store::launch_accounts().unwrap();
        // --detach (remember = false): the session gets the account, the folder keeps none.
        let once = pick_account(&d, &folder, Some("paxton"), false, &accounts, None).unwrap();
        assert_eq!(once.as_deref(), Some("paxton"));
        assert!(remembered().is_empty());
        assert_eq!(
            claude_account(&d, &folder, Some("default"), false).unwrap(),
            None
        );
        assert!(remembered().is_empty());
        // The next plain launch there starts what the folder had: plain Claude.
        assert_eq!(
            pick_account(&d, &folder, None, true, &accounts, None).unwrap(),
            None
        );
        // An attached launch still remembers, and a detached `default` doesn't clear it.
        pick_account(&d, &folder, Some("paxton"), true, &accounts, None).unwrap();
        assert_eq!(
            claude_account(&d, &folder, Some("default"), false).unwrap(),
            None
        );
        assert_eq!(
            pick_account(&d, &folder, None, true, &accounts, None)
                .unwrap()
                .as_deref(),
            Some("paxton")
        );
        claude_account(&d, &folder, Some("default"), true).unwrap();
        assert_eq!(
            pick_account(&d, &folder, None, true, &accounts, None).unwrap(),
            None
        );
        let err = pick_account(&d, &folder, Some("nobody"), false, &accounts, None);
        assert!(format!("{:#}", err.unwrap_err()).contains("isn't logged in"));
    }

    #[test]
    fn attach_by_name_prefers_the_successor_and_refuses_a_guess() {
        let a = named("cx-a", "orch", true);
        let b = named("cx-b", "orch", false);
        let c = named("cx-c", "orch", false);
        assert_eq!(
            pick_attach(&[a.clone(), b.clone()], "orch").unwrap().id,
            "cx-b"
        );
        assert_eq!(
            pick_attach(std::slice::from_ref(&a), "orch").unwrap().id,
            "cx-a"
        );
        assert_eq!(
            pick_attach(&[a.clone(), b.clone()], "cx-a").unwrap().id,
            "cx-a"
        );
        let e = pick_attach(&[a.clone(), b, c], "orch")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("2 sessions are named orch") && e.contains("cx-b, cx-c"),
            "{e}"
        );
        let mut a2 = a.clone();
        a2.id = "cx-a2".into();
        assert!(
            pick_attach(&[a, a2], "orch").is_err(),
            "two handed off: no guess"
        );
        assert!(pick_attach(&[], "orch").is_err());
    }
}
