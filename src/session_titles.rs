//! Native structured metadata: never read transcripts or prompt text (the one
//! transcript read, owner-scoped and explicit, is `session_log` for `cx read`).
//! Claude exposes a PID/start-tick record; Codex uses exact open writer IDs (never cwd/recency).
//! Antigravity (agy) and opencode expose only per-directory SQLite rows, so they
//! are associated by the process's exact working directory (newest top-level row).
//! Metadata is optional and version-sensitive. Unknown association returns `None`.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type NativeNames = BTreeMap<String, Option<String>>;

const MAX_RECORD: usize = 64 * 1024;
const INDEX_TAIL: u64 = 8 * 1024 * 1024;
const MAX_TITLE: usize = 96;

/// Provider-authored structured metadata, associated with one exact live process.
#[derive(Clone, Debug, Default)]
pub struct NativeMetadata {
    pub title: Option<String>,
    pub directory: Option<String>,
    pub activity: Option<String>,
    pub agents: Vec<NativeAgentTask>,
    pub current_thread_unknown: bool,
    /// The agent's current conversation (Claude's session id, Codex's exact thread):
    /// changes when the agent starts a new one in place.
    pub conversation: Option<String>,
    /// `title` is not the name it was given: another live Claude had that one, so Claude
    /// added two words to it.
    pub suffixed: bool,
}

#[derive(Clone, Debug)]
pub struct NativeAgentTask {
    pub id: String,
    pub name: String,
    pub task: Option<String>,
    pub status: String,
}

/// A title is accepted only from a launch with the controlled native title template.
pub fn native_metadata_with_title(
    provider: &str,
    pid: u32,
    selected_title: Option<&str>,
) -> Option<NativeMetadata> {
    #[cfg(target_os = "linux")]
    {
        let start = process_start(pid)?;
        let result = match provider {
            "claude" => claude_metadata(pid, start),
            "codex" => codex_metadata(pid, selected_title),
            "agy" => agy_metadata(pid),
            "opencode" => opencode_metadata(pid),
            _ => None,
        };
        // Discard a result if the PID disappeared or was reused while reading metadata.
        if process_start(pid)? == start {
            result
        } else {
            None
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (provider, pid, selected_title);
        None
    }
}

fn title(value: &str) -> Option<String> {
    // Remove control sequences, including their printable payload, rather than
    // stripping ESC alone and exposing misleading fragments in the workspace.
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') | Some('P') | Some('_') | Some('^') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.peek() == Some(&'\\')) {
                            if c == '\x1b' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            if c.is_whitespace() {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    let compact = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return None;
    }
    let mut visible: String = compact.chars().take(MAX_TITLE).collect();
    if compact.chars().count() > MAX_TITLE {
        visible.push('…');
    }
    Some(visible)
}

#[cfg(target_os = "linux")]
fn process_start(pid: u32) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let path = PathBuf::from(format!("/proc/{pid}"));
    if fs::metadata(&path).ok()?.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let raw = fs::read_to_string(path.join("stat")).ok()?;
    // Ended, but its parent has not collected it yet (tmux 3.4 can miss that): not live.
    let state = raw.get(raw.rfind(')')? + 2..)?.chars().next()?;
    if matches!(state, 'Z' | 'X' | 'x') {
        return None;
    }
    start_ticks(&raw)
}

fn start_ticks(raw: &str) -> Option<u64> {
    // comm may contain spaces or ')'; split after its final closing parenthesis.
    raw.get(raw.rfind(')')? + 2..)?
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[cfg(target_os = "linux")]
fn private_file(path: &Path) -> Option<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    Some(file)
}

#[cfg(target_os = "linux")]
fn claude_metadata(pid: u32, start: u64) -> Option<NativeMetadata> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    // A design account's or `CLAUDE_CONFIG_DIR`'s Claude keeps its record (and its
    // tasks) in that config, not in `~/.claude`.
    claude_session_dirs(&home).iter().find_map(|sessions| {
        let (record, mut metadata) = claude_live_record(sessions, pid, start)?;
        let id = record.get("sessionId")?.as_str()?;
        metadata.agents = claude_tasks(&sessions.parent()?.join("tasks").join(id));
        Some(metadata)
    })
}

/// Every Claude config's `sessions/` folder here: the default, `CLAUDE_CONFIG_DIR`'s and
/// each design account's (`~/.claude-design/<account>`, as `cdesign` runs Claude).
#[cfg(target_os = "linux")]
pub(crate) fn claude_session_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![home.join(".claude/sessions")];
    if let Some(c) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        dirs.push(PathBuf::from(c).join("sessions"));
    }
    if let Ok(rd) = fs::read_dir(home.join(".claude-design")) {
        dirs.extend(rd.flatten().take(64).map(|e| e.path().join("sessions")));
    }
    dirs
}

/// `pid`'s session record in the Claude config folder `sessions` when it is this very
/// process: same pid, start time and, when the record names one, pid namespace.
#[cfg(target_os = "linux")]
fn claude_live_record(sessions: &Path, pid: u32, start: u64) -> Option<(Value, NativeMetadata)> {
    let record = read_record(&sessions.join(format!("{pid}.json")))?;
    if let Some(domain) = record.get("pidDomain") {
        let machine = fs::read_to_string("/etc/machine-id").ok()?;
        let namespace = fs::read_link(format!("/proc/{pid}/ns/pid")).ok()?;
        let expected = format!("linux:{}:{}", machine.trim(), namespace.to_str()?);
        if domain.as_str()? != expected {
            return None;
        }
    }
    let metadata = claude_record_metadata(&record, pid, start)?;
    Some((record, metadata))
}

/// The conversation a live Claude process runs, from its session record in a Claude
/// config's `sessions/` folder (`<pid>.json`), checked as `claude_metadata` does. None
/// when the record is stale, foreign or unreadable.
#[cfg(target_os = "linux")]
pub(crate) fn claude_live_conversation(sessions: &Path, pid: u32) -> Option<String> {
    let start = process_start(pid)?;
    let id = claude_live_record(sessions, pid, start)?.1.conversation;
    (process_start(pid)? == start).then_some(id).flatten()
}

/// Who set a Claude session's name, as Claude's record says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NamedBy {
    /// Also a hook's name after a resume, and any name Claude was started with.
    User,
    Hook,
    /// Set by either, with two words added: another live Claude had the name.
    Suffixed,
}
/// The name set for a live Claude process's session, by a person (`claude --name`,
/// `/rename`) or a hook (`sessionTitle`), and which, from its session record; None for a
/// name Claude derived itself (its AI title) or when the record is stale, foreign or
/// unreadable.
#[cfg(target_os = "linux")]
#[allow(dead_code)] // test crates include this module without `follow`
pub(crate) fn claude_chosen_name(pid: u32) -> Option<(String, NamedBy)> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let start = process_start(pid)?;
    let name = claude_session_dirs(&home).iter().find_map(|sessions| {
        let (record, _) = claude_live_record(sessions, pid, start)?;
        record_chosen_name(&record)
    })?;
    (process_start(pid)? == start).then_some(name)
}
#[cfg(not(target_os = "linux"))]
pub(crate) fn claude_chosen_name(_pid: u32) -> Option<(String, NamedBy)> {
    None
}

/// The names a live Claude process's session had before (`formerNames` in its record,
/// which holds the last few): its own, since Claude forwards nothing sent to them.
#[allow(dead_code)] // test crates include this module without `agent_control`
pub(crate) fn claude_former_names(pid: u32) -> Vec<String> {
    #[cfg(target_os = "linux")]
    if let (Some(home), Some(start)) = (std::env::var_os("HOME"), process_start(pid)) {
        return claude_session_dirs(Path::new(&home))
            .iter()
            .find_map(|sessions| claude_live_record(sessions, pid, start))
            .map(|(record, _)| record_former_names(&record))
            .unwrap_or_default();
    }
    let _ = pid;
    Vec::new()
}
fn record_former_names(record: &Value) -> Vec<String> {
    record
        .get("formerNames")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| title(f.get("name")?.as_str()?))
        .collect()
}

/// Whether a live Claude sits at its prompt with only background shell tasks running
/// (its record's status "shell", which `activity` shows as idle).
#[allow(dead_code)] // test crates include this module without `restore`
pub(crate) fn claude_in_background(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    if let (Some(home), Some(start)) = (std::env::var_os("HOME"), process_start(pid)) {
        return claude_session_dirs(Path::new(&home))
            .iter()
            .find_map(|sessions| claude_live_record(sessions, pid, start))
            .is_some_and(|(_, m)| m.activity.as_deref() == Some("shell"));
    }
    let _ = pid;
    false
}

/// A record's name when its `nameSource` says a person ("user") or a hook ("hook") set
/// it, not Claude. Claude itself keeps both across `/clear` and a resume.
fn record_chosen_name(record: &Value) -> Option<(String, NamedBy)> {
    let by = match record.get("nameSource")?.as_str()? {
        "user" => NamedBy::User,
        "hook" => NamedBy::Hook,
        "collision" => NamedBy::Suffixed,
        _ => return None,
    };
    Some((record.get("name")?.as_str().and_then(title)?, by))
}

#[cfg(target_os = "linux")]
fn read_record(path: &Path) -> Option<Value> {
    let file = private_file(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_RECORD as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_RECORD {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn directory(value: Option<&Value>) -> Option<String> {
    valid_directory(value?.as_str()?)
}

fn valid_directory(s: &str) -> Option<String> {
    // Paths must remain exact, not be transformed by display sanitization.
    (s.len() <= 4096 && Path::new(s).is_absolute() && !s.chars().any(char::is_control))
        .then(|| s.to_owned())
}

fn claude_record_metadata(record: &Value, pid: u32, start: u64) -> Option<NativeMetadata> {
    if record.get("pid")?.as_u64()? != u64::from(pid)
        || record
            .get("procStart")
            .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))?
            != start
        || !uuid(record.get("sessionId")?.as_str()?)
    {
        return None;
    }
    Some(NativeMetadata {
        title: record.get("name").and_then(Value::as_str).and_then(title),
        directory: directory(record.get("cwd")),
        activity: record
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| {
                matches!(
                    *s,
                    "idle"
                        | "shell"
                        | "working"
                        | "running"
                        | "busy"
                        | "waiting"
                        | "waiting_for_input"
                )
            })
            .map(str::to_owned),
        agents: Vec::new(),
        current_thread_unknown: false,
        conversation: record
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        suffixed: record.get("nameSource").and_then(Value::as_str) == Some("collision"),
    })
}

#[cfg(target_os = "linux")]
fn claude_tasks(path: &Path) -> Vec<NativeAgentTask> {
    let deadline = Instant::now() + Duration::from_millis(30);
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    let mut tasks = Vec::new();
    for (i, entry) in entries.enumerate() {
        if i >= 128 || Instant::now() >= deadline {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        // Task files are numbered; never follow metadata pointers or transcript paths.
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Some(task) = read_record(&entry.path()).and_then(|v| claude_task(&v, stem)) {
            tasks.push(task);
        }
    }
    tasks.sort_by(|a, b| a.id.cmp(&b.id));
    tasks
}

fn claude_task(record: &Value, expected_id: &str) -> Option<NativeAgentTask> {
    if record.get("id")?.as_str()? != expected_id {
        return None;
    }
    let status = record.get("status")?.as_str()?;
    if !matches!(status, "pending" | "in_progress" | "completed") {
        return None;
    }
    let task = record
        .get("subject")
        .and_then(Value::as_str)
        .and_then(title)?;
    // An unassigned task remains a task, rather than inventing an agent identity.
    let name = record
        .get("owner")
        .and_then(Value::as_str)
        .and_then(title)
        .unwrap_or_else(|| format!("Task {expected_id}"));
    Some(NativeAgentTask {
        id: expected_id.to_owned(),
        name,
        task: Some(task),
        status: status.to_owned(),
    })
}

#[cfg(test)]
fn claude_record_title(record: &Value, pid: u32, start: u64) -> Option<String> {
    claude_record_metadata(record, pid, start)?.title
}

pub(crate) fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// Collect exact owned writer IDs. Multiple writers require a separate proven
/// ancestry root; independent daemon roots remain deliberately ambiguous.
fn codex_identities(
    paths: impl IntoIterator<Item = PathBuf>,
) -> Option<(PathBuf, BTreeSet<String>)> {
    let mut ids = BTreeSet::new();
    for path in paths {
        let parent = path.parent()?;
        let file = path.file_name()?.to_str()?;
        if parent.file_name().and_then(|s| s.to_str()) == Some("thread-writer-locks") {
            if let Some(id) = file.strip_suffix(".lock").filter(|s| uuid(s)) {
                ids.insert((parent.parent()?.to_path_buf(), id.to_ascii_lowercase()));
            }
        } else if file.starts_with("rollout-") && file.ends_with(".jsonl") {
            let suffix = file.strip_suffix(".jsonl")?;
            let Some(id) = suffix
                .get(suffix.len().saturating_sub(36)..)
                .filter(|s| uuid(s))
            else {
                continue;
            };
            // Supported rollout layout: HOME/sessions/YYYY/MM/DD/rollout-...jsonl.
            let mut root = parent;
            for _ in 0..3 {
                root = root.parent()?;
            }
            if root.file_name().and_then(|s| s.to_str()) == Some("sessions") {
                ids.insert((root.parent()?.to_path_buf(), id.to_ascii_lowercase()));
            }
        }
    }
    if ids.is_empty() || ids.len() > 64 {
        return None;
    }
    let home = ids.iter().next()?.0.clone();
    if ids.iter().any(|(candidate, _)| *candidate != home) {
        return None;
    }
    Some((home, ids.into_iter().map(|(_, id)| id).collect()))
}

#[cfg(test)]
fn codex_identity(paths: impl IntoIterator<Item = PathBuf>) -> Option<(PathBuf, String)> {
    let (home, ids) = codex_identities(paths)?;
    if ids.len() == 1 {
        Some((home, ids.into_iter().next()?))
    } else {
        None
    }
}

/// The files process `pid` holds open for writing.
#[cfg(target_os = "linux")]
fn written_files(pid: u32) -> Option<Vec<PathBuf>> {
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut paths = Vec::new();
    for (count, entry) in fs::read_dir(format!("/proc/{pid}/fd")).ok()?.enumerate() {
        if count >= 256 {
            return None;
        }
        if Instant::now() >= deadline {
            return None;
        }
        // An incomplete scan cannot prove there is only one writer identity.
        let entry = entry.ok()?;
        let path = fs::read_link(entry.path()).ok()?;
        let mut bytes = Vec::new();
        File::open(format!(
            "/proc/{pid}/fdinfo/{}",
            entry.file_name().to_str()?
        ))
        .ok()?
        .take(4096)
        .read_to_end(&mut bytes)
        .ok()?;
        let info = std::str::from_utf8(&bytes).ok()?;
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:\t"))?;
        let flags = u32::from_str_radix(flags.trim(), 8).ok()?;
        // Historical read handles are not an active writer association.
        if flags & libc::O_ACCMODE as u32 != libc::O_RDONLY as u32 {
            paths.push(path);
        }
    }
    Some(paths)
}
/// Whether Codex process `pid` is seen on other threads, and not on `id`. (Not when its
/// files can't be read just now, or name no thread.)
pub(crate) fn codex_left(pid: u32, id: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        written_files(pid)
            .and_then(codex_identities)
            .is_some_and(|(_, ids)| !ids.contains(&id.to_ascii_lowercase()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, id);
        false
    }
}

#[cfg(target_os = "linux")]
fn codex_metadata(pid: u32, selected_title: Option<&str>) -> Option<NativeMetadata> {
    let (home, ids) = codex_identities(written_files(pid)?)?;
    let id = if ids.len() == 1 && selected_title.is_none() {
        ids.iter().next()?.clone()
    } else {
        let selected = if let Some(selected_title) = selected_title {
            codex_title_identity(&home, &ids, selected_title)
        } else {
            codex_root(&home, &ids)
        };
        let Some(selected) = selected else {
            return Some(NativeMetadata {
                current_thread_unknown: true,
                ..Default::default()
            });
        };
        selected
    };
    // Read the rename index first, with its own budget, so a slow optional
    // database query cannot suppress a fresh /rename update.
    let native_name = private_file(&home.join("session_index.jsonl"))
        .and_then(|file| index_file_title(file, &id, Instant::now() + Duration::from_millis(100)));
    let mut metadata = codex_database(&home, &id).unwrap_or_default();
    if let Some(name) = native_name {
        metadata.title = Some(name);
    }
    metadata.conversation = Some(id);
    Some(metadata)
}

/// Match a fresh native selection against explicit names of this process's
/// owned threads. Duplicate, truncated, absent and unsupported names fail closed.
#[cfg(target_os = "linux")]
fn codex_title_identity(home: &Path, ids: &BTreeSet<String>, selected: &str) -> Option<String> {
    if selected.is_empty() || selected.len() > 512 || ids.iter().any(|id| !uuid(id)) {
        return None;
    }
    let filter = ids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(",");
    let query = format!(
        "SELECT json_object('id',id,'name',name) FROM threads WHERE id IN ({filter}) LIMIT 65;"
    );
    let output = sqlite_metadata(home, &query);
    let output = output?;
    let mut names = std::collections::BTreeMap::new();
    for line in output
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .take(65)
    {
        if line.len() > MAX_RECORD {
            return None;
        }
        let value: Value = serde_json::from_slice(line).ok()?;
        let id = value["id"].as_str()?;
        if !ids.contains(id) || names.contains_key(id) {
            return None;
        }
        names.insert(id.to_owned(), value["name"].as_str().map(str::to_owned));
    }
    if names.len() != ids.len() {
        return None;
    }
    if let Some(file) = private_file(&home.join("session_index.jsonl")) {
        names.extend(index_file_names(
            file,
            ids,
            Instant::now() + Duration::from_millis(100),
        )?);
    }
    unique_native_title(&names, selected)
}

fn unique_native_title(names: &NativeNames, selected: &str) -> Option<String> {
    // Every candidate must be explicit and lossless. Otherwise its fallback or
    // truncated title could collide with an apparently unique shorter name.
    if names.values().any(|name| {
        !name
            .as_deref()
            .is_some_and(|name| name.chars().count() <= 48 && title(name).as_deref() == Some(name))
    }) {
        return None;
    }
    let mut matches = names
        .iter()
        .filter(|(_, name)| name.as_deref() == Some(selected));
    let id = matches.next()?.0.clone();
    matches.next().is_none().then_some(id)
}

fn index_file_title(file: File, id: &str, deadline: Instant) -> Option<String> {
    index_file_names(file, &BTreeSet::from([id.to_owned()]), deadline)?
        .remove(id)
        .flatten()
        .as_deref()
        .and_then(title)
}

fn index_file_names(
    mut file: File,
    ids: &BTreeSet<String>,
    deadline: Instant,
) -> Option<NativeNames> {
    let offset = file.metadata().ok()?.len().saturating_sub(INDEX_TAIL);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut reader = BufReader::new(file.take(INDEX_TAIL));
    if offset > 0 {
        let mut skip = Vec::new();
        reader
            .by_ref()
            .take(MAX_RECORD as u64 + 1)
            .read_until(b'\n', &mut skip)
            .ok()?;
        if skip.len() > MAX_RECORD {
            return None;
        }
    }
    index_names(reader, ids, deadline)
}

/// Optional compatibility path for Codex 0.163 state_5 schema. Only select
/// metadata columns: `title`, `preview`, and `first_user_message` are excluded.
#[cfg(target_os = "linux")]
fn codex_database(home: &Path, id: &str) -> Option<NativeMetadata> {
    if !uuid(id) {
        return None;
    }
    let query = format!(
        "WITH RECURSIVE family(id,depth) AS (\
         SELECT child_thread_id,1 FROM thread_spawn_edges WHERE parent_thread_id='{id}' \
         UNION SELECT e.child_thread_id,f.depth+1 FROM thread_spawn_edges e \
         JOIN family f ON e.parent_thread_id=f.id WHERE f.depth<8 LIMIT 128) \
         SELECT json_object('id',id,'name',name,'cwd',cwd,'parent',1) FROM threads WHERE id='{id}' \
         UNION ALL SELECT json_object('id',t.id,'name',t.name,'nickname',t.agent_nickname,\
         'role',t.agent_role,'status',e.status,'parent',0) FROM threads t \
         JOIN family f ON f.id=t.id JOIN thread_spawn_edges e ON e.child_thread_id=t.id \
         GROUP BY t.id LIMIT 129;"
    );
    let output = sqlite_metadata(home, &query)?;
    codex_database_records(&output, id)
}

/// Find exactly one owned writer that is a proven ancestor of every other
/// owned writer. Independent TUIs sharing a daemon have unrelated roots and
/// remain deliberately unassociated. Traversal truncation fails closed.
#[cfg(target_os = "linux")]
fn codex_root(home: &Path, owned: &BTreeSet<String>) -> Option<String> {
    if owned.len() < 2 || owned.len() > 64 || owned.iter().any(|id| !uuid(id)) {
        return None;
    }
    let seeds = owned
        .iter()
        .map(|id| format!("('{id}','{id}',0)"))
        .collect::<Vec<_>>()
        .join(",");
    let query = format!(
        "WITH RECURSIVE ancestry(root,id,depth) AS (VALUES {seeds} \
        UNION SELECT a.root,e.child_thread_id,a.depth+1 FROM ancestry a \
        JOIN thread_spawn_edges e ON e.parent_thread_id=a.id WHERE a.depth<8 LIMIT 8193) \
        SELECT json_object('root',root,'id',id) FROM ancestry LIMIT 8193;"
    );
    let output = sqlite_metadata(home, &query)?;
    codex_root_records(&output, owned)
}

fn codex_root_records(output: &[u8], owned: &BTreeSet<String>) -> Option<String> {
    let mut descendants = std::collections::BTreeMap::<String, BTreeSet<String>>::new();
    for (count, line) in output
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .enumerate()
    {
        if count >= 8192 || line.len() > 1024 {
            return None;
        }
        let record: Value = serde_json::from_slice(line).ok()?;
        let root = record.get("root")?.as_str()?;
        let id = record.get("id")?.as_str()?;
        if !owned.contains(root) || !uuid(id) {
            return None;
        }
        descendants
            .entry(root.to_owned())
            .or_default()
            .insert(id.to_owned());
    }
    let roots: Vec<_> = owned
        .iter()
        .filter(|id| descendants.get(*id).is_some_and(|set| owned.is_subset(set)))
        .collect();
    if roots.len() == 1 {
        Some(roots[0].clone())
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn sqlite_metadata(home: &Path, query: &str) -> Option<Vec<u8>> {
    sqlite_query(&home.join("state_5.sqlite"), query)
}

/// Run one read-only query against a private database, bounded in time and size.
#[cfg(target_os = "linux")]
fn sqlite_query(path: &Path, query: &str) -> Option<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let _file = private_file(path)?;
    let mut child = sqlite_command(path, query).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let fd = stdout.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut output = Vec::new();
    let success = loop {
        let mut buf = [0; 4096];
        match stdout.read(&mut buf) {
            Ok(0) => match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) => {}
                Err(_) => break false,
            },
            Ok(n) => {
                output.extend_from_slice(&buf[..n]);
                if output.len() > 256 * 1024 {
                    break false;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break false,
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    if !success {
        let _ = child.kill();
    }
    let _ = child.wait();
    if !success {
        return None;
    }
    Some(output)
}

#[cfg(target_os = "linux")]
fn sqlite_command(path: &Path, query: &str) -> std::process::Command {
    use std::process::{Command, Stdio};
    let mut command = Command::new("sqlite3");
    command
        .args(["-init", "/dev/null", "-readonly", "-batch", "-noheader"])
        .arg(path)
        .arg(query)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// Named variables from a live process's environment; nothing else is kept.
#[cfg(target_os = "linux")]
fn process_env(pid: u32, keys: &[&str]) -> BTreeMap<String, String> {
    let mut bytes = Vec::new();
    let read = File::open(format!("/proc/{pid}/environ"))
        .and_then(|file| file.take(256 * 1024).read_to_end(&mut bytes));
    if read.is_err() {
        return BTreeMap::new();
    }
    bytes
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let entry = std::str::from_utf8(entry).ok()?;
            let (key, value) = entry.split_once('=')?;
            keys.contains(&key)
                .then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// An absolute path from the process environment, or `None`.
fn env_path(env: &BTreeMap<String, String>, key: &str) -> Option<PathBuf> {
    valid_directory(env.get(key)?).map(PathBuf::from)
}

#[cfg(target_os = "linux")]
fn process_cwd(pid: u32) -> Option<String> {
    valid_directory(fs::read_link(format!("/proc/{pid}/cwd")).ok()?.to_str()?)
}

/// A SQL string literal; quotes are doubled so a path cannot leave the literal.
fn sql_text(s: &str) -> Option<String> {
    (!s.contains('\0')).then(|| format!("'{}'", s.replace('\'', "''")))
}

/// `file://` URIs a client may have written for `dir`: Go's net/url path
/// escaping, and strict escaping of everything except unreserved bytes and `/`.
fn file_uris(dir: &str) -> Vec<String> {
    let encode = |keep: &dyn Fn(u8) -> bool| {
        let mut uri = String::from("file://");
        for b in dir.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) || keep(b) {
                uri.push(b as char);
            } else {
                uri.push_str(&format!("%{b:02X}"));
            }
        }
        uri
    };
    let mut uris = vec![encode(&|b| b"$&+,:;=@".contains(&b)), encode(&|_| false)];
    uris.dedup();
    uris
}

/// One JSON row of metadata columns: `{"title":…,"busy":0|1}`.
fn row_metadata(output: &[u8], dir: &str) -> Option<NativeMetadata> {
    let line = output.split(|b| *b == b'\n').find(|l| !l.is_empty())?;
    if line.len() > MAX_RECORD {
        return None;
    }
    let row: Value = serde_json::from_slice(line).ok()?;
    let activity = match row.get("busy")?.as_i64()? {
        1 => Some("working"),
        0 => Some("idle"),
        _ => None,
    };
    Some(NativeMetadata {
        title: row.get("title").and_then(Value::as_str).and_then(title),
        directory: Some(dir.to_owned()),
        activity: activity.map(str::to_owned),
        ..Default::default()
    })
}

/// Antigravity CLI: newest live top-level conversation in this exact workspace.
/// `preview` and `raw_summary` are never selected. There is no waiting status.
#[cfg(target_os = "linux")]
fn agy_metadata(pid: u32) -> Option<NativeMetadata> {
    let home = env_path(&process_env(pid, &["HOME"]), "HOME")?;
    agy_database(&home, &process_cwd(pid)?)
}

#[cfg(target_os = "linux")]
fn agy_database(home: &Path, dir: &str) -> Option<NativeMetadata> {
    let uris = file_uris(dir)
        .iter()
        .map(|uri| sql_text(uri))
        .collect::<Option<Vec<_>>>()?
        .join(",");
    let query = format!(
        "SELECT json_object('title',title,'busy',CASE \
         WHEN status IN ('CASCADE_RUN_STATUS_BUSY','CASCADE_RUN_STATUS_RUNNING') OR not_fully_idle THEN 1 \
         WHEN status='CASCADE_RUN_STATUS_IDLE' THEN 0 ELSE -1 END) \
         FROM conversation_summaries WHERE parent_conversation_id='' AND nesting_depth=0 AND NOT killed \
         AND EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(workspace_uris) \
         THEN workspace_uris ELSE '[]' END) WHERE type='text' AND value IN ({uris})) \
         ORDER BY last_modified_time DESC, rowid DESC LIMIT 1;"
    );
    let output = sqlite_query(
        &home.join(".gemini/antigravity-cli/conversation_summaries.db"),
        &query,
    )?;
    row_metadata(&output, dir)
}

/// opencode: newest unarchived top-level session in this exact directory.
/// Older JSON-file storage has no such table and yields `None`.
#[cfg(target_os = "linux")]
fn opencode_metadata(pid: u32) -> Option<NativeMetadata> {
    let env = process_env(pid, &["HOME", "XDG_DATA_HOME", "OPENCODE_DB"]);
    let db = env_path(&env, "OPENCODE_DB").or_else(|| {
        env_path(&env, "XDG_DATA_HOME")
            .or_else(|| Some(env_path(&env, "HOME")?.join(".local/share")))
            .map(|data| data.join("opencode/opencode.db"))
    })?;
    opencode_database(&db, &process_cwd(pid)?)
}

#[cfg(target_os = "linux")]
fn opencode_database(db: &Path, dir: &str) -> Option<NativeMetadata> {
    let query = format!(
        "SELECT json_object('title',title,'busy',CASE WHEN time_idle IS NULL THEN 1 ELSE 0 END) \
         FROM session_v2 WHERE directory={} AND (parent_id IS NULL OR parent_id='') \
         AND time_archived IS NULL ORDER BY time_updated DESC, id DESC LIMIT 1;",
        sql_text(dir)?
    );
    row_metadata(&sqlite_query(db, &query)?, dir)
}

fn codex_database_records(output: &[u8], id: &str) -> Option<NativeMetadata> {
    let mut metadata = NativeMetadata::default();
    let mut found = false;
    let mut seen = BTreeSet::new();
    for line in output
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .take(129)
    {
        if line.len() > MAX_RECORD {
            return None;
        }
        let record: Value = serde_json::from_slice(line).ok()?;
        let record_id = record.get("id")?.as_str()?;
        if !uuid(record_id) {
            return None;
        }
        if record.get("parent")?.as_u64()? == 1 {
            if record_id != id || found {
                return None;
            }
            found = true;
            metadata.title = record.get("name").and_then(Value::as_str).and_then(title);
            metadata.directory = directory(record.get("cwd"));
        } else if record_id != id && seen.insert(record_id.to_owned()) {
            let name = record
                .get("nickname")
                .and_then(Value::as_str)
                .and_then(title)
                .or_else(|| record.get("name").and_then(Value::as_str).and_then(title))
                .unwrap_or_else(|| format!("Agent {}", &record_id[..8]));
            let task = record
                .get("name")
                .and_then(Value::as_str)
                .and_then(title)
                .or_else(|| record.get("role").and_then(Value::as_str).and_then(title));
            let status = record
                .get("status")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "open" | "closed"))
                .unwrap_or("unknown");
            metadata.agents.push(NativeAgentTask {
                id: record_id.to_owned(),
                name,
                task,
                status: status.to_owned(),
            });
        }
    }
    found.then_some(metadata)
}

#[cfg(test)]
fn index_title(reader: impl BufRead, id: &str, deadline: Instant) -> Option<String> {
    index_names(reader, &BTreeSet::from([id.to_owned()]), deadline)?
        .remove(id)
        .flatten()
        .as_deref()
        .and_then(title)
}

fn index_names(
    mut reader: impl BufRead,
    ids: &BTreeSet<String>,
    deadline: Instant,
) -> Option<NativeNames> {
    let mut result = NativeNames::new();
    let mut line = Vec::new();
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_RECORD as u64 + 1)
            .read_until(b'\n', &mut line)
            .ok()?;
        if n == 0 {
            return Some(result);
        }
        if n > MAX_RECORD {
            return None;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(id) = record["id"]
            .as_str()
            .map(str::to_ascii_lowercase)
            .filter(|id| ids.contains(id))
        {
            result.insert(id, record["thread_name"].as_str().map(str::to_owned));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_name_a_person_or_a_hook_set_is_chosen() {
        let user = serde_json::json!({"name": "Harness coordinator", "nameSource": "user"});
        let set = |name: &str, by| Some((name.to_owned(), by));
        assert_eq!(
            record_chosen_name(&user),
            set("Harness coordinator", NamedBy::User)
        );
        let auto =
            serde_json::json!({"name": "Scene renders current vs v1 page", "nameSource": "auto"});
        assert_eq!(record_chosen_name(&auto), None);
        let hook = serde_json::json!({"name": "drone-wiring", "nameSource": "hook"});
        assert_eq!(
            record_chosen_name(&hook),
            set("drone-wiring", NamedBy::Hook)
        );
        let taken = serde_json::json!({"name": "drone-wiring-soft-gem", "nameSource": "collision"});
        assert_eq!(
            record_chosen_name(&taken),
            set("drone-wiring-soft-gem", NamedBy::Suffixed)
        );
        assert_eq!(record_chosen_name(&serde_json::json!({"name": "x"})), None);
        assert_eq!(
            record_chosen_name(&serde_json::json!({"nameSource": "user"})),
            None
        );
    }

    #[test]
    fn former_names_come_from_the_record_and_nothing_else_does() {
        let record = serde_json::json!({"name": "drone-wiring", "formerNames": [
            {"name": "Wires clean layers", "until": 1, "sessionId": "x"}, {"until": 2}, "odd"]});
        assert_eq!(record_former_names(&record), ["Wires clean layers"]);
        assert!(record_former_names(&serde_json::json!({"formerNames": null})).is_empty());
        assert!(record_former_names(&serde_json::json!({})).is_empty());
    }

    use super::*;
    const ID: &str = "01a10f4e-85f4-7c00-a244-67a78928c221";
    #[test]
    fn native_selection_requires_exact_unique_untruncated_explicit_name() {
        let mut names = std::collections::BTreeMap::from([
            ("first".into(), Some("First project".into())),
            ("second".into(), Some("Second project".into())),
        ]);
        assert_eq!(
            unique_native_title(&names, "Second project").as_deref(),
            Some("second")
        );
        assert!(unique_native_title(&names, "Second").is_none());
        names.insert("duplicate".into(), Some("Second project".into()));
        assert!(unique_native_title(&names, "Second project").is_none());
        names.clear();
        names.insert("long".into(), Some("x".repeat(49)));
        assert!(unique_native_title(&names, &"x".repeat(48)).is_none());
        assert!(unique_native_title(&names, &"x".repeat(49)).is_none());
        names.insert("short".into(), Some("x".repeat(48)));
        assert!(unique_native_title(&names, &"x".repeat(48)).is_none());
        names.clear();
        names.insert("short".into(), Some("Name".into()));
        names.insert("missing".into(), None);
        assert!(unique_native_title(&names, "Name").is_none());
        names.insert("control".into(), Some("\x1b[31mName".into()));
        assert!(unique_native_title(&names, "Name").is_none());
    }

    #[test]
    fn claude_requires_same_pid_start_and_session_identity() {
        let mut record =
            serde_json::json!({"pid":7,"procStart":"42","sessionId":ID,"name":"Named task"});
        assert_eq!(
            claude_record_title(&record, 7, 42).as_deref(),
            Some("Named task")
        );
        assert!(claude_record_title(&record, 8, 42).is_none());
        assert!(claude_record_title(&record, 7, 43).is_none());
        record["sessionId"] = serde_json::json!("../../wrong");
        assert!(claude_record_title(&record, 7, 42).is_none());
    }
    #[test]
    fn terminal_controls_bidi_and_excess_are_removed() {
        assert_eq!(
            title("\x1b[31mNamed\x1b[0m\x1b]52;c;secret\x07\n task\u{202e}").as_deref(),
            Some("Named task")
        );
        assert!(title("\x1b]52;c;secret\x07").is_none());
        assert_eq!(title(&"界".repeat(150)).unwrap().chars().count(), 97);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn an_ended_process_nobody_collected_is_not_live() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        assert!(process_start(child.id()).is_some());
        child.kill().unwrap();
        let stat = format!("/proc/{}/stat", child.id());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !fs::read_to_string(&stat).unwrap().contains(") Z") {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(process_start(child.id()), None);
        child.wait().unwrap();
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_conversation_needs_the_record_of_this_very_process() {
        let temp = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let start = process_start(pid).unwrap();
        let write = |extra: serde_json::Value| {
            let mut record =
                serde_json::json!({"pid":pid,"procStart":start.to_string(),"sessionId":ID});
            record
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            fs::write(temp.path().join(format!("{pid}.json")), record.to_string()).unwrap();
        };
        write(serde_json::json!({}));
        assert_eq!(
            claude_live_conversation(temp.path(), pid).as_deref(),
            Some(ID)
        );
        // The same pid number in another pid namespace is another process.
        write(serde_json::json!({"pidDomain":"linux:another-machine:pid:[4026531836]"}));
        assert!(claude_live_conversation(temp.path(), pid).is_none());
        write(serde_json::json!({"procStart":(start + 1).to_string()}));
        assert!(claude_live_conversation(temp.path(), pid).is_none());
    }
    #[test]
    fn exact_writer_identity_rejects_daemon_ambiguity() {
        let first = PathBuf::from(format!(
            "/home/example/.codex/thread-writer-locks/{ID}.lock"
        ));
        assert_eq!(codex_identity([first.clone()]).unwrap().1, ID);
        assert!(codex_identity([first, PathBuf::from("/home/example/.codex/thread-writer-locks/01a10f4e-85f4-7c00-a244-67a78928c222.lock")]).is_none());
        assert!(codex_identity([PathBuf::from("/home/example/.codex/logs_2.sqlite")]).is_none());
    }
    #[test]
    fn index_uses_exact_id_and_last_name_without_prompt_fallback() {
        let data = format!("{{\"id\":\"other\",\"thread_name\":\"wrong\"}}\n{{\"id\":\"{ID}\",\"thread_name\":\"old\"}}\n{{\"id\":\"{ID}\",\"thread_name\":\"new\"}}\n");
        assert_eq!(
            index_title(data.as_bytes(), ID, Instant::now() + Duration::from_secs(1)).as_deref(),
            Some("new")
        );
        let data = format!("{{\"id\":\"{ID}\",\"title\":\"prompt body\"}}\n");
        assert!(
            index_title(data.as_bytes(), ID, Instant::now() + Duration::from_secs(1)).is_none()
        );
    }
    #[test]
    fn index_has_time_and_record_limits() {
        assert!(index_title(b"{}\n".as_slice(), ID, Instant::now()).is_none());
        let huge = vec![b'x'; MAX_RECORD + 1];
        assert!(
            index_title(huge.as_slice(), ID, Instant::now() + Duration::from_secs(1)).is_none()
        );
    }
    #[test]
    fn claude_current_directory_and_activity_do_not_require_a_name() {
        let mut record = serde_json::json!({"pid":7,"procStart":"42","sessionId":ID,
            "cwd":"/project/current", "status":"working"});
        let metadata = claude_record_metadata(&record, 7, 42).unwrap();
        assert!(metadata.title.is_none());
        assert_eq!(metadata.directory.as_deref(), Some("/project/current"));
        assert_eq!(metadata.activity.as_deref(), Some("working"));
        // The current conversation, which a /clear replaces in the same process.
        assert_eq!(metadata.conversation.as_deref(), Some(ID));
        // At its prompt with background shells running: Claude takes input, so idle.
        record["status"] = serde_json::json!("shell");
        let metadata = claude_record_metadata(&record, 7, 42).unwrap();
        assert_eq!(
            crate::sessions::normalized_activity(metadata.activity.as_deref()),
            Some("idle")
        );
        record["cwd"] = serde_json::json!("relative/path");
        record["status"] = serde_json::json!("invented");
        let metadata = claude_record_metadata(&record, 7, 42).unwrap();
        assert!(metadata.directory.is_none());
        assert!(metadata.activity.is_none());
        assert!(claude_record_metadata(&record, 7, 43).is_none());
    }

    #[test]
    fn claude_tasks_use_subject_and_owner_without_description() {
        let record = serde_json::json!({"id":"7","owner":"researcher", "subject":"Investigate naming",
            "description":"PRIVATE DETAIL MUST NOT BECOME DISPLAY", "status":"in_progress"});
        let task = claude_task(&record, "7").unwrap();
        assert_eq!(task.name, "researcher");
        assert_eq!(task.task.as_deref(), Some("Investigate naming"));
        assert_eq!(task.status, "in_progress");
        assert!(claude_task(&record, "8").is_none());
        assert!(claude_task(
            &serde_json::json!({"id":"7", "description":"not a subject", "status":"pending"}),
            "7"
        )
        .is_none());
    }

    #[test]
    fn codex_native_name_cwd_and_descendants_ignore_prompt_fields() {
        let data = format!(
            "{}\n{}\n",
            serde_json::json!({"id":ID,"parent":1,
            "name":"Native renamed parent", "cwd":"/project/switched", "title":"PRIVATE PROMPT",
            "preview":"PRIVATE PROMPT"}),
            serde_json::json!({
            "id":"01a10f4e-85f4-7c00-a244-67a78928c222", "parent":0,
            "nickname":"Ada", "name":"Review protocol", "role":"reviewer", "status":"open"})
        );
        let metadata = codex_database_records(data.as_bytes(), ID).unwrap();
        assert_eq!(metadata.title.as_deref(), Some("Native renamed parent"));
        assert_eq!(metadata.directory.as_deref(), Some("/project/switched"));
        assert_eq!(metadata.agents.len(), 1);
        assert_eq!(metadata.agents[0].name, "Ada");
        assert_eq!(metadata.agents[0].task.as_deref(), Some("Review protocol"));
        assert_eq!(metadata.agents[0].status, "open");
        assert!(metadata.activity.is_none());
        let unnamed = format!(
            "{}\n",
            serde_json::json!({"id":ID,"parent":1,"title":"PRIVATE PROMPT"})
        );
        assert!(codex_database_records(unnamed.as_bytes(), ID)
            .unwrap()
            .title
            .is_none());
        assert!(
            codex_database_records(data.as_bytes(), "01a10f4e-85f4-7c00-a244-67a78928c223")
                .is_none()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_task_reader_skips_symlinks_and_wrong_file_ids() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("1.json"),
            serde_json::json!({"id":"1","subject":"Safe task","status":"pending"}).to_string(),
        )
        .unwrap();
        fs::write(
            temp.path().join("2.json"),
            serde_json::json!({"id":"3","subject":"Wrong task","status":"pending"}).to_string(),
        )
        .unwrap();
        std::os::unix::fs::symlink(temp.path().join("1.json"), temp.path().join("4.json")).unwrap();
        fs::write(temp.path().join("5.json"), vec![b'x'; MAX_RECORD + 1]).unwrap();
        let tasks = claude_tasks(temp.path());
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "Task 1");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn codex_sqlite_exact_parent_and_descendants_end_to_end() {
        use std::process::Command;
        if Command::new("sqlite3").arg("--version").output().is_err() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let child = "01a10f4e-85f4-7c00-a244-67a78928c222";
        let grandchild = "01a10f4e-85f4-7c00-a244-67a78928c223";
        let other = "01a10f4e-85f4-7c00-a244-67a78928c224";
        let sql = format!("CREATE TABLE threads(id TEXT PRIMARY KEY,name TEXT,cwd TEXT,agent_nickname TEXT,agent_role TEXT); \
            CREATE TABLE thread_spawn_edges(parent_thread_id TEXT,child_thread_id TEXT,status TEXT); \
            INSERT INTO threads VALUES('{ID}','Current title','/current',NULL,NULL), \
            ('{child}',NULL,'/current','Ada','reviewer'), \
            ('{grandchild}','Nested task','/current','Grace','worker'), \
            ('{other}','Unrelated','/same-directory','Wrong agent','worker'); \
            INSERT INTO thread_spawn_edges VALUES('{ID}','{child}','open'), \
            ('{child}','{grandchild}','closed');");
        assert!(Command::new("sqlite3")
            .arg(temp.path().join("state_5.sqlite"))
            .arg(sql)
            .status()
            .unwrap()
            .success());
        let metadata = codex_database(temp.path(), ID).unwrap();
        assert_eq!(metadata.title.as_deref(), Some("Current title"));
        assert_eq!(metadata.directory.as_deref(), Some("/current"));
        assert_eq!(metadata.agents.len(), 2);
        assert!(metadata.agents.iter().all(|agent| agent.id != other));
        assert!(metadata
            .agents
            .iter()
            .any(|agent| agent.name == "Ada" && agent.task.as_deref() == Some("reviewer")));
        assert!(metadata
            .agents
            .iter()
            .any(|agent| agent.name == "Grace" && agent.status == "closed"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sqlite_metadata_ignores_user_startup_commands() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join(".sqliterc"),
            ".print UNEXPECTED_STARTUP_OUTPUT\n",
        )
        .unwrap();
        let output = match sqlite_command(Path::new(":memory:"), "SELECT 7;")
            .env("HOME", temp.path())
            .output()
        {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => panic!("{error}"),
        };
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "7\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn codex_multiple_writers_resolve_only_proven_unique_root() {
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let child = "01a10f4e-85f4-7c00-a244-67a78928c222";
        let grandchild = "01a10f4e-85f4-7c00-a244-67a78928c223";
        let other = "01a10f4e-85f4-7c00-a244-67a78928c224";
        let sql = format!("CREATE TABLE thread_spawn_edges(parent_thread_id TEXT,child_thread_id TEXT,status TEXT); \
            INSERT INTO thread_spawn_edges VALUES('{ID}','{child}','open'),('{child}','{grandchild}','open');");
        let result = Command::new("sqlite3")
            .args(["-init", "/dev/null"])
            .arg(temp.path().join("state_5.sqlite"))
            .arg(sql)
            .status();
        match result {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            result => assert!(result.unwrap().success()),
        }
        let owned = [ID, child, grandchild]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(codex_root(temp.path(), &owned).as_deref(), Some(ID));
        let independent = [ID, other].into_iter().map(str::to_owned).collect();
        assert!(codex_root(temp.path(), &independent).is_none());
        let cycles =
            format!("INSERT INTO thread_spawn_edges VALUES('{grandchild}','{ID}','open');");
        assert!(Command::new("sqlite3")
            .args(["-init", "/dev/null"])
            .arg(temp.path().join("state_5.sqlite"))
            .arg(cycles)
            .status()
            .unwrap()
            .success());
        assert!(codex_root(temp.path(), &owned).is_none());
    }

    #[test]
    fn codex_root_traversal_fails_closed_on_bad_or_truncated_output() {
        let owned = [ID.to_owned()].into_iter().collect();
        let row = format!("{}\n", serde_json::json!({"root":ID,"id":ID}));
        assert!(codex_root_records(row.repeat(8193).as_bytes(), &owned).is_none());
        assert!(codex_root_records(b"{bad json}\n", &owned).is_none());
    }

    #[cfg(target_os = "linux")]
    fn fixture_db(path: &Path, sql: &str) -> bool {
        use std::process::Command;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match Command::new("sqlite3")
            .args(["-init", "/dev/null"])
            .arg(path)
            .arg(sql)
            .status()
        {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            result => {
                assert!(result.unwrap().success());
                true
            }
        }
    }

    #[test]
    fn file_uris_escape_paths_and_sql_text_doubles_quotes() {
        assert_eq!(file_uris("/tmp/citecheck"), vec!["file:///tmp/citecheck"]);
        assert_eq!(
            file_uris("/w/it's a:b"),
            vec!["file:///w/it%27s%20a:b", "file:///w/it%27s%20a%3Ab"]
        );
        assert_eq!(sql_text("a'b").as_deref(), Some("'a''b'"));
        assert!(sql_text("a\0b").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn agy_newest_top_level_live_row_in_exact_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp
            .path()
            .join(".gemini/antigravity-cli/conversation_summaries.db");
        let quoted = "/w/it's a dir";
        let row = |id: &str,
                   title: &str,
                   time: &str,
                   uris: &str,
                   status: &str,
                   parent: &str,
                   depth: u8,
                   busy: u8,
                   killed: u8| {
            format!(
                "INSERT INTO conversation_summaries VALUES({},{},'PRIVATE PREVIEW','2026-11-12 00:{time}.489758218+00:00',{},'CASCADE_RUN_STATUS_{status}','{parent}',{depth},{busy},{killed});",
                sql_text(id).unwrap(), sql_text(title).unwrap(), sql_text(uris).unwrap()
            )
        };
        let sql = [
            "CREATE TABLE `conversation_summaries` (`conversation_id` text,`title` text NOT NULL DEFAULT \"\",\
             `preview` text NOT NULL DEFAULT \"\",`last_modified_time` datetime NOT NULL,`workspace_uris` text NOT NULL,\
             `status` text NOT NULL DEFAULT \"\",`parent_conversation_id` text NOT NULL DEFAULT \"\",\
             `nesting_depth` integer NOT NULL DEFAULT 0,`not_fully_idle` numeric NOT NULL DEFAULT false,\
             `killed` numeric NOT NULL DEFAULT false,PRIMARY KEY (`conversation_id`));".to_owned(),
            row("1", "Old", "01:00", r#"["file:///w/a"]"#, "IDLE", "", 0, 0, 0),
            row("2", "Current", "02:00", r#"["file:///other","file:///w/a"]"#, "RUNNING", "", 0, 0, 0),
            row("3", "Child", "03:00", r#"["file:///w/a"]"#, "IDLE", "2", 1, 0, 0),
            row("4", "Killed", "04:00", r#"["file:///w/a"]"#, "IDLE", "", 0, 0, 1),
            row("5", "Prefix", "05:00", r#"["file:///w/ab","file:///w/a/sub"]"#, "IDLE", "", 0, 0, 0),
            row("6", "Substring", "06:00", r#"["file:///w/a "]"#, "IDLE", "", 0, 0, 0),
            row("7", "Broken json", "07:00", "file:///w/a", "IDLE", "", 0, 0, 0),
            row("8", "", "01:00", r#"["file:///w/it%27s%20a%20dir"]"#, "IDLE", "", 0, 0, 0),
            row("9", "Unspecified", "01:00", r#"["file:///w/u"]"#, "UNSPECIFIED", "", 0, 0, 0),
            row("10", "Busy flag", "01:00", r#"["file:///w/n"]"#, "IDLE", "", 0, 1, 0),
        ]
        .concat();
        if !fixture_db(&db, &sql) {
            return;
        }
        let metadata = agy_database(temp.path(), "/w/a").unwrap();
        assert_eq!(metadata.title.as_deref(), Some("Current"));
        assert_eq!(metadata.activity.as_deref(), Some("working"));
        assert_eq!(metadata.directory.as_deref(), Some("/w/a"));
        let metadata = agy_database(temp.path(), quoted).unwrap();
        assert!(metadata.title.is_none());
        assert_eq!(metadata.activity.as_deref(), Some("idle"));
        assert!(agy_database(temp.path(), "/w/u")
            .unwrap()
            .activity
            .is_none());
        assert_eq!(
            agy_database(temp.path(), "/w/n")
                .unwrap()
                .activity
                .as_deref(),
            Some("working")
        );
        assert!(agy_database(temp.path(), "/w").is_none());
        assert!(agy_database(temp.path(), "/w/x') OR 1=1 OR ('").is_none());
        assert!(agy_database(temp.path(), "/w/x' OR '1'='1").is_none());
        // Missing database, table or columns: no metadata, never an error.
        assert!(agy_database(&temp.path().join("absent"), "/w/a").is_none());
        let other = tempfile::tempdir().unwrap();
        let db = other
            .path()
            .join(".gemini/antigravity-cli/conversation_summaries.db");
        assert!(fixture_db(
            &db,
            "CREATE TABLE conversation_summaries(conversation_id text, title text);"
        ));
        assert!(agy_database(other.path(), "/w/a").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn opencode_newest_unarchived_top_level_session_in_exact_directory() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("opencode.db");
        let quoted = "/w/it's a dir";
        let row = |id: &str,
                   dir: &str,
                   title: &str,
                   parent: &str,
                   updated: u64,
                   idle: &str,
                   archived: &str| {
            format!(
                "INSERT INTO session_v2 VALUES({},'p',{parent},{},{},{updated},{idle},NULL,{archived});",
                sql_text(id).unwrap(), sql_text(dir).unwrap(), sql_text(title).unwrap()
            )
        };
        let sql = [
            "CREATE TABLE session_v2(id text PRIMARY KEY, project_id text, parent_id text, directory text, \
             title text, time_updated integer, time_idle integer, idle_outcome text, time_archived integer);"
                .to_owned(),
            row("a", "/w/a", "Old", "NULL", 1, "5", "NULL"),
            row("b", "/w/a", "Current", "''", 2, "NULL", "NULL"),
            row("c", "/w/a", "Child", "'b'", 3, "NULL", "NULL"),
            row("d", "/w/a", "Archived", "NULL", 4, "NULL", "9"),
            row("e", "/w/ab", "Prefix", "NULL", 5, "NULL", "NULL"),
            row("f", quoted, "", "NULL", 1, "7", "NULL"),
        ]
        .concat();
        if !fixture_db(&db, &sql) {
            return;
        }
        let metadata = opencode_database(&db, "/w/a").unwrap();
        assert_eq!(metadata.title.as_deref(), Some("Current"));
        assert_eq!(metadata.activity.as_deref(), Some("working"));
        let metadata = opencode_database(&db, quoted).unwrap();
        assert!(metadata.title.is_none());
        assert_eq!(metadata.activity.as_deref(), Some("idle"));
        assert!(opencode_database(&db, "/w").is_none());
        assert!(opencode_database(&db, "/w/x' OR '1'='1").is_none());
        assert!(opencode_database(&db, "/w/x'; DROP TABLE session_v2; --").is_none());
        assert!(opencode_database(&db, "/w/a").is_some());
        assert!(opencode_database(&temp.path().join("absent.db"), "/w/a").is_none());
        // v1 JSON storage or an older schema: no table/columns, so no metadata.
        let old = temp.path().join("old.db");
        assert!(fixture_db(
            &old,
            "CREATE TABLE session(id text, directory text, title text);"
        ));
        assert!(opencode_database(&old, "/w/a").is_none());
    }

    #[test]
    fn env_paths_must_be_absolute() {
        let env = BTreeMap::from([
            ("HOME".to_owned(), "relative".to_owned()),
            ("XDG_DATA_HOME".to_owned(), "/data".to_owned()),
        ]);
        assert!(env_path(&env, "HOME").is_none());
        assert_eq!(
            env_path(&env, "XDG_DATA_HOME"),
            Some(PathBuf::from("/data"))
        );
        assert!(env_path(&env, "OPENCODE_DB").is_none());
    }

    #[test]
    fn stat_handles_parentheses_in_comm() {
        let raw = format!("7 (worker ) name) S {} 1234 0", vec!["0"; 18].join(" "));
        assert_eq!(start_ticks(&raw), Some(1234));
    }
}
