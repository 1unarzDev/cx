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
    /// device's plain `claude`); remembered for that folder on that device.
    #[arg(long, value_name = "NAME")]
    pub account: Option<String>,
}

/// `cx claude …`: lend/revoke/list stay the gateway lending commands (docs/claude.md);
/// anything else starts Claude.
#[derive(clap::Parser)]
#[command(
    name = "cx claude",
    about = "Start Claude in this folder (or DIR, or on --device) and attach",
    after_help = "Lend your Claude Code gateway: cx claude lend|revoke|list (docs/claude.md); a folder with one of those names is ./list"
)]
struct ClaudeCli {
    #[command(flatten)]
    launch: LaunchArgs,
}

pub fn claude(args: Vec<String>) -> Result<()> {
    if matches!(
        args.first().map(String::as_str),
        Some("lend" | "revoke" | "list")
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
/// drops reattaches the same session (Ctrl+C gives up), as the viewer does.
pub fn launch(provider: &str, a: LaunchArgs) -> Result<()> {
    let d = crate::device(a.device.clone())?;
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
    let yolo = if a.yolo || a.normal {
        let _ = store::set_launch_yolo(&d.id, provider, a.yolo);
        a.yolo
    } else {
        agent
            && store::launch_yolo()
                .unwrap_or_default()
                .contains(&(d.id.clone(), provider.to_string()))
    };
    let folder = directory(&d, a.dir.as_deref())?;
    let claude_account = if provider == crate::model::CLAUDE.id {
        claude_account(&d, &folder, a.account.as_deref())?
    } else {
        anyhow::ensure!(a.account.is_none(), "--account applies only to Claude");
        None
    };
    let spec = CreateSession {
        key: format!("{}-{}", std::process::id(), transport::now()),
        directory: folder,
        provider: provider.into(),
        name: String::new(),
        resume: a.resume || a.pick,
        resume_pick: a.pick,
        claude_account,
    };
    let op = if yolo {
        Operation::CreateYolo(spec)
    } else {
        Operation::Create(spec)
    };
    let first = match (&a.prompt, &a.handoff) {
        (Some(p), _) => Some(p.clone()),
        (None, Some(f)) => Some(handoff_prompt(&d, f)?),
        _ => None,
    };
    if a.detach {
        crate::agent_control::require_capability(&d)?;
    }
    let session: Session = serde_json::from_value(transport::request(&d, op)?)?;
    if !a.detach {
        return attach(&d, &session, !a.no_ui);
    }
    crate::agent_control::own(&d, &session)?;
    println!(
        "{}",
        serde_json::json!({"id": session.id, "name": session.name, "provider": session.provider,
            "device": d.name, "directory": crate::files::decode_path(&session.directory)
                .map(|p| p.display().to_string()).unwrap_or(session.directory.clone())})
    );
    std::io::stdout().flush()?;
    match first {
        Some(text) => crate::agent_control::first_prompt(&d, &session, &text),
        None => Ok(()),
    }
}

/// The first prompt for `--handoff FILE`, checked before anything starts: the file
/// must exist and hold something.
fn handoff_prompt(d: &Device, file: &str) -> Result<String> {
    let (path, size) = crate::agent_control::device_file(d, file)?;
    anyhow::ensure!(size > 0, "{file} is missing or empty");
    Ok(crate::agent_control::handoff_prompt(
        &crate::files::decode_path(&path)?.display().to_string(),
    ))
}

/// The account Claude starts with: `--account` (checked against the device and
/// remembered for the folder), else what the hub would use there
/// (`store::resolve_launch_account`). A remote device is asked only when an account
/// could apply, and one whose helper predates accounts is refused rather than started
/// plain.
fn claude_account(d: &Device, folder: &str, wanted: Option<&str>) -> Result<Option<String>> {
    let wanted = wanted.map(|w| if w == "default" { "" } else { w });
    let remembered = store::launch_accounts()
        .unwrap_or_default()
        .get(&store::account_folder_key(&d.id, folder))
        .cloned();
    let local = d.target.is_none();
    if wanted == Some("") {
        store::set_launch_account(&d.id, folder, None)?;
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
        store::set_launch_account(&d.id, folder, Some(name))?;
        return Ok(Some(name.to_owned()));
    }
    Ok(store::resolve_launch_account(
        &d.id,
        folder,
        local,
        &accounts,
        default.as_deref(),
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

/// Attach, and once the session ends or you detach, open cx on its device (`ui`, on
/// a terminal), as if the attach had started there: the tile selected, or saying it
/// ended. `--no-ui` (or no terminal) returns to the shell, as before.
pub fn attach(d: &Device, s: &Session, ui: bool) -> Result<()> {
    let result = attach_retrying(d, s);
    if ui && result.is_ok() && opens_ui() {
        return crate::ui::run_after(crate::ui::Returned {
            device: d.id.clone(),
            session: s.clone(),
            result,
        });
    }
    result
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
