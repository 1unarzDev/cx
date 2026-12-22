//! Containers belong to enrolled hosts. Discovery never executes inside a container.
//! Exact IDs and lifecycle checks keep ordinary service containers opt-in.
use crate::model::{ContainerScope, Operation};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::OpenOptionsExt,
        io::{AsRawFd, FromRawFd},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Container {
    #[serde(default)]
    pub engine: String,
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub started_at: String,
    pub devcontainer: bool,
    pub evidence: String,
    pub user: String,
    pub folder: String,
    pub workspace: Option<String>,
    pub config: Option<String>,
    pub network: String,
    pub networks: Vec<String>,
    pub ports: Value,
    pub allowed: bool,
    #[serde(skip)]
    pub remote_env: std::collections::BTreeMap<String, String>,
}
impl Container {
    pub fn scope(&self) -> ContainerScope {
        ContainerScope {
            engine: self.engine.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            user: self.user.clone(),
            started_at: self.started_at.clone(),
            folder: self.folder.clone(),
        }
    }
}
pub fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn engine_identity() -> Result<String> {
    use sha2::{Digest, Sha256};
    // Execution scopes belong to the enrolled host, never an unrelated remote daemon.
    let endpoint = if let Some(context) = std::env::var("DOCKER_CONTEXT")
        .ok()
        .filter(|s| !s.is_empty())
    {
        text(bounded(
            docker(&[
                "context",
                "inspect",
                &context,
                "--format",
                "{{.Endpoints.docker.Host}}",
            ]),
            None,
            5,
            65536,
        )?)?
    } else if let Some(host) = std::env::var("DOCKER_HOST").ok().filter(|s| !s.is_empty()) {
        host
    } else {
        text(bounded(
            docker(&[
                "context",
                "inspect",
                "--format",
                "{{.Endpoints.docker.Host}}",
            ]),
            None,
            5,
            65536,
        )?)?
    };
    anyhow::ensure!(endpoint.starts_with("unix://"), "CX containers require a local Docker socket on this device. Enroll the Docker host through SSH instead of selecting a remote Docker context");
    let id = text(bounded(
        docker(&["info", "--format", "{{.ID}}"]),
        None,
        5,
        65536,
    )?)?;
    anyhow::ensure!(!id.is_empty(), "Docker engine identity unavailable");
    Ok(format!(
        "{:x}",
        Sha256::digest(format!("{endpoint}\n{id}").as_bytes())
    ))
}
/// Explicit startup may execute workspace hooks and Compose services. Never called by discovery.
pub fn up(workspace: &str) -> Result<Value> {
    workspace_up(workspace, None)
}
pub fn rebuild(scope: &ContainerScope) -> Result<Value> {
    let c = inspect(&scope.id)?;
    anyhow::ensure!(
        c.devcontainer,
        "Rebuild is available only for devcontainers; ordinary containers are preserved"
    );
    anyhow::ensure!(
        c.engine == scope.engine && c.started_at == scope.started_at && c.user == scope.user,
        "Container identity changed; refresh before rebuilding"
    );
    let workspace = c.workspace.as_deref().context("No host workspace associated with this container; open its workspace in Files and start it with the Dev Containers CLI")?;
    workspace_up(workspace, Some(&c))
}
fn workspace_up(workspace: &str, rebuild: Option<&Container>) -> Result<Value> {
    let workspace = fs::canonicalize(crate::files::decode_path(workspace)?)
        .context("Workspace does not exist on this device")?;
    anyhow::ensure!(workspace.is_dir(), "Choose a workspace folder");
    let config = if let Some(c) = rebuild {
        fs::canonicalize(
            c.config
                .as_ref()
                .context("Devcontainer configuration unavailable; refresh before rebuilding")?,
        )
        .context("Devcontainer configuration no longer exists on this device")?
    } else {
        config_at(&workspace)
            .context("No .devcontainer/devcontainer.json or .devcontainer.json in this folder")?
    };
    read_config(&config)?;
    let cli = cli().context("Install the Node Dev Containers CLI on this device to start a workspace; existing containers still support Docker attachment")?;
    let engine = engine_identity()?;
    let mut command = cli_command(&cli);
    command
        .args(["up", "--workspace-folder"])
        .arg(&workspace)
        .arg("--config")
        .arg(&config);
    if let Some(c) = rebuild {
        let current = inspect(&c.id)?;
        anyhow::ensure!(
            current.engine == engine
                && current.started_at == c.started_at
                && current.workspace == c.workspace
                && current.config == c.config,
            "Workspace or container changed; refresh before rebuilding"
        );
        // CLI up has no --container-id. Supply the selected container's actual identity
        // labels and refuse ambiguous workspace matches before authorizing replacement.
        let bytes = bounded(
            docker(&[
                "inspect",
                "--format",
                r#"{"workspace":{{json (index .Config.Labels "devcontainer.local_folder")}},"config":{{json (index .Config.Labels "devcontainer.config_file")}},"legacy":{{json (index .Config.Labels "vsch.local.folder")}}}"#,
                &c.id,
            ]),
            None,
            10,
            65536,
        )?;
        let labels: Value = serde_json::from_slice(&bytes)?;
        let mut identity_labels = Vec::new();
        if let Some(path) = labels["workspace"].as_str().filter(|v| !v.is_empty()) {
            identity_labels.push(format!("devcontainer.local_folder={path}"));
            if let Some(path) = labels["config"].as_str().filter(|v| !v.is_empty()) {
                identity_labels.push(format!("devcontainer.config_file={path}"));
            }
        } else if let Some(path) = labels["legacy"].as_str().filter(|v| !v.is_empty()) {
            identity_labels.push(format!("vsch.local.folder={path}"));
        }
        anyhow::ensure!(!identity_labels.is_empty(), "This devcontainer has no CLI workspace identity labels; open its host workspace to rebuild explicitly");
        let mut query = docker(&["ps", "-a", "--no-trunc", "--format", "{{.ID}}"]);
        for label in &identity_labels {
            query.args(["--filter", &format!("label={label}")]);
        }
        let matches = text(bounded(query, None, 10, 65536)?)?;
        anyhow::ensure!(
            matches.lines().collect::<Vec<_>>() == vec![c.id.as_str()],
            "Multiple or changed containers match this workspace; refusing an ambiguous rebuild"
        );
        for label in identity_labels {
            command.args(["--id-label", &label]);
        }
        command.args(["--expect-existing-container", "--remove-existing-container"]);
    }
    let bytes = bounded_workspace(command, 600, 1024 * 1024).with_context(|| if rebuild.is_some() {
        "Devcontainer rebuild failed. The CLI may have replaced the old container; refresh to inspect its state. Check the workspace configuration, Docker access and available disk space before retrying"
    } else { "Workspace startup failed; refresh to inspect its state" })?;
    let result: Value = bytes
        .split(|b| *b == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|v| v.get("containerId").is_some())
        .context("CLI did not return a container ID; refresh to check the outcome")?;
    anyhow::ensure!(
        result["outcome"] == "success",
        "Workspace startup did not succeed; refresh to check its state"
    );
    anyhow::ensure!(
        engine_identity()? == engine,
        "Docker engine changed during workspace startup"
    );
    let id = result["containerId"]
        .as_str()
        .context("CLI returned no container identity")?;
    Ok(serde_json::to_value(inspect(id)?)?)
}

fn memfile() -> Result<fs::File> {
    let fd = unsafe { libc::memfd_create(c"cx-container-io".as_ptr(), libc::MFD_CLOEXEC) };
    anyhow::ensure!(fd >= 0, "bounded container I/O storage unavailable");
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}
// Dev Containers writes build/lifecycle progress to stderr and its machine
// result to stdout. Progress is not protocol data and must not exhaust the
// result budget (or an unbounded temporary file) during a successful rebuild.
fn bounded_workspace(command: Command, timeout: u64, cap: u64) -> Result<Vec<u8>> {
    bounded_output(command, None, timeout, cap, false)
}
fn bounded(command: Command, input: Option<fs::File>, timeout: u64, cap: u64) -> Result<Vec<u8>> {
    bounded_output(command, input, timeout, cap, true)
}
fn bounded_output(
    mut command: Command,
    input: Option<fs::File>,
    timeout: u64,
    cap: u64,
    capture_stderr: bool,
) -> Result<Vec<u8>> {
    let mut out = memfile()?;
    let err = memfile()?;
    command
        .process_group(0)
        .stdin(input.map(Stdio::from).unwrap_or_else(Stdio::null))
        .stdout(out.try_clone()?)
        .stderr(if capture_stderr {
            Stdio::from(err.try_clone()?)
        } else {
            Stdio::null()
        });
    let mut child = command
        .spawn()
        .context("Container engine/tool unavailable on this device")?;
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let result = loop {
        if out.metadata()?.len().saturating_add(err.metadata()?.len()) > cap {
            break Err(anyhow::anyhow!("container command output exceeded limit"));
        }
        if Instant::now() > deadline {
            break Err(anyhow::anyhow!(
                "container command timed out; refresh before retrying"
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => break Err(e.into()),
        }
    };
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    let status = result?;
    anyhow::ensure!(status.success(), "Container command failed (exit {}). Check Docker access, container state and tooling on this device; command output is kept private", status.code().map(|v| v.to_string()).unwrap_or_else(|| "signal".into()));
    out.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    out.take(cap + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= cap,
        "container command output exceeded limit"
    );
    Ok(bytes)
}
fn docker(args: &[&str]) -> Command {
    let mut c = Command::new("docker");
    c.args(args);
    c
}
fn text(bytes: Vec<u8>) -> Result<String> {
    Ok(String::from_utf8(bytes)?.trim().into())
}
fn value_string(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().into()
}
fn config_at(workspace: &Path) -> Option<PathBuf> {
    [
        workspace.join(".devcontainer/devcontainer.json"),
        workspace.join(".devcontainer.json"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}
// JSONC comment/trailing-comma removal preserves literals and is bounded by the caller.
fn jsonc(raw: &str) -> Result<Value> {
    let bytes = raw.as_bytes();
    let mut clean = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut string = false;
    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if string {
            clean.push(b);
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            string = true;
            clean.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            anyhow::ensure!(i + 1 < bytes.len(), "unterminated configuration comment");
            i += 2;
            clean.push(b' ');
            continue;
        }
        clean.push(b);
        i += 1;
    }
    let mut final_bytes = Vec::with_capacity(clean.len());
    string = false;
    escape = false;
    for (i, &b) in clean.iter().enumerate() {
        if string {
            final_bytes.push(b);
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                string = false;
            }
        } else {
            if b == b'"' {
                string = true;
            }
            if b == b','
                && clean[i + 1..]
                    .iter()
                    .find(|b| !b.is_ascii_whitespace())
                    .is_some_and(|b| matches!(b, b'}' | b']'))
            {
                continue;
            }
            final_bytes.push(b);
        }
    }
    Ok(serde_json::from_slice(&final_bytes)?)
}
fn read_config(path: &Path) -> Result<Value> {
    let mut data = String::new();
    fs::File::open(path)?
        .take(262145)
        .read_to_string(&mut data)?;
    anyhow::ensure!(
        data.len() <= 262144,
        "devcontainer configuration exceeds limit"
    );
    jsonc(&data)
}
fn allow_path() -> Result<PathBuf> {
    Ok(crate::store::ensure()?.join("container-access.json"))
}
fn allowed(id: &str) -> Result<bool> {
    let p = allow_path()?;
    match fs::read(p) {
        Ok(b) => {
            anyhow::ensure!(b.len() < 65536, "container access policy exceeds limit");
            let ids: Vec<String> = serde_json::from_slice(&b)?;
            Ok(ids.iter().any(|s| s == id))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
pub fn set_access(id: &str, engine: &str, enable: bool) -> Result<Value> {
    let c = inspect(id)?;
    anyhow::ensure!(
        c.engine == engine,
        "Docker engine changed; refresh before changing access"
    );
    let p = allow_path()?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(p.with_extension("lock"))?;
    anyhow::ensure!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0,
        "container policy lock unavailable"
    );
    let mut ids: Vec<String> = match fs::read(&p) {
        Ok(b) => {
            anyhow::ensure!(b.len() < 65536, "container access policy exceeds limit");
            serde_json::from_slice(&b)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    };
    let key = format!("{}:{}", c.engine, id);
    ids.retain(|s| s != &key);
    if enable {
        ids.push(key);
    }
    let temp = p.with_extension(format!("new-{}", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    f.write_all(&serde_json::to_vec(&ids)?)?;
    f.sync_all()?;
    fs::rename(temp, p)?;
    Ok(json!({"enabled":enable}))
}
const INSPECT: &str = r#"{"id":{{json .Id}},"name":{{json .Name}},"image":{{json .Config.Image}},"state":{{json .State.Status}},"started_at":{{json .State.StartedAt}},"user":{{json .Config.User}},"folder":{{json .Config.WorkingDir}},"network":{{json .HostConfig.NetworkMode}},"networks":{{json .NetworkSettings.Networks}},"ports":{{json .NetworkSettings.Ports}},"mounts":{{json .Mounts}},"workspace":{{json (index .Config.Labels "devcontainer.local_folder")}},"legacy_workspace":{{json (index .Config.Labels "vsch.local.folder")}},"config":{{json (index .Config.Labels "devcontainer.config_file")}},"metadata":{{json (index .Config.Labels "devcontainer.metadata")}}}"#;
pub fn inspect(id: &str) -> Result<Container> {
    inspect_on(id, &engine_identity()?)
}
fn inspect_on(id: &str, engine: &str) -> Result<Container> {
    anyhow::ensure!(valid_id(id), "choose a full, verified container ID");
    let raw = bounded(
        docker(&["inspect", "--type", "container", "--format", INSPECT, id]),
        None,
        8,
        1024 * 1024,
    )?;
    let v: Value = serde_json::from_slice(&raw)?;
    anyhow::ensure!(v["id"].as_str() == Some(id), "container identity changed");
    container_from_value(v, engine)
}
/// Inspect several containers in one `docker inspect` call. The INSPECT template
/// prints one JSON object per container (embedded newlines are escaped by
/// `{{json}}`), so output splits cleanly by line. Any failure — a container that
/// vanished between `ps` and `inspect` (non-zero exit), a timeout or oversized
/// output — returns Err so the caller can fall back to the per-id scan.
fn inspect_batch(ids: &[&str], engine: &str) -> Result<Vec<Container>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut command = docker(&["inspect", "--type", "container", "--format", INSPECT]);
    command.args(ids);
    let raw = bounded(command, None, 30, 32 * 1024 * 1024)?;
    let mut items = Vec::with_capacity(ids.len());
    for line in text(raw)?.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        items.push(container_from_value(serde_json::from_str(line)?, engine)?);
    }
    Ok(items)
}
/// Build a Container from one `docker inspect` result in the INSPECT format,
/// shared by single-id inspection and the batched scan. The id comes from the
/// result itself and is revalidated.
fn container_from_value(v: Value, engine: &str) -> Result<Container> {
    let id = v["id"]
        .as_str()
        .context("container inspection missing id")?;
    anyhow::ensure!(valid_id(id), "choose a full, verified container ID");
    let mut c = Container {
        engine: engine.into(),
        id: id.into(),
        name: value_string(&v, "name").trim_start_matches('/').into(),
        image: value_string(&v, "image"),
        state: value_string(&v, "state"),
        started_at: value_string(&v, "started_at"),
        devcontainer: false,
        evidence: "Docker container · inspection only".into(),
        user: value_string(&v, "user"),
        folder: value_string(&v, "folder"),
        workspace: None,
        config: None,
        network: value_string(&v, "network"),
        networks: v["networks"]
            .as_object()
            .map(|n| n.keys().cloned().collect())
            .unwrap_or_default(),
        ports: v["ports"].clone(),
        allowed: allowed(&format!("{engine}:{id}"))?,
        remote_env: Default::default(),
    };
    if c.user.is_empty() {
        c.user = "root".into();
    }
    if c.folder.is_empty() {
        c.folder = "/".into();
    }
    let metadata = v["metadata"]
        .as_str()
        .filter(|s| s.len() <= 262144)
        .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok());
    let label_workspace = v["workspace"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(v["legacy_workspace"].as_str().filter(|s| !s.is_empty()));
    if metadata.is_some() || label_workspace.is_some() {
        c.devcontainer = true;
        c.evidence = "Dev Containers labels".into();
    }
    let mut configs = vec![];
    // The label identifies the configuration actually used to start this instance.
    // A default config beside it may describe a different user or workspace.
    if let Some(s) = v["config"].as_str() {
        let p = PathBuf::from(s);
        if p.is_absolute() && p.is_file() {
            if let Some(w) = label_workspace.filter(|w| Path::new(w).is_absolute()) {
                configs.push((PathBuf::from(w), p, None));
            }
        }
    }
    if let Some(s) = label_workspace {
        let p = PathBuf::from(s);
        if p.is_absolute() {
            // Labels remain useful recovery evidence even when the workspace's
            // host mount/configuration is temporarily unavailable after reboot.
            c.workspace = Some(s.to_owned());
            if let Some(config) = config_at(&p) {
                configs.push((p, config, None));
            }
        }
    }
    if let Some(mounts) = v["mounts"].as_array() {
        for mount in mounts.iter().take(128) {
            if mount["Type"] != "bind" {
                continue;
            }
            if let (Some(source), Some(destination)) =
                (mount["Source"].as_str(), mount["Destination"].as_str())
            {
                let w = PathBuf::from(source);
                if let Some(config) = config_at(&w) {
                    configs.push((w, config, Some(destination.to_owned())));
                }
            }
        }
    }
    let mut effective = json!({});
    if let Some(metadata) = metadata {
        for entry in metadata {
            merge(&mut effective, &entry);
        }
    }
    for (workspace, config, destination) in configs {
        if let Ok(configuration) = read_config(&config) {
            c.devcontainer = true;
            if c.evidence.starts_with("Docker") {
                c.evidence = "Mounted devcontainer.json verified".into();
            }
            c.workspace = Some(workspace.to_string_lossy().into_owned());
            c.config = Some(config.to_string_lossy().into_owned());
            if let Some(destination) = destination {
                c.folder = destination;
            }
            merge(&mut effective, &configuration);
            break;
        }
    }
    if let Some(user) = effective["remoteUser"]
        .as_str()
        .or(effective["containerUser"].as_str())
    {
        if !user.contains("${") {
            c.user = user.into();
        }
    }
    if let Some(folder) = effective["workspaceFolder"].as_str() {
        if !folder.contains("${") && folder.starts_with('/') {
            c.folder = folder.into();
        }
    }
    if let Some(env) = effective["remoteEnv"].as_object() {
        for (k, v) in env {
            if valid_env(k) {
                if let Some(value) = v.as_str() {
                    if !value.contains("${") && value.len() < 8192 {
                        c.remote_env.insert(k.clone(), value.into());
                    }
                }
            }
        }
    }
    Ok(c)
}
fn merge(dst: &mut Value, src: &Value) {
    if let (Some(a), Some(b)) = (dst.as_object_mut(), src.as_object()) {
        for (k, v) in b {
            a.insert(k.clone(), v.clone());
        }
    }
}
fn valid_env(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
pub fn list() -> Result<Value> {
    let ids = text(bounded(
        docker(&["ps", "--all", "--quiet", "--no-trunc"]),
        None,
        5,
        65536,
    )?)?;
    let engine = engine_identity()?;
    let mut truncated = ids.lines().count() > 256;
    let mut failed_inspections = 0usize;
    let mut items = vec![];
    let scanned: Vec<&str> = ids.lines().take(256).collect();
    let valid: Vec<&str> = scanned.iter().copied().filter(|id| valid_id(id)).collect();
    // One batched `docker inspect` collapses N subprocess round-trips into one;
    // every Sessions refresh reconciles container scopes through here, so the
    // per-id fan-out dominated discovery time. Any batch failure falls back to
    // the per-id scan, which also records partial results and failures.
    match inspect_batch(&valid, &engine) {
        Ok(found) if found.len() == valid.len() => {
            items = found;
            failed_inspections += scanned.len() - valid.len();
            if failed_inspections > 0 {
                truncated = true;
            }
        }
        _ => {
            let deadline = Instant::now() + Duration::from_secs(40);
            items.clear();
            failed_inspections = 0;
            for id in &scanned {
                if Instant::now() >= deadline {
                    truncated = true;
                    break;
                }
                match inspect_on(id, &engine) {
                    Ok(c) => items.push(c),
                    Err(_) => {
                        // An instance may disappear between ps and inspect, or the
                        // engine may become unavailable. Neither proves a full scan.
                        failed_inspections += 1;
                        truncated = true;
                    }
                }
            }
        }
    }
    anyhow::ensure!(
        engine_identity()? == engine,
        "Docker engine changed during discovery; refresh again"
    );
    items.sort_by(|a, b| (!a.devcontainer, &a.name).cmp(&(!b.devcontainer, &b.name)));
    Ok(
        json!({"containers":items,"truncated":truncated,"complete":!truncated,
            "failed_inspections":failed_inspections,"observed_at":std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(),
            "engine":"docker","network_policy":"Existing networks and ports are preserved; no automatic forwarding"}),
    )
}
fn check(scope: &ContainerScope) -> Result<Container> {
    let c = inspect(&scope.id)?;
    check_observed(scope, &c)?;
    Ok(c)
}
fn check_observed(scope: &ContainerScope, c: &Container) -> Result<()> {
    anyhow::ensure!(
        c.id == scope.id,
        "Container identity changed; refresh its entry"
    );
    anyhow::ensure!(
        !scope.engine.is_empty() && c.engine == scope.engine,
        "Docker engine changed; refresh this container before accessing it"
    );
    anyhow::ensure!(
        c.devcontainer || c.allowed,
        "Ordinary container access is disabled; enable access explicitly for this container first"
    );
    anyhow::ensure!(
        c.state == "running",
        "Container is {}. Start the selected container before attaching",
        c.state
    );
    anyhow::ensure!(
        c.started_at == scope.started_at,
        "Container restarted; refresh its entry before opening files or starting a session"
    );
    anyhow::ensure!(
        c.user == scope.user,
        "Container execution user changed; refresh its entry"
    );
    Ok(())
}
pub fn lifecycle(id: &str, engine: &str, started_at: &str, action: &str) -> Result<Value> {
    let c = inspect(id)?;
    anyhow::ensure!(
        c.engine == engine,
        "Docker engine changed; refresh before managing this container"
    );
    anyhow::ensure!(
        c.devcontainer || c.allowed,
        "Enable access before managing an ordinary Docker container"
    );
    anyhow::ensure!(
        c.started_at == started_at,
        "Container lifecycle changed; refresh before retrying"
    );
    match action {
        "start" if c.state == "running" => {}
        "start" => {
            bounded(docker(&["start", id]), None, 60, 65536)?;
        }
        "stop" if c.state != "running" => {}
        "stop" => {
            bounded(docker(&["stop", "--time", "10", id]), None, 25, 65536)?;
        }
        _ => bail!("unsupported container action"),
    }
    Ok(serde_json::to_value(inspect(id)?)?)
}
fn exec(scope: &ContainerScope, tty: bool) -> Result<Command> {
    let mut c = docker(&["exec", "-i"]);
    if tty {
        c.arg("-t");
    }
    c.args(["--user", &scope.user, "--workdir"])
        .arg(crate::files::decode_path(&scope.folder)?)
        .arg(&scope.id);
    Ok(c)
}
fn helper_location(scope: &ContainerScope) -> Result<String> {
    // Use the selected container user's uid, not the host account uid.
    let mut c = exec(scope, false)?;
    c.args(["/bin/sh", "-c", "id -u"]);
    let uid = text(bounded(c, None, 5, 65536)?)?;
    anyhow::ensure!(
        !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()),
        "container user identity unavailable"
    );
    Ok(format!(
        "/tmp/cx-tools-{uid}/cx-{}",
        env!("CARGO_PKG_VERSION")
    ))
}
/// Callers verify the scope with `check` immediately before this, so it does not
/// re-inspect; it re-checks only after staging a freshly installed helper.
fn ensure_helper(scope: &ContainerScope) -> Result<String> {
    let mut c = exec(scope, false)?;
    c.args(["/bin/sh", "-c", "uname -m"]);
    let arch = text(bounded(c, None, 5, 65536)?)?;
    anyhow::ensure!(matches!((std::env::consts::ARCH,arch.as_str()),("x86_64","x86_64")|("aarch64","aarch64")),"Container architecture differs from this helper; use a supported native Linux x86_64/ARM64 devcontainer");
    let path = helper_location(scope)?;
    let mut c = exec(scope, false)?;
    c.args([&path, "--version"]);
    if bounded(c, None, 5, 65536).ok().is_some_and(|b| {
        String::from_utf8_lossy(&b).trim() == format!("cx {}", env!("CARGO_PKG_VERSION"))
    }) {
        return Ok(path);
    }
    let parent = Path::new(&path)
        .parent()
        .context("tool parent")?
        .to_str()
        .context("tool path")?;
    let mut c = exec(scope, false)?;
    // Positional args only. Refuse symlinks/foreign directories and stage with noclobber.
    c.args(["/bin/sh","-c",r#"set -eu; umask 077; dir=$1; dest=$2; test ! -L "$dir"; if test ! -d "$dir"; then mkdir -m 700 "$dir"; fi; test "$(stat -c %u "$dir")" = "$(id -u)"; stage="$dest.new-$$"; trap 'rm -f "$stage"' EXIT HUP INT TERM; set -C; cat > "$stage"; chmod 700 "$stage"; "$stage" --version >/dev/null; mv -f "$stage" "$dest""#,"cx-tool",parent,&path]);
    bounded(c,Some(fs::File::open(crate::self_exe()?)?),45,65536).context("Container tooling could not be installed. An executable, writable /tmp and /bin/sh are required")?;
    check(scope)?;
    let mut c = exec(scope, false)?;
    c.args([&path, "--version"]);
    anyhow::ensure!(
        text(bounded(c, None, 5, 65536)?)? == format!("cx {}", env!("CARGO_PKG_VERSION")),
        "container helper version mismatch"
    );
    Ok(path)
}
pub fn files(scope: &ContainerScope, operation: &Operation) -> Result<Value> {
    anyhow::ensure!(matches!(operation,Operation::List{..}|Operation::ListPage{..}|Operation::Preview{..}|Operation::PreviewPage{..}|Operation::FileInfo{..}),"Use a scoped container file action for mutations or transfers; host paths are never substituted");
    invoke_file(scope, operation)
}
/// Scoped transfer and file actions run as the selected container user. Never translate to host paths.
pub fn file_action(scope: &ContainerScope, operation: &Operation) -> Result<Value> {
    anyhow::ensure!(
        matches!(
            operation,
            Operation::FileInfo { .. }
                | Operation::ListPage { .. }
                | Operation::ReadChunk { .. }
                | Operation::ReceivePrepare { .. }
                | Operation::ReceiveChunk { .. }
                | Operation::ReceiveFinalize { .. }
                | Operation::ReceiveSymlink { .. }
                | Operation::RemoveEmptyDirectory { .. }
                | Operation::Mkdir { .. }
                | Operation::SetPermissions { .. }
                | Operation::Move {
                    expected_identity: Some(_),
                    ..
                }
                | Operation::Rename {
                    expected_identity: Some(_),
                    ..
                }
                | Operation::Remove {
                    expected_identity: Some(_),
                    ..
                }
        ),
        "Unsupported or unguarded container file action"
    );
    invoke_file(scope, operation)
}
fn invoke_file(scope: &ContainerScope, operation: &Operation) -> Result<Value> {
    check(scope)?;
    // File helpers must still work after a workspace folder is moved or deleted.
    // Resolve relative paths against the selected folder, then execute from container root.
    let mut operation = operation.clone();
    let normalize = |path: &mut String| -> Result<()> {
        if path == "~" || path.starts_with("~/") {
            return Ok(());
        }
        let decoded = crate::files::decode_path(path)?;
        if !decoded.is_absolute() {
            *path =
                crate::files::encode_path(&crate::files::decode_path(&scope.folder)?.join(decoded));
        }
        Ok(())
    };
    match &mut operation {
        Operation::List { path }
        | Operation::ListPage { path, .. }
        | Operation::Preview { path }
        | Operation::PreviewPage { path, .. }
        | Operation::FileInfo { path, .. }
        | Operation::ReadChunk { path, .. }
        | Operation::ReceivePrepare { path, .. }
        | Operation::ReceiveSymlink { path, .. }
        | Operation::Mkdir { path }
        | Operation::Remove { path, .. }
        | Operation::RemoveEmptyDirectory { path, .. }
        | Operation::Rename { path, .. }
        | Operation::SetPermissions { path, .. } => normalize(path)?,
        Operation::Move {
            path, destination, ..
        } => {
            normalize(path)?;
            normalize(destination)?;
        }
        _ => (),
    }
    let mut execution = scope.clone();
    execution.folder = "/".into();
    let key = serde_json::to_string(scope)?;
    let result = crate::transport::owned_helper_request(
        &key,
        || {
            let helper = ensure_helper(&execution)?;
            let mut command = exec(&execution, false)?;
            command.args([&helper, "container-helper"]);
            Ok(command)
        },
        operation,
    );
    check(scope)?;
    result
}

fn cli() -> Option<PathBuf> {
    for p in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let p = p.join("devcontainer");
        if p.is_file() {
            return Some(p);
        }
    }
    let root = PathBuf::from(std::env::var_os("HOME")?).join(".nvm/versions/node");
    let mut versions: Vec<_> = fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    versions.sort();
    versions.reverse();
    versions
        .into_iter()
        .map(|p| p.join("bin/devcontainer"))
        .find(|p| p.is_file())
}
fn cli_command(path: &Path) -> Command {
    let mut c = Command::new(path);
    if let Some(parent) = path.parent() {
        let mut paths = vec![parent.to_path_buf()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        if let Ok(path) = std::env::join_paths(paths) {
            c.env("PATH", path);
        }
    }
    c
}
const SHELL_SCRIPT: &str = r#"set -e
uid=$(id -u)
while IFS=: read -r name password entry_uid gid gecos home shell; do
 if test "$entry_uid" = "$uid"; then export HOME="$home"; break; fi
done < /etc/passwd
cx_agent_folder=$1
cd -- "$cx_agent_folder"
shift
if command -v infocmp >/dev/null 2>&1 && ! infocmp "$TERM" >/dev/null 2>&1; then export TERM=xterm-256color; fi
# docker exec does not execute the ROS image's entrypoint. Load only its selected distro.
if ! command -v ros2 >/dev/null 2>&1; then
 case "${ROS_DISTRO:-}" in ''|*[!a-zA-Z0-9_-]*) ;; *) if test -f "/opt/ros/$ROS_DISTRO/setup.sh"; then . "/opt/ros/$ROS_DISTRO/setup.sh"; fi ;; esac
fi
if test "$1" != shell; then
 if command -v bash >/dev/null 2>&1; then exec bash -ilc 'cd -- "$1" && shift && exec "$@"' cx-agent "$cx_agent_folder" "$@"; fi
 if command -v zsh >/dev/null 2>&1; then exec zsh -ilc 'cd -- "$1" && shift && exec "$@"' cx-agent "$cx_agent_folder" "$@"; fi
 exec "$@"
fi
if command -v bash >/dev/null 2>&1; then exec bash -il; fi
if command -v zsh >/dev/null 2>&1; then exec zsh -il; fi
exec /bin/sh -i
"#;
/// Verify the scope and provider, then ensure the helper. Returns the verified
/// container and helper path so an immediate `run` need not repeat the checks.
pub fn prepare(scope: &ContainerScope, provider: &str) -> Result<(Container, String)> {
    anyhow::ensure!(
        container_profile(provider),
        "unsupported container session profile"
    );
    require_provider(&providers(scope)?, provider)?;
    let container = check(scope)?;
    let helper = ensure_helper(scope)?;
    Ok((container, helper))
}
fn require_provider(available: &Value, provider: &str) -> Result<()> {
    anyhow::ensure!(
        available["providers"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(provider))),
        "{provider} is unavailable in this container; no packages were installed"
    );
    Ok(())
}
const PROVIDERS_SCRIPT: &str = r#"if test "$#" -gt 0; then cd -- "$1" || exit; fi
cx_profiles=shell
for cx_provider in codex claude; do
 if test -n "${BASH_VERSION:-}"; then cx_path=$(type -P "$cx_provider" 2>/dev/null)
 elif test -n "${ZSH_VERSION:-}"; then cx_path=$(whence -p "$cx_provider" 2>/dev/null)
 else cx_path=$(command -v "$cx_provider" 2>/dev/null); fi
 if test -n "$cx_path" && test -f "$cx_path" && test -x "$cx_path"; then cx_profiles="$cx_profiles $cx_provider"; fi
done
printf '\nCXPROVIDERS1 %s\n' "$cx_profiles"
"#;
const PROVIDER_PROBE_WRAPPER: &str = r#"uid=$(id -u)
while IFS=: read -r name password entry_uid gid gecos home shell; do
 if test "$entry_uid" = "$uid"; then export HOME="$home"; break; fi
done < /etc/passwd
if command -v bash >/dev/null 2>&1; then exec bash -ilc "$1" cx-provider-check "$2";
elif command -v zsh >/dev/null 2>&1; then exec zsh -ilc "$1" cx-provider-check "$2";
else exec /bin/sh -lc "$1" cx-provider-check "$2"; fi
"#;
fn parse_providers(bytes: &[u8]) -> Result<Vec<String>> {
    let line = std::str::from_utf8(bytes)?
        .lines()
        .last()
        .context("container provider evidence unavailable")?;
    let values = line
        .strip_prefix("CXPROVIDERS1 ")
        .context("container provider evidence unavailable")?;
    let providers: Vec<String> = values.split_whitespace().map(str::to_owned).collect();
    anyhow::ensure!(
        matches!(
            providers
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice(),
            ["shell"] | ["shell", "codex"] | ["shell", "claude"] | ["shell", "codex", "claude"]
        ),
        "invalid container provider evidence"
    );
    Ok(providers)
}
/// Explicit scoped executable discovery: never installs a helper, runs a
/// provider, or reads its configuration, history, or authentication state.
pub fn providers(scope: &ContainerScope) -> Result<Value> {
    let container = check(scope)?;
    let mut command = terminal_command(&container, scope, false)?;
    command.args([
        "/bin/sh",
        "-c",
        PROVIDER_PROBE_WRAPPER,
        "cx-provider-check",
        PROVIDERS_SCRIPT,
    ]);
    command.arg(crate::files::decode_path(&scope.folder)?);
    let found = parse_providers(&bounded(command, None, 8, 32768)?)?;
    check(scope)?;
    let observed_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Ok(json!({"scope": scope, "providers": found, "observed_at": observed_at}))
}
#[derive(Deserialize)]
#[serde(untagged)]
enum RunPayload {
    Current((ContainerScope, String, bool, bool)),
    Legacy((ContainerScope, String, bool)),
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ShellPayload {
    Current((String, bool, String, String, bool)),
    Legacy((String, bool, String, String)),
}
fn decode_payload<T: serde::de::DeserializeOwned>(payload: &str) -> Result<T> {
    use base64::Engine;
    anyhow::ensure!(
        payload.len() < 65536,
        "container launch payload exceeds limit"
    );
    Ok(serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD.decode(payload)?,
    )?)
}
pub fn run_payload(payload: &str) -> Result<()> {
    let (scope, provider, yolo, resume) = match decode_payload::<RunPayload>(payload)? {
        RunPayload::Current(parts) => parts,
        RunPayload::Legacy((scope, provider, yolo)) => (scope, provider, yolo, false),
    };
    run_with_resume(&scope, &provider, yolo, resume)
}
pub fn local_shell_payload(payload: &str) -> Result<()> {
    let (provider, yolo, folder, id, resume) = match decode_payload::<ShellPayload>(payload)? {
        ShellPayload::Current(parts) => parts,
        ShellPayload::Legacy((provider, yolo, folder, id)) => (provider, yolo, folder, id, false),
    };
    local_shell_with_resume(&provider, yolo, &folder, &id, resume)
}
fn shell_payload(
    provider: &str,
    yolo: bool,
    folder: &str,
    id: &str,
    resume: bool,
) -> Result<String> {
    use base64::Engine;
    let value = if resume {
        json!([provider, yolo, folder, id, true])
    } else {
        json!([provider, yolo, folder, id])
    };
    let payload = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&value)?);
    anyhow::ensure!(
        payload.len() < 65536,
        "container shell payload exceeds limit"
    );
    Ok(payload)
}
/// A shell, or an agent offered inside containers.
pub fn container_profile(provider: &str) -> bool {
    provider == "shell" || crate::model::agent(provider).is_some_and(|a| a.container)
}
fn provider_args(provider: &str, yolo: bool, resume: bool) -> Result<Vec<&'static str>> {
    anyhow::ensure!(container_profile(provider), "unsupported container profile");
    let Some(agent) = crate::model::agent(provider) else {
        anyhow::ensure!(
            !yolo && !resume,
            "Shell does not support agent permissions or history picker"
        );
        return Ok(vec!["shell"]);
    };
    // A container resume is always the agent's own picker.
    let mut args = if resume {
        agent
            .resume_pick
            .context("this agent has no session picker in containers")?
            .to_vec()
    } else {
        agent.new.to_vec()
    };
    if yolo {
        args.extend(agent.yolo);
    }
    Ok(args)
}
fn run_with_resume(scope: &ContainerScope, provider: &str, yolo: bool, resume: bool) -> Result<()> {
    provider_args(provider, yolo, resume)?;
    // prepare already verifies the scope, ensures the helper and confirms the
    // provider; reuse its results instead of checking and installing again.
    let (container, helper) = prepare(scope, provider)?;
    let id = std::env::var("CX_MANAGED_SESSION")
        .context("managed container session identity unavailable")?;
    anyhow::ensure!(valid_session(&id), "invalid container session identity");
    let payload = shell_payload(provider, yolo, &scope.folder, &id, resume)?;
    let mut command = terminal_command(&container, scope, true)?;
    command.args([&helper, "container-shell", &payload]);
    Err(command.exec()).context("Container terminal could not start")
}
fn terminal_command(container: &Container, scope: &ContainerScope, tty: bool) -> Result<Command> {
    if let Some(cli) = cli().filter(|_| container.devcontainer && container.config.is_some()) {
        let mut command = cli_command(&cli);
        command.args([
            "exec",
            "--container-id",
            &scope.id,
            "--config",
            container.config.as_deref().unwrap(),
        ]);
        if let Some(workspace) = &container.workspace {
            command.args(["--workspace-folder", workspace]);
        }
        for name in ["TERM", "COLORTERM", "CX_VIEWER_THEME"] {
            if let Ok(value) = std::env::var(name) {
                command.args(["--remote-env", &format!("{name}={value}")]);
            }
        }
        Ok(command)
    } else {
        let mut command = docker(&["exec", "-i", "--user", &scope.user, "--workdir"]);
        command.arg(crate::files::decode_path(&scope.folder)?);
        if tty {
            command.arg("-t");
        }
        for (name, value) in &container.remote_env {
            command.args(["--env", &format!("{name}={value}")]);
        }
        for name in ["TERM", "COLORTERM", "CX_VIEWER_THEME"] {
            if let Ok(value) = std::env::var(name) {
                command.args(["--env", &format!("{name}={value}")]);
            }
        }
        command.arg(&scope.id);
        Ok(command)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn container_agent_restores_requested_folder_after_shell_startup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("selected ' folder");
        fs::create_dir(&folder).unwrap();
        let bash = dir.path().join("bash");
        // Simulate a login startup file that changes directory before -c runs.
        fs::write(
            &bash,
            r#"#!/bin/sh
cd /
shift
exec /bin/sh -c "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&bash, fs::Permissions::from_mode(0o700)).unwrap();
        let mut c = Command::new("/bin/sh");
        c.args(["-c", SHELL_SCRIPT, "cx-container"])
            .arg(&folder)
            .arg("/bin/pwd")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("TERM", "xterm-256color");
        assert_eq!(
            text(bounded(c, None, 3, 32768).unwrap()).unwrap(),
            folder.to_string_lossy()
        );
    }

    #[test]
    fn container_picker_args_survive_both_payload_versions() {
        use base64::Engine;
        let encode = |value: Value| {
            base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&value).unwrap())
        };
        for (provider, picker, yolo_flag) in [
            (
                "codex",
                "resume",
                "--dangerously-bypass-approvals-and-sandbox",
            ),
            ("claude", "--resume", "--dangerously-skip-permissions"),
        ] {
            for yolo in [false, true] {
                let payload =
                    shell_payload(provider, yolo, "/folder with ' quotes", "cx-fixture", true)
                        .unwrap();
                let ShellPayload::Current((decoded, permission, folder, id, resume)) =
                    decode_payload(&payload).unwrap()
                else {
                    panic!("picker must use current payload")
                };
                assert_eq!(folder, "/folder with ' quotes");
                assert_eq!(id, "cx-fixture");
                let args = provider_args(&decoded, permission, resume).unwrap();
                assert_eq!(
                    args,
                    if yolo {
                        vec![provider, picker, yolo_flag]
                    } else {
                        vec![provider, picker]
                    }
                );
                assert!(!args.contains(&"--last") && !args.contains(&"--continue"));
                assert!(matches!(
                    decode_payload::<ShellPayload>(
                        &shell_payload(provider, yolo, "/work", "cx-fixture", false).unwrap()
                    )
                    .unwrap(),
                    ShellPayload::Legacy(..)
                ));
            }
        }
        let scope = json!({"engine":"engine","id":"a".repeat(64),"name":"name","user":"tester","started_at":"start","folder":"/work"});
        assert!(matches!(
            decode_payload::<RunPayload>(&encode(json!([scope, "codex", false]))).unwrap(),
            RunPayload::Legacy(..)
        ));
        assert!(matches!(
            decode_payload::<RunPayload>(&encode(json!([scope, "codex", false, true]))).unwrap(),
            RunPayload::Current((_, _, false, true))
        ));
        assert!(decode_payload::<RunPayload>(&encode(json!([
            scope, "codex", false, true, "extra"
        ])))
        .is_err());
        assert!(decode_payload::<RunPayload>(&"A".repeat(65536)).is_err());
        assert!(provider_args("shell", false, true).is_err());
        assert!(provider_args("shell", true, false).is_err());
        assert_eq!(provider_args("shell", false, false).unwrap(), ["shell"]);
        assert_eq!(provider_args("claude", false, false).unwrap(), ["claude"]);
        // Only the table's container agents run in containers.
        for other in ["bash", "agy", "opencode", ""] {
            assert!(!container_profile(other));
            assert!(provider_args(other, false, false).is_err());
        }
        assert!(crate::model::AGENTS
            .iter()
            .all(|a| !a.container || container_profile(a.id)));
    }

    #[test]
    fn container_provider_probe_only_reports_executable_paths_without_running_agents() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let executable = fixture.path().join("codex");
        let marker = fixture.path().join("MUST_NOT_RUN");
        fs::write(
            &executable,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(fixture.path().join("claude"), b"not executable").unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", PROVIDERS_SCRIPT])
            .env("PATH", fixture.path())
            .env_remove("BASH_VERSION")
            .env_remove("ZSH_VERSION");
        let result = parse_providers(&bounded(command, None, 2, 32768).unwrap()).unwrap();
        assert_eq!(result, ["shell", "codex"]);
        assert!(!marker.exists());
        let evidence = json!({"providers":result});
        assert!(require_provider(&evidence, "codex").is_ok());
        assert!(require_provider(&evidence, "claude")
            .unwrap_err()
            .to_string()
            .contains("unavailable"));
        for invalid in [
            b"".as_slice(),
            b"CXPROVIDERS1 shell unknown\n",
            b"CXPROVIDERS1 shell codex codex\n",
            b"CXPROVIDERS1 shell\nnoise\n",
        ] {
            assert!(parse_providers(invalid).is_err());
        }
        assert_eq!(
            parse_providers(b"startup noise\nCXPROVIDERS1 shell\n").unwrap(),
            ["shell"]
        );
    }

    #[test]
    fn container_provider_scope_validation_rejects_replaced_restart_user_and_access() {
        let container: Container = serde_json::from_value(json!({"engine":"engine","id":"a".repeat(64),"name":"name","image":"fixture","state":"running","started_at":"start","devcontainer":true,"evidence":"fixture","user":"tester","folder":"/work","workspace":null,"config":null,"network":"none","networks":[],"ports":{},"allowed":false})).unwrap();
        let scope = container.scope();
        assert!(check_observed(&scope, &container).is_ok());
        for field in [
            "engine",
            "id",
            "started_at",
            "user",
            "state",
            "devcontainer",
        ] {
            let mut changed = serde_json::to_value(&container).unwrap();
            changed[field] = if field == "devcontainer" {
                json!(false)
            } else {
                json!("changed")
            };
            let changed: Container = serde_json::from_value(changed).unwrap();
            assert!(check_observed(&scope, &changed).is_err(), "{field}");
        }
    }
    #[test]
    fn workspace_progress_does_not_exhaust_result_budget() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 2097152 /dev/zero >&2; printf '%s\\n' '{\"outcome\":\"success\",\"containerId\":\"fixture\"}'"]);
        let result = bounded_workspace(command, 5, 1024).unwrap();
        let value: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(value["outcome"], "success");
        let mut failure = Command::new("sh");
        failure.args(["-c", "echo '{\"outcome\":\"success\"}'; exit 1"]);
        assert!(bounded_workspace(failure, 5, 1024).is_err());
    }

    #[test]
    fn jsonc_preserves_strings_and_accepts_comments_and_trailing_commas() {
        assert_eq!(
            jsonc(
                r#"{"name":"https://host/*literal*/", // hello
    "remoteUser":"robot",}"#
            )
            .unwrap()["remoteUser"],
            "robot"
        );
        assert!(jsonc("{/*broken").is_err());
    }
    #[test]
    fn only_full_ids_are_targets() {
        assert!(valid_id(&"a".repeat(64)));
        for s in ["robot_dev", "-x", "abc", "$(touch PWN)"] {
            assert!(!valid_id(s));
        }
    }
    #[test]
    fn container_files_reject_mutations_before_any_engine_call() {
        let s = ContainerScope {
            engine: "fixture".into(),
            id: "a".repeat(64),
            name: "service".into(),
            user: "root".into(),
            folder: "/".into(),
            started_at: "now".into(),
        };
        assert!(files(
            &s,
            &Operation::Remove {
                path: "/etc/config".into(),
                expected_identity: None
            }
        )
        .unwrap_err()
        .to_string()
        .contains("scoped container file action"));
    }
    #[test]
    fn bounded_commands_timeout_and_limit_output() {
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 3"]);
        assert!(bounded(c, None, 1, 128).is_err());
        let mut c = Command::new("sh");
        c.args(["-c", "yes"]);
        assert!(bounded(c, None, 2, 128).is_err());
    }
}

fn valid_session(id: &str) -> bool {
    id.len() == 67 && id.starts_with("cx-") && valid_id(&id[3..])
}
pub fn container_home() -> Result<()> {
    unsafe {
        let entry = libc::getpwuid(libc::geteuid());
        anyhow::ensure!(
            !entry.is_null() && !(*entry).pw_dir.is_null(),
            "container account home unavailable"
        );
        use std::os::unix::ffi::OsStrExt;
        let home = std::ffi::CStr::from_ptr((*entry).pw_dir).to_bytes();
        std::env::set_var("HOME", std::ffi::OsStr::from_bytes(home));
    }
    let root = tool_root()?;
    std::env::set_var("XDG_CACHE_HOME", root.join("cache"));
    std::env::set_var("XDG_STATE_HOME", root.join("state"));
    Ok(())
}
fn tool_root() -> Result<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = PathBuf::from(format!("/tmp/cx-tools-{}", unsafe { libc::geteuid() }));
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let meta = fs::symlink_metadata(&root)?;
    anyhow::ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() },
        "unsafe container tool directory"
    );
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    Ok(root)
}
fn process_record(id: &str) -> Result<PathBuf> {
    anyhow::ensure!(valid_session(id), "invalid container session identity");
    Ok(tool_root()?.join(format!("{id}.process")))
}
fn start_ticks(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()?
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)
        .map(str::to_owned)
}
fn local_identity(id: &str) -> Result<crate::model::ProcessIdentity> {
    let path = process_record(id)?;
    let meta = fs::symlink_metadata(&path)?;
    use std::os::unix::fs::MetadataExt;
    anyhow::ensure!(
        meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.len() < 4096,
        "unsafe container process record"
    );
    let identity: crate::model::ProcessIdentity = serde_json::from_slice(&fs::read(path)?)?;
    anyhow::ensure!(identity.pid > 1, "invalid container process identity");
    anyhow::ensure!(
        start_ticks(identity.pid).as_deref() == Some(&identity.start_ticks),
        "container terminal ended or process identity changed"
    );
    Ok(identity)
}
fn local_shell_with_resume(
    provider: &str,
    yolo: bool,
    folder: &str,
    id: &str,
    resume: bool,
) -> Result<()> {
    let args = provider_args(provider, yolo, resume)?;
    let original_xdg =
        ["XDG_CACHE_HOME", "XDG_STATE_HOME"].map(|name| (name, std::env::var_os(name)));
    container_home()?;
    anyhow::ensure!(container_profile(provider), "unsupported container profile");
    anyhow::ensure!(!yolo || provider != "shell", "YOLO applies only to agents");
    let identity = crate::model::ProcessIdentity {
        pid: std::process::id(),
        start_ticks: start_ticks(std::process::id())
            .context("container process identity unavailable")?,
        native_id: None,
    };
    // A session restored after a restart runs under the id it had: the record left is of
    // its terminal before, which is gone (the host starts one per id, under a lock).
    let record = process_record(id)?;
    match fs::remove_file(&record) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&record)?;
    file.write_all(&serde_json::to_vec(&identity)?)?;
    file.sync_all()?;
    let folder = crate::files::decode_path(folder)?;
    let mut c = Command::new("/bin/sh");
    c.args(["-c", SHELL_SCRIPT, "cx-container"])
        .arg(folder)
        .args(args);
    for (name, value) in original_xdg {
        match value {
            Some(v) => {
                c.env(name, v);
            }
            None => {
                c.env_remove(name);
            }
        }
    }
    Err(c.exec()).context("container shell could not execute")
}
pub fn local_wheel_owner(id: &str) -> Result<Value> {
    container_home()?;
    let identity = local_identity(id)?;
    Ok(serde_json::to_value(crate::sessions::wheel_owner(
        identity.pid,
    ))?)
}
pub fn local_stop(id: &str) -> Result<Value> {
    container_home()?;
    let path = process_record(id)?;
    if !path.exists() {
        return Ok(json!({"status":"already_stopped"}));
    }
    let identity = local_identity(id)?;
    let mut queue = std::collections::VecDeque::from([identity.pid]);
    let mut processes = vec![];
    let mut seen = std::collections::BTreeSet::new();
    let mut tasks = 0;
    while let Some(pid) = queue.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        anyhow::ensure!(
            seen.len() <= 256,
            "container terminal process tree exceeds stop limits; stop work from the terminal"
        );
        let Some(start) = start_ticks(pid) else {
            continue;
        };
        processes.push((pid, start));
        if let Ok(entries) = fs::read_dir(format!("/proc/{pid}/task")) {
            for task in entries {
                tasks += 1;
                anyhow::ensure!(
                    tasks <= 1024,
                    "container terminal thread tree exceeds stop limits"
                );
                let task = task?;
                let mut bytes = String::new();
                match fs::File::open(task.path().join("children")) {
                    Ok(f) => {
                        f.take(16385).read_to_string(&mut bytes)?;
                        anyhow::ensure!(
                            bytes.len() <= 16384,
                            "container process descendants exceed limit"
                        );
                        for child in bytes.split_whitespace() {
                            queue.push_back(child.parse()?);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
    for &(pid, ref start) in processes.iter().rev() {
        if pid > 1 && start_ticks(pid).as_deref() == Some(start) {
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(250));
    for &(pid, ref start) in processes.iter().rev() {
        if pid > 1 && start_ticks(pid).as_deref() == Some(start) {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
    }
    fs::remove_file(path)?;
    Ok(json!({"status":"stopped"}))
}
fn private_helper(scope: &ContainerScope, operation: &str, id: &str) -> Result<Vec<u8>> {
    anyhow::ensure!(valid_session(id), "invalid container session identity");
    check(scope)?;
    let helper = ensure_helper(scope)?;
    let mut command = exec(scope, false)?;
    command.args([&helper, operation, id]);
    bounded(command, None, 5, 65536)
}
pub fn stop_terminal(scope: &ContainerScope, id: &str) -> Result<()> {
    private_helper(scope, "container-process-stop", id)?;
    Ok(())
}
pub fn wheel_owner(scope: &ContainerScope, id: &str) -> Option<crate::model::ProcessIdentity> {
    serde_json::from_slice(&private_helper(scope, "container-wheel-owner", id).ok()?).ok()?
}
