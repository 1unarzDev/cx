#[path = "sessions/control.rs"]
mod control;
#[path = "sessions/preview.rs"]
mod preview;
use crate::model::{CreateSession, Device, ProcessIdentity, RunCommand, Session, TerminalIdentity};
use anyhow::{bail, Context, Result};
pub use control::watch;
#[cfg(test)]
pub(crate) use preview::fake_shell_preview;
pub use preview::{preview, session_pane_input};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

/// Set by `cx helper`: sessions it creates were asked for by a viewer on another device (or over SSH), so they
/// never get this device's exposed secrets.
pub static SERVING_HELPER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Names (never values) of the variables exposed secrets set in a session, so a cx run inside it
/// keeps them out of tmux's server environment.
const SESSION_SECRETS: &str = "CX_SESSION_SECRETS";

fn state() -> Result<PathBuf> {
    let root = crate::store::ensure()?;
    fs::create_dir_all(&root)?;
    // Refuse foreign ownership and symlinks before changing permissions.
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(&root)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        bail!("unsafe cx state directory");
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    Ok(root)
}
pub fn socket() -> Result<PathBuf> {
    Ok(state()?.join("managed.sock"))
}
fn tmux_executable() -> PathBuf {
    let user = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/bin/tmux");
    if user.is_file() {
        user
    } else {
        PathBuf::from("tmux")
    }
}
fn tmux(managed: bool) -> Result<Command> {
    let mut c = Command::new(tmux_executable());
    // SSH often omits locale variables. cx itself requires a Unicode terminal;
    // keep tmux from replacing Unicode merely because the remote locale is C.
    c.arg("-u");
    if managed {
        c.arg("-S").arg(socket()?);
    } else {
        // An inherited managed client must not redirect external discovery to
        // the managed socket. Use the same default server as remote helpers.
        c.env_remove("TMUX").env_remove("TMUX_PANE");
    }
    Ok(c)
}
fn output(mut c: Command) -> Result<String> {
    let o = c
        .output()
        .context("tmux unavailable; install tmux on the execution device")?;
    if !o.status.success() {
        bail!(
            "tmux operation failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&o.stdout);
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_string())
}
fn field(managed: bool, id: &str, fmt: &str) -> Result<String> {
    let mut c = tmux(managed)?;
    c.args(["display-message", "-p", "-t", id, fmt]);
    output(c)
}
fn identity() -> (String, String, String) {
    let host = fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap_or_else(|_| "unknown".into())
        .trim()
        .to_string();
    let user = user_name();
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .to_string();
    (host, user, boot)
}
/// This user's login name, looked up once per process. musl's `getpwuid` shares one
/// static buffer across threads, and a multi-id `cx wait` observes sessions from several
/// threads at once (it crashed in memcpy), so this uses the reentrant `getpwuid_r`.
fn user_name() -> String {
    static USER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    USER.get_or_init(|| {
        // SAFETY: an all-zero passwd is a valid out-parameter for getpwuid_r.
        let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: pw, buf and out are owned here and outlive the call.
        let rc = unsafe {
            libc::getpwuid_r(
                libc::geteuid(),
                &mut pw,
                buf.as_mut_ptr(),
                buf.len(),
                &mut out,
            )
        };
        if rc != 0 || out.is_null() || pw.pw_name.is_null() {
            return "unknown".into();
        }
        // SAFETY: pw_name points into buf, which is alive here.
        unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }
            .to_string_lossy()
            .into_owned()
    })
    .clone()
}
/// This machine's boot id, as sessions report it.
pub(crate) fn boot_id() -> String {
    identity().2
}
fn ids(managed: bool) -> Result<Vec<String>> {
    Ok(snapshot(managed)?.into_iter().map(|s| s.id).collect())
}

// Only tmux-generated numeric fields enter this framing. Names and paths may
// contain tabs/newlines and must remain separate reads, never inventory records.
const SNAPSHOT_FORMAT: &str = "#{session_id}\t#{pane_pid}\t#{session_created}\t#{pane_id}\t#{pane_dead}\t#{pid}\t#{session_windows}\t#{window_panes}\t#{window_activity}";
#[derive(Debug)]
struct SessionSnapshot {
    id: String,
    pane_pid: u32,
    created: String,
    pane_id: String,
    dead: bool,
    server_pid: u32,
    server_start: Option<String>,
    windows: u32,
    panes: u32,
    /// Unix seconds of the window's last output; empty or zero means unknown.
    activity: Option<u64>,
}
impl SessionSnapshot {
    fn ended(&self) -> bool {
        // An expanded session may have live work outside its selected dead pane.
        self.dead && self.windows == 1 && self.panes == 1
    }
}
fn parse_snapshot(raw: &str) -> Result<Vec<SessionSnapshot>> {
    let number = |s: &str| -> Result<u32> {
        anyhow::ensure!(
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()),
            "invalid tmux numeric metadata"
        );
        Ok(s.parse()?)
    };
    raw.lines()
        .map(|line| {
            let columns: Vec<_> = line.split('\t').collect();
            anyhow::ensure!(columns.len() == 9, "invalid tmux inventory metadata");
            let id = columns[0]
                .strip_prefix('$')
                .context("invalid tmux session identity")?;
            number(id)?;
            let pane = columns[3]
                .strip_prefix('%')
                .context("invalid tmux pane identity")?;
            number(pane)?;
            anyhow::ensure!(
                !columns[2].is_empty() && columns[2].bytes().all(|b| b.is_ascii_digit()),
                "invalid tmux creation time"
            );
            let dead = number(columns[4])?;
            let server_pid = number(columns[5])?;
            let windows = number(columns[6])?;
            let panes = number(columns[7])?;
            // Optional evidence: malformed activity loses its age, not its session.
            let activity = (!columns[8].is_empty()
                && columns[8].bytes().all(|b| b.is_ascii_digit()))
            .then(|| columns[8].parse::<u64>().ok())
            .flatten()
            .filter(|t| *t > 0);
            anyhow::ensure!(
                dead <= 1 && server_pid > 0 && windows > 0 && panes > 0,
                "invalid tmux runtime metadata"
            );
            Ok(SessionSnapshot {
                id: columns[0].into(),
                // tmux clears pane_pid after an exited pane is retained.
                pane_pid: if dead == 1 && columns[1].is_empty() {
                    0
                } else {
                    number(columns[1])?
                },
                created: columns[2].into(),
                pane_id: columns[3].into(),
                dead: dead == 1,
                server_pid,
                server_start: None,
                windows,
                panes,
                activity,
            })
        })
        .collect()
}
/// Seconds since `activity`, measured on this host; future stamps count as now.
fn idle_seconds(activity: Option<u64>) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    activity.map(|t| now.saturating_sub(t))
}
fn snapshot(managed: bool) -> Result<Vec<SessionSnapshot>> {
    let list = || -> Result<std::process::Output> {
        let mut c = tmux(managed)?;
        c.args(["list-sessions", "-F", SNAPSHOT_FORMAT]);
        c.output().context(
            "Persistent sessions require tmux on the execution device; use SSH terminal or Files",
        )
    };
    let mut out = list()?;
    // A server whose last session just ended exits while a client is connecting
    // (tmux 3.4 says "server exited unexpectedly"): ask once more, when it is either
    // gone (no sessions) or a new one answers. A server that keeps failing still errs.
    if !out.status.success()
        && String::from_utf8_lossy(&out.stderr).trim() == "server exited unexpectedly"
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
        out = list()?;
    }
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let e = e.trim();
        if e.starts_with("no server running on ")
            || (e.starts_with("error connecting to ")
                && (e.ends_with("(No such file or directory)")
                    || e.ends_with("(Connection refused)")))
        {
            return Ok(vec![]);
        }
        bail!("cannot list tmux sessions: {}", e.trim());
    }
    let mut rows = parse_snapshot(
        std::str::from_utf8(&out.stdout).context("invalid tmux inventory encoding")?,
    )?;
    let mut generations = std::collections::BTreeMap::new();
    for row in &mut rows {
        row.server_start = generations
            .entry(row.server_pid)
            .or_insert_with(|| process_start_ticks(row.server_pid))
            .clone();
    }
    Ok(rows)
}
fn process_start_ticks(pid: u32) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(format!("/proc/{pid}/stat"))
        .ok()?
        .take(4097)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    parse_process_start_ticks(pid, std::str::from_utf8(&bytes).ok()?)
}
fn parse_process_start_ticks(pid: u32, stat: &str) -> Option<String> {
    let (prefix, rest) = stat.rsplit_once(')')?;
    if prefix.split_once(" (")?.0.parse::<u32>().ok()? != pid {
        return None;
    }
    let fields: Vec<_> = rest.split_whitespace().take(20).collect();
    if matches!(*fields.first()?, "Z" | "X" | "x") {
        return None;
    }
    let ticks = *fields.get(19)?;
    if ticks.is_empty() || !ticks.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(ticks.into())
}
fn terminal_identity(
    observed: &SessionSnapshot,
    current_start: Option<String>,
) -> Result<Option<TerminalIdentity>> {
    let Some(start) = &observed.server_start else {
        return Ok(None);
    };
    anyhow::ensure!(
        current_start.as_ref() == Some(start),
        "tmux server changed during observation"
    );
    Ok(Some(TerminalIdentity {
        server_pid: observed.server_pid,
        server_start: start.clone(),
        session_id: observed.id.clone(),
        created: observed.created.clone(),
    }))
}
fn process_identity(pane: u32, provider: &str) -> Option<ProcessIdentity> {
    let mut queue = std::collections::VecDeque::from([(pane, 0)]);
    let mut visited = 0;
    while let Some((pid, depth)) = queue.pop_front() {
        visited += 1;
        if visited > 24 {
            return None;
        }
        let comm = fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .unwrap_or_default();
        if provider == "shell" || comm.trim() == provider {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let start_ticks = stat
                .rsplit_once(')')?
                .1
                .split_whitespace()
                .nth(19)?
                .to_owned();
            // Retain only allowlisted identity values; never serialize other environment data.
            use std::io::Read;
            let native_id = fs::File::open(format!("/proc/{pid}/environ"))
                .ok()
                .and_then(|f| {
                    let mut bytes = Vec::new();
                    f.take(65536).read_to_end(&mut bytes).ok()?;
                    bytes.split(|b| *b == 0).find_map(|entry| {
                        let at = entry.iter().position(|b| *b == b'=')?;
                        let (k, v) = entry.split_at(at);
                        if ![
                            b"CODEX_SESSION_ID".as_slice(),
                            b"CODEX_THREAD_ID".as_slice(),
                            b"CLAUDE_SESSION_ID".as_slice(),
                        ]
                        .contains(&k)
                        {
                            return None;
                        }
                        let id = std::str::from_utf8(&v[1..]).ok()?;
                        if id.len() > 256
                            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        {
                            return None;
                        }
                        Some(id.into())
                    })
                });
            return Some(ProcessIdentity {
                pid,
                start_ticks,
                native_id,
            });
        }
        if depth < 3 {
            if let Ok(children) = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
                for child in children.split_whitespace().take(8) {
                    if let Ok(pid) = child.parse::<u32>() {
                        queue.push_back((pid, depth + 1));
                    }
                }
            }
        }
    }
    None
}
fn running_provider(pid: u32) -> Option<&'static str> {
    let executable = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    executable_agent(crate::model::AGENTS, &executable, &mut |n| {
        leading_arguments(pid, n)
    })
}
/// The agent `executable` runs, given its first `n` arguments on request (argv[0]
/// first). Only the executable/script arguments are examined, never prompts or tool
/// inputs. An executable replaced while it runs reads as `NAME (deleted)`.
fn executable_agent(
    agents: &[crate::model::Agent],
    executable: &std::path::Path,
    arguments: &mut dyn FnMut(usize) -> Option<Vec<Vec<u8>>>,
) -> Option<&'static str> {
    let name = executable.file_name()?.to_str()?;
    let name = name.strip_suffix(" (deleted)").unwrap_or(name);
    // Not a helper process of the agent's binary: its first argument after `at`.
    let is_agent = |agent: &crate::model::Agent,
                    at: usize,
                    arguments: &mut dyn FnMut(usize) -> Option<Vec<Vec<u8>>>| {
        agent.not_agent_args.is_empty()
            || !arguments(at + 1).is_some_and(|args| {
                args.get(at).is_some_and(|arg| {
                    agent
                        .not_agent_args
                        .iter()
                        .any(|helper| helper.as_bytes() == arg.as_slice())
                })
            })
    };
    // Claude's native installer uses a version-numbered executable behind claude.
    if executable.parent()?.file_name()?.to_str()? == "versions"
        && executable.parent()?.parent()?.file_name()?.to_str()? == "claude"
        && name.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        let claude = agents.iter().find(|a| a.id == "claude")?;
        return is_agent(claude, 1, arguments).then_some(claude.id);
    }
    if let Some(agent) = agents.iter().find(|a| a.exe == name) {
        return is_agent(agent, 1, arguments).then_some(agent.id);
    }
    if !["node", "nodejs", "bun"].contains(&name) {
        return None;
    }
    let script = arguments(2)?.pop()?;
    let agent = agents.iter().find(|a| {
        a.script
            .is_some_and(|suffix| script.ends_with(suffix.as_bytes()))
    })?;
    is_agent(agent, 2, arguments).then_some(agent.id)
}
/// A process's first `n` arguments (within the first 4 KiB), each complete.
fn leading_arguments(pid: u32, n: usize) -> Option<Vec<Vec<u8>>> {
    use std::io::{BufRead, BufReader, Read};
    let file = fs::File::open(format!("/proc/{pid}/cmdline")).ok()?;
    let mut reader = BufReader::with_capacity(128, file.take(4096));
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let mut arg = Vec::new();
        reader.read_until(0, &mut arg).ok()?;
        if arg.pop()? != 0 {
            return None;
        }
        out.push(arg);
    }
    Some(out)
}
fn terminal_group(pid: u32) -> Option<(i32, i64, i32)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .take(6)
        .collect();
    Some((
        fields.get(2)?.parse().ok()?,
        fields.get(4)?.parse().ok()?,
        fields.get(5)?.parse().ok()?,
    ))
}
fn foreground_provider(pane: u32) -> Option<(&'static str, ProcessIdentity)> {
    let (_, terminal, foreground) = terminal_group(pane)?;
    if terminal == 0 || foreground <= 0 {
        return None;
    }
    let mut queue = std::collections::VecDeque::from([(pane, 0)]);
    let mut visited = 0;
    while let Some((pid, depth)) = queue.pop_front() {
        visited += 1;
        if visited > 64 {
            break;
        }
        if let Some((group, tty, _)) = terminal_group(pid) {
            if group == foreground && tty == terminal {
                if let Some(provider) = running_provider(pid) {
                    let identity = process_identity(pid, provider)
                        .or_else(|| process_identity(pid, "shell"))?;
                    return Some((provider, identity));
                }
            }
        }
        if depth < 6 {
            if let Ok(children) = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
                for child in children.split_whitespace().take(16) {
                    if let Ok(child) = child.parse() {
                        queue.push_back((child, depth + 1));
                    }
                }
            }
        }
    }
    None
}
// Codex's working root can differ from its process cwd (notably with -C).
// Retain only that allowlisted path; arguments may otherwise contain prompts.
fn codex_directory_arg(args: &[Vec<u8>]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut args = args.iter().skip(1);
    let mut directory = None;
    while let Some(arg) = args.next() {
        if arg == b"--" {
            break;
        }
        let path = if arg == b"-C" || arg == b"--cd" {
            args.next()?.as_slice()
        } else if let Some(path) = arg.strip_prefix(b"--cd=") {
            path
        } else if let Some(path) = arg.strip_prefix(b"-C") {
            path
        } else {
            // Skip option values so a config value or image named -C cannot
            // masquerade as the workspace. Unknown flags fail closed.
            if [
                b"-c".as_slice(),
                b"--config",
                b"-m",
                b"--model",
                b"-p",
                b"--profile",
                b"-s",
                b"--sandbox",
                b"-a",
                b"--ask-for-approval",
                b"-i",
                b"--image",
                b"--add-dir",
                b"--enable",
                b"--disable",
                b"--remote",
                b"--remote-auth-token-env",
                b"--local-provider",
            ]
            .contains(&arg.as_slice())
            {
                args.next()?;
            } else if arg.starts_with(b"-")
                && !arg.contains(&b'=')
                && ![
                    b"--last".as_slice(),
                    b"--all",
                    b"--search",
                    b"--no-alt-screen",
                    b"--no-daemon",
                    b"--worktree",
                    b"--oss",
                    b"--strict-config",
                    b"--approve-for-me",
                    b"--dangerously-bypass-approvals-and-sandbox",
                    b"--dangerously-bypass-hook-trust",
                ]
                .contains(&arg.as_slice())
            {
                return None;
            }
            continue;
        };
        if path.is_empty() {
            return None;
        }
        directory = Some(PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())));
    }
    directory
}

fn launch_native_title(managed: bool, id: &str, process: &ProcessIdentity) -> Option<String> {
    use std::io::Read;
    if !managed {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(format!("/proc/{}/environ", process.pid))
        .ok()?
        .take(65537)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 65536 || bytes.last() != Some(&0) {
        return None;
    }
    let expected = format!("CX_MANAGED_SESSION={id}");
    let entries = bytes.split(|b| *b == 0).collect::<Vec<_>>();
    if !entries.contains(&b"CX_CODEX_TITLE=thread-name-v1".as_slice())
        || !entries.contains(&expected.as_bytes())
    {
        return None;
    }
    // The launcher clears inherited titles before Codex starts. A missing or
    // pending native title must not enable the older ancestry fallback.
    let title = field(managed, id, "#{pane_title}").unwrap_or_default();
    Some(if title == "CX awaiting native title" {
        String::new()
    } else {
        title
    })
}

fn provider_directory(provider: &str, process: &ProcessIdentity) -> Option<String> {
    use std::io::Read;
    // Guard PID reuse; never retarget a session to a replacement process.
    let start = || -> Option<String> {
        let stat = fs::read_to_string(format!("/proc/{}/stat", process.pid)).ok()?;
        Some(stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.into())
    };
    if start()? != process.start_ticks {
        return None;
    }
    let cwd = fs::read_link(format!("/proc/{}/cwd", process.pid)).ok()?;
    let directory = if provider == "codex" {
        let mut bytes = Vec::new();
        fs::File::open(format!("/proc/{}/cmdline", process.pid))
            .ok()?
            .take(16385)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() <= 16384 && bytes.last() == Some(&0) {
            let args: Vec<_> = bytes[..bytes.len() - 1]
                .split(|b| *b == 0)
                .map(<[u8]>::to_vec)
                .collect();
            codex_directory_arg(&args)
                .map(|path| {
                    if path.is_absolute() {
                        path
                    } else {
                        cwd.join(path)
                    }
                })
                .unwrap_or(cwd)
        } else {
            cwd
        }
    } else {
        cwd
    };
    if start()? != process.start_ticks {
        return None;
    }
    // Directory is metadata only: it is never a shell command or prompt.
    Some(directory.canonicalize().ok()?.to_str()?.to_owned())
}

fn workspace_session_name(provider: &str, directory: &str) -> String {
    let folder = directory
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("root");
    let folder: String = folder
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect();
    format!("{provider} · {folder}")
}
fn default_session_name(provider: &str, directory: &str) -> String {
    if provider == "shell" {
        "New shell".into()
    } else {
        workspace_session_name(provider, directory)
    }
}

fn legacy_generated_shell_name(prior: &Session) -> bool {
    // Older cx UIs sent name="shell-{key}". Verify the creation-key hash;
    // resemblance to the old shape alone must never override a custom name.
    prior.provider == "shell"
        && prior.name.strip_prefix("shell-").is_some_and(|key| {
            !key.is_empty() && prior.id == format!("cx-{:x}", Sha256::digest(key.as_bytes()))
        })
}

fn automatically_named(prior: &Session) -> bool {
    !prior.named
        && (prior.name.trim().is_empty()
            || prior.name == default_session_name(&prior.provider, &prior.directory)
            || prior.name == workspace_session_name(&prior.provider, &prior.directory)
            || legacy_generated_shell_name(prior))
}

/// Whether the live provider title replaces the saved name. An adopted terminal's
/// saved name is the title it had when it moved, so a later rename in the agent must
/// still win (the saved name is only the fallback), and so is the name a successor took
/// over from its predecessor's Claude; a rename in cx (`named`) wins over all of these
/// until it is cleared.
fn follows_provider_title(prior: &Session) -> bool {
    !prior.named
        && (automatically_named(prior) || prior.origin.is_some() || prior.name_from.is_some())
}

/// The name the user gave managed session `id` (at its start, or a rename in cx), from
/// its record; None when its name is one cx or its agent derived (a default, a folder,
/// the agent's title).
pub(crate) fn chosen_name(id: &str) -> Option<String> {
    if !(id.len() == 67 && id.starts_with("cx-") && id[3..].bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let raw = fs::read(state().ok()?.join(format!("{id}.json"))).ok()?;
    chosen(&serde_json::from_slice(&raw).ok()?)
}
fn chosen(prior: &Session) -> Option<String> {
    (!follows_provider_title(prior)).then(|| prior.name.clone())
}

fn current_session_name(prior: &Session, provider: &str, directory: &str) -> String {
    // Refresh blank or cx-generated labels; preserve explicitly chosen names.
    if automatically_named(prior) {
        default_session_name(provider, directory)
    } else {
        prior.name.clone()
    }
}

/// Whether Claude only added words to the name successor `prior` took over, because
/// another session (its predecessor, mostly) still has it: cx shows the name itself, with
/// its generation mark.
fn still_carried(
    prior: Option<&Session>,
    native: Option<&crate::session_titles::NativeMetadata>,
) -> bool {
    prior
        .and_then(|s| s.name_from.as_ref())
        .zip(native.filter(|m| m.suffixed).and_then(|m| m.title.as_ref()))
        .is_some_and(|(from, title)| from.suffixed(title))
}

fn automatic_provider_name(
    provider: &str,
    native: Option<&crate::session_titles::NativeMetadata>,
    directory_unknown: bool,
    tracked_title: Option<&str>,
    fallback: String,
) -> String {
    // A proven selected thread can have a title before its directory arrives.
    let selected = native.filter(|metadata| !metadata.current_thread_unknown);
    if let Some(title) = selected.and_then(|metadata| metadata.title.clone()) {
        title
    } else if let Some(title) = tracked_title.filter(|t| !t.is_empty()) {
        // The provider sets its terminal title to the live thread's name even
        // when CX cannot pin the thread's directory, so a project switch in the
        // agent's own control panel still relabels the session.
        title.to_string()
    } else if directory_unknown {
        provider.into()
    } else {
        fallback
    }
}

fn shell_command_label(command: &str) -> Option<String> {
    // Command name only: never arguments, shell history or terminal contents.
    let command = command.trim();
    if command.is_empty()
        || command.len() > 64
        || !command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        // (`env` is the launcher every pane starts as, `exec env … shell`: a listing
        // while a loaded host still starts the shell must not label it `recent: env`.)
        || ["fish", "bash", "zsh", "sh", "dash", "tmux", "cx", "env"].contains(&command)
    {
        return None;
    }
    Some(command.into())
}
fn shell_activity(managed: bool, id: &str) -> Option<String> {
    // These optional command labels are accepted only as three strictly bounded
    // executable names. Malformed metadata loses its label, not its session.
    let labels = field(
        managed,
        id,
        "#{pane_current_command}\t#{@cx_last_command}\t#{@cx_recent_command}",
    )
    .ok()?;
    let mut labels = labels.split('\t');
    let current = shell_command_label(labels.next()?);
    let last = shell_command_label(labels.next()?);
    let recent = shell_command_label(labels.next()?);
    if labels.next().is_some() {
        return None;
    }
    if let Some(name) = current {
        if managed && recent.as_ref() != Some(&name) {
            let mut c = tmux(true).ok()?;
            c.args(["set-option", "-t", id, "@cx_recent_command", &name]);
            // Best effort; this metadata cannot prevent listing a running terminal.
            let _ = output(c);
        }
        return Some(format!("running {name}"));
    }
    if managed {
        if let Some(name) = last {
            return Some(format!("last: {name}"));
        }
        return recent.map(|name| format!("recent: {name}"));
    }
    None
}

pub(crate) fn normalized_activity(status: Option<&str>) -> Option<&'static str> {
    match status? {
        "running" | "working" | "busy" => Some("running"),
        "waiting" | "waiting_for_input" => Some("waiting"),
        // "shell": Claude at its prompt with only background shell tasks running; it
        // takes typed input as when idle.
        "idle" | "shell" => Some("idle"),
        "output" => Some("output"),
        _ => None,
    }
}

fn recent_terminal_output(timestamp: &str, now: u64) -> Option<String> {
    let observed = timestamp.parse::<u64>().ok()?;
    (observed > 0 && observed <= now && now - observed <= 2).then(|| "output".into())
}

fn inspect(managed: bool, id: &str) -> Result<Session> {
    let mut rows = parse_snapshot(&field(managed, id, SNAPSHOT_FORMAT)?)?;
    anyhow::ensure!(rows.len() == 1, "session metadata unavailable");
    let mut observed = rows.remove(0);
    observed.server_start = process_start_ticks(observed.server_pid);
    inspect_observed(managed, &observed, &identity())
}
fn inspect_observed(
    managed: bool,
    observed: &SessionSnapshot,
    host_identity: &(String, String, String),
) -> Result<Session> {
    let (host, account, boot_id) = host_identity.clone();
    // Pin metadata reads to the observed pane; selection can change during refresh.
    let target = observed.pane_id.as_str();
    // The name, and in the same read a replacing handoff's tmux options (`succession`):
    // tmux session names never hold ':', so the name is what follows the last one.
    let read = field(managed, target, crate::succession::NAMED_FORMAT)?;
    let (options, name) = crate::succession::split_named(&read);
    let (options, name) = (options.to_owned(), name.to_owned());
    let record = state()?.join(format!("{name}.json"));
    let prior: Option<Session> = if managed
        && name.len() == 67
        && name.starts_with("cx-")
        && name[3..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        fs::read(&record)
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
    } else {
        None
    };
    let pid = observed.pane_pid;
    let process_start = fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|v| {
            v.rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().nth(19).map(str::to_owned))
        })
        .unwrap_or_else(|| "unknown".into());
    let started = format!("{}:{process_start}", observed.created);
    if let Some(p) = prior
        .as_ref()
        .filter(|p| p.pid != pid || p.started != started)
    {
        heal_adopted(&name, p, pid, &started);
    }
    let original_provider = prior
        .as_ref()
        .map(|s| s.provider.as_str())
        .unwrap_or("shell");
    // An adopted terminal's processes are not pane descendants: the pane runs
    // the relay. Follow the original session leader while its identity holds.
    let adopted = prior.as_ref().and_then(|s| s.origin.as_ref()).filter(|o| {
        crate::adoption::start_ticks(o.leader.pid).as_deref() == Some(o.leader.start_ticks.as_str())
    });
    let probe = adopted.map(|o| o.leader.pid).unwrap_or(pid);
    let detected = foreground_provider(probe);
    let provider = detected
        .as_ref()
        .map(|(provider, _)| *provider)
        .unwrap_or(original_provider);
    let process = detected
        .map(|(_, process)| process)
        .or_else(|| process_identity(probe, original_provider));
    // Native metadata follows the live provider thread when its control panel
    // switches projects; argv and process cwd retain only the launch location.
    let tracked_title = process
        .as_ref()
        .filter(|_| provider == "codex")
        .and_then(|p| launch_native_title(managed, &name, p));
    let native = process
        .as_ref()
        .filter(|_| provider != "shell")
        .and_then(|p| {
            crate::session_titles::native_metadata_with_title(
                provider,
                p.pid,
                tracked_title.as_deref(),
            )
        });
    // A controlled launch must prove the selected thread and its directory.
    // Missing SQLite, scan races or a pending title cannot revive launch cwd.
    let current_thread_unknown = native.as_ref().is_some_and(|m| m.current_thread_unknown)
        || (tracked_title.is_some()
            && native.as_ref().and_then(|m| m.directory.as_ref()).is_none());
    // Always resolve a real directory to show. A proven thread gives its own
    // working directory; otherwise fall back to the process's current directory
    // (the launch location) rather than leaving the row "Directory unavailable".
    let directory = native
        .as_ref()
        .filter(|_| !current_thread_unknown)
        .and_then(|m| m.directory.clone())
        .or_else(|| {
            process
                .as_ref()
                .filter(|_| provider != "shell")
                .and_then(|process| provider_directory(provider, process))
        })
        .or_else(|| {
            let o = adopted?;
            provider_directory("shell", &o.leader)
        })
        .unwrap_or(field(managed, target, "#{pane_current_path}")?);
    let saved_name = prior
        .as_ref()
        .map(|s| current_session_name(s, provider, &directory))
        .unwrap_or_else(|| name.clone());
    let automatic = prior.as_ref().is_some_and(follows_provider_title);
    let adopted_command = adopted.and_then(|o| {
        let (foreground, _) = crate::adoption::terminal_of(o.leader.pid)?;
        (foreground > 0 && foreground as u32 != o.leader.pid)
            .then(|| fs::read_to_string(format!("/proc/{foreground}/comm")).ok())
            .flatten()
            .and_then(|c| shell_command_label(&c))
    });
    let display_name = if adopted.is_some() && provider == "shell" {
        adopted_command
            .as_ref()
            .map(|c| format!("running {c}"))
            .unwrap_or(saved_name)
    } else if automatic && provider == "shell" {
        shell_activity(managed, target).unwrap_or(saved_name)
    } else if automatic && still_carried(prior.as_ref(), native.as_ref()) {
        saved_name
    } else if automatic {
        automatic_provider_name(
            provider,
            native.as_ref(),
            current_thread_unknown,
            tracked_title.as_deref(),
            saved_name,
        )
    } else {
        saved_name
    };
    let native_activity = native.as_ref().and_then(|m| m.activity.as_deref());
    let activity = normalized_activity(native_activity)
        .map(str::to_owned)
        .or_else(|| {
            if provider == "shell" && adopted.is_some() {
                Some(
                    if adopted_command.is_some() {
                        "running"
                    } else {
                        "idle"
                    }
                    .into(),
                )
            } else if provider == "shell"
                && prior.as_ref().and_then(|s| s.container.as_ref()).is_none()
            {
                field(managed, target, "#{pane_current_command}")
                    .ok()
                    .map(|command| {
                        if shell_command_label(&command).is_some() {
                            "running"
                        } else {
                            "idle"
                        }
                        .into()
                    })
            } else {
                None
            }
        });
    // This indicates recent terminal output, never inferred model work. Native
    // waiting/idle/running status is stronger evidence and takes precedence.
    let activity = activity.or_else(|| {
        if provider != "shell" || prior.as_ref().and_then(|s| s.container.as_ref()).is_some() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs();
            recent_terminal_output(&field(managed, target, "#{window_activity}").ok()?, now)
        } else {
            None
        }
    });
    let conversation = native.as_ref().and_then(|m| m.conversation.clone());
    let agent_tasks = native
        .map(|m| {
            m.agents
                .into_iter()
                .map(|a| crate::model::AgentTask {
                    id: a.id,
                    name: a.name,
                    task: a.task,
                    status: a.status,
                })
                .collect()
        })
        .unwrap_or_default();
    let last_output = {
        let expected = observed;
        // A pane can move between sessions while enrichment is in flight. Never
        // return its new metadata under the old attachment/ownership identity.
        let current = parse_snapshot(&field(managed, target, SNAPSHOT_FORMAT)?)?;
        anyhow::ensure!(
            current.len() == 1
                && current[0].id == expected.id
                && current[0].pane_pid == expected.pane_pid
                && current[0].server_pid == expected.server_pid
                && current[0].created == expected.created
                && !current[0].ended(),
            "session changed during observation"
        );
        current[0].activity.or(expected.activity)
    };
    // A replacing handoff, by its own tmux options (`succession`): cx's sessions only.
    let (successor, replaces, generation) = if prior.is_some() {
        crate::succession::parse_options(&options)
    } else {
        (None, None, None)
    };
    let switched = prior.is_some() && crate::succession::parse_switched(&options);
    let terminal = terminal_identity(observed, process_start_ticks(observed.server_pid))?;
    Ok(Session {
        successor,
        replaces,
        generation,
        switched,
        terminal,
        id: if managed { name } else { observed.id.clone() },
        name: display_name,
        named: prior.as_ref().is_some_and(|s| s.named),
        name_from: prior.as_ref().and_then(|s| s.name_from.clone()),
        directory: prior
            .as_ref()
            .and_then(|s| s.container.as_ref())
            .map(|c| c.folder.clone())
            .unwrap_or(directory),
        provider: provider.into(),
        host,
        account,
        pid,
        started,
        boot_id,
        external: !managed,
        process,
        activity,
        agent_tasks,
        idle_seconds: idle_seconds(last_output),
        conversation,
        pinned_at: None,
        origin: prior.as_ref().and_then(|s| s.origin.clone()),
        container: prior.as_ref().and_then(|s| s.container.clone()),
        launcher: prior.as_ref().and_then(|s| s.launcher.clone()),
        socket: if managed {
            Some(socket()?.to_string_lossy().into_owned())
        } else {
            None
        },
    })
}
// Parse only the Docker exec invocation prefix; never inspect its command or
// arguments. Unknown daemon/context options fail closed rather than associating
// a terminal with a different engine's similarly named container.
fn docker_exec_target(args: &[Vec<u8>]) -> Option<String> {
    let mut args = args.iter().skip(1);
    if args.next()?.as_slice() != b"exec" {
        return None;
    }
    while let Some(arg) = args.next() {
        if arg == b"--" {
            return docker_target_name(args.next()?);
        }
        if [
            b"-u".as_slice(),
            b"--user",
            b"-w",
            b"--workdir",
            b"-e",
            b"--env",
            b"--env-file",
            b"--detach-keys",
        ]
        .contains(&arg.as_slice())
        {
            args.next()?;
        } else if [
            b"-i".as_slice(),
            b"-t",
            b"-it",
            b"-ti",
            b"--interactive",
            b"--tty",
            b"--privileged",
        ]
        .contains(&arg.as_slice())
        {
        } else if [
            b"--user=".as_slice(),
            b"--workdir=",
            b"--env=",
            b"--env-file=",
            b"--detach-keys=",
        ]
        .iter()
        .any(|prefix| arg.starts_with(prefix))
        {
        } else if arg.starts_with(b"-") {
            return None;
        } else {
            return docker_target_name(arg);
        }
    }
    None
}
fn docker_target_name(arg: &[u8]) -> Option<String> {
    let value = std::str::from_utf8(arg).ok()?;
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return None;
    }
    Some(value.into())
}
fn foreground_container(pane: u32) -> Option<String> {
    use std::io::Read;
    let (_, terminal, foreground) = terminal_group(pane)?;
    let mut queue = std::collections::VecDeque::from([(pane, 0)]);
    let mut seen = std::collections::HashSet::new();
    while let Some((pid, depth)) = queue.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        if seen.len() > 64 {
            return None;
        }
        if terminal_group(pid).is_some_and(|(group, tty, _)| group == foreground && tty == terminal)
            && fs::read_link(format!("/proc/{pid}/exe"))
                .ok()
                .is_some_and(|exe| exe.file_name().is_some_and(|name| name == "docker"))
        {
            let mut bytes = Vec::new();
            fs::File::open(format!("/proc/{pid}/cmdline"))
                .ok()?
                .take(4097)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() > 4096 || bytes.last() != Some(&0) {
                return None;
            }
            let args = bytes[..bytes.len() - 1]
                .split(|b| *b == 0)
                .take(64)
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>();
            return docker_exec_target(&args);
        }
        if depth < 6 {
            if let Ok(children) = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
                for child in children.split_whitespace().take(16) {
                    if let Ok(child) = child.parse() {
                        queue.push_back((child, depth + 1));
                    }
                }
            }
        }
    }
    None
}
fn recovered_container(
    target: &str,
    inventory: &[crate::containers::Container],
) -> Option<crate::model::ContainerScope> {
    let mut matches = inventory.iter().filter(|c| {
        c.state == "running"
            && (c.devcontainer || c.allowed)
            && (c.id == target || c.name == target)
    });
    let candidate = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(candidate.scope())
}

fn container_scope_current(
    scope: &crate::model::ContainerScope,
    inventory: &[crate::containers::Container],
    complete: bool,
) -> bool {
    match inventory.iter().find(|c| c.id == scope.id) {
        Some(c) => {
            c.engine == scope.engine
                && c.started_at == scope.started_at
                && c.state == "running"
                && c.user == scope.user
                && (c.devcontainer || c.allowed)
        }
        // A partial observation never establishes that a missing instance died.
        None => !complete,
    }
}

/// Session row for a terminal started outside CX. Metadata only: adoption
/// re-verifies leader, holder and terminal before changing anything.
/// A live, interactive shell is a stable terminal session worth listing; a
/// transient or exiting process that briefly owned a pseudo-terminal is not.
fn interactive_shell_leader(pid: u32) -> bool {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(_) => return false,
    };
    // Skip zombies and dying leaders: they vanish before they can be adopted.
    if stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| state == "Z" || state == "X")
    {
        return false;
    }
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    matches!(
        comm.trim(),
        "bash" | "zsh" | "fish" | "sh" | "dash" | "ash" | "ksh" | "mksh" | "tcsh" | "csh"
    )
}

fn external_terminal(terminal: &crate::adoption::Terminal) -> Option<Session> {
    let (host, account, boot_id) = identity();
    let leader = terminal.leader.pid;
    let detected = foreground_provider(leader);
    let provider = detected.as_ref().map(|(p, _)| *p).unwrap_or("shell");
    // List a terminal only when it is a real agent session or a live
    // interactive shell. Anything else that momentarily held a pseudo-terminal
    // would disappear from the list before it could be selected.
    if provider == "shell" && !interactive_shell_leader(leader) {
        return None;
    }
    let process = detected
        .map(|(_, process)| process)
        .or_else(|| process_identity(leader, "shell"));
    let native = process
        .as_ref()
        .filter(|_| provider != "shell")
        .and_then(|p| crate::session_titles::native_metadata_with_title(provider, p.pid, None));
    let current_thread_unknown = native.as_ref().is_some_and(|m| m.current_thread_unknown);
    let foreground = (terminal.foreground > 0 && terminal.foreground as u32 != leader)
        .then(|| {
            fs::read_to_string(format!("/proc/{}/comm", terminal.foreground))
                .ok()
                .and_then(|c| shell_command_label(&c))
        })
        .flatten();
    // A discovered terminal always has a real working directory to show. When
    // the native workspace can't be proven (daemon-backed Codex), fall back to
    // the leader's actual cwd rather than leaving it blank.
    let directory = native
        .as_ref()
        .filter(|_| !current_thread_unknown)
        .and_then(|m| m.directory.clone())
        .or_else(|| {
            let p = process.as_ref()?;
            provider_directory(provider, p)
        })
        .or_else(|| {
            provider_directory(
                "shell",
                &ProcessIdentity {
                    pid: leader,
                    start_ticks: terminal.leader.start_ticks.clone(),
                    native_id: None,
                },
            )
        })
        .unwrap_or_default();
    let name = if provider == "shell" {
        foreground
            .as_ref()
            .map(|c| format!("running {c}"))
            .unwrap_or_else(|| workspace_session_name("shell", &directory))
    } else {
        automatic_provider_name(
            provider,
            native.as_ref(),
            current_thread_unknown,
            None,
            workspace_session_name(provider, &directory),
        )
    };
    let activity = normalized_activity(native.as_ref().and_then(|m| m.activity.as_deref()))
        .map(str::to_owned)
        .or_else(|| {
            (provider == "shell").then(|| {
                if foreground.is_some() {
                    "running"
                } else {
                    "idle"
                }
                .into()
            })
        });
    let conversation = native.as_ref().and_then(|m| m.conversation.clone());
    let agent_tasks = native
        .map(|m| {
            m.agents
                .into_iter()
                .map(|a| crate::model::AgentTask {
                    id: a.id,
                    name: a.name,
                    task: a.task,
                    status: a.status,
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Session {
        terminal: None,
        id: crate::adoption::session_id(&boot_id, terminal),
        name,
        named: false,
        directory,
        provider: provider.into(),
        host,
        account,
        pid: leader,
        started: format!("ext:{}", terminal.leader.start_ticks),
        boot_id,
        external: true,
        socket: None,
        launcher: None,
        process,
        container: None,
        activity,
        agent_tasks,
        idle_seconds: None,
        conversation,
        pinned_at: None,
        origin: Some(origin(terminal)),
        successor: None,
        replaces: None,
        name_from: None,
        generation: None,
        switched: false,
    })
}
fn origin(terminal: &crate::adoption::Terminal) -> crate::model::ExternalOrigin {
    crate::model::ExternalOrigin {
        kind: terminal
            .holder
            .as_ref()
            .map(|h| h.kind)
            .unwrap_or("unknown")
            .into(),
        tty: terminal.tty(),
        leader: terminal.leader.identity(),
        holder: terminal.holder.as_ref().map(|h| h.process.identity()),
    }
}
fn external_terminals() -> Vec<crate::adoption::Terminal> {
    external_scan().0
}
/// Terminals started outside CX, and whether the scan finished (it stops at its time
/// and process budgets).
fn external_scan() -> (Vec<crate::adoption::Terminal>, bool) {
    // Debug builds are test builds: they list terminals only inside tests/isolate.sh
    // (a pid namespace not the machine's first one, inode 0xEFFFFFFC, whose private
    // /dev/shm holds its marker; a container's own namespace has none), so a fixture
    // viewer or helper can never offer a real terminal. tests/isolation.py is the twin.
    let private = std::fs::read_link("/proc/self/ns/pid")
        .is_ok_and(|ns| ns != std::path::Path::new("pid:[4026531836]"))
        && std::path::Path::new("/dev/shm/cx-isolated").exists();
    if cfg!(debug_assertions) && !private {
        return (vec![], true);
    }
    // This install, and its replaced copies other viewers may still run after an update.
    let mut executables = vec![];
    if let Ok(exe) = crate::self_exe() {
        let mut replaced = exe.clone().into_os_string();
        replaced.push(" (deleted)");
        executables.extend([exe, replaced.into()]);
    }
    executables.extend(crate::adoption::relay_executables());
    // Exclude the viewer's own terminal and every ancestor's session, so the
    // terminal that launched CX never appears even across a session boundary.
    let mut sessions = vec![unsafe { libc::getsid(0) }];
    let mut pid = std::process::id();
    for _ in 0..32 {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            break;
        };
        let fields: Vec<_> = rest.split_whitespace().collect();
        let (Some(ppid), Some(sid)) = (
            fields.get(2).and_then(|v| v.parse::<i32>().ok()),
            fields.get(3).and_then(|v| v.parse::<i32>().ok()),
        ) else {
            break;
        };
        sessions.push(sid);
        if ppid <= 1 {
            break;
        }
        pid = ppid as u32;
    }
    let exclude = crate::adoption::Exclusions {
        executables,
        sessions,
        managed_socket: socket().ok(),
    };
    crate::adoption::discover(
        std::path::Path::new("/proc"),
        unsafe { libc::geteuid() },
        &exclude,
    )
}

/// The session lock; `wait: false` gives up at once when another holder has it.
fn session_lock(root: &std::path::Path, wait: bool) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.join("sessions.lock"))?;
    let flags = if wait {
        libc::LOCK_EX
    } else {
        libc::LOCK_EX | libc::LOCK_NB
    };
    if unsafe { libc::flock(lock.as_raw_fd(), flags) } != 0 {
        bail!("session lock unavailable");
    }
    Ok(lock)
}
/// Replace a session's record atomically (a temporary file, then rename).
fn write_record(root: &std::path::Path, name: &str, session: &Session) -> Result<()> {
    let temp = root.join(format!("{name}.tmp"));
    let mut f = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    f.write_all(&serde_json::to_vec(session)?)?;
    f.sync_all()?;
    fs::rename(&temp, root.join(format!("{name}.json")))?;
    Ok(())
}

/// A finished move: the session, and what became of its source window
/// (`adoption::Window`: replaced, closed or kept). Serializes as the session
/// with one extra `window` field, which older viewers ignore.
#[derive(Debug, serde::Serialize)]
pub struct Adopted {
    #[serde(flatten)]
    pub session: Session,
    pub window: &'static str,
}

/// Move a terminal started outside CX into the managed tmux server.
///
/// The guarded relay steals the terminal's master from its current holder, so
/// the running processes, their PIDs, threads and child tools are untouched;
/// only where the terminal is displayed changes. Every identity CX observed is
/// re-verified under the session lock, and failure leaves the original holder.
pub fn adopt(id: &str, origin: &crate::model::ExternalOrigin, boot_id: &str) -> Result<Adopted> {
    // An already-moved terminal: its window was dealt with by that move.
    let unchanged = |session| Adopted {
        session,
        window: crate::adoption::Window::Kept.as_str(),
    };
    // CX_ADOPT_TIMINGS=1: each phase's milliseconds on stderr (fixtures and diagnosis).
    let timed = std::env::var_os("CX_ADOPT_TIMINGS").is_some();
    let mut last = std::time::Instant::now();
    let mut phase = |name: &str| {
        if timed {
            eprintln!("adopt-phase {name} {}", last.elapsed().as_millis());
        }
        last = std::time::Instant::now();
    };
    let (_, _, boot) = identity();
    anyhow::ensure!(
        !boot.is_empty() && boot == boot_id,
        "execution device restarted; refresh sessions"
    );
    let relay = crate::adoption::reptyr().map_err(anyhow::Error::msg)?;
    phase("tool-check");
    let root = state()?;
    let _lock = session_lock(&root, true)?;
    let name = format!(
        "cx-{:x}",
        Sha256::digest(format!(
            "adopt:{boot}:{}:{}:{}",
            origin.tty, origin.leader.pid, origin.leader.start_ticks
        ))
    );
    let mut exists = tmux(true)?;
    exists.args(["has-session", "-t", &format!("={name}")]);
    if exists.output().is_ok_and(|o| o.status.success()) {
        return inspect(true, &name).map(unchanged);
    }
    let terminal = external_terminals()
        .into_iter()
        .find(|t| {
            t.tty() == origin.tty
                && t.leader.pid == origin.leader.pid
                && t.leader.start_ticks == origin.leader.start_ticks
        })
        .context("terminal changed or closed; refresh sessions")?;
    phase("discovery");
    anyhow::ensure!(
        id == crate::adoption::session_id(&boot, &terminal)
            || (id.starts_with('$') && id[1..].bytes().all(|b| b.is_ascii_digit())),
        "invalid external session identity"
    );
    let holder = terminal
        .holder
        .clone()
        .context("this terminal's owner is not accessible; it cannot be moved")?;
    anyhow::ensure!(
        origin.holder.as_ref().is_some_and(
            |h| h.pid == holder.process.pid && h.start_ticks == holder.process.start_ticks
        ),
        "terminal owner changed; refresh sessions"
    );
    let snapshot = external_terminal(&terminal).context("terminal changed; refresh sessions")?;
    ensure_server()?;
    phase("verify");
    let record = root.join(format!("{name}.json"));
    let errors = root.join(format!("{name}.adopt"));
    let leader = &terminal.leader;
    // Build the whole launch command FIRST, so a failure here (e.g. no reachable
    // password prompt on a remote helper) never leaves a record that would hide
    // the terminal from future listings.
    let mut prefix = format!(
        "env CX_VIEWER_THEME=1 CX_TMUX_BIN={} CX_MANAGED_SOCKET={} CX_MANAGED_SESSION={} ",
        quote(
            tmux_executable()
                .to_str()
                .context("tmux path is not UTF-8")?
        ),
        quote(socket()?.to_str().context("socket path is not UTF-8")?),
        quote(&name),
    );
    if relay.privilege == crate::adoption::Privilege::Sudo {
        // `sudo -A` reads the password through CX's askpass broker and sets
        // SUDO_UID itself; the relay drops to that user after the steal.
        let env = crate::auth::askpass_env().context(
            "moving a terminal here needs a no-prompt relay: run `cx device ptrace <device> enable`",
        )?;
        for (key, value) in env {
            prefix.push_str(&format!("{}={} ", key, quote(&value)));
        }
        prefix.push_str("sudo -A -p 'sudo password to move this terminal into CX: ' ");
    }
    let command = format!(
        "exec {}{} -T {} {} {} {} {} {} 2>{}",
        prefix,
        quote(relay.path.to_str().context("relay path is not UTF-8")?),
        leader.pid,
        quote(&leader.start_ticks),
        leader.pid,
        quote(&leader.start_ticks),
        holder.process.pid,
        quote(&holder.process.start_ticks),
        quote(errors.to_str().context("state path is not UTF-8")?),
    );
    // A leftover record only blocks when its managed session is still alive;
    // a stale one from an interrupted move is cleared and the move proceeds.
    if record.exists() {
        if managed_target(&name)?.is_some() {
            return inspect(true, &name).map(unchanged);
        }
        let _ = fs::remove_file(&record);
    }
    let mut pending = snapshot.clone();
    pending.id = name.clone();
    pending.external = false;
    pending.socket = Some(socket()?.to_string_lossy().into_owned());
    pending.origin = Some(origin.clone());
    let mut intent = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&record)?;
    intent.write_all(&serde_json::to_vec(&pending)?)?;
    intent.sync_all()?;
    let directory = if snapshot.directory.is_empty() {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    } else {
        snapshot.directory.clone()
    };
    let mut c = tmux(true)?;
    c.args(["new-session", "-d", "-s", &name, "-n", "work", "-c"])
        .arg(&directory)
        .arg(command);
    if let Err(error) = output(c) {
        let _ = fs::remove_file(&record);
        return Err(error);
    }
    phase("pane");
    // Success is observed, not assumed: the pane (the relay) lives on, the leader
    // is unchanged and the previous holder no longer holds the master. The relay
    // itself is not read: a setcap or sudo relay is non-dumpable, so its
    // descriptors are hidden from this user.
    // The steal has 10 s from when the relay runs: while sudo still waits for the
    // password (its askpass gives up after 300 s) the clock does not start.
    let sudo = relay.privilege == crate::adoption::Privilege::Sudo;
    let asked = std::time::Instant::now();
    let mut deadline = asked + Duration::from_secs(10);
    // tmux prints nothing for a session that no longer exists, so only an
    // explicit "0" proves a live pane.
    let relay_pid = loop {
        let dead = field(true, &name, "#{pane_dead}").map_or(true, |d| d != "0");
        let pane = field(true, &name, "#{pane_pid}")
            .ok()
            .and_then(|p| p.parse::<u32>().ok());
        if let Some(pane) = pane.filter(|_| !dead) {
            if crate::adoption::moved(
                &leader.identity(),
                &holder.process.identity(),
                terminal.index,
            ) {
                break pane;
            }
            if sudo
                && asked.elapsed() < Duration::from_secs(310)
                && !crate::adoption::descendant_runs(pane, &relay.path)
            {
                deadline = std::time::Instant::now() + Duration::from_secs(10);
            }
        } else {
            let reason = fs::read_to_string(&errors).unwrap_or_default();
            let _ = fs::remove_file(&errors);
            let _ = fs::remove_file(&record);
            let intact = crate::adoption::holds_master(holder.process.pid, terminal.index);
            bail!(
                "could not move this terminal{}: {}",
                if intact { "; it is unchanged" } else { "" },
                reason
                    .lines()
                    .rfind(|l| !l.trim().is_empty())
                    .unwrap_or("relay exited")
                    .trim_start_matches("cx-reptyr: ")
            );
        }
        if std::time::Instant::now() > deadline {
            // Never kill a relay mid-steal: its ptrace state must unwind itself.
            bail!("moving this terminal is taking unusually long; refresh sessions");
        }
        thread::sleep(Duration::from_millis(25));
    };
    phase(if relay.privilege == crate::adoption::Privilege::Sudo {
        "privilege+ptrace"
    } else {
        "ptrace"
    });
    let _ = fs::remove_file(&errors);
    let temp = root.join(format!("{name}.tmp"));
    let finish = || -> Result<Session> {
        let mut session = inspect(true, &name)?;
        session.pid = relay_pid;
        session.origin = Some(origin.clone());
        write_record(&root, &name, &session)?;
        set_managed_status(&session, viewer_ascii())?;
        Ok(session)
    };
    let outcome = finish();
    phase("register");
    let mut window = crate::adoption::Window::Kept;
    if outcome.is_ok() {
        // The source window is now empty: reopen its emulator attached to the moved
        // session (`cx attach`, on this machine), then kill it if it was single-window.
        let leader = leader.identity();
        let replace = crate::self_exe()
            .ok()
            .map(|exe| crate::adoption::Replacement {
                leader: &leader,
                command: vec![exe.into(), "attach".into(), name.clone().into()],
            });
        window = settle_adopted(&name, origin, replace.as_ref());
        phase("window");
    }
    let outcome = outcome.map(|session| Adopted {
        session,
        window: window.as_str(),
    });
    outcome.map_err(|error| {
        // The moved terminal ended immediately (its relay exits with it).
        if field(true, &name, "#{pane_dead}").map_or(true, |d| d != "0") {
            let _ = fs::remove_file(&temp);
            let _ = fs::remove_file(&record);
            anyhow::anyhow!("the terminal closed while it was being moved")
        } else {
            error.context("terminal unavailable after moving")
        }
    })
}

/// A verified move's leftovers: the relay's error file and the emptied source
/// window, which `replace` (when given) reopens attached to the moved session.
fn settle_adopted(
    name: &str,
    origin: &crate::model::ExternalOrigin,
    replace: Option<&crate::adoption::Replacement>,
) -> crate::adoption::Window {
    if let Ok(root) = state() {
        let _ = fs::remove_file(root.join(format!("{name}.adopt")));
    }
    match origin.holder.as_ref() {
        Some(h) => crate::adoption::close_empty_holder(h, &origin.kind, replace),
        None => crate::adoption::Window::Kept,
    }
}
/// Finish a move whose success check gave up: its record still carries the
/// identity from before the move (`ext:` start, the old leader pid), so stop
/// refuses it, and its frozen source window could still kill it. Once the move
/// is verifiable (the leader is unchanged, the old holder holds no master) the
/// record takes the live pane's identity. The pane is the relay for this record
/// by construction: CX started it under the session lock, named after this
/// origin, and the relay exits when a steal fails or its terminal closes. The
/// relay's own descriptors are never needed (a setcap/sudo relay hides them).
/// Idempotent; runs only while a record differs from its live pane.
fn heal_adopted(name: &str, prior: &Session, pid: u32, started: &str) {
    let Some(origin) = prior.origin.as_ref() else {
        return;
    };
    let (Some(holder), Ok(index)) = (origin.holder.as_ref(), adopted_index(origin)) else {
        return;
    };
    if !crate::adoption::moved(&origin.leader, holder, index) {
        return;
    }
    let mut healed = prior.clone();
    healed.pid = pid;
    healed.started = started.to_string();
    // Under the session lock, never waiting for it: a move or stop in progress
    // holds it (an adopt's own listing included), and the next listing heals.
    let Ok(root) = state() else {
        return;
    };
    let Ok(_lock) = session_lock(&root, false) else {
        return;
    };
    if write_record(&root, name, &healed).is_ok() {
        settle_adopted(name, origin, None);
    }
}

fn adopted_index(origin: &crate::model::ExternalOrigin) -> Result<u32> {
    origin
        .tty
        .strip_prefix("/dev/pts/")
        .and_then(|v| v.parse().ok())
        .context("invalid adopted terminal")
}
/// Managed tmux id of a named session, if it is running.
fn managed_target(name: &str) -> Result<Option<String>> {
    for session_id in ids(true)? {
        if field(true, &session_id, "#{session_name}")? == name {
            return Ok(Some(session_id));
        }
    }
    Ok(None)
}
/// Stop an adopted terminal: its processes first, while the terminal is live,
/// then the relay. Closing the relay hangs up interactive shells with EOF.
fn stop_adopted(
    name: &str,
    relay: u32,
    origin: &crate::model::ExternalOrigin,
) -> Result<serde_json::Value> {
    let index = adopted_index(origin)?;
    let target = managed_target(name)?;
    if let Some(target) = &target {
        anyhow::ensure!(
            field(true, target, "#{pane_pid}")? == relay.to_string(),
            "session runtime identity changed; refresh sessions"
        );
    }
    let groups = crate::adoption::terminate(&origin.leader, index);
    if let Some(target) = target {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline
            && field(true, &target, "#{pane_dead}").is_ok_and(|d| d == "0")
            && crate::adoption::start_ticks(origin.leader.pid).as_deref()
                == Some(origin.leader.start_ticks.as_str())
        {
            thread::sleep(Duration::from_millis(50));
        }
        let mut kill = tmux(true)?;
        kill.args(["kill-session", "-t", &target]);
        // The relay may already have exited with the terminal.
        let _ = kill.output();
    }
    Ok(serde_json::json!({"status": "stopped", "adopted_groups": groups}))
}

/// Leaders of terminals already moved into CX, from managed session records,
/// so a moved terminal is never also offered as external.
fn adopted_origins() -> Vec<(u32, String)> {
    let Ok(root) = state() else {
        return vec![];
    };
    let Ok(entries) = fs::read_dir(&root) else {
        return vec![];
    };
    let mut out = vec![];
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.starts_with("cx-") && name.ends_with(".json")) {
            continue;
        }
        let Some(session_name) = name.strip_suffix(".json") else {
            continue;
        };
        // Only a live managed session hides its origin terminal. A leftover
        // record from an interrupted move must not hide it forever.
        if let Some(origin) = fs::read(entry.path())
            .ok()
            .and_then(|v| serde_json::from_slice::<Session>(&v).ok())
            .and_then(|s| s.origin)
            .filter(|_| managed_target(session_name).ok().flatten().is_some())
        {
            out.push((origin.leader.pid, origin.leader.start_ticks));
        }
    }
    out
}

/// Terminals started outside CX: bare terminals, SSH logins and screen. These
/// are shown only in the UI for adoption, never in the managed session list, so
/// the `cx sessions` contract and scripts stay unchanged. tmux-held panes are
/// omitted here: the default server's panes already appear via `list()`.
pub fn external_list() -> Result<Vec<Session>> {
    Ok(external_scanned()?.0)
}
/// `external_list`, and whether its scan finished: a scan cut short may miss some.
pub fn external_scanned() -> Result<(Vec<Session>, bool)> {
    let adopted = adopted_origins();
    let mut rows = vec![];
    let (terminals, complete) = external_scan();
    for terminal in terminals {
        if terminal.holder.as_ref().is_some_and(|h| h.kind == "tmux") {
            continue;
        }
        if adopted.iter().any(|(pid, start)| {
            *pid == terminal.leader.pid && *start == terminal.leader.start_ticks
        }) {
            continue;
        }
        if let Some(session) = external_terminal(&terminal) {
            rows.push(session);
        }
    }
    Ok((rows, complete))
}

/// Managed session `id`'s row as tmux has it now; None when there is none or it has ended.
fn observe_row(id: &str) -> Result<Option<SessionSnapshot>> {
    let mut c = tmux(true)?;
    c.args([
        "display-message",
        "-p",
        "-t",
        &format!("={id}:"),
        SNAPSHOT_FORMAT,
    ]);
    let out = c
        .output()
        .context("Persistent sessions require tmux on the execution device")?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let e = e.trim();
        if e.starts_with("can't find session")
            || e.starts_with("no server running on ")
            || (e.starts_with("error connecting to ")
                && (e.ends_with("(No such file or directory)")
                    || e.ends_with("(Connection refused)")))
        {
            return Ok(None);
        }
        bail!("cannot observe tmux session: {e}");
    }
    // tmux 3.8 answers a missing target with empty fields rather than an error.
    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() || text.starts_with('\t') {
        return Ok(None);
    }
    Ok(parse_snapshot(&text)?
        .into_iter()
        .next()
        .filter(|o| !o.ended()))
}

/// One managed session by exact id, without listing the others: the session's own row
/// (`display-message -t =ID:`), inspected as `list` would. Anything `list` treats
/// specially (a container scope) is answered from the full listing instead.
pub fn observe(id: &str) -> Result<Option<Session>> {
    let managed_id =
        id.len() == 67 && id.starts_with("cx-") && id[3..].bytes().all(|b| b.is_ascii_hexdigit());
    let full = || -> Result<Option<Session>> { Ok(list()?.into_iter().find(|s| s.id == id)) };
    if !managed_id {
        return full();
    }
    let Some(mut observed) = observe_row(id)? else {
        return Ok(None);
    };
    observed.server_start = process_start_ticks(observed.server_pid);
    let s = match inspect_observed(true, &observed, &identity()) {
        Ok(s) => s,
        // It ended while it was read: gone, not an error (tmux 3.8 answers the later reads
        // with empty fields, which read as malformed metadata; seen live 12-23).
        Err(_) if observe_row(id)?.is_none() => return Ok(None),
        Err(e) => return Err(e),
    };
    if s.id != id {
        return Ok(None);
    }
    if s.container.is_some() || foreground_container(s.pid).is_some() {
        return full();
    }
    Ok(Some(s))
}

pub fn list() -> Result<Vec<Session>> {
    let mut result = vec![];
    let host_identity = identity();
    let mut seen = std::collections::BTreeSet::new();
    for managed in [true, false] {
        let observed_all = snapshot(managed)?;
        // A server from before v0.7.2 runs its sessions at 200: once per process.
        static CALMED: std::sync::Once = std::sync::Once::new();
        if let Some(server) = observed_all
            .first()
            .filter(|_| managed)
            .map(|o| o.server_pid)
        {
            CALMED.call_once(|| calm_oom(server));
            crate::restore::ensure_saver();
        }
        for observed in observed_all {
            let runtime = (
                observed.server_pid,
                observed.server_start.clone(),
                observed.id.clone(),
                observed.created.clone(),
            );
            if observed.ended() || seen.contains(&runtime) {
                continue;
            }
            // Command-panel panes belong only in their panel.
            // So does the hidden control-mode session.
            if managed
                && field(true, &observed.pane_id, "#{session_name}")
                    .is_ok_and(|n| valid_pane_name(&n) || n == control::CONTROL_SESSION)
            {
                continue;
            }
            if let Ok(s) = inspect_observed(managed, &observed, &host_identity) {
                seen.insert(runtime);
                result.push(s);
            }
        }
    }
    // Reconcile saved container scopes on every listing, even without a newly
    // observed Docker exec. Otherwise stale JSON records resurrect removed rows.
    // Inventory is also queried when a live foreground Docker exec is observed.
    // Exact names/full IDs are revalidated against a fresh engine observation;
    // no helper deployment, execution inside containers or process reparenting.
    let candidates = result
        .iter()
        .filter(|s| s.container.is_none())
        .any(|s| foreground_container(s.pid).is_some());
    if candidates || result.iter().any(|s| s.container.is_some()) {
        if let Ok(value) = crate::containers::list() {
            if let Ok(inventory) = serde_json::from_value::<Vec<crate::containers::Container>>(
                value["containers"].clone(),
            ) {
                let complete = value["complete"].as_bool() == Some(true)
                    && value["truncated"].as_bool() != Some(true);
                result.retain(|s| {
                    s.container
                        .as_ref()
                        .is_none_or(|scope| container_scope_current(scope, &inventory, complete))
                });
                for session in result.iter_mut().filter(|s| s.container.is_none()) {
                    let tmux_row = session
                        .origin
                        .as_ref()
                        .is_none_or(|_| session.id.starts_with('$'));
                    let Some(target) = foreground_container(session.pid) else {
                        continue;
                    };
                    if let Some(scope) = recovered_container(&target, &inventory) {
                        session.directory = scope.folder.clone();
                        session.container = Some(scope);
                        // Docker's attached client alone does not prove an inner
                        // command is busy; preserve unknown instead of spinning.
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        if tmux_row {
                            session.activity = recent_terminal_output(
                                &field(!session.external, &session.id, "#{window_activity}")
                                    .unwrap_or_default(),
                                now,
                            );
                        }
                    }
                }
            }
        }
    }
    // Labels change as commands and native names change; identity ordering stays stable.
    result.sort_by(|a, b| (a.external, &a.id).cmp(&(b.external, &b.id)));
    // Every listing (polled, watched, the CLI's) carries this device's pins.
    crate::pins::annotate(&mut result);
    Ok(result)
}

/// Restart CX's managed tmux server and its child provider processes.
///
/// The default tmux server and any externally-created sessions are deliberately
/// untouched. Killing the managed server is the safe provider reset boundary:
/// Claude and Codex launched inside its panes are descendants of that server.
pub fn reset() -> Result<serde_json::Value> {
    let sessions = ids(true)?;
    // Adopted terminals are not descendants of the server; ask them to exit
    // before their relays close, rather than leaving them on a dead terminal.
    let root = state()?;
    for id in &sessions {
        let Ok(name) = field(true, id, "#{session_name}") else {
            continue;
        };
        let record: Option<Session> = fs::read(root.join(format!("{name}.json")))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok());
        if let Some(origin) = record.and_then(|r| r.origin) {
            if let Ok(index) = adopted_index(&origin) {
                crate::adoption::terminate(&origin.leader, index);
            }
        }
    }
    let mut kill = tmux(true)?;
    kill.arg("kill-server");
    let status = kill
        .status()
        .context("managed tmux reset failed; tmux is unavailable")?;
    if !status.success() && !sessions.is_empty() {
        bail!("managed tmux reset failed")
    }
    ensure_server()?;
    configure_managed()?;
    refresh_provider_environment()?;
    Ok(serde_json::json!({
        "status": "reset",
        "managed_sessions": sessions.len(),
        "provider_processes": "restarted with managed tmux",
        "external_tmux": "untouched"
    }))
}

/// End the agent of a terminal outside tmux after re-checking every identity
/// `adopt` checks (boot, leader, holder, terminal): SIGHUP to the agent's
/// process group, SIGKILL to what is left of it after 3 s. The window itself is
/// left to its terminal app.
pub fn stop_external(
    id: &str,
    origin: &crate::model::ExternalOrigin,
    boot_id: &str,
) -> Result<serde_json::Value> {
    let (_, _, boot) = identity();
    anyhow::ensure!(
        !boot.is_empty() && boot == boot_id,
        "execution device restarted; refresh sessions"
    );
    let terminal = external_terminals()
        .into_iter()
        .find(|t| {
            t.tty() == origin.tty
                && t.leader.pid == origin.leader.pid
                && t.leader.start_ticks == origin.leader.start_ticks
        })
        .context("terminal changed or closed; refresh sessions")?;
    anyhow::ensure!(
        id == crate::adoption::session_id(&boot, &terminal),
        "invalid external session identity"
    );
    let holder = terminal.holder.as_ref().map(|h| h.process.identity());
    anyhow::ensure!(
        holder.as_ref().map(|h| (h.pid, &h.start_ticks))
            == origin.holder.as_ref().map(|h| (h.pid, &h.start_ticks)),
        "terminal owner changed; refresh sessions"
    );
    let (_, agent) = foreground_provider(terminal.leader.pid)
        .context("no agent runs in this terminal; nothing was stopped")?;
    let (group, _, _) = terminal_group(agent.pid).context("agent ended; refresh sessions")?;
    anyhow::ensure!(
        group > 0 && group == terminal.foreground,
        "agent changed; refresh sessions"
    );
    let members = crate::adoption::group_members(group, terminal.leader.pid as i32);
    let signalled = crate::adoption::reap(&members, libc::SIGHUP, Duration::from_secs(3));
    Ok(serde_json::json!({"status": "stopped", "signalled": signalled}))
}

/// The stop request for a listed session, with the helper capability it needs:
/// a shell or agent session CX manages, or an agent in a terminal outside tmux.
/// The execution host re-checks every identity it carries.
pub fn stop_operation(s: &Session) -> Result<(crate::model::Operation, &'static str)> {
    use crate::model::Operation;
    if s.external {
        let origin = s
            .origin
            .clone()
            .filter(|_| crate::model::agent(&s.provider).is_some())
            .context("only CX sessions and agents outside tmux can be stopped")?;
        return Ok((
            Operation::StopExternal {
                id: s.id.clone(),
                origin,
                boot_id: s.boot_id.clone(),
            },
            "stop-external-v1",
        ));
    }
    match s.provider.as_str() {
        "shell" => Ok((
            Operation::StopSession {
                id: s.id.clone(),
                pid: s.pid,
                started: s.started.clone(),
                boot_id: s.boot_id.clone(),
                all_panes: true,
            },
            "stop-session-v1",
        )),
        p if crate::model::agent(p).is_some() => Ok((
            Operation::StopAgentSession {
                id: s.id.clone(),
                pid: s.pid,
                started: s.started.clone(),
                boot_id: s.boot_id.clone(),
                provider: s.provider.clone(),
                all_panes: true,
            },
            "stop-agent-session-v1",
        )),
        _ => bail!("only CX sessions and agents outside tmux can be stopped"),
    }
}

/// The panes of managed session `session_id` (`$N`): (pane id, pane process pid).
pub(crate) fn session_panes(session_id: &str) -> Result<Vec<(String, u32)>> {
    let mut c = tmux(true)?;
    c.args([
        "list-panes",
        "-s",
        "-t",
        session_id,
        "-F",
        "#{pane_id} #{pane_pid}",
    ]);
    Ok(output(c)?
        .lines()
        .filter_map(|l| {
            let (id, pid) = l.trim().split_once(' ')?;
            Some((id.to_string(), pid.parse().ok()?))
        })
        .collect())
}
/// Managed pane `pane`'s (`%N`) whole history and screen as plain text (tmux's own
/// `capture-pane -J -S - -E -`, no escapes; wrapped rows joined), its last `max` bytes
/// at most, control characters other than line breaks and tabs removed. tmux writes it
/// to `scratch` (a new private file, removed by the caller) within `timeout`, or this
/// fails. A self-clear keeps it before `/clear`, which wipes the pane's history too.
pub(crate) fn pane_history(
    pane: &str,
    max: usize,
    scratch: &std::path::Path,
    timeout: Duration,
) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    anyhow::ensure!(
        pane.len() > 1 && pane.starts_with('%') && pane[1..].bytes().all(|b| b.is_ascii_digit()),
        "not a pane id: {pane:?}"
    );
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(scratch)
        .with_context(|| format!("{}", scratch.display()))?;
    let mut c = tmux(true)?;
    c.args(["capture-pane", "-p", "-J", "-S", "-", "-E", "-", "-t", pane]);
    anyhow::ensure!(
        bounded_run(c, timeout, Stdio::from(file.try_clone()?)),
        "tmux did not give the history within {} s",
        timeout.as_secs()
    );
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(max as u64)))?;
    let mut bytes = Vec::new();
    file.take(max as u64).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || is_bidi_control(*c)))
        .collect())
}
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
}
/// The managed session (its name, the cx id) that holds pane `pane` (`%N`), and when
/// that session was created; `None` when the pane is gone or the server is not running.
pub(crate) fn pane_session(pane: &str) -> Option<(String, u64)> {
    if !(pane.len() > 1 && pane.starts_with('%') && pane[1..].bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let mut c = tmux(true).ok()?;
    c.args([
        "display-message",
        "-p",
        "-t",
        pane,
        "#{session_name} #{session_created}",
    ]);
    let out = output(c).ok()?;
    let (name, created) = out.trim().rsplit_once(' ')?;
    Some((name.to_string(), created.parse().ok()?))
}
/// Stop the exact CX-owned runtime shown at confirmation; preserve external sessions.
pub fn stop_shell(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    all_panes: bool,
) -> Result<serde_json::Value> {
    stop_managed(id, pid, started, boot_id, "shell", all_panes)
}
pub fn stop_agent(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    provider: &str,
    all_panes: bool,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        crate::model::agent(provider).is_some(),
        "unsupported agent stop profile"
    );
    stop_managed(id, pid, started, boot_id, provider, all_panes)
}
/// Managed session `id`'s ownership record, read under the sessions lock (returned:
/// hold it while acting), after the runtime check every mutation of it makes: the
/// boot, the tmux session generation and a moved terminal's own process.
fn owned_record(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
) -> Result<(fs::File, std::path::PathBuf, Session)> {
    if pid == 0 || started.contains("unknown") {
        bail!("invalid managed session identity");
    }
    owned_record_by(id, pid, started, boot_id)
}
/// [`owned_record`], also for a session whose pane has ended (its process start reads
/// `unknown`, its pid may read 0: only its tmux session generation identifies it).
fn owned_record_by(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
) -> Result<(fs::File, std::path::PathBuf, Session)> {
    if id.len() != 67
        || !id.starts_with("cx-")
        || !id[3..].bytes().all(|b| b.is_ascii_hexdigit())
        || started.is_empty()
    {
        bail!("invalid managed session identity");
    }
    let current_boot = identity().2;
    if boot_id.is_empty() || current_boot.is_empty() || boot_id != current_boot {
        bail!("execution device restarted; refresh sessions before changing work");
    }
    let root = state()?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.join("sessions.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("session lock unavailable");
    }
    let record: Session = serde_json::from_slice(
        &fs::read(root.join(format!("{id}.json")))
            .context("session ownership record unavailable")?,
    )?;
    // The record pins the tmux session generation (`started` is
    // "<session_created>:<pane start>"); the pane shown is checked live by the
    // caller, since the active pane of a split session need not be the first one.
    let created = |s: &str| s.split_once(':').map(|(c, _)| c.to_string());
    if record.id != id
        || record.external
        || created(&record.started).is_none()
        || created(&record.started) != created(started)
        || (record.origin.is_some() && (record.pid != pid || record.started != started))
        || record.boot_id != boot_id
    {
        bail!("session ownership or runtime identity changed; refresh sessions");
    }
    Ok((lock, root, record))
}
/// How managed session `id` was launched, by its records.
#[derive(Default)]
pub(crate) struct Launched {
    /// Bypassing approvals.
    pub yolo: bool,
    pub directory: Option<String>,
    /// cx started it inside its container.
    pub in_container: bool,
    /// The exact conversation it was started to resume.
    pub resume_id: Option<String>,
}
pub(crate) fn launched_as(id: &str) -> Launched {
    let Ok(root) = state() else {
        return Launched::default();
    };
    let yolo =
        fs::read_to_string(root.join(format!("{id}.permissions"))).is_ok_and(|p| p == "yolo");
    match read_launch_record::<LaunchIntent>(&root.join(format!("{id}.launch"))) {
        Ok(l) => Launched {
            yolo,
            directory: Some(l.directory),
            in_container: l.container.is_some(),
            resume_id: l.resume_id,
        },
        Err(_) => Launched {
            yolo,
            ..Default::default()
        },
    }
}
/// One managed session's shown pane, as the restart saver reads it.
pub(crate) struct ShownPane {
    pub session: String,
    pub pane: String,
    pub pid: u32,
    /// A full-screen program has the alternate screen.
    pub alternate: bool,
    pub cwd: String,
}
pub(crate) fn shown_panes() -> Result<Vec<ShownPane>> {
    let mut c = tmux(true)?;
    // The path last: it may hold tabs (one with a newline loses only its own row).
    c.args([
        "list-sessions",
        "-F",
        "#{session_name}\t#{pane_id}\t#{pane_pid}\t#{alternate_on}\t#{pane_current_path}",
    ]);
    Ok(output(c)?
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(5, '\t');
            Some(ShownPane {
                session: f.next()?.into(),
                pane: f.next()?.into(),
                pid: f.next()?.parse().ok()?,
                alternate: f.next()? == "1",
                cwd: f.next()?.into(),
            })
        })
        .collect())
}
/// The pane's history and screen with its colours (`capture-pane -e -J`); the history
/// alone while a full-screen program covers the screen.
pub(crate) fn styled_history(p: &ShownPane) -> Result<String> {
    let mut c = tmux(true)?;
    c.args(["capture-pane", "-e", "-p", "-J", "-S", "-", "-E"])
        .arg(if p.alternate { "-1" } else { "-" })
        .args(["-t", &p.pane]);
    output(c)
}
/// The arguments of what runs in the foreground of shell `pane`: None at its prompt.
pub(crate) fn foreground_arguments(pane: u32) -> Option<Vec<String>> {
    let (group, _, foreground) = terminal_group(pane)?;
    (foreground > 0 && foreground != group)
        .then(|| process_arguments(foreground as u32))
        .flatten()
}
pub(crate) fn process_arguments(pid: u32) -> Option<Vec<String>> {
    use std::io::Read;
    let mut raw = Vec::new();
    fs::File::open(format!("/proc/{pid}/cmdline"))
        .ok()?
        .take(4096)
        .read_to_end(&mut raw)
        .ok()?;
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    let end = args.iter().rposition(|a| !a.is_empty())?;
    Some(args[..=end].to_vec())
}
/// Whether the tmux server that ran `terminal` on boot `boot` still runs.
pub(crate) fn server_alive(boot: &str, terminal: &TerminalIdentity) -> bool {
    boot == boot_id()
        && process_start_ticks(terminal.server_pid).as_deref() == Some(&terminal.server_start)
}
/// Run cx's restart saver under the managed server, in its cgroup, so it goes with it.
/// (tmux shows a job that failed or was killed over a session, which then takes its keys:
/// the shell around it always ends well.)
pub(crate) fn spawn_in_server(arguments: &str) -> Result<()> {
    let exe = crate::self_exe()?;
    let mut c = tmux(true)?;
    c.args(["run-shell", "-b"]).arg(format!(
        "{} {arguments} >/dev/null 2>&1 || :",
        quote(exe.to_str().context("cx path")?)
    ));
    output(c).map(|_| ())
}
/// Keep a restored session's name as the user's own when it was.
pub(crate) fn record_name(id: &str, name: &str, named: bool) -> Result<()> {
    let root = state()?;
    let _lock = session_lock(&root, true)?;
    let mut record: Session = serde_json::from_slice(&fs::read(root.join(format!("{id}.json")))?)?;
    record.name = name.into();
    record.named = named;
    write_record(&root, id, &record)
}
/// Rename managed session `id` (`Some`: the user's own name, which wins over the
/// agent's title) or give it back to its agent (`None`), after the same runtime check
/// a stop makes; its status line (`@cx_title`) follows at once. Returns the session's
/// name now.
pub fn rename_session(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    name: Option<&str>,
) -> Result<serde_json::Value> {
    let (_lock, root, mut record) = owned_record(id, pid, started, boot_id)?;
    // Display text only: no control, bidi or `#` (tmux formats), and short.
    let clean: String = name
        .unwrap_or("")
        .chars()
        .filter(|c| {
            !c.is_control()
                && *c != '#'
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(64)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        record.name = default_session_name(&record.provider, &record.directory);
        record.named = false;
    } else {
        record.name = clean.to_string();
        record.named = true;
    }
    record.name_from = None;
    write_record(&root, id, &record)?;
    for session_id in ids(true)? {
        if field(true, &session_id, "#{session_name}")? == id {
            let mut c = tmux(true)?;
            c.args(["set-option", "-t", &session_id, "@cx_title", &record.name]);
            // Best effort: the record holds the name; the next listing shows it.
            let _ = output(c);
            break;
        }
    }
    Ok(serde_json::json!({"name": record.name, "named": record.named}))
}
/// `SessionSucceeds`: mark managed session `id` as the successor of the session with
/// runtime key `replaces`, after the same runtime check a rename makes. `name_from`: its
/// name is that session's Claude's, not one given in cx.
pub fn mark_succession(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    replaces: &str,
    generation: u32,
    name_from: Option<&crate::model::NameFrom>,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        crate::succession::valid_key(replaces)
            && (2..=10_000).contains(&generation)
            && name_from.is_none_or(|f| valid_session_name(&f.name)),
        "invalid succession"
    );
    let (_lock, root, mut record) = owned_record(id, pid, started, boot_id)?;
    if name_from.is_some() {
        record.name_from = name_from.cloned();
        write_record(&root, id, &record)?;
    }
    let target = format!("={id}:");
    let generation = generation.to_string();
    let mut c = tmux(true)?;
    c.args([
        "set-option",
        "-t",
        &target,
        crate::succession::REPLACES,
        replaces,
    ])
    .args([";", "set-option", "-t", &target])
    .args([crate::succession::GENERATION, &generation]);
    output(c)?;
    Ok(serde_json::json!({"replaces": replaces, "generation": generation}))
}
/// `--replace` on this device: point `old` (the caller's own managed session) at its
/// successor, then detach every client of exactly that session, in one tmux command
/// on its own server once its terminal generation is checked. It runs on.
/// How a hand-off moves the old session's viewers: onto the successor in place, on this
/// same tmux server (its session id `$N`, and the banner each switched viewer shows), or
/// (None) by detaching them, so each follows on its own.
pub struct Switch<'a> {
    pub to: &'a str,
    pub banner: &'a str,
}

/// The terminal (not control-mode) clients of session `sid` on the managed server.
fn terminal_clients(sid: &str) -> Result<Vec<String>> {
    let mut c = tmux(true)?;
    c.args([
        "list-clients",
        "-t",
        sid,
        "-F",
        "#{client_control_mode} #{client_name}",
    ]);
    Ok(output(c)?
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(control, name)| *control != "1" && !name.is_empty())
        .map(|(_, name)| name.to_string())
        .collect())
}

/// The tmux arguments that move `clients` onto `to`, each with `banner` for a moment
/// (`-d` from tmux 3.2; older ones show it for their display-time): `;`-joined, for
/// one command with the mark before them.
fn switch_chain(clients: &[String], to: &str, banner: &str, timed: bool) -> Vec<String> {
    let text: String = banner
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>()
        .replace('#', "##");
    let mut out = Vec::new();
    for c in clients {
        out.extend([";", "switch-client", "-c", c, "-t", to].map(String::from));
        out.extend([";", "display-message", "-c", c].map(String::from));
        if timed {
            out.extend(["-d", "1500"].map(String::from));
        }
        out.push(text.clone());
    }
    out
}

pub fn hand_off(old: &Session, successor: &str, switch: Option<Switch<'_>>) -> Result<()> {
    anyhow::ensure!(
        crate::succession::parse_successor(successor).is_some() && managed_session_name(&old.id),
        "invalid successor"
    );
    let t = old
        .terminal
        .as_ref()
        .context("this session has no terminal identity; nothing handed off")?;
    let same = snapshot(true)?.iter().any(|r| {
        r.server_pid == t.server_pid
            && r.server_start.as_deref() == Some(t.server_start.as_str())
            && r.id == t.session_id
            && r.created == t.created
            && !r.ended()
    });
    anyhow::ensure!(same, "this session changed; nothing handed off");
    // The mark is the commit point: from here the session has handed off. Viewers on
    // this server move onto the successor in the same tmux command, with no frame of
    // anything else between.
    let sid = t.session_id.as_str();
    let mut args: Vec<String> = [
        "set-option",
        "-t",
        sid,
        crate::succession::SUCCESSOR,
        successor,
    ]
    .map(String::from)
    .to_vec();
    if let Some(sw) = &switch {
        anyhow::ensure!(
            sw.to.starts_with('$') && sw.to[1..].bytes().all(|b| b.is_ascii_digit()),
            "invalid successor session"
        );
        let clients = terminal_clients(sid).unwrap_or_default();
        args.extend(
            [
                ";",
                "set-option",
                "-t",
                sid,
                crate::succession::HANDOFF,
                "switch",
            ]
            .map(String::from),
        );
        args.extend(switch_chain(
            &clients,
            sw.to,
            sw.banner,
            tmux_at_least(3, 2),
        ));
    }
    let mut c = tmux(true)?;
    c.args(&args);
    if let Err(e) = output(c) {
        // A client that left meanwhile fails its switch; the mark before it stands.
        let marked = field(true, sid, &format!("#{{{}}}", crate::succession::SUCCESSOR))
            .is_ok_and(|v| v.trim() == successor);
        anyhow::ensure!(marked, "{e:#}; nothing handed off");
    }
    if let Some(sw) = switch {
        // One that attached meanwhile moves now.
        let late = terminal_clients(sid).unwrap_or_default();
        if !late.is_empty() {
            let mut c = tmux(true)?;
            c.args(&switch_chain(&late, sw.to, sw.banner, tmux_at_least(3, 2))[1..]);
            if let Err(e) = output(c) {
                eprintln!("cx: handed off, but a viewer was not moved ({e:#})");
            }
        }
        return Ok(());
    }
    // Then its clients, if any (`detach-client` with none fails: "no current client").
    let detach = format!("detach-client -s ={}", old.id);
    let mut c = tmux(true)?;
    c.args([
        "if-shell",
        "-F",
        "-t",
        &t.session_id,
        "#{session_attached}",
        &detach,
    ]);
    if let Err(e) = output(c) {
        eprintln!("cx: handed off, but its viewers were not detached ({e:#}); they follow at their next detach");
    }
    Ok(())
}
fn stop_managed(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    provider: &str,
    all_panes: bool,
) -> Result<serde_json::Value> {
    if foreign_session_name(id) {
        return stop_foreign(id, pid, started, boot_id, provider, all_panes);
    }
    let stopped = if started.ends_with(":unknown") {
        stop_ended(id, pid, started, boot_id, provider, all_panes)
    } else {
        stop_owned(id, pid, started, boot_id, provider, all_panes)
    }?;
    // Stopped on purpose: not offered again after a restart.
    crate::restore::forget(id);
    Ok(stopped)
}
fn stop_owned(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    provider: &str,
    all_panes: bool,
) -> Result<serde_json::Value> {
    let (_lock, _root, record) = owned_record(id, pid, started, boot_id)?;
    if (record.provider != "shell" && crate::model::agent(&record.provider).is_none())
        || (provider == "shell" && record.provider != "shell")
    {
        bail!("session ownership or runtime identity changed; refresh sessions");
    }
    if let Some(origin) = record.origin.as_ref() {
        return stop_adopted(id, pid, origin);
    }
    stop_observed(
        id,
        pid,
        started,
        boot_id,
        provider,
        all_panes,
        record.container.as_ref(),
    )
}
/// A session on the managed server that cx did not start (`tmux -S … new -s NAME`
/// from a script): no ownership record, so it is identified by what is observed
/// alone, its name, boot, tmux generation, pane process and its start, all checked
/// again in tmux's own queue as it is killed. Taken under the sessions lock like any
/// stop.
fn stop_foreign(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    provider: &str,
    all_panes: bool,
) -> Result<serde_json::Value> {
    if pid == 0 || started.is_empty() || started.contains("unknown") {
        bail!("this session's process has ended; stop it from its terminal instead");
    }
    let current_boot = identity().2;
    if boot_id.is_empty() || current_boot.is_empty() || boot_id != current_boot {
        bail!("execution device restarted; refresh sessions before changing work");
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(state()?.join("sessions.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("session lock unavailable");
    }
    stop_observed(id, pid, started, boot_id, provider, all_panes, None)
}
/// The live part of a stop: find session `id` by its exact name, check its runtime
/// identity twice, then kill it behind a tmux guard on that same identity and reap
/// what survives the hang-up.
fn stop_observed(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    provider: &str,
    all_panes: bool,
    container: Option<&crate::model::ContainerScope>,
) -> Result<serde_json::Value> {
    let mut target = None;
    for session_id in ids(true)? {
        if field(true, &session_id, "#{session_name}")? == id {
            target = Some(session_id);
            break;
        }
    }
    let Some(target) = target else {
        return Ok(serde_json::json!({"status": "already_stopped"}));
    };
    // Every pane goes with the session (the confirm counts them); a shell stop
    // still refuses when any pane runs an agent.
    let panes = || -> Result<Vec<u32>> {
        let mut c = tmux(true)?;
        c.args(["list-panes", "-s", "-t", &target, "-F", "#{pane_pid}"]);
        Ok(output(c)?
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect())
    };
    let current = inspect(true, &target)?;
    if current.id != id
        || current.pid != pid
        || current.started != started
        || current.boot_id != boot_id
        || current.provider != provider
    {
        bail!("session provider or identity changed; refresh sessions");
    }
    if provider == "shell" {
        for pane in panes()? {
            reject_provider_descendants(pane)?;
        }
    }
    // Check again immediately before submitting an atomic tmux identity guard.
    let current = inspect(true, &target)?;
    if current.pid != pid || current.started != started || current.provider != provider {
        bail!("session changed while confirming; refresh sessions");
    }
    let panes = panes()?;
    // Older viewers never said a split session goes whole: refuse it for them.
    if panes.len() != 1 && !all_panes {
        bail!("session has multiple panes; stop it from its terminal instead");
    }
    if provider == "shell" {
        for pane in &panes {
            reject_provider_descendants(*pane)?;
        }
    }
    if let Some(scope) = container {
        crate::containers::stop_terminal(scope, id)?;
        if !ids(true)?.iter().any(|session| session == &target) {
            return Ok(serde_json::json!({"status":"stopped"}));
        }
    }
    let created = started
        .split_once(':')
        .context("invalid process start identity")?
        .0;
    if !created.bytes().all(|b| b.is_ascii_digit()) || created.is_empty() {
        bail!("invalid process start identity");
    }
    let runtime_guard =
        format!("#{{&&:#{{==:#{{pane_pid}},{pid}}},#{{==:#{{session_created}},{created}}}}}");
    // tmux checks its current command again in the same command queue as the kill.
    // This narrows (but cannot completely eliminate) concurrent provider-start races.
    let provider_guard = if provider == "shell" {
        no_agent_command_guard(crate::model::AGENTS)
    } else {
        "1".into()
    };
    let guard =
        format!("#{{&&:{runtime_guard},#{{&&:{provider_guard},#{{==:#{{session_name}},{id}}}}}}}");
    // Snapshot the whole tree first: kill-session only hangs up the panes, and a
    // descendant that left their session or ignores SIGHUP would live on.
    let tree = crate::adoption::descendants(&panes);
    let mut stop = tmux(true)?;
    stop.args([
        "if-shell",
        "-F",
        "-t",
        &target,
        &guard,
        &format!("kill-session -t {target}"),
        "display-message -p identity_changed",
    ]);
    let result = output(stop)?;
    if result.contains("identity_changed") {
        bail!("session changed while confirming; refresh sessions");
    }
    // Keep the original record as a creation/idempotency tombstone.
    if ids(true)?.iter().any(|session| session == &target) {
        bail!("session stop was not confirmed; refresh sessions before retrying");
    }
    // Survivors of the hang-up (given a moment to exit on their own) that are
    // still exactly the processes snapshotted.
    let settle = std::time::Instant::now() + Duration::from_millis(500);
    while tree.iter().any(|(p, s)| crate::adoption::alive(*p, s))
        && std::time::Instant::now() < settle
    {
        thread::sleep(Duration::from_millis(25));
    }
    let reaped = crate::adoption::reap(&tree, libc::SIGTERM, Duration::from_secs(3));
    Ok(serde_json::json!({"status": "stopped", "panes": panes.len(), "reaped": reaped}))
}

/// Stop managed session `id` whose shown pane has ended (what it ran is gone, so its
/// process start reads `unknown` and the usual runtime check cannot apply). Identified
/// by its record, its tmux session generation and its name; the kill re-checks in
/// tmux's own queue that the pane shown is still dead in that same generation. Panes
/// of it still running go with it as a confirmed whole-session stop does (a shell
/// stop still refuses one running an agent), and are reaped the same way.
fn stop_ended(
    id: &str,
    pid: u32,
    started: &str,
    boot_id: &str,
    provider: &str,
    all_panes: bool,
) -> Result<serde_json::Value> {
    let (_lock, _root, record) = owned_record_by(id, pid, started, boot_id)?;
    if record.origin.is_some()
        || (record.provider != "shell" && crate::model::agent(&record.provider).is_none())
        || (provider == "shell" && record.provider != "shell")
    {
        bail!("session ownership or runtime identity changed; refresh sessions");
    }
    let created = started
        .split_once(':')
        .map(|(c, _)| c)
        .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()))
        .context("invalid process start identity")?;
    let mut target = None;
    for session_id in ids(true)? {
        if field(true, &session_id, "#{session_name}")? == id {
            target = Some(session_id);
            break;
        }
    }
    let Some(target) = target else {
        return Ok(serde_json::json!({"status": "already_stopped"}));
    };
    let mut c = tmux(true)?;
    c.args([
        "list-panes",
        "-s",
        "-t",
        &target,
        "-F",
        "#{pane_dead} #{session_created} #{pane_pid}",
    ]);
    let panes: Vec<(bool, String, u32)> = output(c)?
        .lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            Some((
                f.next()? == "1",
                f.next()?.to_owned(),
                f.next()?.parse().ok()?,
            ))
        })
        .collect();
    if panes.is_empty() || panes.iter().any(|(_, c, _)| c != created) {
        bail!("session changed while confirming; refresh sessions");
    }
    let live: Vec<u32> = panes
        .iter()
        .filter(|(dead, _, _)| !dead)
        .map(|(_, _, p)| *p)
        .collect();
    if !live.is_empty() && !all_panes {
        bail!("session has multiple panes; stop it from its terminal instead");
    }
    if provider == "shell" {
        for pane in &live {
            reject_provider_descendants(*pane)?;
        }
    }
    let tree = crate::adoption::descendants(&live);
    let guard = format!(
        "#{{&&:#{{pane_dead}},#{{&&:#{{==:#{{session_created}},{created}}},#{{==:#{{session_name}},{id}}}}}}}"
    );
    let mut stop = tmux(true)?;
    stop.args([
        "if-shell",
        "-F",
        "-t",
        &target,
        &guard,
        &format!("kill-session -t {target}"),
        "display-message -p identity_changed",
    ]);
    if output(stop)?.contains("identity_changed") {
        bail!("session changed while confirming; refresh sessions");
    }
    if ids(true)?.iter().any(|session| session == &target) {
        bail!("session stop was not confirmed; refresh sessions before retrying");
    }
    let reaped = if tree.is_empty() {
        0
    } else {
        crate::adoption::reap(&tree, libc::SIGTERM, Duration::from_secs(3))
    };
    Ok(serde_json::json!({"status": "stopped", "panes": panes.len(), "reaped": reaped}))
}

/// A tmux condition that the pane's current command is none of `agents`' executables.
fn no_agent_command_guard(agents: &[crate::model::Agent]) -> String {
    match agents {
        [] => "1".into(),
        [last] => format!("#{{!=:#{{pane_current_command}},{}}}", last.exe),
        [first, rest @ ..] => format!(
            "#{{&&:#{{!=:#{{pane_current_command}},{}}},{}}}",
            first.exe,
            no_agent_command_guard(rest)
        ),
    }
}
fn reject_provider_descendants(pane: u32) -> Result<()> {
    let mut queue = std::collections::VecDeque::from([(pane, 0)]);
    let mut visited = 0;
    while let Some((pid, depth)) = queue.pop_front() {
        visited += 1;
        if visited > 128 || depth > 12 {
            bail!("shell process tree exceeds safe stop limits; stop it from its terminal");
        }
        if running_provider(pid).is_some() {
            bail!("shell is running an agent; stop it from its terminal instead");
        }
        let children = match fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
            Ok(children) => children,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => bail!("cannot verify shell processes; stop it from its terminal"),
        };
        for child in children.split_whitespace() {
            queue.push_back((child.parse::<u32>()?, depth + 1));
        }
    }
    Ok(())
}
pub fn set_launch_shell(name: &str) -> Result<serde_json::Value> {
    if !["fish", "bash", "zsh", "sh"].contains(&name) {
        bail!("choose Fish, Bash, Zsh or sh");
    }
    let path = ["/usr/bin", "/bin", "/usr/local/bin"]
        .into_iter()
        .map(|p| PathBuf::from(p).join(name))
        .find(|p| p.is_file())
        .context("selected shell not installed on execution host")?;
    let root = state()?;
    let temp = root.join("launcher.tmp");
    let mut f = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temp)?;
    f.write_all(&serde_json::to_vec(&path.to_string_lossy())?)?;
    f.sync_all()?;
    fs::rename(temp, root.join("launcher.json"))?;
    Ok(serde_json::json!({"launcher":path,"applies_to":"new sessions only"}))
}
/// Use exactly the execution host's selected launch profile for both checking and starting.
pub fn launch_shell() -> Result<String> {
    let shell = fs::read(state()?.join("launcher.json"))
        .ok()
        .and_then(|v| serde_json::from_slice::<String>(&v).ok())
        .unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
    let basename = std::path::Path::new(&shell)
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("");
    if !["fish", "bash", "zsh", "sh", "dash"].contains(&basename) {
        bail!("unsupported login shell: choose Fish, Bash, Zsh or sh");
    }
    Ok(shell)
}

/// What `Info` last found runnable in a launch shell (state file `providers.json`).
/// A launch within [`PROBE_TTL`] seconds trusts its "available" instead of starting
/// login shells again; "unavailable" is always rechecked, so an install shows at once.
/// A record of another shape (an older cx) does not parse, so it is probed again.
#[derive(serde::Serialize, serde::Deserialize)]
struct ProviderProbe {
    shell: String,
    at: u64,
    /// Each agent found, by id, with the executable it resolved to when that is a file
    /// (a wrapper function or alias has none).
    available: std::collections::BTreeMap<String, Option<ProbedBinary>>,
    /// Codex's executable has `--no-daemon` (it is then always a known file).
    codex_no_daemon: bool,
    /// Agents the login shell could not find but that are installed in a usual place
    /// (`~/.local/bin` missing from a login PATH): launched by that absolute path.
    #[serde(default)]
    direct: std::collections::BTreeMap<String, String>,
}
/// An executable's identity for change detection (an update or downgrade).
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq, Debug)]
struct ProbedBinary {
    path: String,
    dev: u64,
    inode: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}
impl ProbedBinary {
    fn of(path: &str) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        if !path.starts_with('/') {
            return None;
        }
        let m = fs::metadata(path).ok()?;
        Some(Self {
            path: path.into(),
            dev: m.dev(),
            inode: m.ino(),
            size: m.size(),
            mtime: m.mtime(),
            mtime_nsec: m.mtime_nsec(),
        })
    }
    fn unchanged(&self) -> bool {
        Self::of(&self.path).as_ref() == Some(self)
    }
}
const PROBE_TTL: u64 = 600;
const PROBE_FILE: &str = "providers.json";
const PROBE_LIMIT: usize = 16384;
impl ProviderProbe {
    fn available(&self, provider: &str) -> bool {
        self.available.contains_key(provider)
    }
    /// Whether what it found for `id` still holds: its executable is the file probed (an
    /// update of another agent, such as agy's auto-update, does not matter here).
    fn current_for(&self, id: &str) -> bool {
        self.available
            .get(id)
            .is_some_and(|binary| binary.as_ref().is_none_or(ProbedBinary::unchanged))
            && (id != "codex"
                || !self.codex_no_daemon
                || matches!(self.available.get("codex"), Some(Some(_))))
    }
    /// The record with `id` probed again (`found`: None when not launchable; for codex
    /// also whether it has `--no-daemon`). Its age stays the full probe's.
    fn with_agent(
        mut self,
        id: &str,
        found: Option<Option<ProbedBinary>>,
        no_daemon: Option<bool>,
    ) -> Self {
        match found {
            Some(binary) => {
                self.available.insert(id.to_string(), binary);
            }
            None => {
                self.available.remove(id);
            }
        }
        if id == "codex" {
            self.codex_no_daemon =
                no_daemon.unwrap_or(false) && matches!(self.available.get("codex"), Some(Some(_)));
        }
        self
    }
}
/// What a launch of `id` in `shell` goes by: a recent record that found it, unchanged;
/// else that record with `id` alone probed again (other agents keep theirs); with no
/// recent record, every agent probed.
fn launch_probe(shell: &str, id: &str) -> ProviderProbe {
    let Some(probe) = recorded_probe(shell) else {
        return probe_providers(shell);
    };
    if probe.current_for(id) {
        return probe;
    }
    let Some(agent) = crate::model::agent(id) else {
        return probe;
    };
    let (found, no_daemon) = thread::scope(|scope| {
        let found = scope.spawn(|| agent_executable(shell, agent.exe));
        let no_daemon = (id == "codex").then(|| codex_supports_no_daemon(shell));
        (found.join().ok().flatten(), no_daemon)
    });
    let probe = with_direct(probe.with_agent(id, found, no_daemon));
    let _ = crate::store::write_state(PROBE_FILE, &probe, PROBE_LIMIT);
    probe
}
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
/// Probe every provider in `shell` at once (each a bounded login shell of its own) and
/// record the result for launches.
fn probe_providers(shell: &str) -> ProviderProbe {
    let (found, no_daemon) = thread::scope(|scope| {
        let agents: Vec<_> = crate::model::AGENTS
            .iter()
            .map(|a| (a.id, scope.spawn(|| agent_executable(shell, a.exe))))
            .collect();
        let no_daemon = codex_supports_no_daemon(shell);
        let found: std::collections::BTreeMap<_, _> = agents
            .into_iter()
            .filter_map(|(id, probe)| Some((id.to_string(), probe.join().ok()??)))
            .collect();
        (found, no_daemon)
    });
    let probe = with_direct(ProviderProbe {
        shell: shell.into(),
        at: now_secs(),
        codex_no_daemon: no_daemon && matches!(found.get("codex"), Some(Some(_))),
        available: found,
        direct: Default::default(),
    });
    let _ = crate::store::write_state(PROBE_FILE, &probe, PROBE_LIMIT);
    probe
}
/// The recorded probe of `shell`, when it is younger than [`PROBE_TTL`].
fn recorded_probe(shell: &str) -> Option<ProviderProbe> {
    let probe: ProviderProbe = crate::store::read_state(PROBE_FILE, PROBE_LIMIT as u64)
        .ok()
        .flatten()?;
    let age = now_secs().checked_sub(probe.at)?;
    (probe.shell == shell && age < PROBE_TTL).then_some(probe)
}

/// This is runtime availability, not provider authentication or model-route health.
/// No output from shell configuration or providers enters metadata/logs.
pub fn available_providers() -> Result<Vec<&'static str>> {
    let probe = probe_providers(&launch_shell()?);
    Ok(crate::model::AGENTS
        .iter()
        .map(|a| a.id)
        .filter(|p| probe.available(p))
        .collect())
}

/// Whether `exe --version` succeeds in the launch shell: None when it does not, else
/// the file it resolves to (None for a wrapper function or alias).
fn agent_executable(shell: &str, exe: &str) -> Option<Option<ProbedBinary>> {
    const MARK: &str = "CX-AGENT-PATH";
    let out = provider_output(
        shell,
        &format!("{exe} --version >/dev/null 2>&1 && echo {MARK} && command -v {exe}"),
    )?;
    Some(marked_path(&out, MARK).and_then(|path| ProbedBinary::of(&path)))
}
/// Where agents install themselves when the login shell's PATH lacks the folder: the
/// first executable file among the usual places under HOME (never a directory search).
fn installed_outside_path(exe: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin"]
        .iter()
        .map(|dir| home.join(dir).join(exe))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
        .map(|p| p.display().to_string())
}
/// `probe` with every agent the login shell missed but that is installed in a usual
/// place recorded as available there, launched by that path.
fn with_direct(mut probe: ProviderProbe) -> ProviderProbe {
    for agent in crate::model::AGENTS {
        if probe.available.contains_key(agent.id) {
            probe.direct.remove(agent.id);
            continue;
        }
        // Found there, and it runs: the same `--version` check the login shell's had.
        let runs = |path: &String| {
            provider_available(
                &probe.shell,
                &format!("{} --version >/dev/null 2>&1", quote(path)),
            )
        };
        if let Some(path) = installed_outside_path(agent.exe).filter(runs) {
            probe
                .available
                .insert(agent.id.to_string(), ProbedBinary::of(&path));
            probe.direct.insert(agent.id.to_string(), path);
        }
    }
    probe
}
/// The line after the last `mark` (startup files may print too).
fn marked_path(out: &[u8], mark: &str) -> Option<String> {
    let text = String::from_utf8_lossy(out);
    let line = text.rsplit(mark).next()?.lines().find(|l| !l.is_empty())?;
    Some(line.trim().to_owned())
}

/// Probe in the same selected login shell as the eventual launcher. Never
/// assume version support or edit provider configuration; older CLIs fall back.
fn codex_supports_no_daemon(shell: &str) -> bool {
    provider_available(
        shell,
        "codex --help 2>/dev/null | command head -c 65536 | command grep -Fq -- '  --no-daemon'",
    )
}

fn provider_available(shell: &str, probe: &str) -> bool {
    bounded_provider_check(provider_probe(shell, probe), Duration::from_secs(3))
}
/// A provider probe's standard output when it succeeds (at most 64 KiB).
fn provider_output(shell: &str, probe: &str) -> Option<Vec<u8>> {
    use std::os::fd::FromRawFd;
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: both ends are fresh descriptors owned here.
    let (mut read, write) =
        unsafe { (fs::File::from_raw_fd(fds[0]), fs::File::from_raw_fd(fds[1])) };
    let ok = bounded_run(
        provider_probe(shell, probe),
        Duration::from_secs(3),
        write.into(),
    );
    // The writers are gone (the probe's group was killed); never wait on an escapee.
    unsafe { libc::fcntl(fds[0], libc::F_SETFL, libc::O_NONBLOCK) };
    let mut out = Vec::new();
    let _ = std::io::Read::read_to_end(&mut std::io::Read::take(&mut read, 65536), &mut out);
    ok.then_some(out)
}
fn provider_probe(shell: &str, probe: &str) -> Command {
    let mut command = Command::new(shell);
    let shell_name = std::path::Path::new(shell)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    // Interactive startup is needed for wrappers, but probes do not own a PTY.
    // Disable inherited monitor mode before the version command so ordinary
    // background children remain in the disposable probe's process group.
    let fixed_probe = if ["bash", "zsh", "sh", "dash"].contains(&shell_name) {
        format!("set +m; {probe}")
    } else {
        probe.into()
    };
    command.args(["-l", "-i", "-c", &fixed_probe]);
    command
}

// Fish runs init commands after its normal configuration. These tmux-supported
// resets restore pane defaults without editing shell config. They are safe only
// inside managed tmux: on a native viewer terminal they erase its dynamic theme.
const FISH_VIEWER_PALETTE: &str = r"printf '%b' '\e]104\e\\' '\e]110\e\\' '\e]111\e\\'";
// Installed only in newly created managed Fish shells; no personal startup file changes.
// Token parsing happens in-process and persists only a conservative first command name.
const FISH_COMMAND_LABEL: &str = r#"
function __cx_command_label --on-event fish_preexec
    set -l token (string split -m 1 ' ' -- (string trim -- $argv[1]))[1]
    set -l name (string replace -r '^.*/' '' -- $token)
    if string match -qr '^[a-zA-Z0-9_][a-zA-Z0-9_.+-]{0,63}$' -- $name
        switch $name
            case fish bash zsh sh dash tmux cx
                return
        end
        command timeout 0.2s "$CX_TMUX_BIN" -u -S "$CX_MANAGED_SOCKET" set-option -t "$CX_MANAGED_SESSION" @cx_last_command "$name" >/dev/null 2>&1
    end
end
"#;

fn bounded_provider_check(command: Command, timeout: Duration) -> bool {
    bounded_run(command, timeout, Stdio::null())
}
fn bounded_run(mut command: Command, timeout: Duration, stdout: Stdio) -> bool {
    use std::os::unix::process::CommandExt;
    // A session of its own (so also a group of its own, signalled below) and no
    // controlling terminal: an interactive bash or sh started from a terminal-run cx
    // otherwise takes that terminal for job control from a background group and is
    // stopped by SIGTTOU until the timeout. SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    // The parent's copy of `stdout` (a pipe's write end) closes with the command.
    drop(command);
    let started = std::time::Instant::now();
    let deadline = started + timeout;
    // Observe exit without reaping: the zombie pins the owned group ID until
    // descendants have been terminated, preventing a recycled-PID signal race.
    let completed = loop {
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let observed = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                &mut status,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if observed == 0 && unsafe { status.si_pid() } != 0 {
            break true;
        }
        if observed != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            // Do not signal a group if ownership of its leader cannot be established.
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        if std::time::Instant::now() >= deadline {
            break false;
        }
        // Fine steps first: a version probe ends within a few ms, and a server start
        // asks three (10 ms steps made `cx new` wait 10 ms on each).
        let step = if started.elapsed() < Duration::from_millis(50) {
            1
        } else {
            10
        };
        thread::sleep(Duration::from_millis(step));
    };
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    child
        .wait()
        .is_ok_and(|status| completed && status.success())
}

fn bounded_terminfo(mut command: Command) -> bool {
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = std::time::Instant::now() + Duration::from_millis(200);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}
/// Preserve supported terminal types; older/immutable hosts may lack a viewer's
/// vendor terminfo. Use an installed standard type without changing OS databases.
pub fn attach_terminal() -> Result<Option<String>> {
    let supported = |name: &str| {
        !name.is_empty()
            && name.len() <= 128
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-+._".contains(&b))
            && {
                let mut c = Command::new("infocmp");
                c.arg(name);
                bounded_terminfo(c)
            }
    };
    if std::env::var("TERM")
        .ok()
        .is_some_and(|name| supported(&name))
    {
        return Ok(None);
    }
    ["xterm-256color", "xterm", "screen-256color", "vt100"]
        .into_iter()
        .find(|name| supported(name))
        .map(|name| Some(name.into()))
        .context("Execution device has no standard terminal description; install terminfo")
}
fn managed_config() -> String {
    let terminal = ["tmux-256color", "tmux", "screen-256color"]
        .into_iter()
        .find(|name| {
            let mut command = Command::new("infocmp");
            command.arg(name);
            bounded_terminfo(command)
        })
        .unwrap_or("screen-256color");
    let mut config = include_str!("../assets/tmux.conf").replace(
        "set -g default-terminal 'tmux-256color'",
        &format!("set -g default-terminal '{terminal}'"),
    );
    let supports_terminal_color = tmux_at_least(3, 4);
    if !supports_terminal_color && !tmux_at_least(3, 0) {
        config = without_status_mouse(&config);
    }
    if !supports_terminal_color {
        // Older tmux rejects `terminal`, opening an error pager instead of the shell.
        config = config.replace("fg=terminal,bg=terminal", "fg=default,bg=default");
        // Old tmux lacks mouse event coordinates in run-shell format expansion.
        // Preserve native requested mouse input and guarded ordinary scrollback.
        config = config.lines().map(|line| {
            if line.starts_with("bind-key -n WheelUpPane ") {
                "bind-key -n WheelUpPane if-shell -F -t = '#{||:#{mouse_any_flag},#{&&:#{pane_in_mode},#{!=:#{history_size},0}}}' 'send-keys -M' \"if-shell -F -t = '#{!=:#{history_size},0}' 'copy-mode -e -t = ; send-keys -X -t = scroll-up'\"".to_owned()
            } else if line.starts_with("bind-key -n WheelDownPane ") {
                "bind-key -n WheelDownPane if-shell -F -t = '#{||:#{mouse_any_flag},#{&&:#{pane_in_mode},#{!=:#{history_size},0}}}' 'send-keys -M'".to_owned()
            } else if line.contains("WheelUpPane") && line.starts_with("bind-key -T copy-mode") {
                line.split(" if-shell").next().unwrap().to_owned() + " if-shell -F -t = '#{!=:#{history_size},0}' 'send-keys -X -N 5 scroll-up'"
            } else if line.contains("WheelDownPane") && line.starts_with("bind-key -T copy-mode") {
                line.split(" if-shell").next().unwrap().to_owned() + " if-shell -F -t = '#{!=:#{history_size},0}' 'send-keys -X -N 5 scroll-down'"
            } else { line.to_owned() }
        }).collect::<Vec<_>>().join("\n");
    }
    config
}
/// Status-line mouse locations are unverified before tmux 3.0, and an unknown
/// key name would fail the whole `source-file`. There the chip stays plain
/// text and Ctrl+\ remains the detach key.
fn without_status_mouse(config: &str) -> String {
    config
        .lines()
        .filter(|line| !line.starts_with("bind-key -n MouseDown1StatusLeft "))
        .map(|line| {
            if line.starts_with("set -g status-left ") {
                "set -g status-left 'detach: Ctrl+\\ #{?pane_in_mode,Scroll: y copy / Esc,- cx} '"
                    .to_owned()
            } else if line.starts_with("set -g status-left-length ") {
                "set -g status-left-length 40".to_owned()
            } else if line.starts_with("set -g window-status-current-format ") {
                "set -g window-status-current-format \"\"".to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// Bounded `tmux -V` comparison; custom tmux wrappers cannot block setup and
/// an unparseable version counts as old.
fn tmux_at_least(major: u32, minor: u32) -> bool {
    let mut version = Command::new("/bin/sh");
    version.args([
        "-c",
        r#"version=$("$1" -V 2>/dev/null | /usr/bin/head -c 128)
case "$version" in 'tmux '*) version=${version#tmux };; *) exit 1;; esac
major=${version%%.*}; minor=${version#*.}; minor=${minor%%[!0-9]*}
case "$major:$minor" in *[!0-9:]*|:*|*:) exit 1;; esac
[ "$major" -gt "$2" ] || { [ "$major" -eq "$2" ] && [ "$minor" -ge "$3" ]; }
"#,
        "cx-tmux-version",
    ]);
    version
        .arg(tmux_executable())
        .arg(major.to_string())
        .arg(minor.to_string());
    bounded_provider_check(version, Duration::from_millis(200))
}
/// Settings a managed server takes only when it starts (`-f`), never sourced into a
/// running one: an update or attach must leave live panes' server as it was.
fn start_config(mut config: String) -> String {
    if tmux_at_least(3, 3) {
        // Bitmaps (kitty placeholders, iTerm2, sixel) from cx and agents inside a managed
        // pane reach the terminal; this server only, never the user's own tmux.
        config.push_str("\nset -g allow-passthrough on\n");
    }
    config
}
pub fn configure_managed() -> Result<()> {
    let conf = state()?.join("tmux.conf");
    fs::write(&conf, managed_config())?;
    fs::set_permissions(&conf, fs::Permissions::from_mode(0o600))?;
    let mut c = tmux(true)?;
    // The pid names the configured server instance, so attach can skip this.
    c.arg("source-file")
        .arg(conf)
        .args([";", "display-message", "-p", "#{pid}"]);
    if let Ok(pid) = output(c)?.trim().parse() {
        let _ = control::record_configured(pid);
        calm_oom(pid);
    }
    Ok(())
}

/// The OOM priority a session's processes may have at most: the user manager's own
/// (`user@.service`'s 100), the lowest an unprivileged process can set.
const OOM_ADJ: i32 = 100;

/// Bring the managed server and every process under it down to [`OOM_ADJ`]. systemd
/// gives user units `oom_score_adj` 200 (`DefaultOOMScoreAdjust`), twice the user
/// manager's, so an OOM killer (the kernel's, earlyoom's) took cx's sessions before
/// anything else: an agent in a terminal window has 0. New servers start at 100 (the
/// unit's `OOMScoreAdjust`); this lowers one started before, in place, never
/// restarting it. Only our own processes above the limit are touched; at most 4096.
fn calm_oom(server: u32) {
    use std::os::unix::fs::MetadataExt;
    let mut todo = vec![server];
    let mut seen = 0;
    while let Some(pid) = todo.pop() {
        seen += 1;
        if seen > 4096 {
            break;
        }
        let dir = PathBuf::from(format!("/proc/{pid}"));
        if fs::metadata(&dir).map(|m| m.uid()).ok() != Some(unsafe { libc::geteuid() }) {
            continue;
        }
        let adj = dir.join("oom_score_adj");
        let high = fs::read_to_string(&adj)
            .ok()
            .and_then(|v| v.trim().parse::<i32>().ok())
            .is_some_and(|v| v > OOM_ADJ);
        if high {
            let _ = fs::write(&adj, OOM_ADJ.to_string());
        }
        // Every thread's children: a process forks from any of its threads.
        if let Ok(tasks) = fs::read_dir(dir.join("task")) {
            for t in tasks.flatten() {
                let kids = fs::read_to_string(t.path().join("children")).unwrap_or_default();
                todo.extend(
                    kids.split_whitespace()
                        .filter_map(|k| k.parse::<u32>().ok()),
                );
            }
        }
    }
}

/// Refresh the allowlisted Anthropic variables in tmux's server environment.
/// Tmux keeps a server-wide snapshot, which otherwise survives shell reloads.
/// Variables an exposed secret set in this cx's session ([`SESSION_SECRETS`]) are
/// left as they are: that value is the session's own and never goes to the server.
pub fn refresh_provider_environment() -> Result<()> {
    const VARS: &[&str] = &[
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_CUSTOM_HEADERS",
        // Antigravity's Vertex routing; not secrets. Its API keys (GEMINI_API_KEY,
        // GOOGLE_API_KEY) never pass here (tmux argv): `cx secrets set gemini.api_key`
        // and "expose to sessions" give them to new sessions instead.
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_GENAI_USE_VERTEXAI",
    ];
    let injected = std::env::var(SESSION_SECRETS).unwrap_or_default();
    // One tmux run for all of them: commands separated by `;` arguments (no shell).
    let mut command = tmux(true)?;
    let mut first = true;
    for name in VARS
        .iter()
        .filter(|name| !injected.split(',').any(|v| v == **name))
    {
        if !std::mem::take(&mut first) {
            command.arg(";");
        }
        command.args(["set-environment", "-g"]);
        match std::env::var(name) {
            Ok(value) => command.arg(*name).arg(tmux_literal(value)),
            Err(_) => command.args(["-u", *name]),
        };
    }
    if first {
        return Ok(());
    }
    command
        .status()
        .context("refreshing managed tmux provider variables")?;
    Ok(())
}
/// An argument tmux takes as it is in a `;`-separated command list: an argument ending
/// in `;` ends a command unless it ends in `\;` (one backslash is then removed).
fn tmux_literal(mut value: String) -> String {
    if value.ends_with(';') {
        value.insert(value.len() - 1, '\\');
    }
    value
}
fn server_responds(attempts: u32) -> Result<bool> {
    for _ in 0..attempts {
        let mut c = tmux(true)?;
        c.args(["show-options", "-g"]);
        if c.output()?.status.success() {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(false)
}
/// True when the named user unit is loaded but neither running nor starting.
fn stale_unit(unit: &str) -> bool {
    let Ok(out) = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "LoadState",
            "-p",
            "ActiveState",
            "--",
            unit,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    unit_is_stale(&String::from_utf8_lossy(&out.stdout))
}
fn unit_is_stale(show: &str) -> bool {
    let field = |key: &str| {
        show.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or("")
    };
    field("LoadState") == "loaded" && matches!(field("ActiveState"), "inactive" | "failed")
}
/// First line of a child's stderr, trimmed to a short printable summary.
fn bounded_stderr(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    line.chars().filter(|c| !c.is_control()).take(200).collect()
}
fn ensure_server() -> Result<()> {
    // An owned server may persist after its last session ends. New binaries
    // must reload its configuration too, rather than reusing old key bindings.
    let mut existing = tmux(true)?;
    existing.args(["show-options", "-g"]);
    if existing.output()?.status.success() {
        return configure_managed();
    }
    let root = state()?;
    let conf = root.join("tmux.conf");
    fs::write(&conf, start_config(managed_config()))?;
    fs::set_permissions(&conf, fs::Permissions::from_mode(0o600))?;
    let sock = socket()?;
    // A foreground tmux server in its own user service cannot inherit the metadata service cgroup.
    let bus = PathBuf::from(format!("/run/user/{}/bus", unsafe { libc::geteuid() }));
    if bus.exists() {
        let unit = format!(
            "cx-tmux-{:x}.service",
            Sha256::digest(sock.as_os_str().as_encoded_bytes())
        );
        let run = Command::new("systemd-run")
            .args([
                "--user",
                "--quiet",
                "--collect",
                &format!("--unit={unit}"),
                "--property=Restart=no",
                // (Not systemd's 200 for user units: see `calm_oom`.)
                &format!("--property=OOMScoreAdjust={OOM_ADJ}"),
            ])
            .arg(tmux_executable())
            .arg("-u")
            .arg("-D")
            .arg("-S")
            .arg(&sock)
            .arg("-f")
            .arg(&conf)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()?;
        // An existing owned service is acceptable if its socket responds.
        if server_responds(40)? {
            return configure_managed();
        }
        // A stopped transient unit stays loaded while any member it owns is
        // alive (pane scopes are PartOf it and may outlive the server), so
        // systemd-run refuses the fixed name. Start that same unit instead.
        if stale_unit(&unit) {
            let start = Command::new("systemctl")
                .args(["--user", "start", "--", &unit])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            if start.success() && server_responds(40)? {
                return configure_managed();
            }
        }
        let detail = bounded_stderr(&run.stderr);
        bail!(
            "persistent tmux user service did not start (systemd-run {}{}); check user-service access",
            run.status,
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        );
    }
    let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if cgroup.contains(".service") {
        bail!("user services unavailable; refusing to put sessions in the helper service cgroup");
    }
    let mut c = tmux(true)?;
    c.arg("-f").arg(conf).arg("start-server");
    output(c)?;
    Ok(())
}
pub fn create(request: &CreateSession) -> Result<Session> {
    create_with_permissions(request, false, None, None)
}
pub fn create_yolo(request: &CreateSession) -> Result<Session> {
    create_with_permissions(request, true, None, None)
}
/// A design-account name as `cdesign` accepts it (`[a-z0-9][a-z0-9_-]*`, at most 32).
pub fn valid_account_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}
/// The `cdesign` wrapper on this device: the helper's PATH, then the usual user places.
fn cdesign_path(home: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain([home.join(".local/bin"), home.join("bin")])
        .map(|d| d.join("cdesign"))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}
/// Claude design accounts on this device (`cdesign`'s logged-in config dirs,
/// `~/.claude-design/<name>/.credentials.json`), sorted, and the one `cdesign` uses by
/// default: the one named in `~/.config/claude/design-account` when it is among them,
/// else the only one when there is exactly one.
/// Empty when `cdesign` isn't installed. Names only; credentials are never read.
pub fn claude_accounts() -> (Vec<String>, Option<String>) {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return (Vec::new(), None);
    };
    claude_accounts_in(&home, cdesign_path(&home).is_some())
}
fn claude_accounts_in(home: &std::path::Path, installed: bool) -> (Vec<String>, Option<String>) {
    if !installed {
        return (Vec::new(), None);
    }
    let mut names: Vec<String> = fs::read_dir(home.join(".claude-design"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| valid_account_name(n))
        .filter(|n| {
            fs::symlink_metadata(
                home.join(".claude-design")
                    .join(n)
                    .join(".credentials.json"),
            )
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        })
        .collect();
    names.sort();
    names.truncate(16);
    let named = fs::read_to_string(home.join(".config/claude/design-account"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let default = match named {
        Some(name) => names.contains(&name).then_some(name),
        None if names.len() == 1 => names.first().cloned(),
        None => None,
    };
    (names, default)
}
/// `AgentHistory`: when each folder last had a conversation of `provider` (seconds
/// since the epoch). Claude only for now: the newest modification time of a
/// `*.jsonl` in the folder's `~/.claude/projects/<folder with every non-alphanumeric
/// character as '-'>`; nothing inside the files is read. `cdesign` accounts share that
/// directory, so one answer covers every account.
pub fn agent_history(
    provider: &str,
    dirs: &[String],
) -> Result<std::collections::BTreeMap<String, u64>> {
    anyhow::ensure!(dirs.len() <= 256, "too many folders");
    let mut out = std::collections::BTreeMap::new();
    if provider != crate::model::CLAUDE.id {
        return Ok(out);
    }
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Ok(out);
    };
    let projects = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
        .join("projects");
    for dir in dirs {
        let path = if dir == "~" {
            home.clone()
        } else {
            match crate::files::decode_path(dir) {
                Ok(p) => p,
                Err(_) => continue,
            }
        };
        let path = fs::canonicalize(&path).unwrap_or(path);
        if let Some(at) = claude_history_at(&projects, &path) {
            out.insert(dir.clone(), at);
        }
    }
    Ok(out)
}
pub(crate) fn claude_project_name(path: &std::path::Path) -> Option<String> {
    let name: String = path
        .to_str()?
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    // Claude shortens long names with a hash cx doesn't reproduce: unknown, not absent.
    (name.len() <= 200).then_some(name)
}
/// The conversation `claude --continue` resumes in `folder`: the newest non-empty
/// `*.jsonl` in its projects directory, by modification time (its file name is the
/// conversation id). None when there is none, or the newest two share a time.
fn claude_latest_conversation(
    projects: &std::path::Path,
    folder: &std::path::Path,
) -> Option<String> {
    let dir = projects.join(claude_project_name(folder)?);
    let mut logs: Vec<(std::time::SystemTime, String)> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .take(4096)
        .filter_map(|e| {
            let path = e.path();
            let id = path
                .extension()
                .filter(|x| *x == "jsonl")
                .and(path.file_stem())?
                .to_str()?
                .to_owned();
            let m = e.metadata().ok().filter(|m| m.is_file() && m.len() > 0)?;
            crate::session_titles::uuid(&id).then_some((m.modified().ok()?, id))
        })
        .collect();
    logs.sort();
    match logs.as_slice() {
        [.., (a, _), (b, _)] if a == b => None,
        [.., (_, id)] => Some(id.clone()),
        [] => None,
    }
}
/// A resume of the last conversation (`--continue`) whose conversation already runs in
/// a cx session here: that session, so the viewer (or `cx claude -r`) attaches it rather
/// than a second copy of the same conversation. Matched only on the exact conversation
/// id (never folder, recency or title). Claude only: which thread Codex's `resume
/// --last` takes is not resolved here, and the agents' own pickers choose after launch.
fn already_open(request: &CreateSession, folder: &std::path::Path) -> Option<Session> {
    if let Some(id) = &request.resume_id {
        return open_conversation(list().ok()?, &request.provider, id);
    }
    if !request.resume || request.resume_pick || request.provider != crate::model::CLAUDE.id {
        return None;
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    let projects = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
        .join("projects");
    let id = claude_latest_conversation(&projects, folder)?;
    open_conversation(list().ok()?, &request.provider, &id)
}
/// The cx session (on the host, not one outside cx) running `provider`'s conversation `id`.
fn open_conversation(sessions: Vec<Session>, provider: &str, id: &str) -> Option<Session> {
    sessions.into_iter().find(|s| {
        !s.external
            && s.container.is_none()
            && s.provider == provider
            && s.conversation.as_deref() == Some(id)
    })
}
fn claude_history_at(projects: &std::path::Path, folder: &std::path::Path) -> Option<u64> {
    let dir = projects.join(claude_project_name(folder)?);
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .take(4096)
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file() && m.len() > 0)
        .filter_map(|m| m.modified().ok())
        .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .max()
}
/// Claude's launch line through `cdesign @account` (it clears the gateway credentials
/// and runs `claude` with that account's claude.ai login). Refused, never downgraded to
/// plain Claude, when the account isn't logged in here.
fn with_claude_account(
    command: &str,
    provider: &str,
    container: Option<&crate::model::ContainerScope>,
    account: &str,
) -> Result<String> {
    anyhow::ensure!(
        provider == crate::model::CLAUDE.id,
        "a design account applies only to Claude"
    );
    anyhow::ensure!(
        container.is_none(),
        "design accounts aren't available inside containers"
    );
    anyhow::ensure!(valid_account_name(account), "invalid design account name");
    anyhow::ensure!(
        claude_accounts().0.iter().any(|a| a == account),
        "design account {account} isn't logged in on this device (run: cdesign @{account} auth login)"
    );
    let rest = command
        .strip_prefix(crate::model::CLAUDE.new[0])
        .context("unexpected Claude launch line")?;
    Ok(format!("cdesign @{account}{rest}"))
}
fn provider_command(provider: &str, yolo: bool, resume: bool, pick: bool) -> Result<String> {
    if !resume && pick {
        bail!("a session picker applies only when resuming");
    }
    if provider == "shell" {
        if resume {
            bail!("resume is available only for Codex or Claude sessions");
        }
        if yolo {
            bail!("YOLO applies only to Codex or Claude sessions");
        }
        return Ok("shell".into());
    }
    let agent = crate::model::agent(provider).context("unsupported launch profile")?;
    // Resume either the most recent session (--last / --continue) or the
    // provider's own interactive picker (codex resume / claude --resume).
    let base = match (resume, pick) {
        (false, _) => agent.new,
        (true, false) => agent.resume_last,
        (true, true) => match agent.resume_pick {
            Some(pick) => pick,
            None => bail!(
                "{}",
                agent
                    .pick_hint
                    .unwrap_or("this agent has no session picker; resume the last session")
            ),
        },
    };
    let mut words = base.to_vec();
    if yolo {
        words.extend(agent.yolo);
    }
    Ok(launch_line(&words))
}
/// Whether an id is safe to hand to an agent's resume flag (`CreateSession::resume_id`):
/// a conversation id's letters, digits, `-` and `_`, nothing a shell reads, and never
/// starting like a flag (`--dangerously-…` is not an id).
pub fn valid_conversation_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
/// Whether an agent's argv resumes exactly `id` (`claude --resume ID`, `codex resume ID`):
/// only an agent's own command line (its program, or the script node runs), never a
/// `grep -r ID` or cx's `--resume-id`.
fn resumes_id<S: AsRef<str>>(args: &[S], id: &str) -> bool {
    let agent = args.iter().take(2).any(|a| {
        let name = a.as_ref().rsplit('/').next().unwrap_or_default();
        name.starts_with("claude") || name.starts_with("codex")
    });
    agent
        && args
            .windows(2)
            .any(|w| matches!(w[0].as_ref(), "--resume" | "-r" | "resume") && w[1].as_ref() == id)
}
/// A process of this user still running `provider`'s conversation `id`, in cx or
/// outside it: a live Claude whose session record (any Claude config's, pid and start
/// time checked) names it now, an agent launched to resume exactly that id (unless its
/// own record says it has moved on), or a Codex holding that rollout open. Its pid. A
/// resume waits for it to end: two agents appending to one conversation corrupt it.
#[cfg(not(target_os = "linux"))]
fn running_conversation(_provider: &str, _id: &str) -> Option<u32> {
    None
}
#[cfg(target_os = "linux")]
fn running_conversation(provider: &str, id: &str) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    // Claude pids with a live record, and the conversation each runs now.
    let mut live: std::collections::HashMap<u32, String> = Default::default();
    for dir in crate::session_titles::claude_session_dirs(&home) {
        for e in fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .take(4096)
        {
            let name = e.file_name();
            let Some(pid) = name
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if let Some(c) = crate::session_titles::claude_live_conversation(&dir, pid) {
                live.insert(pid, c);
            }
        }
    }
    if provider == crate::model::CLAUDE.id {
        if let Some((pid, _)) = live.iter().find(|(_, c)| c.as_str() == id) {
            return Some(*pid);
        }
    }
    let me = std::process::id();
    let uid = unsafe { libc::geteuid() };
    let rollout = format!("-{id}.jsonl");
    for e in fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .take(1 << 16)
    {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        // A Claude's own record says what it runs now (it may have moved on with
        // /clear or /resume since its launch line).
        if pid == me || live.contains_key(&pid) || e.metadata().map_or(true, |m| m.uid() != uid) {
            continue;
        }
        let Some(raw) = read_capped(&e.path().join("cmdline"), 64 << 10) else {
            continue;
        };
        let args: Vec<String> = raw
            .split(|b| *b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        if resumes_id(&args, id) {
            return Some(pid);
        }
        if provider == "codex" && args.iter().take(2).any(|a| a.contains("codex")) {
            let open = fs::read_dir(e.path().join("fd"))
                .into_iter()
                .flatten()
                .flatten()
                .take(4096)
                .filter_map(|f| fs::read_link(f.path()).ok())
                .any(|l| l.to_string_lossy().ends_with(&rollout));
            if open {
                return Some(pid);
            }
        }
    }
    None
}
fn read_capped(p: &std::path::Path, max: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut b = Vec::new();
    fs::File::open(p).ok()?.take(max).read_to_end(&mut b).ok()?;
    Some(b)
}
/// `claude --resume <id>` / `codex resume <id>`: exactly that conversation. Refused for
/// an agent without an exact resume, and for an id that isn't a plain conversation id.
fn exact_resume_command(provider: &str, yolo: bool, id: &str) -> Result<String> {
    anyhow::ensure!(
        valid_conversation_id(id),
        "--resume-id takes a conversation id (letters, digits, '-' and '_'), not {id:?}"
    );
    let agent = crate::model::agent(provider).context("unsupported launch profile")?;
    let base = match agent.resume_pick {
        Some(pick) if provider == crate::model::CLAUDE.id || provider == "codex" => pick,
        _ => bail!("--resume-id applies only to Claude and Codex"),
    };
    let mut words = base.to_vec();
    words.push(id);
    if yolo {
        words.extend(agent.yolo);
    }
    Ok(launch_line(&words))
}
/// Where `resume_id`'s transcript is, for `folder`: Claude's in the folder's project
/// directory (of any Claude config on this device), Codex's rollout (a full id, matched
/// exactly) whose recorded folder is this one. With it, the design account whose own
/// projects folder holds it (a resume must run as that account to find it). An error
/// says why there is nothing to resume.
pub(crate) fn resume_id_transcript(
    provider: &str,
    id: &str,
    folder: &std::path::Path,
) -> Result<(std::path::PathBuf, Option<String>)> {
    anyhow::ensure!(valid_conversation_id(id), "not a conversation id: {id:?}");
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .context("HOME is not set")?;
    if provider == crate::model::CLAUDE.id {
        let name = claude_project_name(folder).context("folder name too long to look up")?;
        let mut roots = vec![(home.join(".claude/projects"), None)];
        if let Some(c) = std::env::var_os("CLAUDE_CONFIG_DIR") {
            roots.insert(0, (std::path::PathBuf::from(c).join("projects"), None));
        }
        if let Ok(rd) = fs::read_dir(home.join(".claude-design")) {
            roots.extend(rd.flatten().take(64).map(|e| {
                let account = e.file_name().to_string_lossy().into_owned();
                (e.path().join("projects"), Some(account))
            }));
        }
        // (A design account linked to the default folder matches the default first.)
        for (r, account) in roots {
            let p = r.join(&name).join(format!("{id}.jsonl"));
            if fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() > 0) {
                return Ok((p, account));
            }
        }
        bail!(
            "no Claude conversation {id} in {} on this device",
            folder.display()
        );
    }
    anyhow::ensure!(
        provider == "codex",
        "--resume-id applies only to Claude and Codex"
    );
    anyhow::ensure!(
        crate::session_titles::uuid(id),
        "a Codex conversation id is its full id (8-4-4-4-12), not {id:?}"
    );
    let sessions = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
        .join("sessions");
    let want = format!("-{id}.jsonl");
    let mut stack = vec![(sessions, 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            seen += 1;
            if seen > 200_000 {
                bail!("too many Codex sessions to look through");
            }
            let p = e.path();
            if depth < 3 && e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push((p, depth + 1));
            } else if p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(&want))
            {
                let cwd = codex_rollout_cwd(&p)
                    .with_context(|| format!("Codex conversation {id} has no recorded folder"))?;
                let same = fs::canonicalize(&cwd)
                    .unwrap_or_else(|_| std::path::PathBuf::from(&cwd))
                    == folder;
                anyhow::ensure!(
                    same,
                    "Codex conversation {id} belongs to {cwd}, not {}",
                    folder.display()
                );
                return Ok((p, None));
            }
        }
    }
    bail!("no Codex conversation {id} on this device")
}
/// A rollout's recorded folder (its first line, `session_meta`).
pub(crate) fn codex_rollout_cwd(p: &std::path::Path) -> Option<String> {
    use std::io::{BufRead, Read};
    let f = fs::File::open(p).ok()?;
    let mut line = Vec::new();
    std::io::BufReader::new(f.take(4 << 20))
        .read_until(b'\n', &mut line)
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&line).ok()?;
    v["payload"]["cwd"].as_str().map(str::to_owned)
}
/// One launch line from agent words.
fn launch_line(words: &[&str]) -> String {
    // The login shell parses this line: a word with anything but plain flag characters
    // (agy's JSON settings) is single-quoted, the same in sh, bash, zsh and fish. Plain
    // words stay bare, so a user's `claude` alias or function still applies.
    words
        .iter()
        .map(|w| {
            if !w.is_empty()
                && w.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,@+".contains(&b))
            {
                (*w).to_owned()
            } else {
                quote(w)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
pub fn create_container(
    request: &CreateSession,
    scope: &crate::model::ContainerScope,
    yolo: bool,
) -> Result<Session> {
    anyhow::ensure!(
        request.directory == scope.folder,
        "Container launch directory does not match the selected scope"
    );
    // Validate unsupported shell permissions/history before any container work.
    provider_command(&request.provider, yolo, request.resume, request.resume)?;
    crate::containers::prepare(scope, &request.provider)?;
    create_with_permissions(request, yolo, Some(scope), None)
}
fn container_run_payload(
    scope: &crate::model::ContainerScope,
    request: &CreateSession,
    yolo: bool,
) -> Result<String> {
    use base64::Engine;
    let value = if request.resume {
        serde_json::json!([scope, request.provider, yolo, true])
    } else {
        serde_json::json!([scope, request.provider, yolo])
    };
    let payload = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&value)?);
    anyhow::ensure!(
        payload.len() < 65536,
        "container launch payload exceeds limit"
    );
    Ok(payload)
}
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct LaunchIntent {
    provider: String,
    resume: bool,
    #[serde(default)]
    resume_pick: bool,
    yolo: bool,
    directory: String,
    container: Option<crate::model::ContainerScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume_id: Option<String>,
}
fn read_launch_record<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.len() <= 65536,
        "unsafe session launch record"
    );
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 65536, "session launch record exceeds limit");
    Ok(serde_json::from_slice(&bytes)?)
}
fn validate_launch_intent(
    root: &std::path::Path,
    name: &str,
    expected: &LaunchIntent,
) -> Result<()> {
    let saved = match read_launch_record::<LaunchIntent>(&root.join(format!("{name}.launch"))) {
        Ok(saved) => saved,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            let original: Session = read_launch_record(&root.join(format!("{name}.json")))?;
            // Old launches never recorded resume selection. Refuse any resumed
            // retry rather than guessing which conversation an old key owns.
            anyhow::ensure!(
                !expected.resume,
                "creation key has no recorded history selection; use a new key"
            );
            LaunchIntent {
                provider: original.provider,
                resume: false,
                resume_pick: false,
                yolo: expected.yolo,
                directory: original.directory,
                container: original.container,
                claude_account: None,
                resume_id: None,
            }
        }
        Err(error) => return Err(error),
    };
    anyhow::ensure!(
        saved == *expected,
        "creation key already belongs to different launch settings; use a new key"
    );
    Ok(())
}
/// Starting a session again that its device's restart ended (`restore`): under the id it
/// had, so what names it (pins, `cx send`, the review board) still finds it.
pub(crate) struct Relaunch<'a> {
    pub id: &'a str,
    /// What its terminal showed, printed before the shell starts; removed once shown.
    pub screen: Option<&'a std::path::Path>,
}
pub(crate) fn relaunch(
    request: &CreateSession,
    yolo: bool,
    container: Option<&crate::model::ContainerScope>,
    again: &Relaunch,
) -> Result<Session> {
    anyhow::ensure!(managed_session_name(again.id), "invalid session id");
    if let Some(scope) = container {
        crate::containers::prepare(scope, &request.provider)?;
    }
    create_with_permissions(request, yolo, container, Some(again))
}
fn create_with_permissions(
    request: &CreateSession,
    yolo: bool,
    container: Option<&crate::model::ContainerScope>,
    again: Option<&Relaunch>,
) -> Result<Session> {
    // CX_CREATE_TIMINGS=1: each phase's milliseconds on stderr (fixtures and diagnosis).
    let timed = std::env::var_os("CX_CREATE_TIMINGS").is_some();
    let mut last = std::time::Instant::now();
    let mut phase = |name: &str| {
        if timed {
            eprintln!("create-phase {name} {}", last.elapsed().as_millis());
        }
        last = std::time::Instant::now();
    };
    let mut agent_command = match &request.resume_id {
        Some(id) => {
            anyhow::ensure!(
                container.is_none(),
                "--resume-id isn't available inside containers"
            );
            anyhow::ensure!(
                request.resume && !request.resume_pick,
                "--resume-id resumes one conversation: not with a picker"
            );
            exact_resume_command(&request.provider, yolo, id)?
        }
        None => provider_command(&request.provider, yolo, request.resume, request.resume_pick)?,
    };
    if let Some(account) = &request.claude_account {
        agent_command = with_claude_account(&agent_command, &request.provider, container, account)?;
    }
    if !request.name.is_empty() {
        anyhow::ensure!(valid_session_name(&request.name), "invalid session name");
        if request.provider == crate::model::CLAUDE.id {
            // Claude's own name for the session: its prompt box, /resume picker and terminal title.
            agent_command.push_str(&format!(" --name {}", quote(&request.name)));
        }
    }
    agent_command.push_str(&model_flags(
        &request.provider,
        request.model.as_deref(),
        request.effort.as_deref(),
    )?);
    if request.key.is_empty() || request.key.len() > 1024 {
        bail!("creation key must be 1–1024 bytes");
    }
    if request.provider != "shell" && crate::model::agent(&request.provider).is_none() {
        bail!("unsupported launch profile");
    }
    let execution_directory = if container.is_some() {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    } else {
        request.directory.clone()
    };
    let directory = fs::canonicalize(crate::files::decode_path(&execution_directory)?)
        .context("execution directory unavailable")?;
    if !directory.is_dir() {
        bail!("execution location is not a directory");
    }
    if container.is_none() {
        if let Some(id) = &request.resume_id {
            let (_, account) = resume_id_transcript(&request.provider, id, &directory)?;
            if let Some(a) = account.filter(|a| request.claude_account.as_ref() != Some(a)) {
                bail!("conversation {id} belongs to design account {a} · resume it with --account {a}");
            }
        }
        if let Some(open) = already_open(request, &directory) {
            return Ok(open);
        }
        if let Some(id) = &request.resume_id {
            if let Some(pid) = running_conversation(&request.provider, id) {
                bail!(
                    "conversation {id} is still running (pid {pid}, not a session cx lists) · adopt it instead, or resume it once it ends"
                );
            }
        }
    }
    let display_name = if request.name.is_empty() {
        if let Some(scope) = container {
            format!("{} · {}", scope.name, request.provider)
        } else {
            let name = default_session_name(&request.provider, &directory.to_string_lossy());
            match &request.claude_account {
                Some(account) => format!("{name} · {account}"),
                None => name,
            }
        }
    } else {
        request.name.clone()
    };
    let root = state()?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.join("sessions.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("session lock unavailable");
    }
    let name = match again {
        Some(a) => a.id.to_string(),
        None => format!("cx-{:x}", Sha256::digest(request.key.as_bytes())),
    };
    phase("lock");
    let launch = LaunchIntent {
        provider: request.provider.clone(),
        resume: request.resume,
        resume_pick: if container.is_some() {
            request.resume
        } else {
            request.resume_pick
        },
        yolo,
        directory: container
            .map(|c| c.folder.clone())
            .unwrap_or_else(|| directory.to_string_lossy().into_owned()),
        container: container.cloned(),
        claude_account: request.claude_account.clone(),
        resume_id: request.resume_id.clone(),
    };
    let mut exists = tmux(true)?;
    exists.args(["has-session", "-t", &format!("={name}")]);
    let permissions_file = root.join(format!("{name}.permissions"));
    let mut running = exists.output()?.status.success();
    if running && again.is_some() {
        // Only its dead pane is left (a failed launch held for its message, or an exit
        // tmux 3.4 has not collected yet, see REAP_NUDGES): it makes way.
        let id = field(true, &name, "#{session_id}")?;
        if snapshot(true)?.iter().any(|s| s.id == id && s.ended()) {
            let mut kill = tmux(true)?;
            kill.args(["kill-session", "-t", &id]);
            running = !kill.output()?.status.success();
        }
    }
    if running {
        anyhow::ensure!(again.is_none(), "{name} is already running");
        let previous = match fs::read_to_string(&permissions_file) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "default".into(),
            Err(error) => return Err(error).context("session permissions unavailable"),
        };
        if previous != if yolo { "yolo" } else { "default" } {
            bail!("creation key already belongs to a different permission mode; use a new key");
        }
        validate_launch_intent(&root, &name, &launch)?;
        let current = inspect(true, &name)?;
        anyhow::ensure!(
            current.container.as_ref() == container,
            "creation key already belongs to a different execution scope; use a new key"
        );
        return Ok(current);
    }
    if again.is_none() && root.join(format!("{name}.json")).exists() {
        bail!("original session has ended; use a new creation key to start replacement work");
    }
    phase("existing-check");
    let shell = launch_shell()?;
    if container.is_none() && request.provider != "shell" {
        // Info's recent probe when it found the provider unchanged; that provider probed
        // again otherwise. A provider gone since then fails in its pane, which stays to
        // show why.
        let probe = launch_probe(&shell, &request.provider);
        if !probe.available(&request.provider) {
            bail!(
                "{} is not launchable on this execution device: `{}` was not found by its \
                 login shell ({shell}) nor in ~/.local/bin; install it, or add its folder to \
                 that shell's login PATH",
                request.provider,
                crate::model::agent(&request.provider).map_or("?", |a| a.exe)
            );
        }
        // Installed outside the login PATH: run that file, not the bare name.
        if let (Some(path), Some(agent)) = (
            probe.direct.get(&request.provider),
            crate::model::agent(&request.provider),
        ) {
            if let Some(rest) = agent_command.strip_prefix(agent.exe) {
                if rest.is_empty() || rest.starts_with(' ') {
                    agent_command = format!("{}{rest}", quote(path));
                }
            }
        }
        if request.provider == "codex" && probe.codex_no_daemon {
            agent_command.push_str(" --no-daemon --config 'tui.terminal_title=[\"thread-name\"]'");
        }
    }
    phase("provider-check");
    // Secrets marked "expose to sessions" go only to sessions this device's own viewer or CLI starts, never one a
    // helper starts for another device, and not into containers.
    let exposed =
        if container.is_none() && !SERVING_HELPER.load(std::sync::atomic::Ordering::Relaxed) {
            crate::secrets::Secrets::open()?.session_specs()?
        } else {
            Vec::new()
        };
    phase("secrets");
    ensure_server()?;
    phase("server");
    refresh_provider_environment()?;
    let (host, account, boot_id) = identity();
    phase("environment");
    let pending = Session {
        terminal: None,
        id: name.clone(),
        name: display_name.clone(),
        named: false,
        directory: container
            .map(|s| s.folder.clone())
            .unwrap_or_else(|| directory.to_string_lossy().into_owned()),
        provider: request.provider.clone(),
        host,
        account,
        pid: 0,
        started: String::new(),
        boot_id,
        external: false,
        socket: Some(socket()?.to_string_lossy().into_owned()),
        launcher: Some(shell.clone()),
        process: None,
        activity: None,
        agent_tasks: vec![],
        idle_seconds: None,
        conversation: None,
        pinned_at: None,
        origin: None,
        container: container.cloned(),
        successor: None,
        replaces: None,
        name_from: None,
        generation: None,
        switched: false,
    };
    if again.is_some() {
        // The records of its terminal before the restart, which is gone (no such tmux
        // session, checked under this lock).
        for ext in ["json", "launch", "permissions", "adopt"] {
            match fs::remove_file(root.join(format!("{name}.{ext}"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
    }
    // Persist intent before starting: an interrupted helper response must never lose the launcher identity.
    // No fsync for these records: they describe a running terminal only, and no terminal outlives
    // a power loss; a crashed or killed process loses nothing it wrote.
    let mut intent = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(root.join(format!("{name}.json")))?;
    intent.write_all(&serde_json::to_vec(&pending)?)?;
    let mut launch_file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(format!("{name}.launch")))?;
    launch_file.write_all(&serde_json::to_vec(&launch)?)?;
    let mut permissions = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(permissions_file)?;
    permissions.write_all(if yolo { b"yolo" } else { b"default" })?;
    phase("intent");
    // A single safely quoted shell-command works on tmux 2.7 as well as newer
    // versions; multi-argument new-session and -e were added later.
    let mut launcher = vec![shell.clone()];
    if std::path::Path::new(&shell)
        .file_name()
        .is_some_and(|name| name == "fish")
    {
        launcher.extend([
            "--init-command".into(),
            format!("{FISH_VIEWER_PALETTE}; {FISH_COMMAND_LABEL}"),
        ]);
    }
    launcher.extend(["-l".into()]);
    if request.provider != "shell" {
        launcher.extend(["-i".into(), "-c".into(), agent_command]);
    }
    if let Some(scope) = container {
        let payload = container_run_payload(scope, request, yolo)?;
        launcher = vec![
            crate::self_exe()?.to_str().context("cx path")?.into(),
            "container-run".into(),
            payload,
        ];
    }
    // `cx secrets get --dir STATE VAR=NAME... --exec --` reads the values in the pane and execs the launcher with them in its
    // environment: argv and tmux (options, environment) only ever see names, and the server keeps nothing.
    let mut marker = String::new();
    if !exposed.is_empty() {
        let vars: Vec<&str> = exposed
            .iter()
            .filter_map(|spec| spec.split_once('=').map(|(var, _)| var))
            .collect();
        marker = format!("{SESSION_SECRETS}={} ", quote(&vars.join(",")));
        let mut wrapped = vec![
            crate::self_exe()?.to_str().context("cx path")?.into(),
            "secrets".into(),
            "get".into(),
            "--dir".into(),
            root.to_str().context("state path is not UTF-8")?.into(),
        ];
        wrapped.extend(exposed);
        wrapped.extend(["--exec".into(), "--".into()]);
        wrapped.append(&mut launcher);
        launcher = wrapped;
    }
    let title_tracking = container.is_none()
        && request.provider == "codex"
        && launcher
            .iter()
            .any(|arg| arg.contains("tui.terminal_title="));
    // opencode: mouse capture on for this session (an inline cli.json layer, merged over
    // the user's file per opencode's docs), so the wheel scrolls its transcript in-app.
    // No secret; the same string every time.
    let agent_env = if container.is_none() && request.provider == crate::model::OPENCODE.id {
        format!("OPENCODE_CLI_CONFIG_CONTENT={} ", quote(OPENCODE_MOUSE))
    } else {
        String::new()
    };
    let shown = match again.and_then(|a| a.screen) {
        Some(p) => {
            let p = quote(p.to_str().context("state path is not UTF-8")?);
            format!("cat {p} 2>/dev/null; rm -f {p}; ")
        }
        None => String::new(),
    };
    let command = format!(
        "{shown}{}exec env {}{agent_env}{marker}CX_VIEWER_THEME=1 CX_TMUX_BIN={} CX_MANAGED_SOCKET={} CX_MANAGED_SESSION={} {}",
        if title_tracking { "printf '\\033]0;CX awaiting native title\\007'; " } else { "" },
        if title_tracking { "CX_CODEX_TITLE=thread-name-v1 " } else { "" },
        quote(
            tmux_executable()
                .to_str()
                .context("tmux path is not UTF-8")?
        ),
        quote(socket()?.to_str().context("socket path is not UTF-8")?),
        quote(&name),
        launcher
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut c = tmux(true)?;
    c.args(["new-session", "-d", "-s", &name, "-n", "work", "-c"])
        .arg(directory)
        .arg(command);
    if request.provider != "shell" && tmux_at_least(3, 3) {
        // The viewer attaches while the terminal starts. An agent launch that fails (a
        // provider gone since Info's probe, a broken shell setup) keeps its pane, saying so with
        // its status (tmux may drop a dying pane's last output), for STARTUP_GRACE; then
        // tmux removes it. A program still running by then ends as usual. (`##` defers
        // the format to the timer; `-q`: a session stopped before it is no error, which
        // tmux 3.4 showed over the next session attached.) Only a launch failure is held
        // (126: not executable, 127: not found): an agent quit early with another status
        // ends its pane at once, so the viewer returns to cx.
        let window = format!("={name}:work");
        c.args([";", "set-option", "-w", "-t", &window, "remain-on-exit", "failed"])
            .args([";", "set-option", "-w", "-t", &window, "remain-on-exit-format"])
            .arg(STARTUP_FAILED)
            .args([";", "set-hook", "-w", "-t", &window, "pane-died"])
            .arg(LAUNCH_FAILURE_ONLY)
            .args([";", "run-shell", "-b", "-d", STARTUP_GRACE, "-C"])
            .arg(format!(
                "if-shell -F -t {window} '##{{pane_dead}}' 'kill-session -t ={name}' 'set-option -q -w -t {window} remain-on-exit off'"
            ));
        // While held, tmux waits for the pane's exit status before deciding, and tmux 3.4
        // can miss that SIGCHLD: the quit agent stays a zombie and the viewer sits on a
        // blank pane for the whole grace. Each no-op job's exit is a new SIGCHLD, whose
        // handler reaps every exited child, so the pane closes (or is held) within 2 s.
        for delay in REAP_NUDGES {
            c.args([";", "run-shell", "-b", "-d", delay, "true"]);
        }
    }
    output(c)?;
    phase("new-session");
    // A terminal that already ended (and tmux removed) is not "unavailable".
    let gone = || {
        tmux(true).is_ok_and(|mut exists| {
            exists.args(["has-session", "-t", &format!("={name}")]);
            exists.output().is_ok_and(|o| !o.status.success())
        })
    };
    let mut session = match inspect(true, &name) {
        Ok(session) => session,
        Err(error) => {
            // Ended before the reply: no viewer will show its pane, so say how it ended.
            let read =
                || field(true, &name, "#{pane_dead} #{pane_dead_status}").unwrap_or_default();
            let mut ended = read();
            if ended.trim() == "1" {
                // Dead but its status unknown: tmux missed the SIGCHLD (see REAP_NUDGES).
                // A job's exit reaps it; a quit that is not a launch failure then goes.
                let mut nudge = tmux(true)?;
                nudge.args(["run-shell", "true"]);
                let _ = output(nudge);
                ended = read();
                if ended.is_empty() {
                    bail!("terminal exited during startup");
                }
            }
            if let Some(status) = ended.strip_prefix("1 ") {
                let mut kill = tmux(true)?;
                kill.args(["kill-session", "-t", &format!("={name}")]);
                let _ = output(kill);
                bail!("terminal exited during startup (status {status})");
            }
            if gone() {
                bail!("terminal exited during startup");
            }
            return Err(error.context("terminal unavailable during startup"));
        }
    };
    phase("inspect");
    session.name = display_name;
    session.provider = request.provider.clone();
    write_record(&root, &name, &session)?;
    if let Err(error) = set_managed_status(&session, viewer_ascii()) {
        if gone() {
            bail!("terminal exited during startup");
        }
        return Err(error.context("terminal unavailable during startup"));
    }
    phase("record");
    // The folder-trust question is answered here, on the device, for every viewer.
    crate::trust_answer::spawn(&session);
    Ok(session)
}
/// opencode's inline cli config for cx's sessions (`OPENCODE_CLI_CONFIG_CONTENT`).
const OPENCODE_MOUSE: &str = r#"{"mouse":true}"#;
/// Seconds a launch that failed keeps its pane on screen (tmux 3.3+), and what it says.
const STARTUP_GRACE: &str = "30";
/// Seconds into STARTUP_GRACE at which the server runs a no-op job (see `create`).
const REAP_NUDGES: [&str; 15] = [
    "1", "3", "5", "7", "9", "11", "13", "15", "17", "19", "21", "23", "25", "27", "29",
];
const STARTUP_FAILED: &str = "cx: the launch failed (exit status #{pane_dead_status}#{?#{==:#{pane_dead_status},127},: command not found,}). Detach to go back.";

// Codex uses ANSI bright-black (index8) for prompt/answer backgrounds when
// terminal background discovery is unavailable. User palettes may make that an
// accent colour. Scope a neutral fallback to our pane, never the user's terminal.
fn restore_codex_contrast(session: &Session) -> Result<()> {
    if session.external {
        return Ok(());
    }
    let pane = field(true, &session.id, "#{pane_id}")?;
    let mut query = tmux(true)?;
    query.args(["show-options", "-p", "-qv", "-t", &pane, "@cx_codex_dim_bg"]);
    let owned = output(query)?.trim().to_owned();
    let mut query = tmux(true)?;
    query.args([
        "show-options",
        "-p",
        "-A",
        "-qv",
        "-t",
        &pane,
        "pane-colours[8]",
    ]);
    let current = output(query)?.trim().to_owned();
    if session.provider == "codex" {
        if !current.is_empty() && current != owned {
            return Ok(());
        }
        let theme = field(true, &session.id, "#{client_theme}").unwrap_or_default();
        let neutral = if theme.trim() == "light" {
            "#e4e4e4"
        } else {
            "#303030"
        };
        let mut set = tmux(true)?;
        set.args([
            "set-option",
            "-p",
            "-t",
            &pane,
            "pane-colours[8]",
            neutral,
            ";",
            "set-option",
            "-p",
            "-t",
            &pane,
            "@cx_codex_dim_bg",
            neutral,
        ]);
        output(set)?;
    } else if !owned.is_empty() {
        let mut clear = tmux(true)?;
        if current == owned {
            clear.args(["set-option", "-pu", "-t", &pane, "pane-colours[8]", ";"]);
        }
        clear.args(["set-option", "-pu", "-t", &pane, "@cx_codex_dim_bg"]);
        output(clear)?;
    }
    Ok(())
}

fn restore_managed_style(session: &Session) -> Result<()> {
    // Match the private server's terminal defaults, including transparency.
    // Also clear opaque per-window overrides left by older CX versions.
    for option in ["window-style", "window-active-style"] {
        let mut query = tmux(true)?;
        // `-w`: these are window options; tmux < 3.0 rejects them without it.
        query.args(["show-options", "-g", "-w", "-v", option]);
        let style = output(query)?;
        let mut command = tmux(true)?;
        command.args(["set-option", "-w", "-t", &session.id, option, style.trim()]);
        output(command)?;
    }
    Ok(())
}

/// Unicode glyphs are safe: no CX_ASCII, no dumb or console TERM, and a UTF-8
/// locale. LC_ALL > LC_CTYPE > LANG; the first non-empty one decides. With no
/// locale at all (common under systemd/ssh), assume UTF-8: every terminal cx
/// targets is UTF-8, and an explicit `C`/`POSIX` still selects ASCII.
pub(crate) fn unicode_from(env: &dyn Fn(&str) -> Option<String>) -> bool {
    let term = env("TERM").unwrap_or_default().to_ascii_lowercase();
    let locale_utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|k| env(k).filter(|v| !v.is_empty()))
        .map(|v| {
            let v = v.to_ascii_lowercase();
            v.contains("utf-8") || v.contains("utf8")
        })
        .unwrap_or(true);
    env("CX_ASCII").is_none() && term != "dumb" && term != "linux" && locale_utf8
}
/// This process's terminal needs ASCII glyphs (the managed tmux status and
/// the attach payload). Environment only, never a terminal probe; the UI's
/// capability detection applies the same rule.
pub(crate) fn viewer_ascii() -> bool {
    !unicode_from(&|k| std::env::var(k).ok())
}

fn set_managed_status(session: &Session, ascii: bool) -> Result<()> {
    let safe = |value: &str| {
        value
            .chars()
            .filter(|c| {
                !c.is_control()
                    && *c != '#'
                    && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(50)
            .collect::<String>()
    };
    // The title sits beside the detach chip (status-left/window cell); the
    // right side names the host and the detach key. An ASCII viewer gets
    // ASCII glyphs in the chip and separators. One tmux command list.
    let status = format!(
        "{}@{}{}Ctrl+\\ detach",
        safe(&session.account),
        safe(&session.host),
        if ascii { " | " } else { " · " }
    );
    let title = safe(&session.name);
    let mut command = tmux(true)?;
    command.args([
        "set-option",
        "-t",
        &session.id,
        "status-right",
        &status,
        ";",
        // Read by the status line as `cx · <title>` next to the detach chip.
        "set-option",
        "-t",
        &session.id,
        "@cx_title",
        &title,
        ";",
        "set-option",
        "-t",
        &session.id,
        "@cx_ascii",
        if ascii { "1" } else { "0" },
    ]);
    output(command)?;
    Ok(())
}
// The foreground agent that takes a stale-policy wheel as SGR mouse bytes: one whose
// table row says it parses them then (`Agent::sgr_wheel_fallback`, Codex only today).
// Codex can spawn an editor in its own foreground process group. A provider
// ancestor is not enough: another process on this PTY must retain input.
// Conservatively reject same-group children even with redirected stdin; they
// may open /dev/tty independently.
pub(crate) fn wheel_owner(pane: u32) -> Option<ProcessIdentity> {
    let (provider, identity) = foreground_provider(pane)?;
    if !crate::model::agent(provider).is_some_and(|a| a.sgr_wheel_fallback) {
        return None;
    }
    let (_, terminal, foreground) = terminal_group(pane)?;
    let mut queue = std::collections::VecDeque::from([(pane, 0)]);
    let mut parents = std::collections::HashMap::new();
    let mut readers = Vec::new();
    let mut visited = 0;
    let mut seen = std::collections::HashSet::new();
    let mut tasks = 0;
    while let Some((pid, depth)) = queue.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        visited += 1;
        if visited > 64 || depth > 6 {
            return None;
        }
        if pid != pane
            && terminal_group(pid)
                .is_some_and(|(group, tty, _)| group == foreground && tty == terminal)
            && running_provider(pid) != Some(provider)
        {
            readers.push(pid);
        }
        // /task/PID/children lists only leader-spawned children. Editors may
        // be created by a worker thread, so inspect all bounded task lists.
        use std::io::Read;
        for task in fs::read_dir(format!("/proc/{pid}/task")).ok()? {
            tasks += 1;
            if tasks > 256 {
                return None;
            }
            let mut children = String::new();
            fs::File::open(task.ok()?.path().join("children"))
                .ok()?
                .take(8193)
                .read_to_string(&mut children)
                .ok()?;
            if children.len() > 8192 {
                return None;
            }
            for child in children.split_whitespace() {
                let child = child.parse().ok()?;
                parents.insert(child, pid);
                queue.push_back((child, depth + 1));
                if queue.len() > 64 {
                    return None;
                }
            }
        }
    }
    // Fish/Node launchers waiting above the native provider do not own input.
    let mut ancestors = std::collections::HashSet::new();
    let mut pid = identity.pid;
    while let Some(parent) = parents.get(&pid) {
        ancestors.insert(*parent);
        pid = *parent;
    }
    if readers.iter().any(|pid| !ancestors.contains(pid)) {
        return None;
    }
    Some(identity)
}

/// Wheel fallback belongs only to our managed terminal. Never synthesize prompt
/// history arrows or send mouse input to an unrelated foreground editor/shell.
pub fn native_wheel(pane: &str, direction: &str, x: u16, y: u16, client: u32) -> Result<()> {
    if !pane.starts_with('%')
        || pane.len() > 12
        || !pane[1..].bytes().all(|c| c.is_ascii_digit())
        || pane.len() == 1
        || !matches!(direction, "up" | "down")
    {
        bail!("invalid managed wheel event");
    }
    let mut command = tmux(true)?;
    command.args(["display-message", "-p", "-t", pane,
        "#{session_name} #{pane_pid} #{alternate_on} #{history_size} #{pane_in_mode} #{pane_left} #{pane_top} #{pane_width} #{pane_height} #{mouse_any_flag}"]);
    let snapshot = output(command)?;
    let fields: Vec<_> = snapshot.split_whitespace().collect();
    if fields.len() != 10
        || fields[0].len() != 67
        || !fields[0].starts_with("cx-")
        || !fields[0][3..].bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Ok(());
    }
    // A fallback tmux subprocess must not bypass the originating viewer's
    // read-only/no-resize attachment policy. Detached/stale events are discarded.
    let mut clients = tmux(true)?;
    clients.args([
        "list-clients",
        "-t",
        fields[0],
        "-F",
        "#{client_pid} #{client_readonly}",
    ]);
    if !output(clients)?
        .lines()
        .any(|line| line == format!("{client} 0"))
    {
        return Ok(());
    }
    let pid: u32 = fields[1].parse()?;
    let mode = fields[4] == "1";
    let history: u32 = fields[3].parse()?;
    let container_record = fs::read(state()?.join(format!("{}.json", fields[0])))
        .ok()
        .and_then(|b| serde_json::from_slice::<Session>(&b).ok())
        .filter(|s| !s.external && s.pid == pid && s.id == fields[0]);
    let owner = || {
        wheel_owner(pid).or_else(|| {
            container_record
                .as_ref()
                .and_then(|s| s.container.as_ref())
                .and_then(|scope| crate::containers::wheel_owner(scope, fields[0]))
        })
    };
    let provider = owner();
    if fields[2] == "1" && fields[9] == "0" && provider.is_some() {
        let left: u16 = fields[5].parse()?;
        let top: u16 = fields[6].parse()?;
        let width: u16 = fields[7].parse()?;
        let height: u16 = fields[8].parse()?;
        let (Some(column), Some(row)) = (x.checked_sub(left), y.checked_sub(top)) else {
            return Ok(());
        };
        if column >= width || row >= height {
            return Ok(());
        }
        // Recheck the foreground group and start identity immediately before
        // dispatch. A provider launched inside a shell is still recognized, but
        // suspended Codex and its foreground editors receive no fabricated input.
        if owner().map(|p| (p.pid, p.start_ticks)) != provider.map(|p| (p.pid, p.start_ticks)) {
            return Ok(());
        }
        if mode {
            if history > 0 {
                return Ok(());
            }
            let mut cancel = tmux(true)?;
            cancel.args(["send-keys", "-t", pane, "-X", "cancel"]);
            output(cancel)?;
        }
        let event = format!(
            "\x1b[<{};{};{}M",
            if direction == "up" { 64 } else { 65 },
            column + 1,
            row + 1
        );
        let mut send = tmux(true)?;
        send.args(["send-keys", "-t", pane, "-l", &event]);
        output(send)?;
    } else if direction == "up" && history > 0 && !mode {
        let mut copy = tmux(true)?;
        copy.args([
            "copy-mode",
            "-e",
            "-t",
            pane,
            ";",
            "send-keys",
            "-t",
            pane,
            "-X",
            "scroll-up",
        ]);
        output(copy)?;
    }
    Ok(())
}

pub fn refresh_managed_status(id: &str) -> Result<()> {
    refresh_managed_status_as(id, viewer_ascii())
}
/// `ascii` comes from the viewer: over SSH only TERM reaches the host, so a
/// remote attach carries the viewer's CX_ASCII in its payload.
fn refresh_managed_status_as(id: &str, ascii: bool) -> Result<()> {
    let id = id.strip_prefix('=').unwrap_or(id);
    if !managed_target_name(id) {
        bail!("invalid managed session identity");
    }
    let session = inspect(true, id)?;
    restore_managed_style(&session)?;
    // Older tmux builds may lack pane-colours; optional styling must not
    // prevent reaching a working terminal.
    let _ = restore_codex_contrast(&session);
    set_managed_status(&session, ascii)
}

/// A model id or effort level as a plain shell word: `claude-opus-5-5`, `opus`,
/// `claude-sonnet-5-5[1m]`, `gpt-5.5-codex`, `high`. Anything else is refused, not quoted.
pub fn valid_model_word(word: &str) -> bool {
    (1..=80).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:[]/".contains(&b))
}

/// The per-session model and effort flags for an agent's launch line (empty when neither is
/// given). Only Claude and Codex take them; a session's own flags never touch its settings.
fn model_flags(provider: &str, model: Option<&str>, effort: Option<&str>) -> Result<String> {
    if model.is_none() && effort.is_none() {
        return Ok(String::new());
    }
    for word in model.iter().chain(effort.iter()) {
        anyhow::ensure!(valid_model_word(word), "invalid model or effort: {word:?}");
    }
    let mut flags = String::new();
    match provider {
        "claude" => {
            if let Some(m) = model {
                flags.push_str(&format!(" --model {}", quote(m)));
            }
            if let Some(e) = effort {
                flags.push_str(&format!(" --effort {}", quote(e)));
            }
        }
        "codex" => {
            if let Some(m) = model {
                flags.push_str(&format!(" -m {}", quote(m)));
            }
            if let Some(e) = effort {
                flags.push_str(&format!(
                    " -c {}",
                    quote(&format!("model_reasoning_effort={e}"))
                ));
            }
        }
        _ => bail!("--model and --effort apply only to Claude and Codex"),
    }
    Ok(flags)
}

/// A session name a person or agent gave (`cx claude --name`): 1-64 characters, no control
/// characters or quotes, so it reads the same in every list and passes through a shell word.
pub fn valid_session_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=64).contains(&n)
        && !name
            .chars()
            .any(|c| c.is_control() || c == '\'' || c == '"' || c == '`')
}
/// `quote`, leaving a plain word as it is (to show, not to run).
pub(crate) fn quote_plain(s: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-+/=:,@%".contains(&b);
    if !s.is_empty() && s.bytes().all(plain) {
        s.into()
    } else {
        quote(s)
    }
}
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
const ATTACH_PAYLOAD_LIMIT: usize = 32768;
const ATTACH_REFUSED: &str = "Session changed or ended; refresh before attaching";
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckedAttach {
    session: Session,
    observe: bool,
    #[serde(default)]
    guard: Option<String>,
    /// The viewer's ASCII switch. Omitted when false so older helpers, which
    /// deny unknown fields, still accept ordinary payloads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ascii: bool,
}
fn attach_payload(request: &CheckedAttach) -> Result<String> {
    use base64::Engine;
    let payload = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(request)?);
    anyhow::ensure!(
        payload.len() <= ATTACH_PAYLOAD_LIMIT,
        "attachment metadata exceeds limit"
    );
    Ok(payload)
}
fn parse_attach_payload(payload: &str) -> Result<CheckedAttach> {
    use base64::Engine;
    anyhow::ensure!(
        payload.len() <= ATTACH_PAYLOAD_LIMIT,
        "attachment metadata exceeds limit"
    );
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .context("invalid attachment metadata")?;
    let request: CheckedAttach =
        serde_json::from_slice(&bytes).context("invalid attachment metadata")?;
    let terminal = request
        .session
        .terminal
        .as_ref()
        .context("terminal identity unavailable")?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    anyhow::ensure!(
        terminal.server_pid > 0
            && digits(&terminal.server_start)
            && digits(&terminal.created)
            && terminal.session_id.strip_prefix('$').is_some_and(digits)
            && !request.session.boot_id.is_empty(),
        "invalid terminal identity"
    );
    if request.session.external {
        anyhow::ensure!(
            request.session.id == terminal.session_id,
            "invalid external terminal identity"
        );
    } else {
        anyhow::ensure!(
            managed_target_name(&request.session.id),
            "invalid managed terminal identity"
        );
    }
    if let Some(token) = &request.guard {
        anyhow::ensure!(valid_attach_guard(token), "invalid attachment guard");
    }
    Ok(request)
}
fn valid_attach_guard(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}
fn attach_guard_path(token: &str) -> Result<PathBuf> {
    anyhow::ensure!(valid_attach_guard(token), "invalid attachment guard");
    Ok(state()?.join(format!("attach-guard-{token}")))
}
struct AttachGuard {
    token: String,
    path: PathBuf,
    file: fs::File,
}
impl AttachGuard {
    fn new() -> Result<Self> {
        use std::io::Read;
        let mut random = [0u8; 32];
        fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let token: String = random.iter().map(|v| format!("{v:02x}")).collect();
        let path = attach_guard_path(&token)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        Ok(Self { token, path, file })
    }
    fn passed(&mut self) -> Result<bool> {
        use std::io::{Read, Seek, SeekFrom};
        // (The predicate removes the name once it has written its verdict.)
        validate_attach_guard_meta(&self.file, 0..=1)?;
        self.file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        (&mut self.file).take(3).read_to_end(&mut bytes)?;
        Ok(bytes == b"ok")
    }
}
impl Drop for AttachGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
fn validate_attach_guard_file(file: &fs::File) -> Result<()> {
    validate_attach_guard_meta(file, 1..=1)
}
fn validate_attach_guard_meta(file: &fs::File, links: std::ops::RangeInclusive<u64>) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o777 == 0o600
            && links.contains(&metadata.nlink())
            && metadata.len() <= 2,
        "invalid attachment guard file"
    );
    Ok(())
}
fn verify_attach_generation(
    request: &CheckedAttach,
    server_pid: u32,
    session_id: &str,
    created: &str,
) -> Result<()> {
    let expected = request
        .session
        .terminal
        .as_ref()
        .context("terminal identity unavailable")?;
    anyhow::ensure!(
        server_pid == expected.server_pid
            && session_id == expected.session_id
            && created == expected.created
            && identity().2 == request.session.boot_id
            && process_start_ticks(server_pid).as_ref() == Some(&expected.server_start),
        ATTACH_REFUSED
    );
    Ok(())
}
/// Called only by the synchronous if-shell predicate on the attaching connection.
pub fn native_attach_check(
    payload: &str,
    server_pid: u32,
    session_id: &str,
    created: &str,
) -> Result<()> {
    let request = parse_attach_payload(payload)?;
    verify_attach_generation(&request, server_pid, session_id, created)?;
    let token = request
        .guard
        .as_deref()
        .context("attachment guard unavailable")?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(attach_guard_path(token)?)?;
    validate_attach_guard_file(&file)?;
    anyhow::ensure!(
        file.metadata()?.len() == 0,
        "attachment guard already consumed"
    );
    file.write_all(b"ok")?;
    file.sync_all()?;
    // Its owner reads the verdict through the descriptor it holds, so the name can go
    // now: an attach can last days and its process can die without unwinding (a closed
    // terminal's watchdog `_exit`, SIGHUP over ssh), which used to leave the file behind.
    let _ = fs::remove_file(attach_guard_path(token)?);
    Ok(())
}
/// Stale attachment leftovers in the state dir: `attach-guard-<64 hex>` files (and
/// v0.2.0's `attach-ticket-<hex>`) older than an hour that no process holds open. Only
/// where /proc tells which files are open; nothing else is ever touched.
pub fn sweep_attach_leftovers() {
    use std::os::unix::fs::MetadataExt;
    const BOUND: Duration = Duration::from_secs(3600);
    let Ok(dir) = state().and_then(|d| Ok(d.canonicalize()?)) else {
        return;
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let hex = |h: &str| !h.is_empty() && h.len() <= 64 && h.bytes().all(|b| b.is_ascii_hexdigit());
    let stale: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let ours = name
                .strip_prefix("attach-guard-")
                .is_some_and(valid_attach_guard)
                || name.strip_prefix("attach-ticket-").is_some_and(hex);
            // (DirEntry metadata does not follow a symlink.)
            ours && e.metadata().is_ok_and(|m| {
                m.is_file()
                    && m.uid() == unsafe { libc::geteuid() }
                    && m.modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > BOUND)
            })
        })
        .map(|e| e.path())
        .collect();
    if stale.is_empty() {
        return;
    }
    // A live owner holds its guard open.
    let Ok(procs) = fs::read_dir("/proc") else {
        return;
    };
    let mut open = std::collections::HashSet::new();
    for p in procs.flatten() {
        if !p
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        for fd in fs::read_dir(p.path().join("fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(target) = fs::read_link(fd.path()) {
                if target.starts_with(&dir) {
                    open.insert(target);
                }
            }
        }
    }
    for path in stale.iter().filter(|p| !open.contains(*p)) {
        let _ = fs::remove_file(path);
    }
}
fn attach_predicate(executable: &std::path::Path, payload: &str) -> Result<String> {
    // if-shell inherits the server's environment, which may predate this
    // viewer's HOME/XDG settings. Pin only this predicate's state location.
    let root = state()?.canonicalize()?;
    let parent = root.parent().context("state parent unavailable")?;
    let format_quote = |value: &str| quote(value).replace('#', "##");
    Ok(format!(
        "XDG_STATE_HOME={} {} native-attach-check {} '#{{pid}}' '#{{session_id}}' '#{{session_created}}'",
        format_quote(parent.to_str().context("state path is not UTF-8")?),
        format_quote(executable.to_str().context("helper path is not UTF-8")?),
        quote(payload)
    ))
}
/// `cx native-attach-checked`: a terminal found gone exits with GONE_EXIT, the one
/// status a viewer reads as "ended" (every other failure exits 1, as older helpers
/// do for everything).
pub fn native_attach_checked(payload: &str) -> Result<()> {
    match checked_attach(payload) {
        Err(e) if e.is::<Gone>() => {
            eprintln!("cx: {e}");
            std::process::exit(GONE_EXIT)
        }
        result => result,
    }
}
/// The checked attach on this host; a failure is Gone only on evidence that the
/// terminal no longer exists (`terminal_gone`).
fn checked_attach(payload: &str) -> Result<()> {
    let request = parse_attach_payload(payload)?;
    checked_attach_request(parse_attach_payload(payload)?).map_err(|e| {
        if terminal_gone(&request) {
            Gone.into()
        } else {
            e
        }
    })
}
/// Evidence that the terminal a checked attach names is gone: the device restarted,
/// its tmux server exited or was replaced, or that server answers without it.
fn terminal_gone(request: &CheckedAttach) -> bool {
    let Some(t) = &request.session.terminal else {
        return false;
    };
    if identity().2 != request.session.boot_id
        || process_start_ticks(t.server_pid).as_ref() != Some(&t.server_start)
    {
        return true;
    }
    snapshot(!request.session.external).is_ok_and(|rows| {
        rows.iter().any(|r| r.server_pid == t.server_pid)
            && !rows.iter().any(|r| {
                r.server_pid == t.server_pid && r.id == t.session_id && r.created == t.created
            })
    })
}
fn checked_attach_request(mut request: CheckedAttach) -> Result<()> {
    anyhow::ensure!(request.guard.is_none(), "attachment guard is internal");
    let expected = request
        .session
        .terminal
        .clone()
        .context("terminal identity unavailable")?;
    verify_attach_generation(
        &request,
        expected.server_pid,
        &expected.session_id,
        &expected.created,
    )?;
    let mut guard = AttachGuard::new()?;
    request.guard = Some(guard.token.clone());
    let predicate_payload = attach_payload(&request)?;
    let ascii = request.ascii || viewer_ascii();
    if !request.session.external && !control::ticket_valid(&request.session, ascii) {
        if !control::configured(expected.server_pid, &expected.server_start) {
            configure_managed()?;
        }
        refresh_managed_status_as(&request.session.id, ascii)?;
    }
    if !request.session.external {
        // A focus attach lands live rather than in leftover copy-mode; a
        // read-only watch keeps the scrollback view. Best effort.
        if !request.observe {
            exit_copy_mode(&request.session.id);
        }
    }
    let executable = crate::self_exe()?;
    let predicate = attach_predicate(&executable, &predicate_payload)?;
    // All interpolated target components are validated numeric values. The
    // guard runs on this connection's server; never reconnect after checking it.
    let attach = format!(
        "attach-session -t {}{}",
        quote(&expected.session_id),
        if request.observe {
            " -r -f ignore-size"
        } else {
            ""
        }
    );
    let mut command = tmux(!request.session.external)?;
    if let Some(terminal) = attach_terminal()? {
        command.env("TERM", terminal);
    }
    command.args([
        "if-shell",
        "-t",
        &expected.session_id,
        &predicate,
        &attach,
        &format!("display-message -p {}", quote(ATTACH_REFUSED)),
    ]);
    let status = command
        .status()
        .context("checked terminal attachment failed")?;
    anyhow::ensure!(status.success() && guard.passed()?, ATTACH_REFUSED);
    Ok(())
}
/// Scrolling the wheel puts the pane in tmux copy-mode, which persists across
/// detach. Re-attaching then lands in that read-only scrollback view, which
/// swallows input until it is cancelled — so a focus attach looks like it opened
/// read-only until a key dismisses the mode. Cancel it first so focus lands live.
/// Read-only watches keep the mode. A no-op when the pane is not in a mode or the
/// id is not a managed session; failures never block the attach.
pub fn exit_copy_mode(id: &str) {
    let id = id.strip_prefix('=').unwrap_or(id);
    if !managed_target_name(id) && !valid_pane_name(id) {
        return;
    }
    // One tmux command: the mode test runs inside the server.
    let cancel = format!("send-keys -t {id} -X cancel");
    let args = ["if-shell", "-F", "-t", id, "#{pane_in_mode}", &cancel];
    if let Some(client) = control::running() {
        let _ = client.run(&args);
    } else if let Ok(mut c) = tmux(true) {
        c.args(args);
        let _ = output(c);
    }
}
pub fn attach(device: &Device, session: &Session, observe: bool) -> Result<()> {
    match attach_command(device, session, observe)? {
        Some(mut c) => attach_ended(
            device,
            c.status().context("native terminal attachment failed")?,
        ),
        None => attach_terminal_session(device, session, observe),
    }
}
/// A remote attach whose SSH connection dropped, as opposed to a detach or the
/// session's end (exit 0) or a refusal by the device (its own nonzero exit): the
/// viewer reconnects instead of returning to the hub.
#[derive(Debug)]
pub struct Dropped;
impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection lost")
    }
}
impl std::error::Error for Dropped {}
/// The device's checked attach found the terminal gone (ended, or its server
/// replaced or restarted): the viewer drops its tile. Never for any other failure.
#[derive(Debug)]
pub struct Gone;
impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(ATTACH_REFUSED)
    }
}
impl std::error::Error for Gone {}
/// `cx native-attach-checked`'s exit status for Gone.
pub const GONE_EXIT: i32 = 86;
/// ssh's own failure status (255: connection lost, reset or timed out, or the remote
/// cx killed) or the ssh client killed by a signal. Never for a local attach.
fn dropped(device: &Device, status: std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    device.target.is_some() && (status.code() == Some(255) || status.signal().is_some())
}
/// Where an attach's ssh writes its own messages instead of the terminal: when a link
/// drops, ssh prints "Connection to … closed by remote host." (at every LogLevel) over
/// the session's last screen while cx's reconnect shows. Prompts (passwords, host
/// keys) use the tty, not this. One file in cx's private state, replaced per attach.
const ATTACH_SSH_LOG: &str = "attach-ssh.log";
fn quiet_attach_ssh(c: &mut Command) {
    if let Ok(f) = state().and_then(|root| Ok(fs::File::create(root.join(ATTACH_SSH_LOG))?)) {
        c.stderr(f);
    }
}
/// The last thing the attach's ssh said (for a failure that is not a drop), bounded
/// and made safe to show.
fn attach_ssh_said() -> Option<String> {
    let text = fs::read(crate::store::state_dir().join(ATTACH_SSH_LOG)).ok()?;
    let tail = &text[text.len().saturating_sub(4096)..];
    let line = String::from_utf8_lossy(tail)
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect::<String>();
    (!line.is_empty()).then_some(line)
}
fn with_ssh_said(device: &Device, message: String) -> String {
    match attach_ssh_said().filter(|_| device.target.is_some()) {
        Some(said) => format!("{message} · ssh: {said}"),
        None => message,
    }
}
/// How a spawned attach (`attach_command`) ended.
/// The `pane-died` hook of an agent's first STARTUP_GRACE: a pane held by
/// `remain-on-exit failed` stays only for a launch failure (126/127); any other status
/// closes it (`kill-pane` targets the dead pane, never a split's other panes).
const LAUNCH_FAILURE_ONLY: &str =
    "if-shell -F '#{&&:#{!=:#{pane_dead_status},126},#{!=:#{pane_dead_status},127}}' 'kill-pane'";
/// After an attach returned: whether the session still runs, on evidence from this
/// host's tmux server (Some), or None when that is not known here (another device, no
/// terminal identity, tmux unreadable): the next listing decides then.
pub fn still_running(device: &Device, session: &Session) -> Option<bool> {
    if device.target.is_some() {
        return None;
    }
    let t = session.terminal.as_ref()?;
    let rows = snapshot(!session.external).ok()?;
    Some(rows.iter().any(|r| {
        r.server_pid == t.server_pid && r.id == t.session_id && r.created == t.created && !r.ended()
    }))
}
pub fn attach_ended(device: &Device, result: std::process::ExitStatus) -> Result<()> {
    if dropped(device, result) {
        return Err(Dropped.into());
    }
    if !result.success() {
        bail!(with_ssh_said(
            device,
            format!("native terminal attachment ended with {result}")
        ));
    }
    Ok(())
}
/// The attach of a tmux session as a command to spawn on this terminal, its local
/// preparation (managed server settings, copy mode left) already done, so a caller can
/// prepare it ahead; None for a terminal session (`attach` runs that one itself).
pub fn attach_command(
    device: &Device,
    session: &Session,
    observe: bool,
) -> Result<Option<Command>> {
    if std::env::var_os("TMUX").is_some() {
        bail!("cx attachment from inside tmux requires leaving the outer client first; protected outer sessions are kept intact");
    }
    if session.terminal.is_some() {
        return Ok(None);
    }
    attach_tmux_command(device, session, observe).map(Some)
}
fn attach_terminal_session(device: &Device, session: &Session, observe: bool) -> Result<()> {
    let payload = attach_payload(&CheckedAttach {
        session: session.clone(),
        observe,
        guard: None,
        ascii: viewer_ascii(),
    })?;
    if device.target.is_some() {
        let routed = crate::edges::interactive_ssh(device)?;
        let mut command = Command::new("ssh");
        command.arg("-t").args(routed.get_args());
        command.arg(format!(
            "~/.local/bin/cx native-attach-checked {}",
            quote(&payload)
        ));
        quiet_attach_ssh(&mut command);
        let status = command
            .status()
            .context("checked remote attachment failed")?;
        return remote_attach_ended(device, status);
    }
    checked_attach(&payload)
}
/// How a remote checked attach ended: Dropped, Gone (only the helper's GONE_EXIT),
/// or a plain failure.
fn remote_attach_ended(device: &Device, status: std::process::ExitStatus) -> Result<()> {
    if dropped(device, status) {
        return Err(Dropped.into());
    }
    if status.code() == Some(GONE_EXIT) {
        return Err(Gone.into());
    }
    anyhow::ensure!(
        status.success(),
        with_ssh_said(
            device,
            format!("checked remote attachment ended with {status}")
        )
    );
    Ok(())
}
fn attach_tmux_command(device: &Device, session: &Session, observe: bool) -> Result<Command> {
    if session.external {
        if !session.id.starts_with('$') || !session.id[1..].bytes().all(|b| b.is_ascii_digit()) {
            bail!("invalid external session identity");
        }
    } else if !managed_target_name(&session.id) && !valid_pane_name(&session.id) {
        bail!("invalid managed session identity");
    }
    if !session.external && device.target.is_none() {
        configure_managed()?;
        refresh_managed_status(&session.id)?;
        if !observe {
            exit_copy_mode(&session.id);
        }
    }
    let mut args = vec![
        "attach-session".to_string(),
        "-t".into(),
        if session.external {
            session.id.clone()
        } else {
            format!("={}", session.id)
        },
    ];
    if observe {
        args.extend(["-r".into(), "-f".into(), "ignore-size".into()]);
    }
    let c = if let Some(target) = &device.target {
        if target.starts_with('-') || target.bytes().any(|b| b.is_ascii_whitespace() || b < 32) {
            bail!("invalid SSH target");
        }
        let mut c = crate::edges::interactive_ssh(device)?;
        // Insert PTY options before the destination already owned by ssh().
        let ssh_args = c.get_args().map(|a| a.to_os_string()).collect::<Vec<_>>();
        let mut with_pty = Command::new("ssh");
        with_pty.arg("-t").args(ssh_args);
        quiet_attach_ssh(&mut with_pty);
        c = with_pty;
        let prefix = if session.external {
            "~/.local/bin/cx native-attach --external".to_string()
        } else {
            "~/.local/bin/cx native-attach".to_string()
        };
        c.arg(format!(
            "{prefix} {}",
            args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
        ));
        c
    } else {
        let mut c = tmux(!session.external)?;
        if let Some(terminal) = attach_terminal()? {
            c.env("TERM", terminal);
        }
        c.args(args);
        c
    };
    Ok(c)
}

/// Open an ordinary login terminal without requiring tmux or the CX helper.
/// Exiting the shell restores the viewer through the existing native handoff.
/// Transient managed pane names for command panels; never recorded or listed.
fn command_pane_name() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!(
        "cxcmd-{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}
fn valid_pane_name(id: &str) -> bool {
    id.len() == 38 && id.starts_with("cxcmd-") && id[6..].bytes().all(|b| b.is_ascii_hexdigit())
}
/// A persistent managed session name: `cx-` plus 64 lowercase-hex characters.
fn managed_session_name(id: &str) -> bool {
    id.starts_with("cx-") && id.len() == 67 && id[3..].bytes().all(|b| b.is_ascii_hexdigit())
}
/// A session another tool started on the managed server under its own plain name
/// (letters, digits, `_` and `-`, up to 64; never cx's own `cx-`/`cxcmd-`/`cxctl`
/// names, and nothing tmux reads as a window, pane or pattern): listed, previewed,
/// attached and stopped by its observed identity, as cx's own are.
pub(crate) fn foreign_session_name(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && !id.starts_with('-')
        && !id.starts_with("cx")
}
/// A name attach, preview and stop accept on the managed server.
fn managed_target_name(id: &str) -> bool {
    managed_session_name(id) || foreign_session_name(id)
}
fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(20, 500), rows.clamp(4, 300))
}

/// Start a command in a managed pane kept alive after exit so its final output
/// and status remain capturable. The pane is transient: no ownership record,
/// hidden from the session list, and closed when its panel closes.
pub fn command_panel(request: &RunCommand, cols: u16, rows: u16) -> Result<serde_json::Value> {
    validate_command(request)?;
    let directory = fs::canonicalize(crate::files::decode_path(&request.directory)?)
        .context("command directory is unavailable")?;
    if !directory.is_dir() {
        bail!("command directory is not a folder");
    }
    let (cols, rows) = clamp_size(cols, rows);
    ensure_server()?;
    let shell = launch_shell()?;
    let fish = std::path::Path::new(&shell)
        .file_name()
        .is_some_and(|s| s == "fish");
    // The command runs under a login shell on the pane's own tty, so colors and
    // interactive prompts work. Output and status persist via remain-on-exit.
    let invocation = if fish {
        // fish -c has no $0 slot, so the command is argv[1] directly.
        format!(
            "exec {} -l -c {} {}",
            quote(&shell),
            quote("eval $argv[1]"),
            quote(&request.command)
        )
    } else {
        format!(
            "exec {} -l -c {} cx-command {}",
            quote(&shell),
            quote(r#"eval "$1""#),
            quote(&request.command)
        )
    };
    let name = command_pane_name()?;
    let mut c = tmux(true)?;
    c.args(["new-session", "-d", "-s", &name])
        .arg("-x")
        .arg(cols.to_string())
        .arg("-y")
        .arg(rows.to_string())
        .args(["-n", "work", "-c"])
        .arg(&directory)
        .arg(&invocation);
    output(c)?;
    // Keep the dead pane and its status; scope the option to this session.
    let mut opt = tmux(true)?;
    opt.args(["set-option", "-t", &name, "remain-on-exit", "on"]);
    let _ = output(opt);
    let pid = field(true, &name, "#{pane_pid}")?.parse().unwrap_or(0);
    Ok(serde_json::json!({
        "id": name,
        "socket": socket()?.to_string_lossy(),
        "pid": pid,
        "cols": cols,
        "rows": rows,
    }))
}

/// Capture the styled screen, liveness and exit status of a command pane.
pub fn capture_pane(id: &str, cols: u16, rows: u16) -> Result<serde_json::Value> {
    anyhow::ensure!(valid_pane_name(id), "invalid command pane");
    let (cols, rows) = clamp_size(cols, rows);
    // Match the pane to the panel so wrapping and cursor line up.
    let mut resize = tmux(true)?;
    resize
        .args(["resize-window", "-t", id, "-x"])
        .arg(cols.to_string())
        .arg("-y")
        .arg(rows.to_string());
    let _ = output(resize);
    let dead = field(true, id, "#{pane_dead}").map_or(true, |d| d != "0");
    // tmux can report pane_dead before pane_dead_status is populated. When the
    // pane has just died, wait briefly for the exit code so the panel shows it
    // instead of settling on "finished".
    let mut status = None;
    if dead {
        for attempt in 0..15 {
            if let Some(code) = field(true, id, "#{pane_dead_status}")
                .ok()
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<i32>().ok())
            {
                status = Some(code);
                break;
            }
            if attempt == 4 {
                // Still unknown: tmux missed the SIGCHLD (see REAP_NUDGES in `create`);
                // a job's exit reaps the command.
                if let Ok(mut nudge) = tmux(true) {
                    nudge.args(["run-shell", "true"]);
                    let _ = output(nudge);
                }
            }
            if attempt < 14 {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let mut capture = tmux(true)?;
    capture.args(["capture-pane", "-e", "-p", "-t", id]);
    let screen = output(capture).unwrap_or_default();
    Ok(serde_json::json!({
        "id": id,
        "lines": screen.split('\n').collect::<Vec<_>>(),
        "alive": !dead,
        "status": status,
        "cols": cols,
        "rows": rows,
    }))
}

/// Deliver hex-encoded bytes to a running command pane.
pub fn pane_input(id: &str, hex: &str) -> Result<serde_json::Value> {
    anyhow::ensure!(valid_pane_name(id), "invalid command pane");
    anyhow::ensure!(
        !hex.is_empty()
            && hex.len() <= 8192
            && hex.len() % 2 == 0
            && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid key data"
    );
    if field(true, id, "#{pane_dead}").map_or(true, |d| d != "0") {
        return Ok(serde_json::json!({"delivered": false}));
    }
    let mut c = tmux(true)?;
    c.args(["send-keys", "-t", id, "-H"]);
    for pair in hex.as_bytes().chunks(2) {
        c.arg(std::str::from_utf8(pair)?);
    }
    output(c)?;
    Ok(serde_json::json!({"delivered": true}))
}

/// Close a command pane, ending the command if it is still running.
pub fn pane_close(id: &str) -> Result<serde_json::Value> {
    anyhow::ensure!(valid_pane_name(id), "invalid command pane");
    let mut c = tmux(true)?;
    c.args(["kill-session", "-t", id]);
    let _ = c.output();
    Ok(serde_json::json!({"closed": true}))
}

pub fn login_terminal(device: &Device) -> Result<()> {
    let mut command = if device.target.is_some() {
        let routed = crate::edges::interactive_ssh(device)?;
        let mut command = Command::new("ssh");
        command.arg("-tt").args(routed.get_args());
        command
    } else {
        let mut command = Command::new(launch_shell()?);
        command.arg("-l");
        command
    };
    let status = foreground_command(&mut command)?;
    if !status.success() {
        bail!("Login terminal ended with {status}; connection was not retried");
    }
    Ok(())
}

/// Run a one-shot native terminal command, never retrying or recording its text.
pub fn run_command(device: &Device, request: &RunCommand) -> Result<()> {
    use base64::Engine;
    validate_command(request)?;
    let payload = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(request)?);
    if payload.len() > 32768 {
        bail!("command payload is too large");
    }
    let mut command = if let Some(target) = &device.target {
        if target.is_empty()
            || target.starts_with('-')
            || target.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            bail!("invalid SSH target");
        }
        let routed = crate::edges::interactive_ssh(device)?;
        let mut command = Command::new("ssh");
        command.arg("-tt").args(routed.get_args());
        // Only base64's fixed alphabet enters the remote shell command.
        command.arg(format!("~/.local/bin/cx native-command '{}'", payload));
        command
    } else {
        let mut command = Command::new(crate::self_exe()?);
        command.args(["native-command", &payload]);
        command
    };
    let result = foreground_command(&mut command)?;
    if !result.success() {
        bail!("native command connection ended with {result}; command was not retried");
    }
    Ok(())
}

fn validate_command(request: &RunCommand) -> Result<()> {
    if request.command.trim().is_empty()
        || request.command.len() > 8192
        || request.command.contains('\0')
    {
        bail!("command must be nonempty, contain no NUL, and be at most 8192 bytes");
    }
    if request.directory.len() > 16384 || request.directory.contains('\0') {
        bail!("invalid command directory");
    }
    Ok(())
}

/// Native helper endpoint: shell startup/wrappers belong to the execution host.
pub fn execute_command(request: &RunCommand) -> Result<()> {
    use std::io::Read;
    validate_command(request)?;
    let directory = fs::canonicalize(crate::files::decode_path(&request.directory)?)
        .context("command directory is unavailable")?;
    if !directory.is_dir() {
        bail!("command directory is not a folder");
    }
    let shell = launch_shell()?;
    let mut command = Command::new(&shell);
    // This shell writes directly to the viewing terminal. Palette resets here
    // would erase its dynamic colors/background; only managed tmux panes may
    // use FISH_VIEWER_PALETTE (tmux scopes those changes to the pane).
    let fish = std::path::Path::new(&shell)
        .file_name()
        .is_some_and(|s| s == "fish");
    // One-shot commands retain interactive shell startup and functions, but
    // their processes share the launcher's owned group. Otherwise a login
    // shell can ignore suspend or strand a stopped job in a separate group.
    let posix = std::path::Path::new(&shell)
        .file_name()
        .is_some_and(|s| s == "sh" || s == "dash");
    let script = if posix {
        // POSIX batch commands use login startup and default native signals.
        // Interactive dash otherwise returns to a prompt after interruption.
        r#"command set +m; command eval "$1""#
    } else if fish {
        "function __cx_suspend --on-signal TSTP; command kill -STOP $fish_pid; end; status job-control none; eval $argv[1]; exit $status"
    } else {
        r#"builtin set +m
builtin trap 'command kill -STOP $$' TSTP
(builtin trap - INT QUIT TSTP TTIN TTOU; builtin eval "$1") < /dev/tty &
__cx_child=$!
builtin wait "$__cx_child"
__cx_status=$?
while command kill -0 "$__cx_child" 2>/dev/null; do
    builtin wait "$__cx_child"
    __cx_status=$?
done
exit "$__cx_status""#
    };
    if posix {
        command.args(["-l", "-c", script]);
    } else {
        command.args(["-l", "-i", "-c", script]);
    }
    if !fish {
        command.arg("cx-command");
    }
    command
        .arg(&request.command)
        .current_dir(&directory)
        .env("CX_VIEWER_THEME", "1");
    let (host, account, _) = identity();
    let safe = |s: &str| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
    };
    println!(
        "{}@{}  {}",
        safe(&account),
        safe(&host),
        safe(&directory.to_string_lossy())
    );
    std::io::stdout().flush()?;
    let result = foreground_command(&mut command)?;
    println!("\r\nCommand ended: {result}. Enter to return to cx.");
    std::io::stdout().flush()?;
    // Read the controlling terminal rather than accidentally consuming metadata stdin.
    let mut tty = fs::OpenOptions::new().read(true).open("/dev/tty")?;
    let mut byte = [0];
    loop {
        match tty.read(&mut byte) {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' || byte[0] == b'\r' => break,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Own only this child's process group; restore foreground ownership and terminal
/// modes even when a command exits after changing stty. Blocking SIGTTOU on this
/// thread avoids changing the viewer's global signal handlers.
fn foreground_command(command: &mut Command) -> Result<std::process::ExitStatus> {
    use std::os::unix::process::CommandExt;
    let tty = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("native commands require a controlling terminal")?;
    let fd = tty.as_raw_fd();
    let mut modes: libc::termios = unsafe { std::mem::zeroed() };
    // A freshly exec'd native helper can run before its viewer has handed off
    // the tty. Wait without reading or changing it; never steal another group's
    // foreground ownership ourselves.
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    let previous = loop {
        let group = unsafe { libc::tcgetpgrp(fd) };
        if group < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if group == unsafe { libc::getpgrp() } {
            break group;
        }
        if std::time::Instant::now() >= deadline {
            bail!("native command viewer must own the foreground terminal");
        }
        thread::sleep(Duration::from_millis(2));
    };
    if unsafe { libc::tcgetattr(fd, &mut modes) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    struct Restore {
        fd: i32,
        pgrp: libc::pid_t,
        modes: libc::termios,
    }
    impl Restore {
        fn now(&self) {
            unsafe {
                let mut mask: libc::sigset_t = std::mem::zeroed();
                let mut old: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut mask);
                libc::sigaddset(&mut mask, libc::SIGTTOU);
                libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut old);
                libc::tcsetpgrp(self.fd, self.pgrp);
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.modes);
                libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
            }
        }
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            self.now();
        }
    }
    let restore = Restore {
        fd,
        pgrp: previous,
        modes,
    };
    command.process_group(0);
    let mut child = command.spawn().context("native command could not start")?;
    let pid = child.id() as libc::pid_t;
    // A child racing this handoff may stop on SIGTTIN; resume only its own group.
    if unsafe { libc::tcsetpgrp(fd, pid) } != 0 {
        let error = std::io::Error::last_os_error();
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = child.wait();
        return Err(error.into());
    }
    unsafe {
        libc::kill(-pid, libc::SIGCONT);
    }
    use std::os::unix::process::ExitStatusExt;
    loop {
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) };
        if waited < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error).context("native command wait failed");
        }
        if libc::WIFSTOPPED(status) {
            // Preserve an application's current modes for an explicit resume.
            let mut child_modes = modes;
            unsafe {
                libc::tcgetattr(fd, &mut child_modes);
            }
            restore.now();
            let resume = stopped_command_choice(fd, pid)?;
            if resume {
                if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &child_modes) } != 0
                    || unsafe { libc::tcsetpgrp(fd, pid) } != 0
                {
                    return Err(std::io::Error::last_os_error().into());
                }
                unsafe {
                    libc::kill(-pid, libc::SIGCONT);
                }
            } else {
                // Cancel is explicit: terminate only the group created above.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
        } else if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
            drop(restore);
            return Ok(std::process::ExitStatus::from_raw(status));
        }
    }
}

/// A suspended command is never silently discarded. The helper takes back its
/// tty, offers two single-key choices, and treats Ctrl+C as explicit Cancel.
fn stopped_command_choice(fd: i32, pid: libc::pid_t) -> Result<bool> {
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    struct Modes {
        fd: i32,
        saved: libc::termios,
    }
    impl Drop for Modes {
        fn drop(&mut self) {
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.saved);
            }
        }
    }
    let _restore = Modes { fd, saved };
    let mut input = saved;
    input.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    input.c_cc[libc::VMIN] = 1;
    input.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &input) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    println!("\r\nCommand suspended · [r] Resume  [c] Cancel");
    std::io::stdout().flush()?;
    loop {
        let mut key = 0u8;
        let read = unsafe { libc::read(fd, (&mut key as *mut u8).cast(), 1) };
        if read < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            bail!("suspended command {pid} could not read choice: {error}");
        }
        if read == 0 {
            bail!("terminal closed; command {pid} remains suspended");
        }
        match key {
            b'r' | b'R' => {
                println!("Resume");
                return Ok(true);
            }
            b'c' | b'C' | 3 => {
                println!("Cancel");
                return Ok(false);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_user_name_is_safe_to_read_from_many_threads() {
        // Red on musl with the old getpwuid (a multi-id `cx wait` segfaulted); run it
        // under `--target x86_64-unknown-linux-musl` to see that.
        let threads: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| (0..20_000).all(|_| identity().1 != "unknown")))
            .collect();
        assert!(threads.into_iter().all(|t| t.join().unwrap()));
    }
    #[test]
    fn model_and_effort_become_per_session_flags() {
        use super::model_flags;
        assert_eq!(model_flags("claude", None, None).unwrap(), "");
        assert_eq!(
            model_flags("claude", Some("claude-sonnet-5-5[1m]"), Some("low")).unwrap(),
            " --model 'claude-sonnet-5-5[1m]' --effort 'low'"
        );
        assert_eq!(
            model_flags("codex", Some("gpt-5.5"), Some("high")).unwrap(),
            " -m 'gpt-5.5' -c 'model_reasoning_effort=high'"
        );
        assert!(model_flags("shell", Some("x"), None).is_err());
        assert!(model_flags("claude", Some("opus; rm -rf ~"), None).is_err());
        assert!(model_flags("claude", None, Some("$(id)")).is_err());
    }
    #[test]
    fn session_names_are_short_plain_words() {
        assert!(super::valid_session_name("crane-architect"));
        assert!(super::valid_session_name("W2 boot · admission"));
        assert!(!super::valid_session_name(""));
        assert!(!super::valid_session_name(&"x".repeat(65)));
        assert!(!super::valid_session_name("a'b"));
        assert!(!super::valid_session_name("a\nb"));
        assert_eq!(super::quote("W2 boot"), "'W2 boot'");
    }
    /// A server started before v0.7.2 ran its sessions at systemd's 200: they are
    /// lowered to 100 in place, the whole tree, and nothing below 100 is raised.
    #[test]
    fn calm_oom_lowers_the_whole_tree_and_never_raises() {
        let mut parent = Command::new("sh")
            .args(["-c", "sleep 30 & sleep 30 & wait"])
            .spawn()
            .unwrap();
        let pid = parent.id();
        let kids = |pid: u32| -> Vec<u32> {
            fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|k| k.parse().ok())
                .collect()
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while kids(pid).len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let children = kids(pid);
        assert_eq!(children.len(), 2);
        let adj = |p: u32| -> i32 {
            fs::read_to_string(format!("/proc/{p}/oom_score_adj"))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        };
        // (Raising is unprivileged: the parent as systemd's user unit default, one
        // child left where the test runner put it.)
        let before = adj(children[1]);
        fs::write(format!("/proc/{pid}/oom_score_adj"), "200").unwrap();
        fs::write(format!("/proc/{}/oom_score_adj", children[0]), "300").unwrap();
        calm_oom(pid);
        assert_eq!((adj(pid), adj(children[0])), (OOM_ADJ, OOM_ADJ));
        assert_eq!(adj(children[1]), before.min(OOM_ADJ), "never raised");
        let _ = parent.kill();
        let _ = parent.wait();
        for c in children {
            unsafe { libc::kill(c as i32, libc::SIGKILL) };
        }
    }

    use super::*;

    /// A remote attach's ssh failing on its own (255) or killed is a dropped
    /// connection to reconnect; a detach or the session's end (0) and a refusal by
    /// the device (its own nonzero exit) are not, and a local attach never is.
    #[test]
    fn remote_drops_are_not_detaches() {
        use std::os::unix::process::ExitStatusExt;
        let remote = Device {
            target: Some("me@robot".into()),
            ..crate::store::local_device()
        };
        let local = crate::store::local_device();
        let exit = |code: i32| std::process::ExitStatus::from_raw(code << 8);
        let killed = std::process::ExitStatus::from_raw(libc::SIGKILL);
        let is_drop = |d: &Device, s| attach_ended(d, s).is_err_and(|e| e.is::<Dropped>());
        assert!(is_drop(&remote, exit(255)));
        assert!(is_drop(&remote, killed));
        assert!(attach_ended(&remote, exit(0)).is_ok());
        assert!(attach_ended(&remote, exit(1)).is_err() && !is_drop(&remote, exit(1)));
        assert!(!is_drop(&local, exit(255)) && !is_drop(&local, killed));
    }

    /// A running server is re-sourced on update and attach: that config must carry no
    /// setting a v0.2.2 server lacks (compat_021 compares options and keys). Passthrough
    /// for image previews is a start-only setting.
    #[test]
    fn passthrough_is_set_only_when_a_server_starts() {
        let sourced = managed_config();
        assert!(!sourced.contains("allow-passthrough"));
        let started = start_config(sourced.clone());
        assert!(started.starts_with(&sourced));
        assert_eq!(
            started.contains("set -g allow-passthrough on"),
            tmux_at_least(3, 3)
        );
    }

    #[test]
    fn container_launcher_preserves_native_history_picker_intent() {
        use base64::Engine;
        let scope = crate::model::ContainerScope {
            engine: "fixture".into(),
            id: "a".repeat(64),
            name: "fixture".into(),
            user: "tester".into(),
            started_at: "now".into(),
            folder: "/work".into(),
        };
        let request = CreateSession {
            key: "picker".into(),
            directory: scope.folder.clone(),
            provider: "codex".into(),
            name: String::new(),
            resume: true,
            resume_pick: true,
            claude_account: None,
            model: None,
            effort: None,
            resume_id: None,
        };
        let value: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::STANDARD
                .decode(container_run_payload(&scope, &request, true).unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            value[3], true,
            "container-run must receive the selected native history picker intent"
        );
        assert_eq!(value[2], true);
    }

    fn inventory_fixture(case: &str) {
        let fixture = tempfile::tempdir().unwrap();
        let bin = fixture.path().join(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        let mock = bin.join("tmux");
        // This executable simulates tmux metadata only; no tmux server is started.
        fs::write(&mock, r#"#!/bin/sh
managed=0
op=
for arg do
    [ "$arg" = -S ] && managed=1
    case "$arg" in list-sessions|display-message|set-option|attach-session|if-shell|source-file) op=$arg;; esac
    last=$arg
done
printf '%s\n' "$op" >> "$HOME/tmux-ops"
# Past the kernel's largest pid (4194304): a real process with this pid that ended while
# the list was read would make cx drop the row, as it should for a server that changed.
server=99999942
[ "$CX_INVENTORY_CASE" = distinct ] && [ "$managed" = 0 ] && server=99999943
[ "$CX_INVENTORY_CASE" = identity ] && server=$CX_INVENTORY_PID
[ "$CX_INVENTORY_CASE" = checked ] && server=$CX_INVENTORY_PID
pane=${CX_INVENTORY_PANE:-$CX_INVENTORY_PID}
dead=0
[ "$CX_INVENTORY_CASE" = dead ] && dead=1
panes=1
[ "$CX_INVENTORY_CASE" = expanded ] && { dead=1; panes=2; }
[ "$dead" = 1 ] && pane=
case "$op" in
list-sessions)
    if [ -n "$CX_INVENTORY_GONE" ]; then printf '$2\t%s\t100\t%%2\t0\t%s\t1\t1\t1700000000\n' "$pane" "$server"
    elif [ "$last" = '#{session_id}' ]; then printf '$1\n'
    else printf '$1\t%s\t100\t%%1\t%s\t%s\t1\t%s\t1700000000\n' "$pane" "$dead" "$server" "$panes"; fi;;
display-message)
    case "$last" in
    '#{session_name}') printf 'cx-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n';;
    '#{pane_pid}') printf '%s\n' "$pane";;
    '#{session_created}') printf '100\n';;
    '#{pane_current_path}') printf '/same-project\n';;
    '#{pane_current_command}') printf 'bash\n';;
    '#{pane_dead}') printf '%s\n' "$dead";;
    '#{pid}') printf '%s\n' "$server";;
    '#{session_id}'*)
        selected=1
        [ "$CX_INVENTORY_CASE" = moved ] && selected=2
        printf '$%s\t%s\t100\t%%1\t%s\t%s\t1\t%s\t1700000000\n' "$selected" "$pane" "$dead" "$server" "$panes";;
    *) printf '\n';;
    esac;;
esac
"#).unwrap();
        fs::set_permissions(&mock, fs::Permissions::from_mode(0o700)).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sessions::tests::runtime_inventory_fixture_child",
                "--nocapture",
            ])
            .env("HOME", fixture.path())
            .env("XDG_STATE_HOME", fixture.path().join("state"))
            .env("CX_INVENTORY_CASE", case)
            .env_remove("TMUX")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn runtime_inventory_fixture_child() {
        if let Ok(payload) = std::env::var("CX_CHECK_PAYLOAD") {
            native_attach_check(
                &payload,
                std::env::var("CX_CHECK_PID").unwrap().parse().unwrap(),
                &std::env::var("CX_CHECK_SESSION").unwrap(),
                &std::env::var("CX_CHECK_CREATED").unwrap(),
            )
            .unwrap();
            return;
        }
        let Ok(case) = std::env::var("CX_INVENTORY_CASE") else {
            return;
        };
        std::env::set_var("CX_INVENTORY_PID", std::process::id().to_string());
        let sessions = list().unwrap();
        match case.as_str() {
            "intent_conflict" => {
                let mut prior = sessions[0].clone();
                let key = "intent-fixture";
                prior.id = format!("cx-{:x}", Sha256::digest(key.as_bytes()));
                prior.directory = std::env::var("HOME").unwrap();
                prior.provider = "shell".into();
                fs::write(
                    state().unwrap().join(format!("{}.json", prior.id)),
                    serde_json::to_vec(&prior).unwrap(),
                )
                .unwrap();
                let request = CreateSession {
                    key: key.into(),
                    directory: prior.directory,
                    provider: "codex".into(),
                    name: String::new(),
                    resume: false,
                    resume_pick: false,
                    claude_account: None,
                    model: None,
                    effort: None,
                    resume_id: None,
                };
                assert!(
                    create(&request).is_err(),
                    "a creation key for a shell must not silently satisfy an agent launch"
                );
            }
            "legacy_attach" => {
                let mut session = sessions[0].clone();
                session.id = "$1".into();
                session.external = true;
                session.socket = None;
                session.terminal = None;
                attach(&crate::store::local_device(), &session, false).unwrap();
                let ops = fs::read_to_string(
                    PathBuf::from(std::env::var_os("HOME").unwrap()).join("tmux-ops"),
                )
                .unwrap();
                assert!(ops.lines().any(|op| op == "attach-session"));
                assert!(!ops
                    .lines()
                    .any(|op| op == "if-shell" || op == "source-file"));
            }
            "checked" => {
                let mut session = sessions[0].clone();
                session.id = "$1".into();
                session.external = true;
                session.socket = None;
                assert!(session.terminal.is_some());
                let device = crate::store::local_device();
                let failed = attach(&device, &session, false).unwrap_err();
                assert!(
                    !failed.is::<Gone>(),
                    "a listed session's failed attach is not its end: {failed:#}"
                );
                // The server lists other sessions but not this one: it ended.
                std::env::set_var("CX_INVENTORY_GONE", "1");
                let gone = attach(&device, &session, false).unwrap_err();
                std::env::remove_var("CX_INVENTORY_GONE");
                assert!(gone.is::<Gone>(), "{gone:#}");
                let ops = fs::read_to_string(
                    PathBuf::from(std::env::var_os("HOME").unwrap()).join("tmux-ops"),
                )
                .unwrap();
                assert!(ops.lines().any(|op| op == "if-shell"));
                assert!(
                    !ops.lines().any(|op| op == "source-file"),
                    "external servers must not be reconfigured"
                );
                assert!(
                    !fs::read_dir(state().unwrap()).unwrap().any(|entry| entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("attach-guard-")),
                    "failed attachment must clean its guard"
                );
                let expected = session.terminal.clone().unwrap();
                let mut guard = AttachGuard::new().unwrap();
                let guard_path = guard.path.clone();
                let payload = attach_payload(&CheckedAttach {
                    session: session.clone(),
                    observe: false,
                    guard: Some(guard.token.clone()),
                    ascii: false,
                })
                .unwrap();
                assert!(native_attach_check(
                    &payload,
                    expected.server_pid + 1,
                    &expected.session_id,
                    &expected.created
                )
                .is_err());
                assert!(native_attach_check(
                    &payload,
                    expected.server_pid,
                    "$999",
                    &expected.created
                )
                .is_err());
                assert!(native_attach_check(
                    &payload,
                    expected.server_pid,
                    &expected.session_id,
                    "0"
                )
                .is_err());
                assert!(!guard.passed().unwrap());
                native_attach_check(
                    &payload,
                    expected.server_pid,
                    &expected.session_id,
                    &expected.created,
                )
                .unwrap();
                assert!(guard.passed().unwrap());
                // The owner keeps the verdict through its descriptor; the name is gone
                // at once, so an owner that dies mid-attach leaves nothing behind.
                assert!(
                    !guard_path.exists(),
                    "a passed guard must not outlive its check"
                );
                assert!(
                    native_attach_check(
                        &payload,
                        expected.server_pid,
                        &expected.session_id,
                        &expected.created
                    )
                    .is_err(),
                    "guard cannot be replayed"
                );
                drop(guard);
                assert!(!guard_path.exists());

                let home = PathBuf::from(std::env::var_os("HOME").unwrap());
                let shim = home.join("check-shim");
                fs::write(
                    &shim,
                    r#"#!/bin/sh
export CX_CHECK_PAYLOAD="$2" CX_CHECK_PID="$3" CX_CHECK_SESSION="$4" CX_CHECK_CREATED="$5"
exec "$CX_CHECK_EXEC" --exact sessions::tests::runtime_inventory_fixture_child --nocapture
"#,
                )
                .unwrap();
                fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
                let mut guard = AttachGuard::new().unwrap();
                let payload = attach_payload(&CheckedAttach {
                    session: session.clone(),
                    observe: false,
                    guard: Some(guard.token.clone()),
                    ascii: false,
                })
                .unwrap();
                let predicate = attach_predicate(&shim, &payload)
                    .unwrap()
                    .replace("#{pid}", &expected.server_pid.to_string())
                    .replace("#{session_id}", &expected.session_id)
                    .replace("#{session_created}", &expected.created);
                let result = Command::new("/bin/sh")
                    .args(["-c", &predicate])
                    .env("CX_CHECK_EXEC", std::env::current_exe().unwrap())
                    .env("HOME", home.join("old-server-home"))
                    .env("XDG_STATE_HOME", home.join("old-server-state"))
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "guard predicate must use the initiating helper's state root: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                assert!(guard.passed().unwrap());
                drop(guard);

                let guard = AttachGuard::new().unwrap();
                let payload = attach_payload(&CheckedAttach {
                    session: session.clone(),
                    observe: true,
                    guard: Some(guard.token.clone()),
                    ascii: false,
                })
                .unwrap();
                let destination = state().unwrap().join("guard-symlink-target");
                fs::write(&destination, b"preserve").unwrap();
                fs::remove_file(&guard.path).unwrap();
                std::os::unix::fs::symlink(&destination, &guard.path).unwrap();
                assert!(native_attach_check(
                    &payload,
                    expected.server_pid,
                    &expected.session_id,
                    &expected.created
                )
                .is_err());
                assert_eq!(fs::read(&destination).unwrap(), b"preserve");
                drop(guard);

                let mut stale = session;
                stale.boot_id = "different-boot".into();
                // (A restarted device: its terminals are gone.)
                assert!(checked_attach(
                    &attach_payload(&CheckedAttach {
                        session: stale,
                        observe: false,
                        guard: None,
                        ascii: false,
                    })
                    .unwrap()
                )
                .unwrap_err()
                .is::<Gone>());
            }
            "identity" => {
                assert_eq!(sessions.len(), 1);
                let terminal = sessions[0]
                    .terminal
                    .clone()
                    .expect("verified tmux server must expose terminal generation");
                assert_eq!(terminal.server_pid, std::process::id());
                assert_eq!(terminal.session_id, "$1");
                let fresh = inspect(true, &sessions[0].id).unwrap();
                assert_eq!(
                    fresh.terminal.as_ref(),
                    Some(&terminal),
                    "creation inspection and refresh must produce the same key"
                );
                std::env::set_var("CX_INVENTORY_PANE", "99999999");
                let changed = list().unwrap();
                assert_ne!(changed[0].pid, sessions[0].pid);
                assert_eq!(
                    changed[0].terminal.as_ref(),
                    Some(&terminal),
                    "active pane changes must preserve terminal generation"
                );
            }
            "alias" => {
                assert_eq!(
                    sessions.len(),
                    1,
                    "one tmux runtime reached through two socket aliases must have one row"
                );
                assert!(
                    !sessions[0].external,
                    "managed ownership must win over its external alias"
                );
            }
            "distinct" => assert_eq!(
                sessions.len(),
                2,
                "same folder/title/session number on distinct servers is distinct work"
            ),
            "dead" => assert!(
                sessions.is_empty(),
                "retained dead panes are not running shells or agents"
            ),
            "expanded" => assert_eq!(
                sessions.len(),
                1,
                "a selected dead pane must not hide other work in an expanded session"
            ),
            "moved" => assert!(
                sessions.is_empty(),
                "a pane moved to another session must not inherit its previous attachment identity"
            ),
            _ => panic!("unknown fixture"),
        }
    }

    #[test]
    fn runtime_inventory_deduplicates_server_aliases() {
        inventory_fixture("alias");
    }

    #[test]
    fn runtime_inventory_preserves_distinct_servers() {
        inventory_fixture("distinct");
    }

    #[test]
    fn runtime_inventory_omits_dead_panes() {
        inventory_fixture("dead");
    }

    #[test]
    fn runtime_inventory_preserves_expanded_sessions() {
        inventory_fixture("expanded");
    }

    #[test]
    fn runtime_inventory_rejects_moved_pane_metadata() {
        inventory_fixture("moved");
    }

    #[test]
    fn runtime_inventory_terminal_identity_survives_pane_change() {
        inventory_fixture("identity");
    }

    #[test]
    fn creation_key_rejects_changed_provider_intent() {
        inventory_fixture("intent_conflict");
    }

    #[test]
    fn creation_key_binds_history_mode_directory_scope_and_permissions() {
        let fixture = tempfile::tempdir().unwrap();
        let original = LaunchIntent {
            provider: "codex".into(),
            resume: false,
            resume_pick: false,
            yolo: false,
            directory: "/work".into(),
            container: None,
            claude_account: None,
            resume_id: None,
        };
        fs::write(
            fixture.path().join("fixture.launch"),
            serde_json::to_vec(&original).unwrap(),
        )
        .unwrap();
        assert!(validate_launch_intent(fixture.path(), "fixture", &original).is_ok());
        for field in [
            "provider",
            "resume",
            "resume_pick",
            "yolo",
            "directory",
            "container",
            "claude_account",
        ] {
            let mut value = serde_json::to_value(&original).unwrap();
            value[field] = match field {
                "provider" => serde_json::json!("claude"),
                "claude_account" => serde_json::json!("studio"),
                "directory" => serde_json::json!("/elsewhere"),
                "container" => {
                    serde_json::json!({"engine":"fixture","id":"a".repeat(64),"name":"fixture","user":"tester","started_at":"now","folder":"/work"})
                }
                _ => serde_json::json!(true),
            };
            let changed = serde_json::from_value(value).unwrap();
            assert!(
                validate_launch_intent(fixture.path(), "fixture", &changed).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn design_accounts_are_logged_in_dirs_with_cdesign_installed() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".claude-design");
        for (name, creds) in [
            ("studio", "{}"),
            ("alex", "{}"),
            ("empty", ""),
            ("Bad Name", "{}"),
        ] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join(".credentials.json"), creds).unwrap();
        }
        fs::create_dir_all(root.join("nologin")).unwrap();
        assert_eq!(claude_accounts_in(home.path(), false), (vec![], None));
        // Two accounts and no choice on file: no default.
        assert_eq!(
            claude_accounts_in(home.path(), true),
            (vec!["alex".into(), "studio".into()], None)
        );
        fs::create_dir_all(home.path().join(".config/claude")).unwrap();
        fs::write(home.path().join(".config/claude/design-account"), "alex\n").unwrap();
        assert_eq!(
            claude_accounts_in(home.path(), true).1.as_deref(),
            Some("alex")
        );
        fs::write(home.path().join(".config/claude/design-account"), "gone").unwrap();
        assert_eq!(claude_accounts_in(home.path(), true).1, None);
        // One account and no choice on file: that one.
        fs::remove_file(home.path().join(".config/claude/design-account")).unwrap();
        fs::remove_file(root.join("alex").join(".credentials.json")).unwrap();
        assert_eq!(
            claude_accounts_in(home.path(), true),
            (vec!["studio".into()], Some("studio".into()))
        );
        for bad in ["", "-x", "A", "a b", "a/b", "@a", &"a".repeat(33)] {
            assert!(!valid_account_name(bad), "{bad}");
        }
        assert!(valid_account_name("studio_2-b"));
    }

    #[test]
    fn claude_history_dates_folders_by_file_times_only() {
        let projects = tempfile::tempdir().unwrap();
        let folder = std::path::Path::new("/home/u/my_site.v2");
        assert_eq!(
            claude_project_name(folder).as_deref(),
            Some("-home-u-my-site-v2")
        );
        assert_eq!(claude_history_at(projects.path(), folder), None);
        let dir = projects.path().join("-home-u-my-site-v2");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();
        fs::write(dir.join("empty.jsonl"), "").unwrap();
        assert_eq!(claude_history_at(projects.path(), folder), None);
        fs::write(dir.join("a.jsonl"), "{}").unwrap();
        assert!(claude_history_at(projects.path(), folder).is_some());
        let long = std::path::PathBuf::from(format!("/{}", "a".repeat(240)));
        assert_eq!(claude_project_name(&long), None);
    }

    /// `--continue` resumes the folder's newest conversation: its id, from the file name
    /// alone; a resume finds the cx session already running exactly that id, and nothing
    /// for any other id, provider, outside terminal or container.
    #[test]
    fn a_resume_of_an_open_conversation_finds_its_session_by_exact_id() {
        let projects = tempfile::tempdir().unwrap();
        let folder = std::path::Path::new("/home/u/robot");
        assert_eq!(claude_latest_conversation(projects.path(), folder), None);
        let dir = projects.path().join("-home-u-robot");
        fs::create_dir_all(&dir).unwrap();
        let old = "11111111-1111-4111-8111-111111111111";
        let new = "22222222-2222-4222-8222-222222222222";
        fs::write(dir.join("not-an-id.jsonl"), "{}").unwrap();
        fs::write(dir.join(format!("{old}.jsonl")), "{}").unwrap();
        fs::write(dir.join(format!("{new}.jsonl")), "{}").unwrap();
        let at = |id: &str, secs: u64| {
            let f = fs::File::options()
                .write(true)
                .open(dir.join(format!("{id}.jsonl")))
                .unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        at(old, 1_000);
        at(new, 2_000);
        assert_eq!(
            claude_latest_conversation(projects.path(), folder).as_deref(),
            Some(new)
        );
        // Two newest at one time: no guess.
        at(old, 2_000);
        assert_eq!(claude_latest_conversation(projects.path(), folder), None);
        let session = |id: &str, provider: &str, conversation: Option<&str>| -> Session {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "directory": "/home/u/robot", "provider": provider,
                "host": "h", "account": "u", "pid": 1, "started": "0", "boot_id": "b",
                "external": false, "socket": null, "conversation": conversation,
            }))
            .unwrap()
        };
        let mut outside = session("outside", "claude", Some(new));
        outside.external = true;
        let list = vec![
            outside,
            session("other", "claude", Some(old)),
            session("codex", "codex", Some(new)),
            session("unknown", "claude", None),
            session("open", "claude", Some(new)),
        ];
        let found = open_conversation(list.clone(), "claude", new).map(|s| s.id);
        assert_eq!(found.as_deref(), Some("open"));
        let none = "33333333-3333-4333-8333-333333333333";
        assert!(open_conversation(list, "claude", none).is_none());
    }

    #[test]
    fn a_design_account_rewrites_only_claude_and_never_in_containers() {
        let err = |r: Result<String>| r.unwrap_err().to_string();
        assert!(
            err(with_claude_account("codex", "codex", None, "studio")).contains("only to Claude")
        );
        assert!(err(with_claude_account("claude", "claude", None, "Bad")).contains("invalid"));
        let scope: crate::model::ContainerScope = serde_json::from_value(serde_json::json!(
            {"engine":"fixture","id":"a".repeat(64),"name":"fixture","user":"tester","started_at":"now","folder":"/work"}
        ))
        .unwrap();
        assert!(err(with_claude_account(
            "claude",
            "claude",
            Some(&scope),
            "studio"
        ))
        .contains("containers"));
    }

    #[test]
    fn checked_attach_requires_guard_success_and_preserves_external_config() {
        inventory_fixture("checked");
    }

    /// Only the device's dedicated refusal status means the terminal is gone; an older
    /// helper's plain failure, a missing or replaced cx (127), or a broken terminal
    /// is an attach failure. A dropped connection stays Dropped.
    #[test]
    fn remote_checked_attach_maps_only_the_gone_status_to_gone() {
        use std::os::unix::process::ExitStatusExt;
        let mut remote = crate::store::local_device();
        remote.target = Some("robot".into());
        let status = |code: i32| std::process::ExitStatus::from_raw(code << 8);
        assert!(remote_attach_ended(&remote, status(0)).is_ok());
        assert!(remote_attach_ended(&remote, status(GONE_EXIT))
            .unwrap_err()
            .is::<Gone>());
        for code in [1, 2, 126, 127] {
            let e = remote_attach_ended(&remote, status(code)).unwrap_err();
            assert!(!e.is::<Gone>() && !e.is::<Dropped>(), "{code}: {e:#}");
        }
        assert!(remote_attach_ended(&remote, status(255))
            .unwrap_err()
            .is::<Dropped>());
    }

    #[test]
    fn checked_attach_preserves_old_helper_legacy_path() {
        inventory_fixture("legacy_attach");
    }

    #[test]
    fn checked_attach_carries_the_viewers_ascii_switch_only_when_set() {
        let session: Session = serde_json::from_value(serde_json::json!({
            "id": "cx-a", "name": "shell", "directory": "/", "provider": "shell",
            "host": "h", "account": "a", "pid": 1, "started": "", "boot_id": "b",
            "external": false, "socket": null
        }))
        .unwrap();
        let request = |ascii| CheckedAttach {
            session: session.clone(),
            observe: false,
            guard: None,
            ascii,
        };
        // Older helpers deny unknown fields: an ordinary payload omits it.
        let plain = serde_json::to_value(request(false)).unwrap();
        assert!(plain.get("ascii").is_none());
        let ascii = serde_json::to_vec(&request(true)).unwrap();
        let parsed: CheckedAttach = serde_json::from_slice(&ascii).unwrap();
        assert!(parsed.ascii);
        let parsed: CheckedAttach = serde_json::from_value(plain).unwrap();
        assert!(!parsed.ascii);
    }

    #[test]
    fn checked_attach_metadata_is_bounded_and_guard_tokens_are_fixed() {
        assert!(parse_attach_payload(&"A".repeat(ATTACH_PAYLOAD_LIMIT + 1)).is_err());
        assert!(parse_attach_payload("not base64").is_err());
        for token in ["", "../guard", "/tmp/guard", "$(false)"] {
            assert!(!valid_attach_guard(token));
        }
        assert!(valid_attach_guard(&"a".repeat(64)));
        assert!(!valid_attach_guard(&"g".repeat(64)));
    }
    #[test]
    fn startup_sweep_removes_only_stale_unowned_attach_leftovers() {
        crate::store::isolate_test_state();
        let dir = state().unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        let make = |name: &str, aged: bool| {
            let path = dir.join(name);
            fs::write(&path, b"ok").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            if aged {
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
            path
        };
        let stale = make(&format!("attach-guard-{}", "a".repeat(64)), true);
        let ticket = make("attach-ticket-0123abcd", true);
        let fresh = make(&format!("attach-guard-{}", "b".repeat(64)), false);
        let held = make(&format!("attach-guard-{}", "c".repeat(64)), true);
        let _owner = fs::File::open(&held).unwrap();
        let current = make("attach-ticket", true);
        let other = make("attach-guard-notes", true);
        let unrelated = make("devices.json", true);
        sweep_attach_leftovers();
        assert!(!stale.exists() && !ticket.exists(), "stale leftovers stay");
        for kept in [&fresh, &held, &current, &other, &unrelated] {
            assert!(kept.exists(), "{} was removed", kept.display());
        }
    }

    #[test]
    fn terminal_generation_rejects_replaced_or_exited_server() {
        let mut observed = parse_snapshot("$1\t10\t100\t%2\t0\t42\t1\t1\t90")
            .unwrap()
            .remove(0);
        observed.server_start = Some("700".into());
        let first = terminal_identity(&observed, Some("700".into()))
            .unwrap()
            .unwrap();
        assert!(terminal_identity(&observed, Some("701".into())).is_err());
        assert!(terminal_identity(&observed, None).is_err());
        observed.server_start = Some("701".into());
        let replacement = terminal_identity(&observed, Some("701".into()))
            .unwrap()
            .unwrap();
        assert_ne!(
            replacement, first,
            "reused server PID/session number must produce a new generation"
        );
        observed.server_start = None;
        assert!(
            terminal_identity(&observed, Some("701".into()))
                .unwrap()
                .is_none(),
            "one observation cannot establish a stable generation"
        );
    }

    #[test]
    fn server_start_ticks_require_matching_live_process_metadata() {
        let stat = format!(
            "42 (name ) with (parens)) S {} 700",
            vec!["0"; 18].join(" ")
        );
        assert_eq!(parse_process_start_ticks(42, &stat).as_deref(), Some("700"));
        assert!(parse_process_start_ticks(43, &stat).is_none());
        assert!(parse_process_start_ticks(42, &stat.replace(") S ", ") Z ")).is_none());
        assert!(parse_process_start_ticks(42, &stat.replace("700", "unknown")).is_none());
        assert!(parse_process_start_ticks(42, "42 (short) S 0").is_none());
        assert!(process_start_ticks(std::process::id()).is_some());
    }

    #[test]
    fn runtime_snapshot_rejects_malformed_identity_and_framing() {
        let valid = "$1\t10\t100\t%2\t0\t42\t1\t1\t90";
        assert_eq!(parse_snapshot(valid).unwrap().len(), 1);
        for invalid in [
            "$1\t10\t100\t%2\t0\t42\t1\t1\t90\textra",
            "$1\t10\t100\t%2\t0\t42\t1\t1",
            "$name\t10\t100\t%2\t0\t42\t1\t1\t90",
            "$1\t10\t100\t%2\t2\t42\t1\t1\t90",
            "$1\t10\t100\t%2\t0\t0\t1\t1\t90",
            "$1\t10\t100\t%2\t0\t42\t0\t1\t90",
            "$1\t10\t100\t%2\t0\t42\t1\t1\t90\nforged",
        ] {
            assert!(parse_snapshot(invalid).is_err());
        }
    }

    #[test]
    fn runtime_snapshot_activity_is_optional_evidence() {
        let row = |activity: &str| {
            parse_snapshot(&format!("$1\t10\t100\t%2\t0\t42\t1\t1\t{activity}"))
                .unwrap()
                .remove(0)
                .activity
        };
        assert_eq!(row("1700000000"), Some(1_700_000_000));
        // Unknown or malformed activity loses its age, never the session.
        for unknown in ["", "0", "-5", "12x", "99999999999999999999999"] {
            assert_eq!(row(unknown), None, "{unknown:?}");
        }
        assert_eq!(idle_seconds(None), None);
        assert_eq!(
            idle_seconds(Some(u64::MAX)),
            Some(0),
            "future stamps are now"
        );
        assert!(idle_seconds(Some(1)).unwrap() > 1_000_000);
    }

    #[test]
    fn runtime_snapshot_accepts_cleared_pid_only_for_dead_pane() {
        let dead = parse_snapshot("$1\t\t100\t%2\t1\t42\t1\t1\t")
            .unwrap()
            .remove(0);
        assert_eq!(dead.pane_pid, 0);
        assert!(dead.ended());
        let expanded = parse_snapshot("$1\t\t100\t%2\t1\t42\t1\t2\t90")
            .unwrap()
            .remove(0);
        assert!(!expanded.ended());
        assert!(parse_snapshot("$1\t\t100\t%2\t0\t42\t1\t1\t90").is_err());
    }

    #[test]
    fn terminal_output_indicator_expires_and_rejects_future_or_invalid_time() {
        assert_eq!(
            recent_terminal_output("100", 102).as_deref(),
            Some("output")
        );
        assert_eq!(recent_terminal_output("100", 103), None);
        assert_eq!(recent_terminal_output("104", 103), None);
        assert_eq!(recent_terminal_output("0", 1), None);
        assert_eq!(recent_terminal_output("unknown", 103), None);
    }
    #[test]
    fn saved_container_scope_reconciles_explicit_evidence_and_complete_absence() {
        let c: crate::containers::Container = serde_json::from_value(serde_json::json!({
            "engine":"fixture", "id":"a".repeat(64), "name":"workspace", "image":"fixture", "state":"running",
            "started_at":"one", "devcontainer":true,"evidence":"label", "user":"dev", "folder":"/workspace", "workspace":null,
            "config":null,"network":"bridge", "networks":[],"ports":{},"allowed":true
        })).unwrap();
        let scope = c.scope();
        assert!(container_scope_current(&scope, &[c.clone()], true));
        assert!(
            container_scope_current(&scope, &[], false),
            "partial absence must preserve uncertainty"
        );
        assert!(
            !container_scope_current(&scope, &[], true),
            "complete absence must prune"
        );
        for change in ["stopped", "restart", "engine", "user", "access"] {
            let mut changed = c.clone();
            match change {
                "stopped" => changed.state = "exited".into(),
                "restart" => changed.started_at = "two".into(),
                "engine" => changed.engine = "different".into(),
                "user" => changed.user = "other".into(),
                _ => {
                    changed.devcontainer = false;
                    changed.allowed = false;
                }
            }
            assert!(
                !container_scope_current(&scope, &[changed], false),
                "explicit {change} evidence must prune even partial discovery"
            );
        }
    }

    #[test]
    fn docker_exec_recovery_reads_only_exact_invocation_prefix() {
        let parse = |args: &[&str]| {
            docker_exec_target(
                &args
                    .iter()
                    .map(|s| s.as_bytes().to_vec())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            parse(&[
                "docker",
                "exec",
                "-it",
                "--user",
                "dev",
                "--workdir=/projects/cx",
                "workspace",
                "bash",
                "secret prompt"
            ]),
            Some("workspace".into())
        );
        assert_eq!(
            parse(&["docker", "exec", "--", "workspace", "sh"]),
            Some("workspace".into())
        );
        for args in [
            vec!["docker", "--context", "other", "exec", "workspace", "sh"],
            vec!["docker", "exec", "--future-option", "workspace", "sh"],
            vec!["docker", "exec", "-d", "workspace", "sh"],
            vec!["docker", "exec", "--user"],
            vec!["docker", "exec", "evil;command", "sh"],
        ] {
            assert_eq!(parse(&args), None);
        }
    }
    #[test]
    fn activity_requires_known_native_status() {
        for status in ["working", "busy", "running"] {
            assert_eq!(normalized_activity(Some(status)), Some("running"));
        }
        assert_eq!(
            normalized_activity(Some("waiting_for_input")),
            Some("waiting")
        );
        assert_eq!(normalized_activity(Some("idle")), Some("idle"));
        assert_eq!(normalized_activity(Some("shell")), Some("idle"));
        assert_eq!(normalized_activity(None), None);
        assert_eq!(normalized_activity(Some("unrecognized")), None);
    }
    #[test]
    fn recovered_container_requires_running_allowed_exact_unique_identity() {
        let id = "a".repeat(64);
        let c: crate::containers::Container = serde_json::from_value(serde_json::json!({
            "engine":"fixture", "id":id, "name":"workspace", "image":"fixture", "state":"running",
            "started_at":"one", "devcontainer":true,"evidence":"label", "user":"dev", "folder":"/workspace", "workspace":null,
            "config":null,"network":"bridge", "networks":[],"ports":{},"allowed":true
        })).unwrap();
        assert!(recovered_container("workspace", &[c.clone()]).is_some());
        assert!(recovered_container(&id, &[c.clone()]).is_some());
        assert!(recovered_container(&id[..12], &[c.clone()]).is_none());
        assert!(recovered_container("workspace", &[c.clone(), c.clone()]).is_none());
        let mut stopped = c.clone();
        stopped.state = "exited".into();
        assert!(recovered_container("workspace", &[stopped]).is_none());
        let mut service = c;
        service.devcontainer = false;
        service.allowed = false;
        assert!(recovered_container("workspace", &[service]).is_none());
    }

    #[test]
    fn only_a_loaded_stopped_tmux_unit_is_restarted() {
        assert!(unit_is_stale("LoadState=loaded\nActiveState=inactive\n"));
        assert!(unit_is_stale("ActiveState=failed\nLoadState=loaded\n"));
        assert!(!unit_is_stale("LoadState=loaded\nActiveState=active\n"));
        assert!(!unit_is_stale("LoadState=loaded\nActiveState=activating\n"));
        assert!(!unit_is_stale(
            "LoadState=not-found\nActiveState=inactive\n"
        ));
        assert!(!unit_is_stale(""));
    }

    #[test]
    fn systemd_run_errors_are_summarized_and_bounded() {
        assert_eq!(
            bounded_stderr(b"\nFailed to start transient service unit: Unit cx-tmux-1.service was already loaded or has a fragment file.\nmore\n"),
            "Failed to start transient service unit: Unit cx-tmux-1.service was already loaded or has a fragment file."
        );
        assert_eq!(bounded_stderr(&[b'x'; 1000]).len(), 200);
        assert_eq!(bounded_stderr(b"a\x1b[31mb"), "a[31mb");
        assert_eq!(bounded_stderr(b""), "");
    }

    #[test]
    fn provider_commands_distinguish_fresh_and_native_resume() {
        assert_eq!(
            provider_command("codex", false, false, false).unwrap(),
            "codex"
        );
        assert_eq!(
            provider_command("codex", false, true, false).unwrap(),
            "codex resume --last"
        );
        assert_eq!(
            provider_command("codex", false, true, true).unwrap(),
            "codex resume"
        );
        assert_eq!(
            provider_command("codex", true, true, false).unwrap(),
            "codex resume --last --dangerously-bypass-approvals-and-sandbox"
        );
        assert_eq!(
            provider_command("claude", false, false, false).unwrap(),
            "claude"
        );
        assert_eq!(
            provider_command("claude", false, true, false).unwrap(),
            "claude --continue"
        );
        assert_eq!(
            provider_command("claude", false, true, true).unwrap(),
            "claude --resume"
        );
        assert_eq!(
            provider_command("claude", true, true, true).unwrap(),
            "claude --resume --dangerously-skip-permissions"
        );
        assert!(provider_command("shell", false, true, false).is_err());
        // A picker only applies when resuming.
        assert!(provider_command("claude", false, false, true).is_err());
        // YOLO never applies to a shell, fresh or not.
        assert_eq!(
            provider_command("shell", false, false, false).unwrap(),
            "shell"
        );
        assert!(provider_command("shell", true, false, false).is_err());
    }
    /// The table gives exactly the commands the per-provider matches gave before it.
    #[test]
    fn provider_commands_from_the_table_match_the_old_strings() {
        let old = |provider: &str, yolo: bool, resume: bool, pick: bool| -> Option<String> {
            if !resume && pick {
                return None;
            }
            let base = match (provider, resume, pick) {
                ("codex", false, _) => "codex",
                ("codex", true, false) => "codex resume --last",
                ("codex", true, true) => "codex resume",
                ("claude", false, _) => "claude",
                ("claude", true, false) => "claude --continue",
                ("claude", true, true) => "claude --resume",
                ("shell", false, false) => "shell",
                _ => return None,
            };
            let flag = match (provider, yolo) {
                (_, false) => "",
                ("codex", true) => " --dangerously-bypass-approvals-and-sandbox",
                ("claude", true) => " --dangerously-skip-permissions",
                _ => return None,
            };
            Some(format!("{base}{flag}"))
        };
        for provider in ["claude", "codex", "shell", "bash", ""] {
            for bits in 0..8 {
                let (yolo, resume, pick) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
                assert_eq!(
                    provider_command(provider, yolo, resume, pick).ok(),
                    old(provider, yolo, resume, pick),
                    "{provider} yolo={yolo} resume={resume} pick={pick}"
                );
            }
        }
    }
    /// Antigravity and opencode from the table: agy always full screen through its
    /// per-run `--settings` (one single-quoted word, so the login shell passes the JSON
    /// intact), opencode with its own server; neither has a picker cx can start.
    #[test]
    fn agy_and_opencode_commands_come_from_the_table() {
        let agy = r#"agy --settings '{"altScreenMode":"always"}'"#;
        assert_eq!(provider_command("agy", false, false, false).unwrap(), agy);
        assert_eq!(
            provider_command("agy", false, true, false).unwrap(),
            format!("{agy} -c")
        );
        assert_eq!(
            provider_command("agy", true, false, false).unwrap(),
            format!("{agy} --dangerously-skip-permissions")
        );
        assert_eq!(
            provider_command("agy", true, true, false).unwrap(),
            format!("{agy} -c --dangerously-skip-permissions")
        );
        assert_eq!(
            provider_command("opencode", false, false, false).unwrap(),
            "opencode --standalone"
        );
        assert_eq!(
            provider_command("opencode", false, true, false).unwrap(),
            "opencode --standalone -c"
        );
        assert_eq!(
            provider_command("opencode", true, false, false).unwrap(),
            "opencode --standalone --auto"
        );
        for (id, hint) in [
            ("agy", "/resume inside agy"),
            ("opencode", "/sessions inside opencode"),
        ] {
            let e = provider_command(id, false, true, true)
                .unwrap_err()
                .to_string();
            assert!(e.contains(hint), "{e}");
            assert!(provider_command(id, false, false, true).is_err());
        }
        // The quoted word is what a POSIX shell reads back as one argument.
        let out = Command::new("sh")
            .args(["-c", &format!("printf '%s\\n' {}", &agy[4..])])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "--settings\n{\"altScreenMode\":\"always\"}\n"
        );
    }
    /// Only Codex is known to parse SGR wheel bytes while its mouse flag looks stale;
    /// agy and opencode (and claude) get nothing then, never arrow keys.
    #[test]
    fn only_codex_takes_the_stale_wheel_fallback() {
        let fallback: Vec<&str> = crate::model::AGENTS
            .iter()
            .filter(|a| a.sgr_wheel_fallback)
            .map(|a| a.id)
            .collect();
        assert_eq!(fallback, ["codex"]);
    }
    /// The real table: agy's updater and daemons, `opencode serve` and opencode's other
    /// non-interactive commands are not agents; an updated binary (` (deleted)`) and the
    /// npm wrapper are.
    #[test]
    fn agy_and_opencode_processes_are_told_from_their_helpers() {
        use std::path::Path;
        let found = |exe: &str, argv: &[&str]| {
            let argv: Vec<Vec<u8>> = argv.iter().map(|a| a.as_bytes().to_vec()).collect();
            executable_agent(crate::model::AGENTS, Path::new(exe), &mut |n| {
                (argv.len() >= n).then(|| argv[..n].to_vec())
            })
        };
        let agy = "/home/u/.local/bin/agy";
        assert_eq!(found(agy, &["agy"]), Some("agy"));
        assert_eq!(found(agy, &["agy", "--settings", "{}", "-c"]), Some("agy"));
        assert_eq!(found(&format!("{agy} (deleted)"), &["agy"]), Some("agy"));
        for helper in [
            "--bg-updater",
            "remote-control",
            "acp",
            "agentapi",
            "mic-serve",
            "update",
        ] {
            assert_eq!(found(agy, &["agy", helper]), None, "{helper}");
            assert_eq!(found(&format!("{agy} (deleted)"), &["agy", helper]), None);
        }
        // A prompt that says "update" later on is still the agent.
        assert_eq!(found(agy, &["agy", "-c", "update"]), Some("agy"));
        let oc = "/usr/bin/opencode";
        assert_eq!(found(oc, &["opencode", "--standalone"]), Some("opencode"));
        assert_eq!(
            found(&format!("{oc} (deleted)"), &["opencode"]),
            Some("opencode")
        );
        assert_eq!(found(oc, &["opencode", "serve", "--service"]), None);
        assert_eq!(found(oc, &["opencode", "run", "hi"]), None);
        let wrapper = "/n/lib/node_modules/@opencode/cli/bin/opencode.cjs";
        assert_eq!(
            found("/usr/bin/node", &["node", wrapper, "--standalone"]),
            Some("opencode")
        );
        assert_eq!(found("/usr/bin/node", &["node", wrapper, "serve"]), None);
    }
    /// One opencode session is one agent: the npm wrapper (node running opencode.cjs)
    /// and the native child it starts both read as opencode, and `foreground_provider`
    /// walks breadth-first from the pane, so the outermost (the wrapper) answers for both.
    #[test]
    fn the_opencode_wrapper_and_its_child_are_one_agent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("lib/node_modules/@opencode/cli/bin");
        fs::create_dir_all(&module).unwrap();
        let wrapper = module.join("opencode.cjs");
        // (Copied by `cp`: with the file open for writing in this process, a child another
        // test forks holds it open too, and running it fails with "Text file busy".)
        let copy = |from: &str, to: &std::path::Path| {
            assert!(Command::new("cp")
                .arg(from)
                .arg(to)
                .status()
                .unwrap()
                .success());
        };
        // A stand-in `node` (a copied sh) running the wrapper's path as its script, which
        // starts a stand-in native `opencode` (a copied sleep).
        let node = dir.path().join("node");
        copy("/bin/sh", &node);
        let native = dir.path().join("opencode");
        copy("/bin/sleep", &native);
        for f in [&node, &native] {
            fs::set_permissions(f, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(&wrapper, format!("{} 30 & wait\n", native.display())).unwrap();
        let mut child = Command::new(&node).arg(&wrapper).spawn().unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let kid = loop {
            let kids =
                fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
            if let Some(k) = kids.split_whitespace().next() {
                break k.parse::<u32>().unwrap();
            }
            assert!(std::time::Instant::now() < deadline, "no child");
            thread::sleep(Duration::from_millis(10));
        };
        // (Exec of the stand-in may lag its fork.)
        while running_provider(kid) != Some("opencode") {
            assert!(std::time::Instant::now() < deadline, "child never opencode");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(running_provider(pid), Some("opencode"));
        let _ = Command::new("kill").arg(kid.to_string()).status();
        let _ = child.kill();
        let _ = child.wait();
    }
    /// A shell stop (an old viewer's StopSession on a pane it draws as a shell) is
    /// refused when the pane runs an agent under node, though tmux's pane command then
    /// reads `node`, not the agent's name: the descendant walk is script-aware.
    #[test]
    fn a_shell_stop_refuses_a_node_run_agent_in_the_pane() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("lib/node_modules/@opencode/cli/bin");
        fs::create_dir_all(&module).unwrap();
        let wrapper = module.join("opencode.cjs");
        // (Not `exec`: the stand-in node must stay the process.)
        fs::write(&wrapper, "sleep 30; :\n").unwrap();
        let node = dir.path().join("node");
        fs::copy("/bin/sh", &node).unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
        // The pane's shell, with the npm opencode as its child.
        let mut shell = Command::new("/bin/sh")
            .args([
                "-c",
                &format!("{} {} & wait", node.display(), wrapper.display()),
            ])
            .process_group(0)
            .spawn()
            .unwrap();
        let pane = shell.id();
        // Until the child has exec'd the stand-in node it is still the shell (a slow
        // runner caught it there, its command line the shell's): wait for node itself.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !fs::read_to_string(format!("/proc/{pane}/task/{pane}/children"))
            .unwrap_or_default()
            .split_whitespace()
            .any(|child| fs::read_link(format!("/proc/{child}/exe")).is_ok_and(|exe| exe == node))
        {
            assert!(std::time::Instant::now() < deadline, "no child");
            thread::sleep(Duration::from_millis(10));
        }
        let refused = reject_provider_descendants(pane);
        unsafe { libc::kill(-(pane as i32), libc::SIGKILL) };
        let _ = shell.wait();
        let e = refused.expect_err("a node-run opencode under the shell was not refused");
        assert!(e.to_string().contains("running an agent"), "{e}");
        // A plain shell tree is not refused.
        let mut plain = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .unwrap();
        assert!(reject_provider_descendants(plain.id()).is_ok());
        let _ = plain.kill();
        let _ = plain.wait();
    }
    #[test]
    fn running_agents_are_found_by_executable_or_script_only() {
        use crate::model::{Agent, CLAUDE};
        use std::path::Path;
        const DAEMONED: Agent = Agent {
            id: "tool",
            exe: "tool",
            script: Some("/tool/cli.js"),
            not_agent_args: &["serve", "--bg-updater"],
            ..CLAUDE
        };
        let agents: &[Agent] = &[crate::model::CLAUDE, crate::model::CODEX, DAEMONED];
        let found = |exe: &str, argv: &[&str]| {
            let argv: Vec<Vec<u8>> = argv.iter().map(|a| a.as_bytes().to_vec()).collect();
            executable_agent(agents, Path::new(exe), &mut |n| {
                (argv.len() >= n).then(|| argv[..n].to_vec())
            })
        };
        assert_eq!(found("/usr/bin/codex", &["codex"]), Some("codex"));
        assert_eq!(found("/usr/bin/codex (deleted)", &["codex"]), Some("codex"));
        assert_eq!(
            found("/h/.local/share/claude/versions/2.1.3", &["claude"]),
            Some("claude")
        );
        assert_eq!(
            found(
                "/h/.local/share/claude/versions/2.1.3 (deleted)",
                &["claude"]
            ),
            Some("claude")
        );
        assert_eq!(found("/h/other/versions/2.1.3", &["x"]), None);
        assert_eq!(
            found(
                "/usr/bin/node",
                &["node", "/lib/@openai/codex/bin/codex.js", "hi"]
            ),
            Some("codex")
        );
        assert_eq!(
            found(
                "/usr/bin/bun",
                &["bun", "/x/@anthropic-ai/claude-code/cli.js"]
            ),
            Some("claude")
        );
        assert_eq!(found("/usr/bin/node", &["node", "/srv/app.js"]), None);
        assert_eq!(found("/usr/bin/node", &["node"]), None);
        assert_eq!(found("/usr/bin/python3", &["python3", "codex"]), None);
        // A helper process of an agent's binary (an updater, a daemon) is not the agent;
        // only the first argument decides, so a prompt saying "serve" never does.
        assert_eq!(found("/opt/tool", &["tool"]), Some("tool"));
        assert_eq!(found("/opt/tool", &["tool", "fix", "serve"]), Some("tool"));
        assert_eq!(found("/opt/tool", &["tool", "serve"]), None);
        assert_eq!(
            found("/opt/tool (deleted)", &["tool", "--bg-updater"]),
            None
        );
        assert_eq!(
            found("/usr/bin/node", &["node", "/a/tool/cli.js"]),
            Some("tool")
        );
        assert_eq!(
            found("/usr/bin/node", &["node", "/a/tool/cli.js", "serve"]),
            None
        );
    }
    /// A session whose shown pane ended (its start reads `unknown`) used to be refused
    /// as an "invalid managed session identity", so it could be neither attached nor
    /// stopped. It stops by its record and tmux generation now, a still-running pane
    /// with it only when the whole session was confirmed.
    #[test]
    fn a_session_whose_pane_ended_stops_by_its_generation() {
        crate::store::isolate_test_state();
        let sock = socket().unwrap();
        struct Server(PathBuf);
        impl Drop for Server {
            fn drop(&mut self) {
                // Only this test's own server, by its explicit socket.
                let _ = Command::new(tmux_executable())
                    .arg("-S")
                    .arg(&self.0)
                    .arg("kill-server")
                    .env_remove("TMUX")
                    .env_remove("TMUX_PANE")
                    .output();
            }
        }
        let _server = Server(sock.clone());
        let run = |args: &[&str]| -> String {
            let mut c = tmux(true).unwrap();
            c.env_remove("TMUX").env_remove("TMUX_PANE").args(args);
            output(c).unwrap()
        };
        let id = format!("cx-{}", "ab".repeat(32));
        run(&[
            "new-session",
            "-d",
            "-s",
            &id,
            "-x",
            "80",
            "-y",
            "24",
            "sleep 0.3",
        ]);
        run(&["set-option", "-w", "-t", &id, "remain-on-exit", "on"]);
        // Its second window still runs.
        run(&["new-window", "-d", "-t", &id, "sleep 30"]);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while run(&[
            "display-message",
            "-p",
            "-t",
            &format!("{id}:0"),
            "#{pane_dead}",
        ]) != "1"
        {
            assert!(std::time::Instant::now() < deadline, "the pane never ended");
            thread::sleep(Duration::from_millis(20));
        }
        let created = run(&[
            "display-message",
            "-p",
            "-t",
            &format!("{id}:0"),
            "#{session_created}",
        ]);
        let pid: u32 = run(&[
            "display-message",
            "-p",
            "-t",
            &format!("{id}:0"),
            "#{pane_pid}",
        ])
        .parse()
        .unwrap_or(0);
        let started = format!("{created}:unknown");
        let boot = identity().2;
        let record: Session = serde_json::from_value(serde_json::json!({
            "id": id, "name": "ended", "directory": "/tmp", "provider": "claude",
            "account": "tester", "host": "workstation", "pid": pid, "started": started,
            "boot_id": boot, "external": false
        }))
        .unwrap();
        fs::write(
            state().unwrap().join(format!("{id}.json")),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        run(&["select-window", "-t", &format!("{id}:0")]);
        // An older viewer that never confirmed the whole session: refused.
        let e = stop_agent(&id, pid, &started, &boot, "claude", false).unwrap_err();
        assert!(e.to_string().contains("multiple panes"), "{e}");
        // Another tmux generation under the same name: refused.
        let e = stop_agent(&id, pid, "1:unknown", &boot, "claude", true).unwrap_err();
        assert!(e.to_string().contains("changed"), "{e}");
        let done = stop_agent(&id, pid, &started, &boot, "claude", true).unwrap();
        assert_eq!(done["status"], "stopped", "{done}");
        assert!(!ids(true).unwrap_or_default().contains(&id));
    }
    #[test]
    fn foreign_names_are_plain_and_never_cx_own() {
        for ok in ["paper-fathom", "a", "build_2", &"x".repeat(64)] {
            assert!(foreign_session_name(ok), "{ok}");
        }
        for bad in [
            "",
            &"x".repeat(65),
            "-t",
            "a:b",
            "a.b",
            "a*",
            "a b",
            "cxctl",
            "cxcmd-00",
            "cx-1",
            "$1",
            "=a",
        ] {
            assert!(!foreign_session_name(bad), "{bad}");
        }
    }
    /// A session a script started on the managed server under its own name (no cx
    /// record) used to be refused everywhere as an "invalid managed session identity":
    /// no preview, no attach, no stop. It stops by its observed identity now, and a
    /// stale identity is still refused.
    #[test]
    fn a_session_started_outside_cx_on_its_server_stops_by_identity() {
        crate::store::isolate_test_state();
        let sock = socket().unwrap();
        struct Server(PathBuf);
        impl Drop for Server {
            fn drop(&mut self) {
                let _ = Command::new(tmux_executable())
                    .arg("-S")
                    .arg(&self.0)
                    .arg("kill-server")
                    .env_remove("TMUX")
                    .env_remove("TMUX_PANE")
                    .output();
            }
        }
        let _server = Server(sock);
        let run = |args: &[&str]| -> String {
            let mut c = tmux(true).unwrap();
            c.env_remove("TMUX").env_remove("TMUX_PANE").args(args);
            output(c).unwrap()
        };
        let id = "paper-test";
        run(&[
            "new-session",
            "-d",
            "-s",
            id,
            "-x",
            "80",
            "-y",
            "24",
            "sleep 30",
        ]);
        let target = ids(true).unwrap().into_iter().next().expect("its session");
        let s = inspect(true, &target).unwrap();
        assert_eq!(s.id, id);
        assert!(!s.external);
        // An attach of it is no longer refused for its name.
        let device = crate::store::local_device();
        assert!(attach_tmux_command(&device, &s, true).is_ok());
        let e = stop_shell(id, s.pid, "1:2", &s.boot_id, true).unwrap_err();
        assert!(e.to_string().contains("changed"), "{e}");
        let done = stop_shell(id, s.pid, &s.started, &s.boot_id, true).unwrap();
        assert_eq!(done["status"], "stopped", "{done}");
        assert!(ids(true).unwrap_or_default().is_empty());
    }
    #[test]
    fn a_shell_stop_guard_names_every_agent_executable() {
        assert_eq!(
            no_agent_command_guard(&crate::model::AGENTS[..2]),
            "#{&&:#{!=:#{pane_current_command},claude},#{!=:#{pane_current_command},codex}}"
        );
        assert_eq!(
            no_agent_command_guard(crate::model::AGENTS),
            "#{&&:#{!=:#{pane_current_command},claude},#{&&:#{!=:#{pane_current_command},codex},#{&&:#{!=:#{pane_current_command},agy},#{!=:#{pane_current_command},opencode}}}}"
        );
        assert_eq!(
            no_agent_command_guard(&crate::model::AGENTS[..1]),
            "#{!=:#{pane_current_command},claude}"
        );
        assert_eq!(no_agent_command_guard(&[]), "1");
    }
    fn assert_probe_child_stopped(pid: &str) {
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        loop {
            let stat = fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
            if stat.is_err()
                || stat
                    .unwrap()
                    .rsplit_once(')')
                    .unwrap()
                    .1
                    .trim_start()
                    .starts_with('Z')
            {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "probe child still executing"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn shell_labels_never_include_arguments_or_terminal_controls() {
        assert_eq!(shell_command_label("cargo"), Some("cargo".into()));
        assert_eq!(shell_command_label("python3"), Some("python3".into()));
        for name in [
            "bash",
            "fish",
            "env",
            "curl -H secret",
            "TOKEN=secret",
            "evil\x1b[31m",
            "$(secret)",
            "",
        ] {
            assert!(shell_command_label(name).is_none(), "{name:?}");
        }
    }
    #[test]
    fn codex_workspace_argument_ignores_prompt_and_config_values() {
        let parse = |args: &[&str]| {
            codex_directory_arg(
                &args
                    .iter()
                    .map(|s| s.as_bytes().to_vec())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            parse(&["codex", "-C", "/projects/cx"]),
            Some("/projects/cx".into())
        );
        assert_eq!(
            parse(&["codex", "resume", "--last", "--cd=/projects/cx"]),
            Some("/projects/cx".into())
        );
        assert_eq!(
            parse(&["codex", "-C../quoted ' ☃"]),
            Some("../quoted ' ☃".into())
        );
        assert_eq!(
            parse(&["codex", "-c", "--cd=/misleading", "-C", "/correct"]),
            Some("/correct".into())
        );
        assert_eq!(parse(&["codex", "--", "-C", "/prompt"]), None);
        assert_eq!(parse(&["codex", "--future-option", "-C", "/unknown"]), None);
        assert_eq!(parse(&["codex", "-C"]), None);
    }

    #[test]
    fn provider_directory_rejects_pid_reuse() {
        let process = ProcessIdentity {
            pid: std::process::id(),
            start_ticks: "wrong".into(),
            native_id: None,
        };
        assert_eq!(provider_directory("claude", &process), None);
    }

    #[test]
    fn unknown_provider_directory_is_not_a_session_title() {
        let fallback = "codex · old-project".to_owned();
        let named = crate::session_titles::NativeMetadata {
            title: Some("Current task".into()),
            ..Default::default()
        };
        assert_eq!(
            automatic_provider_name("codex", Some(&named), true, None, fallback.clone()),
            "Current task"
        );
        let unselected = crate::session_titles::NativeMetadata {
            current_thread_unknown: true,
            ..named
        };
        // With no live terminal title, an unknown selection falls back to the
        // provider name rather than reviving a stale workspace label.
        assert_eq!(
            automatic_provider_name("codex", Some(&unselected), true, None, fallback.clone()),
            "codex"
        );
        // The provider's own terminal title (the switched thread's name) relabels
        // the session even when CX cannot pin the thread's directory.
        assert_eq!(
            automatic_provider_name(
                "codex",
                Some(&unselected),
                true,
                Some("project-nebula"),
                fallback.clone()
            ),
            "project-nebula"
        );
        assert_eq!(
            automatic_provider_name("codex", None, true, None, fallback.clone()),
            "codex"
        );
        assert_eq!(
            automatic_provider_name("codex", None, false, None, fallback.clone()),
            fallback
        );
    }

    #[test]
    fn generated_session_names_follow_provider_workspace_and_keep_custom_names() {
        let mut session = Session {
            terminal: None,
            id: "fixture".into(),
            name: "shell · scaling-law".into(),
            named: false,
            directory: "/projects/scaling-law".into(),
            provider: "shell".into(),
            host: "host".into(),
            account: "account".into(),
            pid: 1,
            started: "start".into(),
            boot_id: "boot".into(),
            external: false,
            socket: None,
            launcher: None,
            process: None,
            activity: None,
            agent_tasks: vec![],
            idle_seconds: None,
            conversation: None,
            pinned_at: None,
            origin: None,
            container: None,
            successor: None,
            replaces: None,
            name_from: None,
            generation: None,
            switched: false,
        };
        assert_eq!(
            current_session_name(&session, "codex", "/projects/cx"),
            "codex · cx"
        );
        assert_eq!(
            current_session_name(&session, "shell", "/projects/new"),
            "New shell"
        );
        for blank in ["", "  \t "] {
            session.name = blank.into();
            assert_eq!(
                current_session_name(&session, "codex", "/projects/cx"),
                "codex · cx"
            );
        }
        session.name = "My important work".into();
        assert_eq!(
            current_session_name(&session, "codex", "/projects/cx"),
            "My important work"
        );
        assert_eq!(default_session_name("shell", "/"), "New shell");
        session.name = "shell-123456-654321".into();
        session.id = format!("cx-{:x}", Sha256::digest(b"123456-654321"));
        assert_eq!(
            current_session_name(&session, "shell", "/projects/cx"),
            "New shell"
        );
        session.id = "unrelated-id".into();
        assert_eq!(
            current_session_name(&session, "shell", "/projects/cx"),
            "shell-123456-654321"
        );
        assert!(!follows_provider_title(&session));
        assert_eq!(chosen(&session).as_deref(), Some("shell-123456-654321"));
        // An adopted terminal's saved name is its title at adoption, not a choice:
        // a rename in the agent replaces it, and it stays only as the fallback.
        session.provider = "claude".into();
        session.name = "crane-ml-e4".into();
        session.origin = Some(crate::model::ExternalOrigin {
            kind: "terminal".into(),
            tty: "/dev/pts/3".into(),
            leader: crate::model::ProcessIdentity {
                pid: 1,
                start_ticks: "1".into(),
                native_id: None,
            },
            holder: None,
        });
        assert!(follows_provider_title(&session));
        assert_eq!(chosen(&session), None, "a successor does not copy it");
        assert_eq!(
            current_session_name(&session, "claude", "/projects/cx"),
            "crane-ml-e4"
        );
        // A rename in cx wins over the agent's title, a moved-in terminal's too, until
        // it is cleared; even a name that looks generated stays the user's.
        session.named = true;
        assert!(!follows_provider_title(&session));
        assert_eq!(chosen(&session).as_deref(), Some("crane-ml-e4"));
        session.name = default_session_name("claude", "/projects/cx");
        assert!(!automatically_named(&session));
        // The same holds for a name a successor took over from its predecessor's Claude.
        session.name = "drone-wiring".into();
        let origin = session.origin.take();
        assert_eq!(chosen(&session).as_deref(), Some("drone-wiring"));
        session.named = false;
        assert_eq!(chosen(&session).as_deref(), Some("drone-wiring"), "by -n");
        session.name_from = Some(crate::model::NameFrom {
            session: "cx-1".into(),
            name: "drone-wiring".into(),
            hook: true,
        });
        assert_eq!(chosen(&session), None);
        assert_eq!(
            current_session_name(&session, "claude", "/projects/cx"),
            "drone-wiring"
        );
        let native = |title: &str, suffixed| crate::session_titles::NativeMetadata {
            title: Some(title.into()),
            suffixed,
            ..Default::default()
        };
        for (title, suffixed, carried) in [
            ("drone-wiring-soft-gem", true, true),
            ("drone-wiring-board", false, false),
            ("boat-tests-soft-gem", true, false),
        ] {
            let native = native(title, suffixed);
            assert_eq!(
                still_carried(Some(&session), Some(&native)),
                carried,
                "{title}"
            );
        }
        session.named = true;
        assert_eq!(chosen(&session).as_deref(), Some("drone-wiring"));
        session.name_from = None;
        session.name = default_session_name("claude", "/projects/cx");
        session.origin = origin;
        let (name, origin) = (session.name.clone(), session.origin.take());
        session.named = false;
        session.name = default_session_name(&session.provider, &session.directory);
        assert_eq!(chosen(&session), None, "a default name is not copied");
        (session.name, session.origin) = (name, origin);
        session.named = false;
        session.name = "crane-ml-e4".into();
        let renamed = crate::session_titles::NativeMetadata {
            title: Some("renamed-in-claude".into()),
            ..Default::default()
        };
        assert_eq!(
            automatic_provider_name("claude", Some(&renamed), false, None, "crane-ml-e4".into()),
            "renamed-in-claude"
        );
    }

    #[test]
    fn command_validation_is_bounded() {
        for text in [
            "".into(),
            "   ".into(),
            "bad\0text".into(),
            "x".repeat(8193),
        ] {
            assert!(validate_command(&RunCommand {
                directory: "/tmp".into(),
                command: text
            })
            .is_err());
        }
        assert!(validate_command(&RunCommand {
            directory: "~".into(),
            command: "printf '%s' 'quotes; spaces ☃'".into()
        })
        .is_ok());
    }

    #[test]
    fn native_command_fixture() {
        let Ok(payload) = std::env::var("CX_COMMAND_PTY_FIXTURE") else {
            return;
        };
        let request: RunCommand = serde_json::from_str(&payload).unwrap();
        execute_command(&request).unwrap();
    }

    #[test]
    fn bash_monitor_mode_is_disabled_for_noninteractive_probe_work() {
        let fixture = tempfile::tempdir().unwrap();
        let pid_path = fixture.path().join("child.pid");
        let mut command = Command::new("/bin/bash");
        command.args([
            "--noprofile",
            "--norc",
            "-i",
            "-m",
            "-c",
            "set +m; sleep 5 & echo $! > \"$1\"; wait",
            "probe",
        ]);
        command.arg(&pid_path);
        let start = std::time::Instant::now();
        assert!(!bounded_provider_check(command, Duration::from_millis(150)));
        assert!(start.elapsed() < Duration::from_secs(1));
        let pid = fs::read_to_string(pid_path).unwrap();
        assert_probe_child_stopped(&pid);
    }
    #[test]
    fn exited_probe_wrappers_do_not_leave_background_work() {
        for exit in ["0", "1"] {
            let fixture = tempfile::tempdir().unwrap();
            let pid_path = fixture.path().join("child.pid");
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "sleep 5 & echo $! > \"$1\"; exit \"$2\"", "probe"]);
            command.arg(&pid_path).arg(exit);
            assert_eq!(
                bounded_provider_check(command, Duration::from_millis(150)),
                exit == "0"
            );
            let pid = fs::read_to_string(pid_path).unwrap();
            assert_probe_child_stopped(&pid);
        }
    }
    #[test]
    fn provider_probe_requires_success_and_bounds_wrappers() {
        let mut good = Command::new("sh");
        good.args(["-c", "exit 0"]);
        assert!(bounded_provider_check(good, Duration::from_millis(150)));
        let mut broken = Command::new("sh");
        broken.args(["-c", "echo broken >&2; exit 1"]);
        assert!(!bounded_provider_check(broken, Duration::from_millis(150)));
        let mut stalled = Command::new("sh");
        stalled.args(["-c", "sleep 5 & wait"]);
        let start = std::time::Instant::now();
        assert!(!bounded_provider_check(stalled, Duration::from_millis(150)));
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn launches_trust_a_recent_probe_of_the_same_shell_only() {
        crate::store::isolate_test_state();
        let record = |shell: &str, at: u64| {
            let probe = ProviderProbe {
                shell: shell.into(),
                at,
                available: [("claude".to_string(), None)].into(),
                codex_no_daemon: false,
                direct: Default::default(),
            };
            crate::store::write_state(PROBE_FILE, &probe, PROBE_LIMIT).unwrap();
        };
        assert!(
            recorded_probe("/bin/bash").is_none(),
            "nothing recorded yet"
        );
        record("/bin/bash", now_secs() - 5);
        let probe = recorded_probe("/bin/bash").expect("recent probe");
        assert!(probe.available("claude") && !probe.available("codex"));
        assert!(!probe.available("shell"));
        assert!(
            probe.current_for("claude"),
            "a wrapper without a file is trusted"
        );
        // Another launch shell, an expired record or a clock gone backwards: probe again.
        assert!(recorded_probe("/usr/bin/fish").is_none());
        record("/bin/bash", now_secs() - PROBE_TTL);
        assert!(recorded_probe("/bin/bash").is_none());
        record("/bin/bash", now_secs() + 60);
        assert!(recorded_probe("/bin/bash").is_none());
        // An older cx's record (one field per agent) is stale: probed again.
        let old = serde_json::json!({"shell": "/bin/bash", "at": now_secs() - 5,
            "claude": true, "codex": false, "codex_no_daemon": false});
        crate::store::write_state(PROBE_FILE, &old, PROBE_LIMIT).unwrap();
        assert!(recorded_probe("/bin/bash").is_none());
        // What it found holds only for the files that were probed, for every agent.
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, "new").unwrap();
            path.to_str().unwrap().to_owned()
        };
        let (codex, claude) = (file("codex"), file("claude"));
        let mut probe = ProviderProbe {
            shell: "/bin/bash".into(),
            at: now_secs(),
            available: [
                ("codex".to_string(), ProbedBinary::of(&codex)),
                ("claude".to_string(), ProbedBinary::of(&claude)),
            ]
            .into(),
            codex_no_daemon: true,
            direct: Default::default(),
        };
        assert!(probe.current_for("claude") && probe.current_for("codex"));
        fs::write(&claude, "updated").unwrap();
        assert!(
            !probe.current_for("claude"),
            "an updated claude is probed again"
        );
        probe
            .available
            .insert("claude".into(), ProbedBinary::of(&claude));
        assert!(probe.current_for("claude"));
        fs::write(&codex, "older").unwrap();
        assert!(
            !probe.current_for("codex"),
            "a replaced codex is probed again"
        );
        probe.available.insert("codex".into(), None);
        assert!(
            !probe.current_for("codex"),
            "--no-daemon holds only for a known file"
        );
        probe.codex_no_daemon = false;
        assert!(
            probe.current_for("codex"),
            "without the flag any codex launches"
        );
        assert!(!probe.current_for("agy"), "not found: probed again");
        assert_eq!(ProbedBinary::of("codex"), None, "never a relative path");
        let marked = b"motd CX-AGENT-PATH noise\nCX-AGENT-PATH\n/usr/bin/claude\n";
        assert_eq!(
            marked_path(marked, "CX-AGENT-PATH").as_deref(),
            Some("/usr/bin/claude")
        );
    }
    /// An agent's auto-update (agy replaces its binary while it runs) makes only that
    /// agent's record stale: the next Claude launch keeps trusting the probe, and the
    /// changed agent alone is probed again and merged in.
    #[test]
    fn an_updated_agent_makes_only_its_own_probe_stale() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, "v1").unwrap();
            path.to_str().unwrap().to_owned()
        };
        let (claude, codex, agy) = (file("claude"), file("codex"), file("agy"));
        let probe = ProviderProbe {
            shell: "/bin/bash".into(),
            at: now_secs() - 30,
            available: [
                ("claude".to_string(), ProbedBinary::of(&claude)),
                ("codex".to_string(), ProbedBinary::of(&codex)),
                ("agy".to_string(), ProbedBinary::of(&agy)),
                ("opencode".to_string(), None),
            ]
            .into(),
            codex_no_daemon: true,
            direct: Default::default(),
        };
        fs::write(&agy, "v2, updated").unwrap();
        for id in ["claude", "codex", "opencode"] {
            assert!(probe.current_for(id), "{id} stays trusted");
        }
        assert!(!probe.current_for("agy"));
        let at = probe.at;
        let probe = probe.with_agent("agy", ProbedBinary::of(&agy).map(Some), None);
        assert!(probe.current_for("agy") && probe.current_for("claude"));
        assert_eq!(probe.at, at, "a partial probe never extends the record");
        assert_eq!(probe.available["claude"], ProbedBinary::of(&claude));
        // Gone since: no longer available, the others kept.
        let probe = probe.with_agent("agy", None, None);
        assert!(!probe.available("agy") && probe.available("claude"));
        // Codex's file changed: only codex is stale, its --no-daemon decided again.
        fs::write(&codex, "v2").unwrap();
        assert!(!probe.current_for("codex") && probe.current_for("claude"));
        let probe = probe.with_agent("codex", Some(ProbedBinary::of(&codex)), Some(false));
        assert!(probe.current_for("codex") && !probe.codex_no_daemon);
        let probe = probe.with_agent("codex", Some(None), Some(true));
        assert!(
            !probe.codex_no_daemon,
            "--no-daemon holds only for a known file"
        );
    }
    #[test]
    fn tmux_list_arguments_keep_a_trailing_semicolon() {
        assert_eq!(tmux_literal("plain".into()), "plain");
        assert_eq!(tmux_literal("in;side".into()), "in;side");
        assert_eq!(tmux_literal("end;".into()), "end\\;");
        assert_eq!(tmux_literal("end\\;".into()), "end\\\\;");
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        // What tmux makes of them in a `;` list (a private server, never cx's).
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s");
        let tmux = || {
            let mut c = Command::new("tmux");
            c.arg("-S").arg(&sock).arg("-f").arg("/dev/null");
            c
        };
        assert!(tmux()
            .args(["set", "-g", "exit-empty", "off", ";", "start-server"])
            .status()
            .unwrap()
            .success());
        let values = ["end;", "end\\;", "in;side", "plain"];
        let mut set = tmux();
        for (i, v) in values.iter().enumerate() {
            set.args(["set-environment", "-g", &format!("V{i}")])
                .arg(tmux_literal(v.to_string()))
                .arg(";");
        }
        set.args(["set-environment", "-g", "LAST", "ok"]);
        let ok = set.status().unwrap().success();
        let shown = tmux().args(["show-environment", "-g"]).output().unwrap();
        let _ = tmux().arg("kill-server").status();
        assert!(ok);
        let shown = String::from_utf8_lossy(&shown.stdout);
        for (i, v) in values.iter().enumerate() {
            assert!(shown.lines().any(|l| l == format!("V{i}={v}")), "{v}");
        }
        assert!(shown.lines().any(|l| l == "LAST=ok"));
    }
    #[test]
    fn fish_palette_reset_is_after_config_before_command() {
        if !std::path::Path::new("/usr/bin/fish").exists() {
            return;
        }
        let mut command = Command::new("/usr/bin/fish");
        command.args([
            "--no-config",
            "--init-command",
            FISH_VIEWER_PALETTE,
            "-c",
            "printf AFTER",
        ]);
        let output = command.output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            b"\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\AFTER"
        );
    }
    #[test]
    fn an_ended_session_detaches_its_clients_and_only_launch_failures_are_held() {
        // `exit` or a quit agent returns the viewer to cx, never onto another session.
        assert!(managed_config()
            .lines()
            .any(|l| l.trim() == "set -g detach-on-destroy on"));
        // The startup hold keeps a pane only for 126/127, and kills just that pane.
        assert!(LAUNCH_FAILURE_ONLY.contains("#{!=:#{pane_dead_status},126}"));
        assert!(LAUNCH_FAILURE_ONLY.contains("#{!=:#{pane_dead_status},127}"));
        assert!(LAUNCH_FAILURE_ONLY.ends_with("'kill-pane'"));
        // A missed SIGCHLD during the hold is recovered within 2 s, for the whole grace.
        let at: Vec<u32> = REAP_NUDGES.iter().map(|d| d.parse().unwrap()).collect();
        let grace: u32 = STARTUP_GRACE.parse().unwrap();
        assert!(at[0] <= 2 && grace - at[at.len() - 1] <= 2, "{at:?}");
        assert!(
            at.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] <= 2),
            "{at:?}"
        );
    }
    #[test]
    fn managed_detach_is_ctrl_backslash_with_a_tappable_chip() {
        let config = include_str!("../assets/tmux.conf");
        let lines: Vec<_> = config.lines().collect();
        assert!(lines.contains(&"bind-key -n 'C-\\' detach-client"));
        assert!(lines.contains(&"bind-key -n MouseDown1StatusLeft detach-client"));
        // A running server that sourced an older config releases Ctrl+] too.
        assert!(lines.contains(&"unbind-key -n C-]"));
        assert!(!lines
            .iter()
            .any(|l| l.contains("C-]") && l.contains("detach")));
        assert!(config.contains("⏏ detach") && config.contains("[detach]"));
        let legacy = without_status_mouse(config);
        assert!(!legacy.contains("MouseDown1StatusLeft") && !legacy.contains("⏏"));
        assert!(legacy.contains("detach: ") && legacy.contains("'C-\\' detach-client"));
        assert!(!legacy
            .lines()
            .any(|l| !l.starts_with('#') && l.contains("@cx_title")));
        // The clickable status-left is the chip alone: the title and the
        // copy-mode hint live in the window cell, so tapping them never detaches.
        let left = lines
            .iter()
            .find(|l| l.starts_with("set -g status-left '"))
            .unwrap();
        assert_eq!(
            *left,
            "set -g status-left '#[reverse]#{?@cx_ascii, [detach] , ⏏ detach }#[noreverse] '"
        );
        assert!(lines.contains(
            &"set -g window-status-current-format '#{?pane_in_mode,Scroll: y copy / Esc,cx#{?@cx_ascii, | , · }#{@cx_title}}'"
        ));
        // Legacy (tmux < 3.0) status text is ASCII for every viewer.
        let legacy_left = legacy
            .lines()
            .find(|l| l.starts_with("set -g status-left '"))
            .unwrap();
        assert!(legacy_left.is_ascii());
    }
    #[test]
    fn managed_launcher_preserves_fish_palette_quoting() {
        if !std::path::Path::new("/usr/bin/fish").exists() {
            return;
        }
        let config = include_str!("../assets/tmux.conf");
        let parser = config
            .lines()
            .find_map(|line| {
                line.strip_prefix("set -g default-shell '")
                    .and_then(|s| s.strip_suffix('\''))
            })
            .expect("managed launcher must select its command parser");
        let args = [
            "/usr/bin/fish",
            "--no-config",
            "--init-command",
            FISH_VIEWER_PALETTE,
            "-c",
            "printf AFTER",
        ];
        let command = format!(
            "exec env CX_VIEWER_THEME=1 {}",
            args.iter()
                .map(|arg| quote(arg))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let output = Command::new(parser)
            .args(["-c", &command])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.stdout,
            b"\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\AFTER"
        );
    }
    #[test]
    fn stalled_terminfo_is_bounded_and_reaped() {
        let fixture = tempfile::tempdir().unwrap();
        let pid_path = fixture.path().join("probe-pid");
        let mut command = Command::new("sh");
        command.args(["-c", "echo $$ > \"$1\"; exec sleep 5", "probe"]);
        command.arg(&pid_path);
        let start = std::time::Instant::now();
        assert!(!bounded_terminfo(command));
        assert!(start.elapsed() < Duration::from_secs(1));
        let pid = fs::read_to_string(pid_path).unwrap();
        assert!(!PathBuf::from(format!("/proc/{}", pid.trim())).exists());
    }

    #[test]
    fn stop_external_refuses_a_changed_boot_or_an_unlisted_terminal() {
        let origin: crate::model::ExternalOrigin = serde_json::from_value(serde_json::json!({
            "kind": "terminal", "tty": "/dev/pts/4",
            "leader": {"pid": std::process::id(), "start_ticks": "1"},
            "holder": {"pid": 1, "start_ticks": "1"}
        }))
        .unwrap();
        let boot = identity().2;
        let e = stop_external("ext-0123456789abcdef", &origin, "other-boot").unwrap_err();
        assert!(e.to_string().contains("restarted"), "{e}");
        // (Outside tests/isolate.sh a debug build lists no terminal at all; inside, this
        // leader identity matches none.)
        let e = stop_external("ext-0123456789abcdef", &origin, &boot).unwrap_err();
        assert!(e.to_string().contains("terminal changed or closed"), "{e}");
    }

    #[test]
    fn a_resume_id_is_a_whole_conversation_id_never_a_flag_or_a_fragment() {
        use super::{resume_id_transcript, valid_conversation_id};
        use std::path::Path;
        assert!(!valid_conversation_id("--dangerously-skip-permissions"));
        assert!(!valid_conversation_id("-r12345678"));
        assert!(valid_conversation_id(
            "5f0c2a7e-1b9d-4c3e-8a6f-2d4b7e9c1a03"
        ));
        // Codex: the tail of a rollout's id is not that conversation.
        let e = resume_id_transcript("codex", "1b9d-4c3e-8a6f-2d4b7e9c1a03", Path::new("/w"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("full id"), "{e}");
    }

    #[test]
    fn an_agent_resuming_that_exact_id_is_recognised_by_its_argv() {
        use super::resumes_id;
        let id = "5f0c2a7e-1b9d-4c3e-8a6f-2d4b7e9c1a03";
        assert!(resumes_id(
            &["claude", "--resume", id, "--dangerously-skip-permissions"],
            id
        ));
        assert!(resumes_id(&["node", "/usr/bin/codex", "resume", id], id));
        // cx's own command line, another id, the id as some other argument: no.
        assert!(!resumes_id(&["cx", "claude", "--resume-id", id], id));
        assert!(!resumes_id(&["claude", "--resume", "5f0c2a7e"], id));
        assert!(!resumes_id(&["grep", id], id));
        assert!(!resumes_id(
            &["grep", "-r", id, "/home/u/.claude/projects"],
            id
        ));
        assert!(!resumes_id(&["rg", "--resume", id], id));
        assert!(resumes_id(&["/home/u/.local/bin/claude", "-r", id], id));
    }
}
