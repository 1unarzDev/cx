//! Durable endpoint/relay transfer workers. The viewer never carries file bytes itself.
use crate::{
    files::{decode_path, display, encode_path},
    model::{ContainerScope, Operation, TransferSpec},
    transport,
};
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::{
    fs::{OpenOptionsExt, PermissionsExt},
    io::AsRawFd,
    process::CommandExt,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
const CHUNK: u32 = 128 * 1024;
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn valid_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.len() > 64
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        bail!("transfer key must be 1–64 ASCII letters, digits, hyphens or underscores");
    }
    Ok(())
}
fn root() -> Result<PathBuf> {
    let root = crate::store::ensure()?.join("transfers");
    fs::create_dir_all(&root)?;
    let m = fs::symlink_metadata(&root)?;
    if !m.is_dir() || m.is_symlink() {
        bail!("transfer state must be a private directory");
    }
    #[cfg(unix)]
    {
        if m.uid() != unsafe { libc::geteuid() } {
            bail!("transfer state has another owner");
        }
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    }
    Ok(root)
}
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW);
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        bail!("state is not a regular file");
    }
    Ok(serde_json::from_reader(file.take(64 * 1024 * 1024))?)
}
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let mut file = opts.open(&temp)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    fs::rename(temp, path)?;
    Ok(())
}
struct Lock(File);
impl Lock {
    fn acquire(root: &Path, key: &str) -> Result<Self> {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let file = opts.open(root.join(format!("{key}.lock")))?;
        #[cfg(unix)]
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("transfer is already running");
        }
        Ok(Self(file))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    #[serde(default)]
    receive_key: Option<String>,
    #[serde(default)]
    finalized_destination: Option<String>,
    #[serde(default)]
    finalized_sha256: Option<String>,
    #[serde(default)]
    created: bool,
    #[serde(default)]
    destination_identity: Option<String>,
    source: String,
    destination: String,
    kind: String,
    identity: String,
    size: u64,
    mode: u32,
    target: Option<String>,
    /// The selected symlink this entry was copied through (its path and identity): a
    /// move removes the link, never what it points to.
    #[serde(default)]
    link: Option<(String, String)>,
    status: String,
    bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Job {
    #[serde(default)]
    cut: bool,
    key: String,
    source_host: String,
    destination_host: String,
    source_path: String,
    destination_path: String,
    route: String,
    status: String,
    bytes: u64,
    total: u64,
    updated: u64,
    error: Option<String>,
    entries: Vec<Entry>,
}
fn job_path(root: &Path, key: &str) -> PathBuf {
    root.join(format!("{key}.job.json"))
}
fn spec_path(root: &Path, key: &str) -> PathBuf {
    root.join(format!("{key}.spec.json"))
}
fn validate_source_selection(spec: &TransferSpec, metadata: &Value) -> Result<()> {
    if let Some(expected) = &spec.source_identity {
        if metadata["identity"].as_str() != Some(expected.as_str()) {
            bail!("Selected source changed; select it again before copying or moving");
        }
    }
    Ok(())
}
fn same_endpoint(spec: &TransferSpec) -> bool {
    same_scope(&spec.source_container, &spec.destination_container)
        && spec.source.account == spec.destination.account
        && (spec.source.id == spec.destination.id
            || (spec.source.target.is_none() && spec.destination.target.is_none()))
}
fn scoped(spec: &TransferSpec) -> bool {
    spec.source_container.is_some() || spec.destination_container.is_some()
}
fn same_inode(a: &str, b: &str) -> bool {
    let parse = |s: &str| serde_json::from_str::<Value>(s).ok();
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => {
            a["device"].is_u64()
                && a["inode"].is_u64()
                && a["device"] == b["device"]
                && a["inode"] == b["inode"]
        }
        _ => false,
    }
}
fn same_scope(a: &Option<ContainerScope>, b: &Option<ContainerScope>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.engine == b.engine && a.id == b.id && a.user == b.user && a.started_at == b.started_at
        }
        _ => false,
    }
}
fn endpoint_label(device: &crate::model::Device, scope: &Option<ContainerScope>) -> String {
    let host = format!("{}@{}", device.account, device.host);
    scope
        .as_ref()
        .map(|c| format!("{host} / {}", c.name))
        .unwrap_or(host)
}
fn endpoint_request(
    device: &crate::model::Device,
    scope: &Option<ContainerScope>,
    op: Operation,
) -> Result<Value> {
    let op = scope
        .as_ref()
        .map(|scope| Operation::ContainerFileAction {
            scope: scope.clone(),
            operation: Box::new(op.clone()),
        })
        .unwrap_or(op);
    transport::request(device, op)
}
fn same_spec(a: &TransferSpec, b: &TransferSpec) -> bool {
    a.source_container == b.source_container
        && a.destination_container == b.destination_container
        && a.key == b.key
        && a.source.id == b.source.id
        && a.source.target == b.source.target
        && a.source.account == b.source.account
        && a.destination.id == b.destination.id
        && a.destination.target == b.destination.target
        && a.destination.account == b.destination.account
        && a.source_path == b.source_path
        && a.destination_path == b.destination_path
        && a.conflict == b.conflict
        && a.cut == b.cut
        && a.source_identity == b.source_identity
}
fn summary(job: &Job) -> Value {
    json!({"key":job.key,"source_host":job.source_host,"destination_host":job.destination_host,"source_path":job.source_path,"destination_path":job.destination_path,"source_display":display(&decode_path(&job.source_path).map(|p|p.to_string_lossy().into_owned()).unwrap_or_else(|_|job.source_path.clone())),"destination_display":display(&decode_path(&job.destination_path).map(|p|p.to_string_lossy().into_owned()).unwrap_or_else(|_|job.destination_path.clone())),"route":job.route,"status":job.status,"bytes":job.bytes,"total":job.total,"updated":job.updated,"error":job.error,"items":job.entries.len(),"operation":if job.cut {"move"}else{"copy"},"copied":job.entries.iter().filter(|e|matches!(e.status.as_str(),"complete"|"removed")).count(),"skipped":job.entries.iter().filter(|e|e.status=="skipped").count(),"actual_destinations":job.entries.iter().filter_map(|e|e.finalized_destination.as_ref()).take(256).collect::<Vec<_>>()})
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirectRef {
    owner: crate::model::Device,
    last: Value,
}
fn direct_path(root: &Path, key: &str) -> PathBuf {
    root.join(format!("{key}.direct.json"))
}
fn direct_spec(spec: &TransferSpec, owner: &crate::model::Device) -> TransferSpec {
    let mut spec = spec.clone();
    if owner.id == spec.source.id {
        spec.source.target = None;
    }
    if owner.id == spec.destination.id {
        spec.destination.target = None;
    }
    spec
}
fn direct_result(mut value: Value, owner: &crate::model::Device) -> Value {
    value["route"] = json!(format!("direct on {}@{}", owner.account, owner.host));
    value["worker_host"] = json!(format!("{}@{}", owner.account, owner.host));
    value
}
fn verified_endpoint(value: &Value, device: &crate::model::Device) -> bool {
    value["account"].as_str() == Some(device.account.as_str())
        && value["host"].as_str() == Some(device.host.as_str())
        && (!device.id.contains(':')
            || device
                .id
                .split_once(':')
                .is_some_and(|(id, _)| value["machine_id"].as_str() == Some(id)))
}
pub fn start(spec: &TransferSpec) -> Result<Value> {
    valid_key(&spec.key)?;
    if scoped(spec) {
        for device in [&spec.source, &spec.destination] {
            if device.target.is_some() {
                let peer = transport::request(device, Operation::Info)?;
                anyhow::ensure!(
                    peer["capabilities"]
                        .as_array()
                        .is_some_and(|caps| caps.iter().any(|v| v == "container-transfers-v1")),
                    "Update CX on {} before using container transfers",
                    device.name
                );
            }
        }
    }
    // Resolve relative locations on their actual execution hosts before detaching.
    // systemd's working directory must never silently retarget a CLI copy.
    let mut normalized = spec.clone();
    normalized.source_path = text(
        &info(&spec.source, &spec.source_container, &spec.source_path)?,
        "path",
    )?
    .to_owned();
    normalized.destination_path = text(
        &info(
            &spec.destination,
            &spec.destination_container,
            &spec.destination_path,
        )?,
        "path",
    )?
    .to_owned();
    let spec = &normalized;
    let source_metadata = info(&spec.source, &spec.source_container, &spec.source_path)?;
    if source_metadata["kind"] != "missing" {
        if let Err(error) = validate_source_selection(spec, &source_metadata) {
            // Our own bottom-up cleanup changes directory timestamps. Permit that
            // change only for a matching durable move already in its cleanup phase.
            let saved_spec: Option<TransferSpec> = read_json(&spec_path(&root()?, &spec.key)).ok();
            let saved_job: Option<Job> = read_json(&job_path(&root()?, &spec.key)).ok();
            let resuming_cleanup = scoped(spec)
                && spec.cut
                && source_metadata["kind"] == "directory"
                && spec.source_identity.as_ref().is_some_and(|expected| {
                    source_metadata["identity"]
                        .as_str()
                        .is_some_and(|actual| same_inode(actual, expected))
                })
                && saved_spec
                    .as_ref()
                    .is_some_and(|saved| same_spec(saved, spec))
                && saved_job.as_ref().is_some_and(|job| {
                    job.cut
                        && job
                            .entries
                            .iter()
                            .any(|entry| matches!(entry.status.as_str(), "removing" | "removed"))
                });
            if !resuming_cleanup {
                return Err(error);
            }
        }
    }
    if spec.cut && !same_endpoint(spec) && !scoped(spec) {
        let mut kind = info(&spec.source, &spec.source_container, &spec.source_path)?;
        if kind["kind"] == "symlink" {
            kind = followed(&spec.source, &spec.source_container, &spec.source_path)?;
        }
        if kind["kind"] != "file" {
            bail!("Cut currently supports regular files (or links to one) only; copy this directory instead");
        }
    }
    if !matches!(spec.conflict.as_str(), "skip" | "overwrite" | "rename") {
        bail!("invalid conflict policy");
    }
    let root = root()?;
    let _lock = Lock::acquire(&root, &format!("{}-start", spec.key))?;
    let path = spec_path(&root, &spec.key);
    if path.try_exists()? {
        let previous: TransferSpec = read_json(&path)?;
        if !same_spec(&previous, spec) {
            bail!("transfer key belongs to another source or destination");
        }
    } else {
        write_json(&path, spec)?;
    }
    let record = job_path(&root, &spec.key);
    if record.try_exists()? {
        let job: Job = read_json(&record)?;
        if job.status == "complete"
            || (job.status == "queued" && now().saturating_sub(job.updated) < 15)
            || Lock::acquire(&root, &spec.key).is_err()
        {
            return Ok(summary(&job));
        }
    }
    let direct = direct_path(&root, &spec.key);
    if direct.try_exists()? {
        let mut reference: DirectRef = read_json(&direct)?;
        let result = transport::request(
            &reference.owner,
            direct_spec(spec, &reference.owner).operation(),
        )
        .context("owning endpoint unavailable; existing job remains there")?;
        reference.last = direct_result(result, &reference.owner);
        write_json(&direct, &reference)?;
        return Ok(reference.last);
    }
    if spec.source.target.is_some() && spec.destination.target.is_some() {
        // Prove destination authentication from the actual candidate, without prompts,
        // key copying or agent forwarding. No job is submitted merely on mesh evidence.
        for (candidate, other) in [
            (&spec.source, &spec.destination),
            (&spec.destination, &spec.source),
        ] {
            if spec.source_container.is_some() || spec.destination_container.is_some() {
                let compatible = transport::request(candidate, Operation::Info)
                    .ok()
                    .is_some_and(|info| {
                        info["capabilities"]
                            .as_array()
                            .is_some_and(|caps| caps.iter().any(|v| v == "container-transfers-v1"))
                    });
                if !compatible {
                    continue;
                }
            }
            let probe = transport::request(
                candidate,
                Operation::TransferReachability {
                    destination: other.clone(),
                },
            );
            if probe
                .as_ref()
                .is_ok_and(|value| verified_endpoint(value, other))
            {
                let reference = DirectRef {
                    owner: candidate.clone(),
                    last: json!({"key":spec.key,"status":"submitting","route":format!("direct on {}@{}",candidate.account,candidate.host)}),
                };
                // Record the owning endpoint before submission, so a lost response never
                // silently reroutes a potentially running job to another machine.
                write_json(&direct, &reference)?;
                let result =
                    transport::request(candidate, direct_spec(spec, candidate).operation())
                        .context(
                            "endpoint submission response lost; retry reconciles the same job",
                        )?;
                let reference = DirectRef {
                    owner: candidate.clone(),
                    last: direct_result(result, candidate),
                };
                write_json(&direct, &reference)?;
                return Ok(reference.last);
            }
        }
    }
    let cancellation = root.join(format!("{}.cancel", spec.key));
    if cancellation.try_exists()? {
        fs::remove_file(cancellation)?;
    }
    let executable = crate::self_exe()?;
    let queued = Job {
        cut: spec.cut,
        key: spec.key.clone(),
        source_host: endpoint_label(&spec.source, &spec.source_container),
        destination_host: endpoint_label(&spec.destination, &spec.destination_container),
        source_path: spec.source_path.clone(),
        destination_path: spec.destination_path.clone(),
        route: if spec.source.target.is_some() && spec.destination.target.is_some() {
            "relay through worker host"
        } else {
            "worker host is endpoint"
        }
        .into(),
        status: "queued".into(),
        bytes: 0,
        total: 0,
        updated: now(),
        error: None,
        entries: Vec::new(),
    };
    if !record.try_exists()? {
        write_json(&record, &queued)?;
    } else {
        let mut previous: Job = read_json(&record)?;
        previous.status = "queued".into();
        previous.error = None;
        previous.updated = now();
        write_json(&record, &previous)?;
    }
    let unit = format!("cx-transfer-{}", spec.key);
    let mut detached = Command::new("systemd-run");
    detached.args([
        "--user",
        "--quiet",
        "--collect",
        "--unit",
        &unit,
        "--property=Type=exec",
    ]);
    // The user manager does not inherit the submitting helper's environment.
    // Preserve only location and agent-socket context, never provider credentials.
    for variable in ["HOME", "XDG_STATE_HOME", "SSH_AUTH_SOCK"] {
        if let Some(value) = std::env::var_os(variable) {
            let mut argument = std::ffi::OsString::from(format!("--setenv={variable}="));
            argument.push(value);
            detached.arg(argument);
        } else if variable == "XDG_STATE_HOME" {
            // Pin the default too: the manager might have a different XDG value.
            if let Some(base) = crate::store::state_dir().parent() {
                let mut argument = std::ffi::OsString::from("--setenv=XDG_STATE_HOME=");
                argument.push(base);
                detached.arg(argument);
            }
        }
    }
    let result = detached
        .arg("--")
        .arg(&executable)
        .arg("transfer-worker")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let launch = (|| -> Result<&str> {
        let backend = if result.is_ok_and(|s| s.success()) {
            "systemd-user-unit"
        } else {
            // setsid alone cannot escape a service's cgroup. Refuse that unsafe fallback.
            let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
            if cgroup.lines().any(|line| line.contains(".service")) {
                bail!(
                    "user service manager unavailable; cannot detach safely from a service cgroup"
                );
            }
            let mut command = Command::new(&executable);
            command
                .arg("transfer-worker")
                .arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(unix)]
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            command.spawn()?;
            "detached-process (logind persistence unverified)"
        };
        Ok(backend)
    })();
    let backend = match launch {
        Ok(backend) => backend,
        Err(error) => {
            let mut job: Job = read_json(&record)?;
            job.status = "failed".into();
            job.error = Some(display(&format!("{error:#}")));
            job.updated = now();
            write_json(&record, &job)?;
            return Err(error);
        }
    };
    Ok(
        json!({"key":spec.key,"status":"queued","backend":backend,"route":if spec.source.target.is_some() && spec.destination.target.is_some(){"relay through this host"}else{"this host is endpoint"},"source_host":spec.source.host,"destination_host":spec.destination.host}),
    )
}
pub fn jobs() -> Result<Value> {
    let root = root()?;
    let mut values = Vec::new();
    let mut observations: std::collections::HashMap<String, Option<Value>> =
        std::collections::HashMap::new();
    for entry in fs::read_dir(&root)?.take(4096) {
        let path = entry?.path();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.ends_with(".job.json") {
            if let Ok(mut job) = read_json::<Job>(&path) {
                if job.status == "running"
                    || (job.status == "queued" && now().saturating_sub(job.updated) >= 15)
                {
                    if let Ok(_lock) = Lock::acquire(&root, &job.key) {
                        job.status = "incomplete".into();
                        job.error =
                            Some("Worker stopped before completion; Retry resumes this job".into());
                        job.updated = now();
                        write_json(&path, &job)?;
                    }
                }
                values.push(summary(&job));
            }
        } else if name.ends_with(".direct.json") {
            if let Ok(mut reference) = read_json::<DirectRef>(&path) {
                let key = name.trim_end_matches(".direct.json");
                let observation = observations
                    .entry(reference.owner.id.clone())
                    .or_insert_with(|| {
                        transport::request(&reference.owner, Operation::TransferJobs).ok()
                    });
                match observation {
                    Some(jobs) => {
                        if let Some(job) = jobs["jobs"]
                            .as_array()
                            .and_then(|jobs| jobs.iter().find(|v| v["key"] == key))
                        {
                            reference.last = direct_result(job.clone(), &reference.owner);
                            write_json(&path, &reference)?;
                        }
                        values.push(reference.last);
                    }
                    None => {
                        let mut value = reference.last;
                        value["status"] = json!("unknown");
                        value["error"] =
                            json!("Execution endpoint unavailable; job lifetime is unknown");
                        values.push(value);
                    }
                }
            }
        }
    }
    values.sort_by(|a, b| {
        b["updated"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["updated"].as_u64().unwrap_or(0))
    });
    values.truncate(256);
    Ok(json!({"jobs":values}))
}
/// Reload the durable submission, including its chosen direct endpoint.
/// A new viewer need not retain any in-memory transfer specification.
pub fn retry(key: &str) -> Result<Value> {
    valid_key(key)?;
    let root = root()?;
    let spec: TransferSpec = read_json(&spec_path(&root, key)).context("unknown transfer")?;
    if spec.key != key {
        bail!("transfer state key mismatch");
    }
    let direct = direct_path(&root, key);
    if direct.try_exists()? {
        let mut reference: DirectRef = read_json(&direct)?;
        let result = transport::request(
            &reference.owner,
            Operation::TransferRetry { key: key.into() },
        )
        .context("owning endpoint unavailable; existing job remains there")?;
        reference.last = direct_result(result, &reference.owner);
        write_json(&direct, &reference)?;
        return Ok(reference.last);
    }
    start(&spec)
}
pub fn cancel(key: &str) -> Result<Value> {
    valid_key(key)?;
    let root = root()?;
    let direct = direct_path(&root, key);
    if direct.try_exists()? {
        let reference: DirectRef = read_json(&direct)?;
        return transport::request(
            &reference.owner,
            Operation::TransferCancel { key: key.into() },
        );
    }
    if !spec_path(&root, key).try_exists()? {
        bail!("unknown transfer");
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create(true);
    #[cfg(unix)]
    opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    opts.open(root.join(format!("{key}.cancel")))?.sync_all()?;
    Ok(json!({"key":key,"status":"cancellation_requested"}))
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .with_context(|| format!("missing {key} in file metadata"))
}
fn join(parent: &str, name: &str) -> Result<String> {
    let name = decode_path(name)?;
    if name.components().count() != 1 || name.is_absolute() {
        bail!("invalid remote filename");
    }
    Ok(encode_path(&decode_path(parent)?.join(name)))
}
fn info(
    device: &crate::model::Device,
    scope: &Option<ContainerScope>,
    path: &str,
) -> Result<Value> {
    endpoint_request(
        device,
        scope,
        Operation::FileInfo {
            path: path.into(),
            follow: false,
        },
    )
}
/// What the selected symlink `path` points to (like `cp -H`), with the link's own name.
/// A link to nothing, or a helper too old to follow one, is an error: copying the link
/// itself would leave one pointing at nothing on most destinations.
fn followed(
    device: &crate::model::Device,
    scope: &Option<ContainerScope>,
    path: &str,
) -> Result<Value> {
    let info = endpoint_request(
        device,
        scope,
        Operation::FileInfo {
            path: path.into(),
            follow: true,
        },
    )?;
    match info["kind"].as_str() {
        Some("symlink") => bail!(
            "{} needs cx 0.8 or newer to copy what a link points to (cx update --device {})",
            device.name,
            device.name
        ),
        Some("dangling") => bail!(
            "{} points to {}, which is missing; nothing to copy",
            display(info["name"].as_str().unwrap_or("the link")),
            display(info["target"].as_str().unwrap_or("?"))
        ),
        _ => Ok(info),
    }
}
/// `device:inode` of an identity token: what the loop guard compares.
fn inode_of(identity: &str) -> Option<String> {
    let v: Value = serde_json::from_str(identity).ok()?;
    Some(format!(
        "{}:{}",
        v["device"].as_u64()?,
        v["inode"].as_u64()?
    ))
}
/// A link inside a copied folder stays a link when it points inside the folder, at
/// nothing, at a folder above it (which holds the copy) or at a folder already being
/// copied (a loop); one pointing anywhere else is copied as what it points to.
fn escaping_target(
    spec: &TransferSpec,
    link: &str,
    top: &Path,
    ancestors: &[String],
) -> Result<Option<String>> {
    let info = endpoint_request(
        &spec.source,
        &spec.source_container,
        Operation::FileInfo {
            path: link.into(),
            follow: true,
        },
    )?;
    if !matches!(info["kind"].as_str(), Some("file" | "directory")) {
        return Ok(None);
    }
    let resolved = decode_path(text(&info, "path")?)?;
    if resolved.starts_with(top)
        || top.starts_with(&resolved)
        || inode_of(text(&info, "identity")?).is_some_and(|i| ancestors.contains(&i))
    {
        return Ok(None);
    }
    Ok(Some(text(&info, "path")?.to_owned()))
}
fn collect(
    spec: &TransferSpec,
    source: &str,
    destination: &str,
    entries: &mut Vec<Entry>,
    depth: usize,
    top: &Path,
    ancestors: &mut Vec<String>,
) -> Result<()> {
    check_cancel(&root()?, &spec.key)?;
    if depth > 64 || entries.len() >= 100000 {
        bail!("copy tree exceeds bounded depth/item limit");
    }
    let metadata = info(&spec.source, &spec.source_container, source)?;
    let kind = text(&metadata, "kind")?.to_owned();
    if !matches!(kind.as_str(), "file" | "directory" | "symlink") {
        bail!("unsupported source type");
    }
    if kind == "symlink" && depth > 0 {
        if let Some(target) = escaping_target(spec, source, top, ancestors)? {
            return collect(spec, &target, destination, entries, depth, top, ancestors);
        }
    }
    let identity = text(&metadata, "identity")?.to_owned();
    entries.push(Entry {
        receive_key: Some(file_key(&spec.key, destination)),
        finalized_destination: None,
        finalized_sha256: None,
        created: false,
        destination_identity: None,
        source: source.into(),
        destination: destination.into(),
        kind: kind.clone(),
        identity: identity.clone(),
        size: metadata["size"].as_u64().unwrap_or(0),
        mode: metadata["mode"].as_u64().unwrap_or(0) as u32,
        target: metadata["target"].as_str().map(str::to_owned),
        link: None,
        status: "pending".into(),
        bytes: 0,
    });
    if kind == "directory" {
        ancestors.extend(inode_of(&identity));
        // Page the whole directory before descending: listing subdirectories in between
        // could evict the helper's snapshot of this one.
        let mut children = Vec::new();
        let mut offset = 0;
        loop {
            check_cancel(&root()?, &spec.key)?;
            let listing = endpoint_request(
                &spec.source,
                &spec.source_container,
                Operation::ListPage {
                    path: source.into(),
                    offset,
                    limit: 1000,
                },
            )?;
            if listing["restart"] == true {
                bail!("source directory listing expired; start the transfer again");
            }
            for child in listing["entries"]
                .as_array()
                .context("invalid directory listing")?
            {
                children.push(text(child, "path")?.to_owned());
            }
            if let Some(next) = listing["next_offset"].as_u64() {
                if next <= offset {
                    bail!("pagination did not advance");
                }
                offset = next;
            } else {
                break;
            }
            if text(
                &info(&spec.source, &spec.source_container, source)?,
                "identity",
            )? != identity
            {
                bail!("source directory changed during listing");
            }
        }
        for childpath in &children {
            let childinfo = info(&spec.source, &spec.source_container, childpath)?;
            let name = text(&childinfo, "name")?;
            collect(
                spec,
                childpath,
                &join(destination, name)?,
                entries,
                depth + 1,
                top,
                ancestors,
            )?;
        }
        ancestors.pop();
        if text(
            &info(&spec.source, &spec.source_container, source)?,
            "identity",
        )? != identity
        {
            bail!("source directory changed during listing");
        }
    }
    Ok(())
}
fn file_key(key: &str, path: &str) -> String {
    let mut hash = Sha256::new();
    hash.update((key.len() as u64).to_be_bytes());
    hash.update(key.as_bytes());
    hash.update(path.as_bytes());
    format!("cx-{:x}", hash.finalize())
}
fn entry_key(spec: &TransferSpec, entry: &Entry) -> String {
    entry.receive_key.clone().unwrap_or_else(|| {
        // Preserve pre-upgrade receive checkpoints instead of abandoning partials.
        format!(
            "{}-{:x}",
            &spec.key[..spec.key.len().min(40)],
            Sha256::digest(entry.destination.as_bytes())
        )[..73.min(spec.key.len().min(40) + 65)]
            .to_owned()
    })
}
fn check_cancel(root: &Path, key: &str) -> Result<()> {
    if root.join(format!("{key}.cancel")).try_exists()? {
        bail!("transfer cancelled; partial files retained for explicit resume");
    }
    Ok(())
}
pub fn worker(spec: &TransferSpec) -> Result<()> {
    let result = worker_inner(spec);
    if let Err(error) = &result {
        // Initialization errors are durable too; no phantom queued success.
        if let Ok(root) = root() {
            let record = job_path(&root, &spec.key);
            let Ok(_lock) = Lock::acquire(&root, &spec.key) else {
                return result;
            };
            if let Ok(mut job) = read_json::<Job>(&record) {
                if job.entries.is_empty() {
                    job.status = "failed".into();
                    job.error = Some(display(&format!("{error:#}")));
                    job.updated = now();
                    let _ = write_json(&record, &job);
                }
            }
        }
    }
    result
}
fn worker_inner(spec: &TransferSpec) -> Result<()> {
    valid_key(&spec.key)?;
    let root = root()?;
    let _lock = Lock::acquire(&root, &spec.key)?;
    let record = job_path(&root, &spec.key);
    if spec.cut && same_endpoint(spec) {
        return atomic_cut(spec, &root, &record);
    }
    let mut job = if record.try_exists()? && !read_json::<Job>(&record)?.entries.is_empty() {
        read_json::<Job>(&record)?
    } else {
        let mut source = info(&spec.source, &spec.source_container, &spec.source_path)?;
        validate_source_selection(spec, &source)?;
        // A selected link copies what it points to; a move then removes the link.
        let link = if source["kind"] == "symlink" {
            source = followed(&spec.source, &spec.source_container, &spec.source_path)?;
            Some((
                text(&source, "link")?.to_owned(),
                text(&source, "link_identity")?.to_owned(),
            ))
        } else {
            None
        };
        if spec.cut && !scoped(spec) && source["kind"] != "file" {
            bail!(
                "Cut currently supports regular files only; copy this directory or symlink instead"
            );
        }
        let source_path = text(&source, "path")?.to_owned();
        let mut destination = spec.destination_path.clone();
        let destination_info = info(&spec.destination, &spec.destination_container, &destination)?;
        destination = text(&destination_info, "path")?.to_owned();
        if destination_info["kind"] == "directory" {
            destination = join(text(&destination_info, "path")?, text(&source, "name")?)?;
        }
        if source["kind"] == "directory"
            && info(&spec.destination, &spec.destination_container, &destination)?["kind"]
                != "missing"
            && spec.conflict == "rename"
        {
            let path = decode_path(&destination)?;
            let name = path
                .file_name()
                .context("destination has no name")?
                .to_owned();
            let parent = path.parent().context("destination has no parent")?;
            let mut chosen = None;
            for n in 1..=10000 {
                let mut next = name.clone();
                next.push(format!(".copy-{n}"));
                let next = encode_path(&parent.join(next));
                if info(&spec.destination, &spec.destination_container, &next)?["kind"] == "missing"
                {
                    chosen = Some(next);
                    break;
                }
            }
            destination = chosen.context("no rename destination available")?;
        }
        // (Checked after the rename: a paste into the source's own folder renames the
        // copy, as any other name taken there does; a file's is renamed on receipt.)
        if same_endpoint(spec) {
            let src = decode_path(text(&source, "path")?)?;
            let dst = decode_path(&destination)?;
            if (src == dst && spec.conflict != "rename")
                || (source["kind"] == "directory" && dst.starts_with(&src))
            {
                bail!("destination cannot be the source or inside its tree");
            }
        }
        let mut entries = Vec::new();
        collect(
            spec,
            &source_path,
            &destination,
            &mut entries,
            0,
            &decode_path(&source_path)?,
            &mut Vec::new(),
        )?;
        if let Some(entry) = entries.first_mut() {
            entry.link = link;
        }
        let total = entries
            .iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.size)
            .try_fold(0u64, |a, b| a.checked_add(b))
            .context("copy size overflow")?;
        Job {
            cut: spec.cut,
            key: spec.key.clone(),
            source_host: endpoint_label(&spec.source, &spec.source_container),
            destination_host: endpoint_label(&spec.destination, &spec.destination_container),
            source_path,
            destination_path: destination,
            route: if spec.source.target.is_some() && spec.destination.target.is_some() {
                "relay through worker host"
            } else {
                "worker host is endpoint"
            }
            .into(),
            status: "running".into(),
            bytes: 0,
            total,
            updated: now(),
            error: None,
            entries,
        }
    };
    if job.status == "complete" {
        return Ok(());
    }
    job.status = "running".into();
    job.error = None;
    write_json(&record, &job)?;
    let mut last_saved = std::time::Instant::now();
    let outcome = (|| -> Result<()> {
        for index in 0..job.entries.len() {
            check_cancel(&root, &spec.key)?;
            let entry = job.entries[index].clone();
            if spec.cut && matches!(entry.status.as_str(), "removing" | "removed") {
                continue;
            }
            if !source_matches(
                spec,
                &entry,
                spec.cut
                    && job
                        .entries
                        .iter()
                        .any(|e| matches!(e.status.as_str(), "removing" | "removed")),
            )? {
                bail!("source changed since copy began");
            }
            if entry.status == "complete" || entry.status == "skipped" {
                continue;
            }
            match entry.kind.as_str() {
                "directory" => {
                    let current = info(
                        &spec.destination,
                        &spec.destination_container,
                        &entry.destination,
                    )?;
                    if current["kind"] == "missing" {
                        endpoint_request(
                            &spec.destination,
                            &spec.destination_container,
                            Operation::Mkdir {
                                path: entry.destination.clone(),
                            },
                        )?;
                        job.entries[index].created = true;
                        job.entries[index].destination_identity = Some(
                            text(
                                &info(
                                    &spec.destination,
                                    &spec.destination_container,
                                    &entry.destination,
                                )?,
                                "identity",
                            )?
                            .to_owned(),
                        );
                    } else if current["kind"] != "directory" {
                        bail!("directory destination conflicts with a non-directory");
                    }
                    job.entries[index].status = "complete".into();
                }
                "symlink" => {
                    let result = endpoint_request(
                        &spec.destination,
                        &spec.destination_container,
                        Operation::ReceiveSymlink {
                            key: entry_key(spec, &entry),
                            path: entry.destination.clone(),
                            target: entry.target.clone().context("symlink target unavailable")?,
                            conflict: spec.conflict.clone(),
                        },
                    )?;
                    job.entries[index].status = text(&result, "status")?.into();
                    job.entries[index].finalized_destination =
                        result["path"].as_str().map(str::to_owned);
                    if let Some(path) = job.entries[index].finalized_destination.clone() {
                        job.entries[index].destination_identity = Some(
                            text(
                                &info(&spec.destination, &spec.destination_container, &path)?,
                                "identity",
                            )?
                            .into(),
                        );
                    }
                }
                "file" => {
                    let key = entry_key(spec, &entry);
                    let state = endpoint_request(
                        &spec.destination,
                        &spec.destination_container,
                        Operation::ReceivePrepare {
                            path: entry.destination.clone(),
                            key: key.clone(),
                            source_identity: entry.identity.clone(),
                            total: entry.size,
                            conflict: spec.conflict.clone(),
                            mode: entry.mode,
                        },
                    )?;
                    if state["status"] == "skipped" {
                        job.entries[index].status = "skipped".into();
                        continue;
                    }
                    let mut offset = state["bytes"]
                        .as_u64()
                        .context("invalid receive checkpoint")?;
                    if offset > entry.size {
                        bail!("receive offset exceeds source size");
                    }
                    job.bytes = job
                        .bytes
                        .saturating_sub(job.entries[index].bytes)
                        .saturating_add(offset);
                    job.entries[index].bytes = offset;
                    let mut hash = Sha256::new();
                    let mut read_offset = 0;
                    while read_offset < offset {
                        check_cancel(&root, &spec.key)?;
                        let chunk = endpoint_request(
                            &spec.source,
                            &spec.source_container,
                            Operation::ReadChunk {
                                path: entry.source.clone(),
                                offset: read_offset,
                                limit: (offset - read_offset).min(CHUNK as u64) as u32,
                                identity: entry.identity.clone(),
                            },
                        )?;
                        let bytes = STANDARD.decode(text(&chunk, "data")?)?;
                        if bytes.is_empty() || bytes.len() > CHUNK as usize {
                            bail!("invalid source chunk");
                        }
                        hash.update(&bytes);
                        read_offset += bytes.len() as u64;
                    }
                    if format!("{:x}", hash.clone().finalize()) != text(&state, "prefix_sha256")? {
                        bail!("resume prefix integrity mismatch");
                    }
                    while offset < entry.size {
                        check_cancel(&root, &spec.key)?;
                        let chunk = endpoint_request(
                            &spec.source,
                            &spec.source_container,
                            Operation::ReadChunk {
                                path: entry.source.clone(),
                                offset,
                                limit: (entry.size - offset).min(CHUNK as u64) as u32,
                                identity: entry.identity.clone(),
                            },
                        )?;
                        let data = text(&chunk, "data")?;
                        let bytes = STANDARD.decode(data)?;
                        if bytes.is_empty()
                            || bytes.len() > CHUNK as usize
                            || offset + bytes.len() as u64 > entry.size
                        {
                            bail!("invalid source chunk size");
                        }
                        let ack = endpoint_request(
                            &spec.destination,
                            &spec.destination_container,
                            Operation::ReceiveChunk {
                                key: key.clone(),
                                offset,
                                data: data.into(),
                            },
                        )?;
                        offset += bytes.len() as u64;
                        if ack["bytes"].as_u64() != Some(offset) {
                            bail!("invalid destination acknowledgement");
                        }
                        hash.update(&bytes);
                        job.bytes = job.bytes.saturating_add(offset - job.entries[index].bytes);
                        job.entries[index].bytes = offset;
                        job.updated = now();
                        if last_saved.elapsed().as_millis() >= 200 {
                            write_json(&record, &job)?;
                            last_saved = std::time::Instant::now();
                        }
                    }
                    if text(
                        &info(&spec.source, &spec.source_container, &entry.source)?,
                        "identity",
                    )? != entry.identity
                    {
                        bail!("source changed before finalization");
                    }
                    let checksum = format!("{:x}", hash.finalize());
                    let finalized = endpoint_request(
                        &spec.destination,
                        &spec.destination_container,
                        Operation::ReceiveFinalize {
                            key,
                            sha256: checksum.clone(),
                        },
                    )?;
                    let final_path = text(&finalized, "path")?.to_owned();
                    job.entries[index].destination_identity = Some(
                        text(
                            &info(&spec.destination, &spec.destination_container, &final_path)?,
                            "identity",
                        )?
                        .into(),
                    );
                    job.entries[index].finalized_destination = Some(final_path);
                    job.entries[index].finalized_sha256 = Some(checksum);
                    job.entries[index].status = "complete".into();
                    job.entries[index].bytes = entry.size;
                }
                _ => bail!("unsupported file kind"),
            }
            job.updated = now();
            if last_saved.elapsed().as_millis() >= 200 {
                write_json(&record, &job)?;
                last_saved = std::time::Instant::now();
            }
        }
        // Finalize newly created directories bottom-up. Existing destination
        // directories retain their permissions; never chmod unrelated user state.
        for entry in job
            .entries
            .iter()
            .rev()
            .filter(|e| e.kind == "directory" && e.created)
        {
            check_cancel(&root, &spec.key)?;
            endpoint_request(
                &spec.destination,
                &spec.destination_container,
                Operation::SetPermissions {
                    path: entry.destination.clone(),
                    mode: entry.mode,
                    expected_identity: Some(
                        entry
                            .destination_identity
                            .clone()
                            .context("created directory ownership identity unavailable")?,
                    ),
                },
            )?;
        }
        // Metadata-only final validation detects source changes without huge tree hashes.
        for entry in &job.entries {
            check_cancel(&root, &spec.key)?;
            if spec.cut && matches!(entry.status.as_str(), "removing" | "removed") {
                continue;
            }
            if !source_matches(
                spec,
                &entry,
                spec.cut
                    && job
                        .entries
                        .iter()
                        .any(|e| matches!(e.status.as_str(), "removing" | "removed")),
            )? {
                bail!("source changed before tree completion");
            }
        }
        if spec.cut {
            // Persist finalization receipts before any source deletion.
            write_json(&record, &job)?;
            if scoped(spec) && (job.entries.len() != 1 || job.entries[0].kind != "file") {
                finish_tree_cut(spec, &root, &record, &mut job)?;
            } else {
                finish_cut(spec, &root, &record, &mut job)?;
            }
        }
        Ok(())
    })();
    job.updated = now();
    match outcome {
        Ok(()) => job.status = "complete".into(),
        Err(error) => {
            job.status = if root.join(format!("{}.cancel", spec.key)).exists() {
                "cancelled"
            } else {
                "failed"
            }
            .into();
            job.error = Some(display(&format!("{error:#}")));
            write_json(&record, &job)?;
            return Err(error);
        }
    }
    write_json(&record, &job)?;
    Ok(())
}

fn source_matches(spec: &TransferSpec, entry: &Entry, cleanup_started: bool) -> Result<bool> {
    let current = info(&spec.source, &spec.source_container, &entry.source)?;
    let actual = text(&current, "identity")?;
    Ok(actual == entry.identity
        || (cleanup_started
            && entry.kind == "directory"
            && current["kind"] == "directory"
            && same_inode(actual, &entry.identity)))
}
fn verify_tree_destination(spec: &TransferSpec, entry: &Entry) -> Result<()> {
    anyhow::ensure!(
        matches!(entry.status.as_str(), "complete" | "removing" | "removed"),
        "Move destination skipped or incomplete; source retained"
    );
    let path = entry
        .finalized_destination
        .as_ref()
        .unwrap_or(&entry.destination);
    let current = info(&spec.destination, &spec.destination_container, path)?;
    anyhow::ensure!(
        current["kind"] == entry.kind,
        "Move destination kind changed; source retained"
    );
    if entry.kind == "directory" {
        if let Some(expected) = &entry.destination_identity {
            anyhow::ensure!(
                same_inode(text(&current, "identity")?, expected),
                "Move destination directory changed; source retained"
            );
        }
    } else if entry.kind == "symlink" {
        anyhow::ensure!(
            current["target"].as_str() == entry.target.as_deref()
                && current["identity"].as_str() == entry.destination_identity.as_deref(),
            "Move destination symlink changed; source retained"
        );
    } else {
        let expected = entry
            .destination_identity
            .as_ref()
            .context("Move destination receipt missing; source retained")?;
        anyhow::ensure!(
            current["identity"].as_str() == Some(expected)
                && current["size"].as_u64() == Some(entry.size),
            "Move destination changed; source retained"
        );
        let mut hash = Sha256::new();
        let mut offset = 0;
        while offset < entry.size {
            check_cancel(&root()?, &spec.key)?;
            let chunk = endpoint_request(
                &spec.destination,
                &spec.destination_container,
                Operation::ReadChunk {
                    path: path.clone(),
                    offset,
                    limit: (entry.size - offset).min(CHUNK as u64) as u32,
                    identity: expected.clone(),
                },
            )?;
            let bytes = STANDARD.decode(text(&chunk, "data")?)?;
            anyhow::ensure!(
                !bytes.is_empty()
                    && bytes.len() <= CHUNK as usize
                    && offset + bytes.len() as u64 <= entry.size,
                "Invalid move verification chunk; source retained"
            );
            offset += bytes.len() as u64;
            hash.update(bytes);
        }
        anyhow::ensure!(
            Some(format!("{:x}", hash.finalize())) == entry.finalized_sha256
                && info(&spec.destination, &spec.destination_container, path)?["identity"].as_str()
                    == Some(expected),
            "Move destination checksum changed; source retained"
        );
    }
    Ok(())
}
fn finish_tree_cut(spec: &TransferSpec, root: &Path, record: &Path, job: &mut Job) -> Result<()> {
    // Verify the entire destination before deleting any source. Retry receipts distinguish
    // our own cleanup from external edits. Empty-directory removal never recursively deletes.
    for entry in &job.entries {
        check_cancel(root, &spec.key)?;
        verify_tree_destination(spec, entry)?;
    }
    for index in (0..job.entries.len()).rev() {
        check_cancel(root, &spec.key)?;
        let entry = job.entries[index].clone();
        if entry.status == "removed" {
            continue;
        }
        let source = info(&spec.source, &spec.source_container, &entry.source)?;
        if source["kind"] == "missing" && entry.status == "removing" {
            job.entries[index].status = "removed".into();
            write_json(record, job)?;
            continue;
        }
        anyhow::ensure!(
            source_matches(spec, &entry, true)?,
            "Move source changed; remaining source retained"
        );
        // Recheck each receipt at cleanup time, after any lengthy whole-tree verification.
        verify_tree_destination(spec, &entry)?;
        job.entries[index].status = "removing".into();
        write_json(record, job)?;
        let operation = if entry.kind == "directory" {
            Operation::RemoveEmptyDirectory {
                path: entry.source.clone(),
                identity: entry.identity.clone(),
            }
        } else {
            Operation::Remove {
                path: entry.source.clone(),
                expected_identity: Some(entry.identity.clone()),
            }
        };
        endpoint_request(&spec.source, &spec.source_container, operation)?;
        job.entries[index].status = "removed".into();
        write_json(record, job)?;
    }
    Ok(())
}

// Cut is deliberately narrow: one immutable regular file and a checksum-verified
// destination receipt. Directory removal requires a separate tree transaction.
fn finish_cut(spec: &TransferSpec, root: &Path, record: &Path, job: &mut Job) -> Result<()> {
    if job.entries.len() != 1 || job.entries[0].kind != "file" {
        bail!("Cut currently supports regular files only");
    }
    let entry = job.entries[0].clone();
    if entry.status == "skipped" {
        bail!(
            "Destination skipped; source retained. Retry with a new rename or overwrite transfer"
        );
    }
    if !matches!(entry.status.as_str(), "complete" | "removing" | "removed") {
        bail!("Cut destination is not verified; source retained");
    }
    check_cancel(root, &spec.key)?;
    // Stored receive completion alone is insufficient: rehash the actual path
    // with its recorded identity before destructive source cleanup.
    let path = entry
        .finalized_destination
        .as_ref()
        .context("Cut destination receipt unavailable; source retained")?;
    let expected = entry
        .destination_identity
        .as_ref()
        .context("Cut destination identity unavailable; source retained")?;
    let metadata = info(&spec.destination, &spec.destination_container, path)?;
    if metadata["kind"] != "file"
        || metadata["size"].as_u64() != Some(entry.size)
        || metadata["identity"].as_str() != Some(expected.as_str())
    {
        bail!("Cut destination changed; source retained");
    }
    let mut hash = Sha256::new();
    let mut offset = 0;
    while offset < entry.size {
        check_cancel(root, &spec.key)?;
        let chunk = endpoint_request(
            &spec.destination,
            &spec.destination_container,
            Operation::ReadChunk {
                path: path.clone(),
                offset,
                limit: (entry.size - offset).min(CHUNK as u64) as u32,
                identity: expected.clone(),
            },
        )?;
        let bytes = STANDARD.decode(text(&chunk, "data")?)?;
        if bytes.is_empty()
            || bytes.len() > CHUNK as usize
            || offset + bytes.len() as u64 > entry.size
        {
            bail!("Invalid destination verification chunk; source retained");
        }
        offset += bytes.len() as u64;
        hash.update(bytes);
    }
    if Some(format!("{:x}", hash.finalize())) != entry.finalized_sha256
        || info(&spec.destination, &spec.destination_container, path)?["identity"].as_str()
            != Some(expected.as_str())
    {
        bail!("Cut destination integrity changed; source retained");
    }
    if entry.status == "removed" {
        return Ok(());
    }
    // A moved link goes; what it points to stays where it is.
    let (path, identity) = entry.link.unwrap_or((entry.source, entry.identity));
    let source = info(&spec.source, &spec.source_container, &path)?;
    if source["kind"] == "missing" && entry.status == "removing" {
        // Removal response may have been lost; the durable receipt still verifies.
        job.entries[0].status = "removed".into();
        write_json(record, job)?;
        return Ok(());
    }
    if text(&source, "identity")? != identity {
        bail!("Source changed before cut removal; source retained");
    }
    job.entries[0].status = "removing".into();
    write_json(record, job)?;
    check_cancel(root, &spec.key)?;
    endpoint_request(
        &spec.source,
        &spec.source_container,
        Operation::Remove {
            path,
            expected_identity: Some(identity),
        },
    )?;
    job.entries[0].status = "removed".into();
    write_json(record, job)?;
    Ok(())
}

// Same-endpoint moves never copy/delete: the backend performs one no-clobber
// anchored rename. EXDEV is an honest unsupported error with the source intact.
fn atomic_cut(spec: &TransferSpec, root: &Path, record: &Path) -> Result<()> {
    let mut job = if record.try_exists()? && !read_json::<Job>(record)?.entries.is_empty() {
        read_json::<Job>(record)?
    } else {
        let source = info(&spec.source, &spec.source_container, &spec.source_path)?;
        validate_source_selection(spec, &source)?;
        if !matches!(
            source["kind"].as_str(),
            Some("file" | "directory" | "symlink")
        ) {
            bail!("Move source is unavailable or unsupported");
        }
        let mut destination = spec.destination_path.clone();
        if info(&spec.destination, &spec.destination_container, &destination)?["kind"]
            == "directory"
        {
            destination = join(&destination, text(&source, "name")?)?;
        }
        let src = decode_path(text(&source, "path")?)?;
        let dst = decode_path(&destination)?;
        if src == dst || (source["kind"] == "directory" && dst.starts_with(&src)) {
            bail!("Move destination cannot be the source or inside its tree");
        }
        let mut status = "moving";
        if info(&spec.destination, &spec.destination_container, &destination)?["kind"] != "missing"
        {
            match spec.conflict.as_str() {
                "skip" => status = "skipped",
                "rename" => {
                    let path = decode_path(&destination)?;
                    let parent = path.parent().context("destination has no parent")?;
                    let name = path.file_name().context("destination has no name")?;
                    let mut chosen = None;
                    for n in 1..=10000 {
                        let mut next = name.to_owned();
                        next.push(format!(".copy-{n}"));
                        let next = encode_path(&parent.join(next));
                        if info(&spec.destination, &spec.destination_container, &next)?["kind"]
                            == "missing"
                        {
                            chosen = Some(next);
                            break;
                        }
                    }
                    destination = chosen.context("no rename destination available")?;
                }
                // Never delete an existing destination before a move succeeds.
                "overwrite" => {
                    bail!("Move destination exists; choose Rename or remove it explicitly first")
                }
                _ => bail!("invalid conflict policy"),
            }
        }
        let entry = Entry {
            receive_key: None,
            finalized_destination: None,
            finalized_sha256: None,
            created: false,
            destination_identity: None,
            source: text(&source, "path")?.into(),
            destination: destination.clone(),
            kind: text(&source, "kind")?.into(),
            identity: text(&source, "identity")?.into(),
            size: source["size"].as_u64().unwrap_or(0),
            mode: 0,
            target: None,
            link: None,
            status: status.into(),
            bytes: 0,
        };
        Job {
            cut: spec.cut,
            key: spec.key.clone(),
            source_host: endpoint_label(&spec.source, &spec.source_container),
            destination_host: endpoint_label(&spec.destination, &spec.destination_container),
            source_path: entry.source.clone(),
            destination_path: destination,
            route: "atomic move on endpoint".into(),
            status: "running".into(),
            bytes: 0,
            total: entry.size,
            updated: now(),
            error: None,
            entries: vec![entry],
        }
    };
    if job.status == "complete" {
        return Ok(());
    }
    let entry = job.entries.first().context("Move receipt missing")?.clone();
    if entry.status == "skipped" {
        job.status = "failed".into();
        job.error = Some("Destination skipped; source retained".into());
        write_json(record, &job)?;
        bail!("Destination skipped; source retained");
    }
    job.status = "running".into();
    job.updated = now();
    write_json(record, &job)?;
    let outcome = (|| -> Result<()> {
        check_cancel(root, &spec.key)?;
        let source = info(&spec.source, &spec.source_container, &entry.source)?;
        if source["kind"] == "missing" {
            // A lost response is reconciled against the original inode/content
            // metadata at the exact durable destination, never a guessed path.
            let destination = info(
                &spec.destination,
                &spec.destination_container,
                &entry.destination,
            )?;
            if destination["identity"].as_str() != Some(entry.identity.as_str()) {
                bail!("Move outcome unknown; source missing and destination identity differs");
            }
        } else {
            endpoint_request(
                &spec.source,
                &spec.source_container,
                Operation::Move {
                    path: entry.source.clone(),
                    destination: entry.destination.clone(),
                    expected_identity: Some(entry.identity.clone()),
                },
            )?;
        }
        Ok(())
    })();
    job.updated = now();
    match outcome {
        Ok(()) => {
            job.status = "complete".into();
            job.entries[0].status = "removed".into();
            job.entries[0].finalized_destination = Some(entry.destination.clone());
            job.entries[0].destination_identity = Some(entry.identity.clone());
            job.bytes = job.total;
            job.error = None;
        }
        Err(error) => {
            job.status = "failed".into();
            job.error = Some(display(&format!("{error:#}")));
            write_json(record, &job)?;
            return Err(error);
        }
    }
    write_json(record, &job)?;
    Ok(())
}
