//! Session history: a local, incremental index of every agent conversation on this
//! device (Claude, Codex, Antigravity; opencode once its store is found), searched by
//! the ranking in `rank` (docs/design/history.md). `cx history` and the UI's History
//! panel ask it, here and (`Operation::History`, capability [`CAPABILITY`]) on other
//! devices.
//!
//! The index holds signals, never transcripts: titles, what the user typed (capped),
//! questions the agent asked and the answers, artifacts it published (title, file, URL
//! host), hosts and deploy actions in its commands, files it wrote, folder and branch.
//! It lives in cx's state dir and each pass reads only what transcripts appended since
//! the last (size, inode and offset per file), newest first, within a time budget, on
//! a low-priority thread: the first build fills in over a few passes and never stalls
//! a caller.
mod extract;
mod rank;
pub mod summary;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Helper capability: `Operation::History` (`CreateSession::resume_id` is `resume-id-v1`).
pub const CAPABILITY: &str = "history-v1";
pub(crate) const DAY: i64 = 86_400;
const INDEX: &str = "index.json";
/// 3: actions hold descriptions or a program and subcommand, never a raw command line;
/// folders are exact; slash-command asks count.
/// 4: an action only for a command that itself deploys or publishes.
const INDEX_VERSION: u32 = 4;
const INDEX_MAX: u64 = 256 << 20;
/// Sessions with the same first prompt this often are automated (cron, harness runs).
const REPEAT_AUTOMATED: usize = 5;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Question {
    pub at: i64,
    pub header: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub options: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    pub at: i64,
    pub title: String,
    pub file: String,
    /// The published URL's host only (a URL's path can carry a token).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// False when the publish was refused.
    #[serde(default = "yes")]
    pub ok: bool,
}
fn yes() -> bool {
    true
}

/// One conversation's signals, plus where its transcript was read up to.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Record {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
    pub path: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub start: i64,
    pub end: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// The handoff file a first prompt pointed at, and its first heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_title: Option<String>,
    #[serde(default)]
    pub first_ask: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<String>,
    #[serde(default)]
    pub human_turns: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// The most written files (derived from `file_counts`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoffs_written: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_in: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entrypoint: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subagent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The `end` the summary was written for.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub summary_at: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automated: bool,
    /// It last ran without approvals (Claude's bypassPermissions, Codex's no approvals
    /// and no sandbox): a resume from the panel comes back the same, never otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub yolo: bool,
    // Read state.
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub ino: u64,
    #[serde(default)]
    pub mtime: i64,
    /// The file's size when it was last read through to its end (a trailing line still
    /// being written waits, but the file counts as indexed).
    #[serde(default)]
    pub read_size: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending: Vec<(String, u8, u32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) file_counts: Vec<(String, u32)>,
}
fn is_zero(v: &i64) -> bool {
    *v == 0
}
impl Record {
    /// Custom title > AI title > cx/agent name > handoff heading > first ask > the
    /// first question's header or artifact > the folder: never blank.
    pub fn title(&self) -> String {
        let first = |s: &str| Some(clean(s, 80)).filter(|s| !s.is_empty());
        self.custom_title
            .clone()
            .or_else(|| self.ai_title.clone())
            .or_else(|| self.agent_name.clone())
            .or_else(|| self.handoff_title.clone())
            .or_else(|| self.handoff.as_deref().map(rank::file_stem))
            .or_else(|| first(&self.first_ask))
            .or_else(|| self.questions.iter().find_map(|q| first(&q.header)))
            .or_else(|| self.artifacts.iter().find_map(|a| first(&a.title)))
            .unwrap_or_else(|| {
                let leaf = self.folder.trim_end_matches('/').rsplit('/').next();
                format!("untitled · {}", clean(leaf.unwrap_or(""), 60))
            })
    }
}

/// A display string: no control or bidi characters, whitespace collapsed, at most
/// `max` characters.
pub(crate) fn clean(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut space = false;
    let mut n = 0;
    for c in s.chars() {
        if n >= max {
            out.push('…');
            break;
        }
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
        {
            continue;
        }
        if space {
            out.push(' ');
            n += 1;
            space = false;
        }
        out.push(c);
        n += 1;
    }
    out
}

#[derive(Default, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    records: Vec<Record>,
    /// Antigravity's metadata file as last read (mtime).
    #[serde(default)]
    agy_mtime: i64,
}

// ------------------------------------------------------------------ sources

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}
fn dir() -> PathBuf {
    crate::store::state_dir().join("history")
}
fn ensure_dir() -> Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let d = dir();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&d)?;
    Ok(d)
}
/// Every Claude projects folder on this device: the default, `CLAUDE_CONFIG_DIR`'s,
/// and each cdesign account's (they may link to one folder: deduplicated by real path).
fn claude_roots() -> Vec<PathBuf> {
    let mut roots = vec![home().join(".claude/projects")];
    if let Some(c) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        roots.push(PathBuf::from(c).join("projects"));
    }
    if let Ok(rd) = std::fs::read_dir(home().join(".claude-design")) {
        for e in rd.flatten().take(64) {
            roots.push(e.path().join("projects"));
        }
    }
    let mut seen = HashSet::new();
    roots
        .into_iter()
        .filter_map(|r| std::fs::canonicalize(&r).ok())
        .filter(|r| r.is_dir() && seen.insert(r.clone()))
        .collect()
}
/// One transcript to index.
struct Source {
    provider: &'static str,
    path: PathBuf,
    size: u64,
    ino: u64,
    mtime: i64,
}
fn stat(provider: &'static str, path: PathBuf) -> Option<Source> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(&path).ok()?;
    m.is_file().then(|| Source {
        provider,
        size: m.len(),
        ino: m.ino(),
        mtime: m.mtime(),
        path,
    })
}
/// Top-level Claude transcripts (`<project>/<id>.jsonl`; a session's `subagents/`
/// are its own workers, not sessions of their own) and Codex rollouts.
fn sources() -> Vec<Source> {
    let mut out = Vec::new();
    let skip = summary::workdir_project();
    for root in claude_roots() {
        let Ok(projects) = std::fs::read_dir(&root) else {
            continue;
        };
        for p in projects.flatten().take(20_000) {
            if skip.as_deref() == Some(p.file_name().to_string_lossy().as_ref()) {
                continue;
            }
            let Ok(files) = std::fs::read_dir(p.path()) else {
                continue;
            };
            for f in files.flatten().take(50_000) {
                let path = f.path();
                if path.extension().is_some_and(|x| x == "jsonl") {
                    out.extend(stat("claude", path));
                }
            }
        }
    }
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"))
        .join("sessions");
    walk_codex(&codex, 0, &mut out);
    out
}
fn walk_codex(dir: &Path, depth: usize, out: &mut Vec<Source>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten().take(50_000) {
        let path = e.path();
        if depth < 3 && e.file_type().is_ok_and(|t| t.is_dir()) {
            walk_codex(&path, depth + 1, out);
        } else if path.extension().is_some_and(|x| x == "jsonl")
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
        {
            out.extend(stat("codex", path));
        }
    }
}
fn agy_metadata() -> PathBuf {
    home().join(".gemini/antigravity-cli/cache/conversation_metadata.json")
}
// opencode: TODO — its sessions live under ~/.local/share/opencode/storage (session/
// and message/ JSON per session) on hosts that have it; none here to validate against.

/// Read a file's new lines into its record: true when it was read to its end, false
/// when the deadline stopped it first.
fn read_source(r: &mut Record, s: &Source, deadline: Option<Instant>) -> Result<bool> {
    use std::io::{Seek, SeekFrom};
    if r.ino != s.ino || s.size < r.offset {
        // Replaced or truncated: read again from the start.
        let (summary, summary_at) = (r.summary.take(), r.summary_at);
        *r = Record {
            summary,
            summary_at,
            ..Default::default()
        };
    }
    r.provider = s.provider.into();
    r.path = s.path.to_string_lossy().into_owned();
    if r.id.is_empty() {
        r.id = id_from_path(s.provider, &s.path);
    }
    r.ino = s.ino;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags_nonblock()
        .open(&s.path)
        .with_context(|| format!("open {}", s.path.display()))?;
    f.seek(SeekFrom::Start(r.offset))?;
    let parse = if s.provider == "claude" {
        extract::claude_line
    } else {
        extract::codex_line
    };
    let mut n = 0u32;
    let mut stopped = false;
    let offset = extract::lines(
        f,
        r.offset,
        |line, long| parse(r, line, long),
        || {
            n = n.wrapping_add(1);
            stopped = n % 64 == 0 && deadline.is_some_and(|d| Instant::now() >= d);
            stopped
        },
    )?;
    r.offset = offset;
    if r.offset >= s.size {
        r.mtime = s.mtime;
    }
    if r.end == 0 {
        r.end = s.mtime;
    }
    let mut counts = r.file_counts.clone();
    counts.sort_by_key(|a| std::cmp::Reverse(a.1));
    r.files = counts.into_iter().take(12).map(|c| c.0).collect();
    Ok(!stopped)
}
trait NonBlock {
    fn custom_flags_nonblock(&mut self) -> &mut Self;
}
impl NonBlock for std::fs::OpenOptions {
    fn custom_flags_nonblock(&mut self) -> &mut Self {
        use std::os::unix::fs::OpenOptionsExt;
        self.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
    }
}
fn id_from_path(provider: &str, p: &Path) -> String {
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if provider == "codex" {
        // rollout-2026-12-19T12-41-11-<uuid>
        let tail: String = stem
            .chars()
            .rev()
            .take(36)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if crate::session_titles::uuid(&tail) {
            return tail;
        }
    }
    clean(&stem, 64)
}

// ------------------------------------------------------------------ the index

/// Progress of the index: files read to their end, of all found.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Progress {
    pub indexed: usize,
    pub total: usize,
    pub complete: bool,
}

fn load() -> Index {
    let path = dir().join(INDEX);
    let ok = std::fs::metadata(&path).is_ok_and(|m| m.len() <= INDEX_MAX);
    let idx: Index = ok
        .then(|| std::fs::read(&path).ok())
        .flatten()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if idx.version == INDEX_VERSION {
        idx
    } else {
        Index {
            version: INDEX_VERSION,
            ..Default::default()
        }
    }
}
fn save(idx: &Index) -> Result<()> {
    let d = ensure_dir()?;
    crate::store::atomic_write(&d, INDEX, &serde_json::to_vec(idx)?)
}

/// Bring the index up to date (within `budget`, else to the end), reporting progress.
/// Another process updating it at the same time makes this a read of what is there.
pub fn update(budget: Option<Duration>, progress: &(dyn Fn(Progress) + Sync)) -> Result<Progress> {
    Ok(update_index(budget, progress)?.0)
}
/// [`update`], also handing back the index it left (so a search never loads it again).
fn update_index(
    budget: Option<Duration>,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<(Progress, Index)> {
    let d = ensure_dir()?;
    let Some(_lock) = crate::store::private_lock(&d, "history.lock", false)? else {
        let idx = load();
        let p = Progress {
            indexed: idx.records.len(),
            total: idx.records.len(),
            complete: false,
        };
        return Ok((p, idx));
    };
    // A low-priority thread of its own: niceness and I/O priority apply to it alone
    // and end with it (an unprivileged thread could never raise them again).
    let deadline = budget.map(|b| Instant::now() + b);
    std::thread::scope(|s| {
        s.spawn(|| {
            gentle(budget.is_some());
            update_locked(deadline, progress)
        })
        .join()
        .map_err(|_| anyhow::anyhow!("history indexer panicked"))?
    })
}
/// Nice 15; a helper's bounded slices at idle I/O priority, the CLI's build-to-the-end
/// at best-effort lowest (idle I/O could starve it behind other reads for minutes).
fn gentle(slice: bool) {
    // ioprio_set(IOPRIO_WHO_PROCESS, tid, class << 13 | level)
    let io = if slice { 3 << 13 } else { (2 << 13) | 7 };
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 15);
        libc::syscall(libc::SYS_ioprio_set, 1, tid, io);
    }
}
fn update_locked(
    deadline: Option<Instant>,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<(Progress, Index)> {
    let mut idx = load();
    let mut sources = sources();
    sources.sort_by_key(|a| std::cmp::Reverse(a.mtime));
    let total = sources.len();
    let (agy_old, rest): (Vec<Record>, Vec<Record>) =
        idx.records.drain(..).partition(|r| r.provider == "agy");
    let mut by_path: HashMap<String, Record> =
        rest.into_iter().map(|r| (r.path.clone(), r)).collect();
    let mut changed = false;
    let mut indexed = 0;
    let mut out_of_time = false;
    let mut last_report = Instant::now();
    let mut kept: Vec<Record> = Vec::with_capacity(total);
    let mut repo_cache: HashMap<String, Option<String>> = HashMap::new();
    for s in &sources {
        let key = s.path.to_string_lossy().into_owned();
        let mut r = by_path.remove(&key).unwrap_or_default();
        if !out_of_time && refresh(&mut r, s, deadline) {
            if r.repo.is_none() && !r.folder.is_empty() {
                r.repo = repo_cache
                    .entry(r.folder.clone())
                    .or_insert_with(|| repo_name(Path::new(&r.folder)))
                    .clone();
            }
            if r.handoff.is_some() && r.handoff_title.is_none() {
                r.handoff_title = r.handoff.as_deref().and_then(handoff_heading);
            }
            changed = true;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            out_of_time = true;
        }
        if is_current(&r, s) {
            indexed += 1;
        }
        if !r.path.is_empty() {
            kept.push(r);
        }
        if last_report.elapsed() > Duration::from_millis(400) {
            last_report = Instant::now();
            progress(Progress {
                indexed,
                total,
                complete: false,
            });
        }
    }
    // (Records whose transcripts are gone drop out with `by_path`.)
    changed |= !by_path.is_empty();
    let agy = agy_metadata();
    let agy_mtime = std::fs::metadata(&agy)
        .map(|m| std::os::unix::fs::MetadataExt::mtime(&m))
        .unwrap_or(0);
    let mut agy_records: Vec<Record> = Vec::new();
    if agy_mtime != idx.agy_mtime || agy_mtime == 0 {
        if let Some(v) = read_bounded(&agy, 64 << 20).and_then(|b| serde_json::from_slice(&b).ok())
        {
            agy_records = extract::agy_records(&v, "");
            for r in &mut agy_records {
                r.path = agy.to_string_lossy().into_owned();
            }
        }
        idx.agy_mtime = agy_mtime;
        changed = true;
    } else {
        agy_records = agy_old;
    }
    kept.extend(agy_records);
    codex_titles(&mut kept);
    derive(&mut kept);
    idx.records = kept;
    let p = Progress {
        indexed,
        total,
        complete: indexed == total,
    };
    if changed {
        save(&idx)?;
    }
    progress(p);
    Ok((p, idx))
}
/// Whether a transcript's record holds all of it: read through to its end at this size
/// (a trailing line still being written waits, the rest counts), unreadable at this
/// size, or empty.
fn is_current(r: &Record, s: &Source) -> bool {
    s.size == 0 || (r.ino == s.ino && r.read_size == s.size)
}
/// Read what a transcript appended since its record was last brought up to date (to
/// `deadline`); false when there was nothing to read.
fn refresh(r: &mut Record, s: &Source, deadline: Option<Instant>) -> bool {
    if is_current(r, s) {
        return false;
    }
    match read_source(r, s, deadline) {
        Ok(true) => r.read_size = s.size,
        Ok(false) => {}
        // Unreadable: done at this size, tried again once it changes.
        Err(_) => {
            r.ino = s.ino;
            r.read_size = s.size;
        }
    }
    true
}
fn read_bounded(p: &Path, max: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags_nonblock()
        .open(p)
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > max {
        return None;
    }
    let mut b = Vec::new();
    f.take(max).read_to_end(&mut b).ok()?;
    Some(b)
}
/// The repository a folder is in: the git root's name (a worktree's main repository).
fn repo_name(folder: &Path) -> Option<String> {
    let mut at = Some(folder);
    for _ in 0..12 {
        let d = at?;
        let git = d.join(".git");
        if git.is_dir() {
            return d.file_name().map(|n| clean(&n.to_string_lossy(), 80));
        }
        if git.is_file() {
            let text = read_bounded(&git, 4096)?;
            let text = String::from_utf8_lossy(&text);
            let gitdir = text.trim().strip_prefix("gitdir:")?.trim().to_owned();
            if let Some((main, _)) = gitdir.split_once("/.git/") {
                return Path::new(main)
                    .file_name()
                    .map(|n| clean(&n.to_string_lossy(), 80));
            }
            return d.file_name().map(|n| clean(&n.to_string_lossy(), 80));
        }
        at = d.parent();
    }
    None
}
/// A handoff file's first `# ` heading (it may be gone: then none, and the title
/// falls back to its file name).
fn handoff_heading(path: &str) -> Option<String> {
    let p = match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(path),
    };
    let b = read_bounded(&p, 1 << 20)?;
    let text = String::from_utf8_lossy(&b[..b.len().min(16 << 10)]).into_owned();
    text.lines()
        .find_map(|l| l.strip_prefix("# "))
        .map(|h| clean(h, 120))
        .filter(|h| !h.is_empty())
}
/// Codex names its threads in `session_index.jsonl`.
fn codex_titles(records: &mut [Record]) {
    let p = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"))
        .join("session_index.jsonl");
    let Some(b) = read_bounded(&p, 16 << 20) else {
        return;
    };
    let mut names: HashMap<String, String> = HashMap::new();
    for line in b.split(|&c| c == b'\n') {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) {
            if let (Some(id), Some(n)) = (v["id"].as_str(), v["thread_name"].as_str()) {
                names.insert(id.to_owned(), clean(n, 160));
            }
        }
    }
    for r in records.iter_mut().filter(|r| r.provider == "codex") {
        if let Some(n) = names.get(&r.id) {
            r.ai_title = Some(n.clone());
        }
    }
}
/// A first prompt with digits and spacing folded, to spot repeated automated prompts.
fn prompt_key(r: &Record) -> String {
    let s: String = r
        .first_ask
        .chars()
        .take(80)
        .map(|c| {
            if c.is_ascii_digit() {
                '#'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    clean(&s, 80)
}
/// Index-wide facts: which sessions are automated.
fn derive(records: &mut [Record]) {
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    for r in records.iter() {
        let k = prompt_key(r);
        if !k.is_empty() {
            *counts.entry((r.provider.clone(), k)).or_default() += 1;
        }
    }
    for r in records.iter_mut() {
        let k = prompt_key(r);
        let repeated = !k.is_empty()
            && counts.get(&(r.provider.clone(), k)).copied().unwrap_or(0) >= REPEAT_AUTOMATED;
        let headless = r.entrypoint.starts_with("sdk") || r.entrypoint == "codex_exec";
        r.automated = (repeated && r.human_turns <= 1)
            || (headless && r.human_turns <= 1)
            || (r.human_turns == 0 && r.questions.is_empty());
    }
}

// ------------------------------------------------------------------ search

/// The local device's name, as rows show it.
fn device_name() -> String {
    crate::store::local_device().name
}
fn tz_offset(now: i64) -> i64 {
    unsafe {
        let t = now as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff
        }
    }
}
pub(crate) fn civil_year(secs: i64) -> i64 {
    // Days to (y, m, d) per Howard Hinnant's civil_from_days.
    let z = secs.div_euclid(DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + i64::from(m <= 2)
}

/// One result row: a session (or a collapsed group of automated repeats, or a handoff
/// thread) as `cx history --json` prints it. Fields are only ever added.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hit {
    pub provider: String,
    pub id: String,
    pub device: String,
    pub folder: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    pub title: String,
    #[serde(default)]
    pub ai_title: Option<String>,
    pub start: i64,
    pub end: i64,
    pub human_turns: u32,
    pub questions: usize,
    pub artifacts: usize,
    pub automated: bool,
    /// How many automated sessions with this prompt this row stands for.
    pub repeats: usize,
    #[serde(default)]
    pub moment: Option<rank::Moment>,
    #[serde(default)]
    pub summary: Option<String>,
    pub score: f64,
    /// The cx command that resumes exactly this conversation, and the agent's own.
    pub resume: String,
    #[serde(default)]
    pub native: Option<String>,
    /// The handoff thread this session is in, oldest first (more than one: grouped).
    #[serde(default)]
    pub thread: Vec<ThreadItem>,
    #[serde(default)]
    pub first_ask: String,
    /// The mode it last ran in (absent from an older helper: normal).
    #[serde(default)]
    pub yolo: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadItem {
    pub id: String,
    pub title: String,
    pub end: i64,
}
/// A search's reply (also `Operation::History`'s result).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    pub device: String,
    pub results: Vec<Hit>,
    pub indexed: usize,
    pub total: usize,
    pub complete: bool,
}

/// What a search is for.
#[derive(Clone, Debug, Default)]
pub struct Opts {
    pub limit: usize,
    /// Every session as its own row (no collapsing, no threads), automated included.
    pub all: bool,
    pub cwd: Option<String>,
    pub now: Option<i64>,
}

/// Search the index as it stands.
pub fn search_index(records: &[Record], query: &str, o: &Opts, device: &str) -> Vec<Hit> {
    let now = o.now.unwrap_or_else(|| crate::transport::now() as i64);
    let q = rank::parse(query, now, tz_offset(now));
    if let Some(d) = &q.device {
        if !device.to_lowercase().contains(d.as_str()) {
            return Vec::new();
        }
    }
    let listed: Vec<&Record> = records.iter().filter(|r| !r.subagent).collect();
    let docs: Vec<rank::Doc> = listed.iter().map(|r| rank::doc(r)).collect();
    let doc_refs: Vec<&rank::Doc> = docs.iter().collect();
    let stats = rank::stats(&doc_refs);
    let cwd_repo = o.cwd.as_deref().and_then(|c| repo_name(Path::new(c)));
    let ctx = rank::Ctx {
        now,
        cwd_repo: cwd_repo.as_deref(),
        project_words: rank::project_words(&listed, &stats),
    };
    let empty = q.terms.is_empty() && q.compounds.is_empty() && q.intents.is_empty();
    let mut scored: Vec<(usize, rank::Scored)> = Vec::new();
    for (i, r) in listed.iter().enumerate() {
        if let Some(f) = &q.folder {
            let hay = format!("{} {}", r.folder, r.repo.as_deref().unwrap_or("")).to_lowercase();
            if !hay.contains(f.as_str()) {
                continue;
            }
        }
        if q.has_question && r.questions.is_empty() {
            continue;
        }
        if q.has_artifact && !r.artifacts.iter().any(|a| a.ok) {
            continue;
        }
        if let Some((a, b)) = q.day {
            if !(r.start < b && r.end.max(r.start) >= a) {
                continue;
            }
        }
        let s = if empty {
            // No words: the newest first (automated ones after).
            let age = (now - r.end).max(0) as f64 / DAY as f64;
            Some(rank::Scored {
                score: (1.0 / (1.0 + age)) * if r.automated { 0.3 } else { 1.0 },
                moment: None,
            })
        } else {
            rank::score(&q, &stats, r, &docs[i], &ctx)
        };
        if let Some(s) = s {
            scored.push((i, s));
        }
    }
    scored.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
    let threads = if o.all {
        HashMap::new()
    } else {
        threads(&listed)
    };
    let mut out: Vec<Hit> = Vec::new();
    let mut groups: HashMap<String, usize> = HashMap::new();
    let mut taken_threads: HashSet<usize> = HashSet::new();
    let limit = if o.limit == 0 { 20 } else { o.limit };
    for (i, s) in scored {
        let r = listed[i];
        // Repeats of an automated prompt count on the row already shown for it.
        let group =
            (!o.all && r.automated).then(|| format!("{}\u{0}{}", r.provider, prompt_key(r)));
        if let Some(&at) = group.as_ref().and_then(|g| groups.get(g)) {
            out[at].repeats += 1;
            continue;
        }
        if let Some(t) = threads.get(&i) {
            if !taken_threads.insert(t.0) {
                continue;
            }
        }
        if out.len() >= limit {
            continue;
        }
        // Only a row actually shown holds a group's place.
        if let Some(g) = group {
            groups.insert(g, out.len());
        }
        let mut h = hit(r, device, s);
        if let Some((_, members)) = threads.get(&i) {
            h.thread = members
                .iter()
                .map(|&m| ThreadItem {
                    id: listed[m].id.clone(),
                    title: listed[m].title(),
                    end: listed[m].end,
                })
                .collect();
        }
        out.push(h);
    }
    out
}
/// Handoff threads: a session whose first prompt read a handoff another session wrote
/// (or that Claude says it continued in) follows it. Index → (thread id, members by time).
fn threads(rs: &[&Record]) -> HashMap<usize, (usize, Vec<usize>)> {
    let mut by_handoff: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    for (i, r) in rs.iter().enumerate() {
        by_id.insert(&r.id, i);
        for h in &r.handoffs_written {
            by_handoff.entry(h.as_str()).or_default().push(i);
        }
    }
    let mut parent: Vec<usize> = (0..rs.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let join = |p: &mut Vec<usize>, a: usize, b: usize| {
        let (ra, rb) = (root(p, a), root(p, b));
        if ra != rb {
            p[rb] = ra;
        }
    };
    for (i, r) in rs.iter().enumerate() {
        if let Some(h) = &r.handoff {
            // The writer closest before this session started.
            if let Some(&w) = by_handoff.get(h.as_str()).and_then(|ws| {
                ws.iter()
                    .filter(|&&w| w != i && rs[w].start <= r.start)
                    .max_by_key(|&&w| rs[w].start)
            }) {
                join(&mut parent, w, i);
            }
        }
        if let Some(&next) = r.continued_in.as_deref().and_then(|c| by_id.get(c)) {
            join(&mut parent, i, next);
        }
    }
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..rs.len() {
        let r = root(&mut parent, i);
        members.entry(r).or_default().push(i);
    }
    let mut out = HashMap::new();
    for (t, mut m) in members {
        if m.len() < 2 {
            continue;
        }
        m.sort_by_key(|&i| rs[i].start);
        for &i in &m {
            out.insert(i, (t, m.clone()));
        }
    }
    out
}
fn hit(r: &Record, device: &str, s: rank::Scored) -> Hit {
    let (resume, native) = resume_commands(r, None);
    Hit {
        provider: r.provider.clone(),
        id: r.id.clone(),
        device: device.to_owned(),
        folder: r.folder.clone(),
        repo: r.repo.clone(),
        branch: r.branch.clone(),
        title: r.title(),
        ai_title: r
            .ai_title
            .clone()
            .filter(|t| Some(t) != r.custom_title.as_ref()),
        start: r.start,
        end: r.end,
        human_turns: r.human_turns,
        questions: r.questions.len(),
        artifacts: r.artifacts.iter().filter(|a| a.ok).count(),
        automated: r.automated,
        repeats: 1,
        moment: s.moment,
        summary: r.summary.clone(),
        score: (s.score * 1000.0).round() / 1000.0,
        resume,
        native,
        thread: Vec::new(),
        first_ask: clean(&r.first_ask, 200),
        yolo: r.yolo,
    }
}
/// Shell-quote a word when it needs it.
fn sh(w: &str) -> String {
    if !w.is_empty()
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,@+~".contains(&b))
    {
        w.to_owned()
    } else {
        format!("'{}'", w.replace('\'', "'\\''"))
    }
}
use crate::sessions::valid_conversation_id;
/// The resume commands for a record; `device` names another device (`-d`), else here.
fn resume_commands(r: &Record, device: Option<&str>) -> (String, Option<String>) {
    let dev = device.map(|d| format!(" -d {}", sh(d))).unwrap_or_default();
    if r.folder.is_empty() {
        return ("folder unknown: resume it from its folder".into(), None);
    }
    let dir = sh(&r.folder);
    match r.provider.as_str() {
        "claude" | "codex" if valid_conversation_id(&r.id) => {
            let native = if r.provider == "claude" {
                format!("cd {dir} && claude --resume {}", r.id)
            } else {
                format!("cd {dir} && codex resume {}", r.id)
            };
            (
                format!("cx {} --resume-id {}{dev} {dir}", r.provider, r.id),
                Some(native),
            )
        }
        p => (format!("cx {}{dev} {dir}   # then /resume", sh(p)), None),
    }
}

/// Bring the index up to date within `budget` and search it.
pub fn search(query: &str, o: &Opts, budget: Option<Duration>) -> Result<Reply> {
    let (p, idx) = update_index(budget, &|_| {}).unwrap_or_else(|_| (Progress::default(), load()));
    summary::maybe_start_auto();
    let device = device_name();
    Ok(Reply {
        results: search_index(&idx.records, query, o, &device),
        device,
        indexed: p.indexed,
        total: p.total,
        complete: p.complete,
    })
}

/// `Operation::History` on a helper: a bounded update, then the search.
pub fn handle(query: &str, limit: usize, all: bool) -> Result<serde_json::Value> {
    let o = Opts {
        limit: limit.clamp(1, 200),
        all,
        ..Default::default()
    };
    // A local request runs on one of the UI's worker threads: a panic here must come
    // back as an error, never take that worker (and its device's slot) with it.
    let query = clean(query, 256);
    let reply = quietly(|| search(&query, &o, Some(Duration::from_millis(800))))??;
    Ok(serde_json::to_value(reply)?)
}
/// Run `f`, a panic in it coming back as an error and printing nothing (on a UI worker
/// the default hook would write over the panel). Other threads' panics print as usual.
fn quietly<T>(f: impl FnOnce() -> T + std::panic::UnwindSafe) -> Result<T> {
    thread_local!(static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !QUIET.with(|q| q.get()) {
                default(info);
            }
        }));
    });
    QUIET.with(|q| q.set(true));
    let out = std::panic::catch_unwind(f);
    QUIET.with(|q| q.set(false));
    out.map_err(|_| anyhow::anyhow!("history search failed"))
}

/// The record of one conversation (for the summarizer and tests).
pub(crate) fn records() -> Vec<Record> {
    load().records
}
pub(crate) fn store_summary(key: (&str, &str), text: &str, at: i64) -> Result<()> {
    let d = ensure_dir()?;
    let _lock = crate::store::private_lock(&d, "history.lock", true)?;
    let mut idx = load();
    if let Some(r) = idx
        .records
        .iter_mut()
        .find(|r| r.provider == key.0 && r.id == key.1)
    {
        r.summary = Some(clean(text, 300));
        r.summary_at = at;
        save(&idx)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;

// ------------------------------------------------------------------ cx history

/// `cx history [QUERY…]`: past agent sessions on this device and every enrolled device
/// with `history-v1`, best match first, each with the command that resumes it.
#[derive(clap::Args, Debug, Default)]
pub struct HistoryArgs {
    /// What you remember: words, a host, a folder; `in:<folder>`, `has:question`,
    /// `has:artifact`, `dev:<device>`, `today`, `yesterday`, `12-16`. None: the newest.
    pub query: Vec<String>,
    /// JSON (stable fields; new ones are only ever added).
    #[arg(long)]
    pub json: bool,
    /// How many rows (default 10; with --summarize, how many summaries).
    #[arg(short = 'n', long)]
    pub limit: Option<usize>,
    /// Every session as its own row: automated repeats and handoff threads expanded.
    #[arg(long)]
    pub all: bool,
    /// Only this device.
    #[arg(long)]
    pub here: bool,
    /// Write missing summaries now with the local `claude` CLI (a small model; only the
    /// index's signals are sent, never a transcript).
    #[arg(long)]
    pub summarize: bool,
    /// Turn background summaries on or off (off until you turn them on).
    #[arg(long, value_name = "on|off", value_parser = ["on", "off"])]
    pub summaries: Option<String>,
    #[arg(long, hide = true)]
    pub quiet: bool,
}

const REMOTE_WAIT: Duration = Duration::from_secs(6);
/// An error as the CLI says it (the transport's own wording is the TUI's).
fn cli_error(e: &anyhow::Error) -> String {
    let e = format!("{e:#}");
    let e = e
        .split(" · Refresh to reconnect")
        .next()
        .unwrap_or_default();
    clean(e, 160)
}

/// One device's part of a search.
#[derive(Clone, Debug, Serialize)]
pub struct DeviceStatus {
    pub device: String,
    /// `ok`, `indexing`, `needs newer cx`, `unreachable` or `blocked`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub indexed: usize,
    pub total: usize,
}

pub fn cli(a: HistoryArgs) -> Result<()> {
    if let Some(v) = &a.summaries {
        summary::set_auto(v == "on")?;
        println!("background summaries {v}");
        return Ok(());
    }
    if a.summarize {
        update(None, &|_| {})?;
        let n = summary::run(
            &summary::ClaudeCli::default(),
            a.limit.unwrap_or(20),
            a.quiet,
        )?;
        if !a.quiet {
            println!("{n} summaries written");
        }
        return Ok(());
    }
    let query = a.query.join(" ");
    let limit = a.limit.unwrap_or(10).clamp(1, 200);
    let started = Instant::now();
    // Other devices answer while this one indexes.
    let remote = if a.here {
        Vec::new()
    } else {
        crate::store::devices()?
            .into_iter()
            .filter(|d| d.target.is_some())
            .map(|d| {
                let (q, all) = (query.clone(), a.all);
                let name = d.name.clone();
                (
                    name,
                    std::thread::spawn(move || remote_search(d, q, limit, all)),
                )
            })
            .collect::<Vec<_>>()
    };
    let tty = std::io::IsTerminal::is_terminal(&std::io::stderr()) && !a.quiet;
    let (p, idx) = update_index(None, &|p| {
        if tty {
            eprint!("\rindexing {}/{} transcripts…", p.indexed, p.total);
        }
    })?;
    if tty {
        eprint!("\r\x1b[K");
    }
    let device = device_name();
    let o = Opts {
        limit,
        all: a.all,
        cwd: std::env::current_dir()
            .ok()
            .map(|c| c.to_string_lossy().into_owned()),
        now: None,
    };
    let mut results = search_index(&idx.records, &query, &o, &device);
    let mut devices = vec![DeviceStatus {
        device: device.clone(),
        status: if p.complete { "ok" } else { "indexing" }.into(),
        detail: None,
        indexed: p.indexed,
        total: p.total,
    }];
    // Devices get a few seconds past this one's own results: an unreachable one is
    // reported, never waited on for long.
    let wait_until = Instant::now() + REMOTE_WAIT;
    for (name, h) in remote {
        while !h.is_finished() && Instant::now() < wait_until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let (status, reply) = if h.is_finished() {
            h.join().unwrap_or_else(|_| {
                (
                    DeviceStatus {
                        device: name.clone(),
                        status: "unreachable".into(),
                        detail: Some("search failed".into()),
                        indexed: 0,
                        total: 0,
                    },
                    None,
                )
            })
        } else {
            (
                DeviceStatus {
                    device: name.clone(),
                    status: "unreachable".into(),
                    detail: Some(format!("no answer in {} s", REMOTE_WAIT.as_secs())),
                    indexed: 0,
                    total: 0,
                },
                None,
            )
        };
        if let Some(r) = reply {
            results.extend(r.results);
        }
        devices.push(status);
    }
    results.sort_by(|a, b| b.score.total_cmp(&a.score));
    results.truncate(limit);
    summary::maybe_start_auto();
    if a.json {
        println!(
            "{}",
            serde_json::json!({"query": query, "results": results, "devices": devices,
                "ms": started.elapsed().as_millis() as u64})
        );
        return Ok(());
    }
    print!(
        "{}",
        render_text(&results, &devices, crate::transport::now() as i64)
    );
    Ok(())
}
fn remote_search(
    d: crate::model::Device,
    query: String,
    limit: usize,
    all: bool,
) -> (DeviceStatus, Option<Reply>) {
    let name = d.name.clone();
    let status = |s: &str, detail: Option<String>| DeviceStatus {
        device: name.clone(),
        status: s.into(),
        detail,
        indexed: 0,
        total: 0,
    };
    let d = match crate::device(Some(d.name.clone())) {
        Ok(d) => d,
        Err(e) => return (status("blocked", Some(cli_error(&e))), None),
    };
    match crate::agent_control::capabilities(&d) {
        Ok(c) if c.iter().any(|c| c == CAPABILITY) => {}
        Ok(_) => {
            return (
                status(
                    "needs newer cx",
                    Some(format!("cx update --device {}", d.name)),
                ),
                None,
            )
        }
        Err(e) => return (status("unreachable", Some(cli_error(&e))), None),
    }
    match crate::transport::request(&d, crate::model::Operation::History { query, limit, all })
        .and_then(|v| Ok(serde_json::from_value::<Reply>(v)?))
    {
        Ok(mut r) => {
            r.results.retain_mut(|h| {
                if !sanitize_hit(h) {
                    return false;
                }
                // The resume command runs from here: name the device.
                let (resume, native) = remote_resume(h, &d.name);
                h.resume = resume;
                h.native = native;
                true
            });
            let s = DeviceStatus {
                device: name.clone(),
                status: if r.complete { "ok" } else { "indexing" }.into(),
                detail: None,
                indexed: r.indexed,
                total: r.total,
            };
            (s, Some(r))
        }
        Err(e) => (status("unreachable", Some(cli_error(&e))), None),
    }
}
/// Make another device's row safe to show and to act on, once, where it arrives: every
/// display string cleaned and capped, the agent one cx knows (else the row is dropped).
/// The folder and id stay exact (a resume needs them) and are checked where used.
pub(crate) fn sanitize_hit(h: &mut Hit) -> bool {
    if !matches!(h.provider.as_str(), "claude" | "codex" | "agy" | "opencode") {
        return false;
    }
    let c = |s: &mut String, n: usize| *s = clean(s, n);
    c(&mut h.device, 64);
    c(&mut h.title, 160);
    c(&mut h.first_ask, 200);
    for s in [&mut h.repo, &mut h.branch, &mut h.ai_title, &mut h.summary]
        .into_iter()
        .flatten()
    {
        c(s, 160);
    }
    if let Some(m) = &mut h.moment {
        c(&mut m.kind, 24);
        c(&mut m.text, 300);
    }
    for t in &mut h.thread {
        c(&mut t.id, 64);
        c(&mut t.title, 160);
    }
    if h.folder.len() > 4096 || h.folder.chars().any(char::is_control) {
        h.folder.clear();
    }
    true
}
/// A remote hit's resume command as typed here (`-d DEVICE`), rebuilt from its fields
/// rather than trusting the text the device sent.
fn remote_resume(h: &Hit, device: &str) -> (String, Option<String>) {
    let r = Record {
        provider: h.provider.clone(),
        id: h.id.clone(),
        folder: h.folder.clone(),
        ..Default::default()
    };
    let (resume, _) = resume_commands(&r, Some(device));
    (resume, None)
}

fn local_time(secs: i64) -> (i64, u32, u32, u32, u32) {
    let local = secs + tz_offset(secs);
    let days = local.div_euclid(DAY);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    let sod = local.rem_euclid(DAY);
    (y, m, d, (sod / 3600) as u32, ((sod % 3600) / 60) as u32)
}
/// `12-16 23:29` (with the year when it isn't this one).
pub fn when(secs: i64, now: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let (y, m, d, hh, mm) = local_time(secs);
    if y == local_time(now).0 {
        format!("{m:02}-{d:02} {hh:02}:{mm:02}")
    } else {
        format!("{y}-{m:02}-{d:02} {hh:02}:{mm:02}")
    }
}
/// `3h ago`, `2d ago`.
pub fn ago(secs: i64, now: i64) -> String {
    let s = (now - secs).max(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / DAY),
    }
}
/// A folder with the home directory as `~`.
pub fn short_folder(f: &str) -> String {
    let h = home();
    let h = h.to_string_lossy();
    match f.strip_prefix(h.as_ref()) {
        Some(rest) if !h.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => f.to_owned(),
    }
}
fn render_text(results: &[Hit], devices: &[DeviceStatus], now: i64) -> String {
    let mut s = String::new();
    for d in devices.iter().filter(|d| d.status != "ok") {
        s.push_str(&format!(
            "{}: {}{}\n",
            clean(&d.device, 64),
            d.status,
            match (&d.detail, d.status.as_str()) {
                (Some(x), _) => format!(" ({})", clean(x, 160)),
                (None, "indexing") => format!(" ({}/{} so far)", d.indexed, d.total),
                _ => String::new(),
            }
        ));
    }
    if results.is_empty() {
        s.push_str("no sessions match\n");
        return s;
    }
    for (i, h) in results.iter().enumerate() {
        let mut tags = vec![
            clean(&h.provider, 16),
            clean(&h.device, 32),
            ago(h.end, now),
        ];
        if h.repeats > 1 {
            tags.push(format!("automated ×{}", h.repeats));
        } else if h.automated {
            tags.push("automated".into());
        }
        if h.thread.len() > 1 {
            tags.push(format!("thread of {}", h.thread.len()));
        }
        s.push_str(&format!(
            "{:>2}  {}  · {}\n",
            i + 1,
            clean(&h.title, 90),
            tags.join(" · ")
        ));
        let mut place = clean(&short_folder(&h.folder), 120);
        if let Some(b) = &h.branch {
            place.push_str(&format!(" · {}", clean(b, 40)));
        }
        if let Some(t) = h.ai_title.as_deref().filter(|t| *t != h.title) {
            place.push_str(&format!(" · {}", clean(t, 60)));
        }
        s.push_str(&format!("    {place}\n"));
        if let Some(m) = &h.moment {
            let at = if m.at > 0 {
                format!(" {}", when(m.at, now))
            } else {
                String::new()
            };
            s.push_str(&format!(
                "    {}{at}  {}\n",
                clean(&m.kind, 24),
                clean(&m.text, 110)
            ));
        }
        if let Some(sum) = &h.summary {
            s.push_str(&format!("    {}\n", clean(sum, 160)));
        }
        if let Some(newest) = h.thread.last().filter(|n| n.id != h.id) {
            s.push_str(&format!(
                "    continued in: {} ({})\n",
                clean(&newest.title, 70),
                when(newest.end, now)
            ));
        }
        s.push_str(&format!("    {}\n", h.resume));
    }
    s
}
