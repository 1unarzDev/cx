//! `SessionLog`: what an agent session is doing, from the agent's own conversation log
//! (Claude's `projects/*/<session id>.jsonl`, Codex's `sessions/Y/M/D/rollout-*-<thread
//! id>.jsonl`), as a short digest: prompts, what it said, tool calls (pending until
//! their result is written) and results. The only place cx reads a transcript; the
//! caller asks for it only for sessions it started (`cx read`). The file is found by the
//! exact conversation id the agent's own record gives, never by folder or recency.
//! Reads are bounded (the last [`TAIL`] bytes, [`TEXT_MAX`] per entry) and every string
//! is sanitized. [`claude_asks`] reads the same log for `cx question`/`cx answer`.
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// At most this much of the end of a log is read per request.
const TAIL: u64 = 4 * 1024 * 1024;
/// Text kept per entry.
pub const TEXT_MAX: usize = 2048;
/// Entries returned at most.
const ENTRIES_MAX: usize = 200;
/// Directories looked through for the log, at most.
const DIRS_MAX: usize = 8192;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Entry {
    /// When the agent wrote it (its own timestamp, RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// prompt, said, tool, result, or command (a slash command typed into Claude, as
    /// `/name args`: Claude logs it as its own bookkeeping, not as a prompt).
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub text: String,
    /// A result: whether it succeeded, when the log says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    /// A tool call with no result written yet: still running (or waiting on approval).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// The call id a result answers (internal pairing only).
    #[serde(skip)]
    pub call: Option<String>,
}

/// One read of a session's log.
#[derive(Debug, Default, Serialize)]
pub struct Digest {
    pub conversation: String,
    /// Pass back as `since` to get only what comes after.
    pub cursor: String,
    pub entries: Vec<Entry>,
    /// `since` named another conversation (a /clear started a new one): this is the
    /// new conversation from its start (within the read bound).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
    /// Older entries were left out (the read bound or the entry limit).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The last thing the agent said in this read, in full (up to TEXT_MAX).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_said: Option<String>,
}

/// Helper side: the digest of managed session `id`'s current conversation.
pub fn read(id: &str, since: Option<&str>, limit: Option<usize>) -> Result<Value> {
    let session = crate::sessions::observe(id)?.with_context(|| format!("no session {id}"))?;
    let conversation = session
        .conversation
        .clone()
        .with_context(|| format!("{id} reports no conversation (its agent has no log yet)"))?;
    let path = locate(&session.provider, &conversation)?;
    let digest = digest_file(
        &path,
        &session.provider,
        &conversation,
        since,
        limit.unwrap_or(20).clamp(1, ENTRIES_MAX),
    )?;
    Ok(serde_json::to_value(digest)?)
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")
}

/// The log file of `conversation`: exactly one file named for it, else an error.
pub fn locate(provider: &str, conversation: &str) -> Result<PathBuf> {
    anyhow::ensure!(uuid(conversation), "not a conversation id");
    match provider {
        "claude" => {
            let root = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or(home()?.join(".claude"))
                .join("projects");
            let name = format!("{conversation}.jsonl");
            find_named(&root, 1, &|f| f == name)
        }
        "codex" => {
            let root = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or(home()?.join(".codex"))
                .join("sessions");
            let id = conversation.to_ascii_lowercase();
            find_named(&root, 4, &|f| {
                f.starts_with("rollout-")
                    && f.strip_suffix(".jsonl").is_some_and(|s| {
                        s.get(s.len().saturating_sub(36)..)
                            .is_some_and(|tail| tail.eq_ignore_ascii_case(&id))
                    })
            })
        }
        other => bail!("{other} keeps no log cx can read"),
    }
}

/// The single file under `root` (exactly `depth` directories down) whose name matches.
/// Newest directories first, a bounded number of directories and 2 s at most.
fn find_named(root: &Path, depth: usize, matches: &dyn Fn(&str) -> bool) -> Result<PathBuf> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut level = vec![root.to_path_buf()];
    let mut seen = 0;
    for d in 0..depth {
        let mut next = Vec::new();
        for dir in &level {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for e in entries.flatten() {
                seen += 1;
                anyhow::ensure!(
                    seen <= DIRS_MAX && Instant::now() < deadline,
                    "the agent's log folder is too large to search"
                );
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    next.push(e.path());
                }
            }
        }
        if d + 1 < depth {
            // Dated folders: newest first.
            next.sort();
            next.reverse();
        }
        level = next;
    }
    let mut found = Vec::new();
    for dir in &level {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            anyhow::ensure!(
                Instant::now() < deadline,
                "the agent's log folder is too large to search"
            );
            if e.file_name().to_str().is_some_and(matches)
                && e.file_type().is_ok_and(|t| t.is_file())
            {
                found.push(e.path());
            }
        }
        if found.len() > 1 {
            break;
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("no log found for this conversation"),
        _ => bail!("more than one log names this conversation; not guessing"),
    }
}

/// Open a regular file owned by this user, never through a symlink.
fn private_file(path: &Path) -> Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("cannot open the agent's log")?;
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.uid() == unsafe { libc::geteuid() },
        "the agent's log is not a private file"
    );
    Ok(file)
}

/// The whole lines of an open log from byte `start` to its end, at most the last
/// `most` bytes: (bytes, the offset after them, whether the start was moved up to the
/// bound). A line cut by the bound is left out; a line still being written is read next
/// time.
fn whole_lines(file: &mut File, len: u64, start: u64, most: u64) -> Result<(Vec<u8>, u64, bool)> {
    let truncated = len - start > most;
    // When cut, read one byte before the bound: a newline there means the first line
    // read is whole.
    let start = if truncated { len - most - 1 } else { start };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.take(len - start).read_to_end(&mut bytes)?;
    let from = if truncated {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1)
    } else {
        0
    };
    let to = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(from, |i| i + 1)
        .max(from);
    bytes.truncate(to);
    bytes.drain(..from);
    Ok((bytes, start + to as u64, truncated))
}
/// The whole lines of a log from byte `from` (None or past its end: the last [`TAIL`]
/// bytes) and the offset to pass next time.
pub fn lines_from(path: &Path, from: Option<u64>) -> Result<(Vec<u8>, u64)> {
    let mut file = private_file(path)?;
    let len = file.metadata()?.len();
    let start = from.filter(|o| *o <= len).unwrap_or(0);
    let (bytes, end, _) = whole_lines(&mut file, len, start, TAIL)?;
    Ok((bytes, end))
}

/// The AskUserQuestion calls and the tool results in Claude log lines, in order. Main
/// thread only; malformed lines skipped.
#[derive(Debug, Default, PartialEq)]
pub struct Asks {
    /// AskUserQuestion call ids.
    pub calls: Vec<String>,
    /// Every tool result: (the call it answers, whether it is an error: Esc rejects).
    pub results: Vec<(String, bool)>,
}
impl Asks {
    /// The newest call that has a result (an answer, or a rejection).
    pub fn answered(&self) -> Option<&str> {
        self.calls
            .iter()
            .rev()
            .find(|id| self.results.iter().any(|(r, _)| r == *id))
            .map(String::as_str)
    }
}
/// Claude 2.1.353 writes an AskUserQuestion call either together with its result (when
/// nothing else is logged while its dialog is open) or as soon as anything else is
/// logged (a queued message, a background task), long before its result. So an open
/// question is read from the screen (`crate::questions`), and an answer is matched to
/// its call across reads.
pub fn claude_asks(bytes: &[u8]) -> Asks {
    let mut asks = Asks::default();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let kind = v.get("type").and_then(Value::as_str);
        let blocks = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array);
        for b in blocks.into_iter().flatten() {
            let str_of = |k: &str| {
                b.get(k)
                    .and_then(Value::as_str)
                    .filter(|id| id.len() <= 128)
                    .map(str::to_owned)
            };
            match (kind, b.get("type").and_then(Value::as_str)) {
                (Some("assistant"), Some("tool_use"))
                    if b.get("name").and_then(Value::as_str) == Some("AskUserQuestion") =>
                {
                    asks.calls.extend(str_of("id"));
                }
                (Some("user"), Some("tool_result")) => {
                    let error = b.get("is_error").and_then(Value::as_bool) == Some(true);
                    asks.results
                        .extend(str_of("tool_use_id").map(|id| (id, error)));
                }
                _ => {}
            }
        }
    }
    asks
}

/// `conversation:offset`.
fn parse_cursor(cursor: &str) -> Option<(&str, u64)> {
    let (c, o) = cursor.rsplit_once(':')?;
    Some((c, o.parse().ok()?))
}

pub fn digest_file(
    path: &Path,
    provider: &str,
    conversation: &str,
    since: Option<&str>,
    limit: usize,
) -> Result<Digest> {
    let mut file = private_file(path)?;
    let len = file.metadata()?.len();
    let mut reset = false;
    let start = match since.map(|s| parse_cursor(s).context("not a cursor from cx read")) {
        Some(Ok((c, offset))) if c == conversation && offset <= len => offset,
        Some(Ok(_)) => {
            reset = true;
            0
        }
        Some(Err(e)) => return Err(e),
        None => 0,
    };
    let (bytes, end, truncated) = whole_lines(&mut file, len, start, TAIL)?;
    let mut d = digest_lines(provider, &bytes, limit);
    d.conversation = conversation.to_owned();
    d.cursor = format!("{conversation}:{end}");
    d.reset = reset;
    d.truncated |= truncated;
    Ok(d)
}

/// The digest of whole JSONL lines (cursor and conversation left to the caller).
pub fn digest_lines(provider: &str, bytes: &[u8], limit: usize) -> Digest {
    let mut entries = Vec::new();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match provider {
            "claude" => claude_line(&v, &mut entries),
            "codex" => codex_line(&v, &mut entries),
            _ => {}
        }
    }
    // A call is pending until a result names it.
    let answered: std::collections::HashSet<String> = entries
        .iter()
        .filter(|e| e.kind == "result")
        .filter_map(|e| e.call.clone())
        .collect();
    let names: HashMap<String, String> = entries
        .iter()
        .filter(|e| e.kind == "tool")
        .filter_map(|e| Some((e.call.clone()?, e.tool.clone()?)))
        .collect();
    for e in &mut entries {
        match e.kind {
            "tool" => e.pending = e.call.as_ref().is_none_or(|c| !answered.contains(c)),
            "result" if e.tool.is_none() => {
                e.tool = e.call.as_ref().and_then(|c| names.get(c).cloned());
            }
            _ => {}
        }
    }
    let last_said = entries
        .iter()
        .rev()
        .find(|e| e.kind == "said")
        .map(|e| e.text.clone());
    let truncated = entries.len() > limit;
    entries.drain(..entries.len().saturating_sub(limit));
    Digest {
        entries,
        truncated,
        last_said,
        ..Default::default()
    }
}

/// Printable, bounded text: control and bidi characters dropped (newlines kept when
/// `lines`), at most TEXT_MAX bytes.
pub fn clean(s: &str, lines: bool) -> String {
    clean_to(s, lines, TEXT_MAX)
}
/// `clean` on several lines, whole.
pub fn printable(s: &str) -> String {
    clean_to(s, true, usize::MAX)
}
fn clean_to(s: &str, lines: bool, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = match c {
            '\n' if lines => '\n',
            '\t' => ' ',
            c if c.is_control() => {
                if c.is_whitespace() {
                    ' '
                } else {
                    continue;
                }
            }
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' => continue,
            c => c,
        };
        if out.len() + c.len_utf8() > max {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

/// One line: collapsed whitespace, at most `max` characters.
pub fn one_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A result's text: its line count, first and last lines.
fn result_text(s: &str) -> String {
    let lines: Vec<&str> = s
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    match lines.as_slice() {
        [] => String::new(),
        [one] => clean(one, false),
        [first, .., last] => clean(&format!("{first}\n… {} lines …\n{last}", lines.len()), true),
    }
}

/// The argument that says what a tool call does.
fn tool_summary(name: &str, input: &Value) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str);
    let key = match name {
        "Bash" | "shell" | "exec_command" | "local_shell" => field("command").or(field("cmd")),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            field("file_path").or(field("notebook_path"))
        }
        "Grep" | "Glob" => field("pattern"),
        "Agent" | "Task" => field("description"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        _ => None,
    };
    if let Some(k) = key {
        return clean(k, false);
    }
    // Codex shells take argv arrays.
    if let Some(argv) = input
        .get("command")
        .or(input.get("cmd"))
        .and_then(Value::as_array)
    {
        let words: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
        let words = match words.as_slice() {
            [sh, flag, script] if sh.ends_with("sh") && flag.starts_with('-') => vec![*script],
            _ => words,
        };
        return clean(&words.join(" "), false);
    }
    input
        .as_object()
        .and_then(|o| o.values().find_map(Value::as_str))
        .map(|s| clean(s, false))
        .unwrap_or_default()
}

fn at(v: &Value) -> Option<String> {
    v.get("timestamp")
        .and_then(Value::as_str)
        .filter(|t| t.len() <= 40)
        .map(|t| clean(t, false))
}

fn claude_line(v: &Value, out: &mut Vec<Entry>) {
    let kind = v.get("type").and_then(Value::as_str);
    if !matches!(kind, Some("user" | "assistant"))
        || v.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return;
    }
    let at = at(v);
    // Meta entries are Claude's own bookkeeping, except a message another session sent
    // (`SendMessage`): that is a prompt, labelled with who sent it.
    if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
        let content = v.get("message").and_then(|m| m.get("content"));
        let text = match content {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return,
        };
        if let Some(p) = peer_message(&text) {
            out.push(Entry {
                at,
                kind: "prompt",
                text: p,
                ..Default::default()
            });
        }
        return;
    }
    let Some(content) = v.get("message").and_then(|m| m.get("content")) else {
        return;
    };
    let entry = |kind, text: String| Entry {
        at: at.clone(),
        kind,
        text,
        ..Default::default()
    };
    if let Some(s) = content.as_str() {
        if kind == Some("user") {
            if let Some(c) = claude_command(s) {
                out.push(entry("command", c));
            } else if let Some(p) = claude_prompt(s) {
                out.push(entry("prompt", p));
            }
        } else {
            out.push(entry("said", clean(s, true)));
        }
        return;
    }
    for block in content.as_array().into_iter().flatten() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                if kind == Some("assistant") {
                    let t = clean(text, true);
                    if !t.is_empty() {
                        out.push(entry("said", t));
                    }
                } else if let Some(c) = claude_command(text) {
                    out.push(entry("command", c));
                } else if let Some(p) = claude_prompt(text) {
                    out.push(entry("prompt", p));
                }
            }
            Some("tool_use") => {
                let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                out.push(Entry {
                    tool: Some(clean(name, false)),
                    call: block.get("id").and_then(Value::as_str).map(str::to_owned),
                    ..entry(
                        "tool",
                        tool_summary(name, block.get("input").unwrap_or(&Value::Null)),
                    )
                });
            }
            Some("tool_result") => {
                let text = match block.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                out.push(Entry {
                    ok: Some(block.get("is_error").and_then(Value::as_bool) != Some(true)),
                    call: block
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    ..entry("result", result_text(&text))
                });
            }
            // Thinking and images are left out.
            _ => {}
        }
    }
}

/// Something in a Claude log that a handoff written before it does not hold (`later`), its
/// text whole.
#[derive(Clone, Debug, PartialEq)]
pub struct Later {
    /// When (its own timestamp).
    pub at: Option<String>,
    /// The byte its line starts at in the log.
    pub byte: u64,
    pub what: Said,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    /// A person's prompt, also one typed while a turn ran, a slash command of theirs, or
    /// what they said when they refused a tool call. `image`: with an image.
    Person { text: String, image: bool },
    /// Their answers to a question dialog: (the question, the answer).
    Answers(Vec<(String, String)>),
    /// They interrupted the turn.
    Interrupted,
    /// Another session's or a subagent's message.
    Message { from: String, text: String },
    /// A background task's or subagent's report: whose (`task`), what became of it, what
    /// it said, and the file its output is in (a command's; a subagent's is its raw log).
    Report {
        task: String,
        summary: String,
        result: String,
        output: Option<String>,
    },
    /// Text the agent was given that nobody typed there: a hook's (it can carry a person's
    /// words, such as their answer on a web page), a schedule's. `by`: whose. `brief`: a
    /// hook's plain output, which mostly steers the turn it came in.
    Given {
        by: String,
        text: String,
        brief: bool,
    },
    /// The agent's own words.
    Agent(String),
    /// Something else than those that cx cannot make out: from a sender it does not know,
    /// of a kind or content it does not know, or a broken line.
    Unread,
}

/// What Claude logs as an attachment of its own accord (seen in 1,849 logs, Claude Code
/// 2.1.353): its state, reminders, what a tool or a mention loaded. Any other kind is
/// `Said::Unread`, so what a new kind carries is not dropped in silence.
const OWN_ATTACHMENTS: &[&str] = &[
    "agent_listing_delta",
    "auto_mode",
    "budget_usd",
    "command_permissions",
    "compact_file_reference",
    "credential_org",
    "critical_system_reminder",
    "date",
    "deferred_tools_delta",
    "deferred_tools_record",
    "directory",
    "edited_text_file",
    "environment",
    "file",
    "goal_status",
    "hook_cancelled",
    "instructions",
    "invoked_skills",
    "max_turns_reached",
    "mcp_instructions_delta",
    "model",
    "nested_memory",
    "output_style",
    "output_style_instructions",
    "plan_file_reference",
    "plan_mode",
    "plan_mode_exit",
    "plan_mode_reentry",
    "prompt_snapshot",
    "read_truncation_notice",
    "remote_session_change",
    "session_context",
    "session_cron_carry",
    "silent_turn_reminder",
    "skill_listing",
    "task_reminder",
];
/// The same for its lines that are neither a message nor an attachment. (A message still
/// queued there is logged again as a prompt or an attachment once the agent takes it.)
const OWN_LINES: &[&str] = &[
    "agent-name",
    "agent-setting",
    "ai-title",
    "api-request",
    "api-request-blob",
    "api-request-route",
    "api-request-shape",
    "artifact-autoreact-ledger",
    "atis-latch",
    "call-started",
    "continued-in",
    "cost-state",
    "custom-title",
    "data-flow-records",
    "file-history-delta",
    "file-history-snapshot",
    "last-prompt",
    "mode",
    "permission-mode",
    "queue-operation",
    "session-owner",
    "summary",
    "tools-used",
];
/// And for its `system` lines.
const OWN_NOTICES: &[&str] = &[
    "api_error",
    "away_summary",
    "compact_boundary",
    "informational",
    "local_command",
    "model_refusal_fallback",
    "scheduled_task_fire",
    "stop_hook_summary",
    "turn_duration",
];

/// Claude's own commands: typed to work the program, nothing said to the agent.
const OWN_COMMANDS: &[&str] = &[
    "clear",
    "compact",
    "model",
    "effort",
    "fast",
    "rename",
    "color",
    "theme",
    "config",
    "cost",
    "usage",
    "context",
    "status",
    "statusline",
    "resume",
    "login",
    "logout",
    "exit",
    "quit",
    "help",
    "mcp",
    "hooks",
    "permissions",
    "plugin",
    "agents",
    "tasks",
    "btw",
    "doctor",
    "ide",
    "vim",
    "voice",
    "terminal-setup",
    "reload-plugins",
    "keybindings",
    "copy",
    "export",
];
/// Whether `text` is one of those.
pub fn own_command(text: &str) -> bool {
    let name = text.split_whitespace().next().unwrap_or("");
    name.strip_prefix('/')
        .is_some_and(|n| OWN_COMMANDS.contains(&n))
}
/// At most this much of a log is read by `later` (its newest part).
const LATER: u64 = 32 * 1024 * 1024;

/// What came into Claude's log at `path` from byte `from` on, oldest first; whether the
/// first of it was left out (the read bound); and the byte after the last line read.
pub fn later(path: &Path, from: u64) -> Result<(Vec<Later>, bool, u64)> {
    let mut file = private_file(path)?;
    let len = file.metadata()?.len();
    anyhow::ensure!(from <= len, "the log is shorter than it was");
    let (bytes, end, truncated) = whole_lines(&mut file, len, from, LATER)?;
    let what = claude_later(&bytes, end - bytes.len() as u64);
    Ok((what, truncated, end))
}

/// The text blocks of a message's content, and whether it holds an image.
fn text_of(content: Option<&Value>) -> (String, bool) {
    match content {
        Some(Value::String(s)) => (s.clone(), false),
        Some(Value::Array(parts)) => (
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            parts
                .iter()
                .any(|p| p.get("type").and_then(Value::as_str) == Some("image")),
        ),
        _ => (String::new(), false),
    }
}

/// `later` on whole log lines, the first of them at byte `base`.
fn claude_later(bytes: &[u8], base: u64) -> Vec<Later> {
    let mut out = Vec::new();
    let mut byte = base;
    for line in bytes.split(|b| *b == b'\n') {
        let here = byte;
        byte += line.len() as u64 + 1;
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            // (NUL bytes alone, as a power cut leaves them, held nothing that can be read.)
            if line.iter().any(|b| *b != 0 && !b.is_ascii_whitespace()) {
                out.push(Later {
                    at: None,
                    byte: here,
                    what: Said::Unread,
                });
            }
            continue;
        };
        let is = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
        if is("isSidechain") || is("isCompactSummary") || is("isVisibleInTranscriptOnly") {
            continue;
        }
        let mut said = Vec::new();
        match v.get("type").and_then(Value::as_str) {
            Some("user") => user_later(&v, is("isMeta"), &mut said),
            // What came while a turn ran is logged as this.
            Some("attachment") => {
                said.extend(attached(v.get("attachment").unwrap_or(&Value::Null)));
            }
            Some("assistant") => {
                let (text, _) = text_of(v.get("message").and_then(|m| m.get("content")));
                let text = printable(&text);
                if !text.is_empty() {
                    said.push(Said::Agent(text));
                }
            }
            Some("system") => {
                let kind = v.get("subtype").and_then(Value::as_str).unwrap_or("");
                if kind == "agents_killed" {
                    said.push(Said::Given {
                        by: "All its running helpers were stopped".into(),
                        text: String::new(),
                        brief: false,
                    });
                } else if !OWN_NOTICES.contains(&kind) && has_words(&v) {
                    said.push(Said::Unread);
                }
            }
            kind => {
                if !kind.is_some_and(|k| OWN_LINES.contains(&k)) && has_words(&v) {
                    said.push(Said::Unread);
                }
            }
        }
        out.extend(said.into_iter().map(|what| Later {
            at: at(&v),
            byte: here,
            what,
        }));
    }
    out
}

/// Whether a line of a kind cx does not know carries anything said (Claude's own records
/// mostly hold numbers and names).
fn has_words(v: &Value) -> bool {
    ["content", "text", "prompt", "message"].iter().any(|k| {
        v.get(k)
            .is_some_and(|c| !c.is_null() && c.as_str() != Some(""))
    })
}

/// What an `attachment` line gave the agent; None for Claude's own bookkeeping.
fn attached(a: &Value) -> Option<Said> {
    let is = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("");
    let given = |text: &str, brief: bool| {
        let text = printable(text);
        (!text.is_empty()).then(|| Said::Given {
            by: format!(
                "Shown to it by a hook ({})",
                clean_to(is("hookName"), false, 80)
            ),
            text,
            brief,
        })
    };
    match is("type") {
        "queued_command" => {
            let (text, image) = text_of(a.get("prompt"));
            let meta = a.get("isMeta").and_then(Value::as_bool) == Some(true);
            incoming(&text, image, a.get("origin"), meta)
        }
        // (What hooks say as a session starts is said to the new one too.)
        kind if kind.starts_with("hook_") && is("hookEvent") == "SessionStart" => None,
        "hook_additional_context" => match a.get("content") {
            Some(Value::Array(parts)) => {
                let parts: Vec<_> = parts.iter().filter_map(Value::as_str).collect();
                given(&parts.join("\n"), false)
            }
            c => given(c.and_then(Value::as_str).unwrap_or(""), false),
        },
        // (Its `stdout` is the hook's raw reply; what of it was shown is logged as above.)
        "hook_success" => given(is("content"), true),
        // (A Stop hook's follows as a user line, `Stop hook feedback:`.)
        "hook_blocking_error" if matches!(is("hookEvent"), "Stop" | "SubagentStop") => None,
        "hook_blocking_error" => {
            let e = a.get("blockingError").and_then(|e| e.get("blockingError"));
            given(e.and_then(Value::as_str).unwrap_or("(no text)"), false)
        }
        // How its tasks stand, after a compaction.
        "task_status" if is("status") == "running" => None,
        "task_status" => Some(Said::Report {
            task: String::new(),
            summary: clean_to(
                &format!("\"{}\" {}", is("description"), is("status")),
                false,
                400,
            ),
            result: printable(is("deltaSummary")),
            output: None,
        }),
        kind if OWN_ATTACHMENTS.contains(&kind) => None,
        _ => Some(Said::Unread),
    }
}

/// How Claude's own user lines nobody typed begin.
const OWN_META: &[&str] = &[
    "Base directory for this skill:",
    "(Reload of /",
    "[Image: ",
    "## Context Usage",
    "A session-scoped Stop hook is now active",
];

/// What a `user` line of the log says: a prompt, or the results in it that are a person's
/// words (their answers; what they said when they refused a call).
fn user_later(v: &Value, meta: bool, out: &mut Vec<Said>) {
    let content = v.get("message").and_then(|m| m.get("content"));
    let (text, image) = text_of(content);
    let known = |b: &Value| {
        let kind = b.get("type").and_then(Value::as_str);
        matches!(kind, Some("text" | "image" | "tool_result"))
    };
    if !meta
        && content
            .and_then(Value::as_array)
            .is_some_and(|c| !c.iter().all(known))
    {
        out.push(Said::Unread);
    }
    out.extend(incoming(&text, image, v.get("origin"), meta));
    let answers = v.get("toolUseResult").and_then(|r| r.get("answers"));
    if let Some(answers) = answers.and_then(Value::as_object) {
        let result = &v["toolUseResult"];
        let asked = result["questions"].as_array().into_iter().flatten();
        // In the order asked, each once.
        let mut said: Vec<(String, String)> = Vec::new();
        for q in asked
            .filter_map(|q| q["question"].as_str())
            .chain(answers.keys().map(String::as_str))
        {
            let text = printable;
            let Some(a) = answers
                .get(q)
                .filter(|_| !said.iter().any(|s| s.0 == text(q)))
            else {
                continue;
            };
            let mut answer = a.as_str().map_or_else(|| a.to_string(), str::to_owned);
            if let Some(notes) = result["annotations"][q]["notes"].as_str() {
                answer += &format!("\n{notes}");
            }
            said.push((text(q), text(&answer)));
        }
        if !said.is_empty() {
            out.push(Said::Answers(said));
        }
        return;
    }
    for block in content.and_then(Value::as_array).into_iter().flatten() {
        if block["type"] == "tool_result" && block["is_error"] == true {
            let (text, image) = text_of(block.get("content"));
            // Claude's own wording of a refusal, their words after it.
            let theirs = text
                .starts_with("The user doesn't want to")
                .then(|| text.split_once("the user said:"))
                .flatten();
            if let Some((_, said)) = theirs {
                let text = printable(said);
                out.push(Said::Person { text, image });
            }
        }
    }
}

/// One incoming text: whose it is and what it says; None for Claude's own bookkeeping
/// (hooks, reminders, the commands that work it).
fn incoming(text: &str, image: bool, origin: Option<&Value>, meta: bool) -> Option<Said> {
    let whole = |s: &str| printable(s);
    let t = text.trim_start();
    let tag = |name: &str| -> Option<&str> {
        let start = t.find(&format!("<{name}>"))? + name.len() + 2;
        let rest = &t[start..];
        // (A report may quote its own closing tag: to the last one.)
        Some(&rest[..rest.rfind(&format!("</{name}>")).unwrap_or(rest.len())])
    };
    if t.starts_with("<task-notification") {
        let first = |name| {
            tag(name)
                .map(|s| clean_to(s, false, 400))
                .unwrap_or_default()
        };
        let result = tag("result").or(tag("event")).unwrap_or("");
        let mut summary = first("summary");
        if summary.is_empty() && result.is_empty() {
            let body = t.trim_start_matches("<task-notification>");
            summary = one_line(
                body.trim_end().trim_end_matches("</task-notification>"),
                200,
            );
        }
        return Some(Said::Report {
            task: first("task-id"),
            output: tag("output-file")
                .map(|s| clean_to(s, false, 400))
                .filter(|s| !s.is_empty() && !summary.starts_with("Agent ")),
            summary,
            result: whole(result),
        });
    }
    // (A person may quote either tag inside their own words.)
    let sent = |tag: &str| (meta && t.starts_with("Another Claude session")) || t.starts_with(tag);
    if sent("<cross-session-message") {
        if let Some((from, text)) = peer_message_to(t, usize::MAX) {
            let from = format!("the session {from}");
            return Some(Said::Message { from, text });
        }
    }
    if let Some(at) = t.find("<agent-message").filter(|_| sent("<agent-message")) {
        let body = t[at..].split_once('>')?.1;
        let body = &body[..body.rfind("</agent-message>").unwrap_or(body.len())];
        let from = origin.and_then(|o| o.get("name")).and_then(Value::as_str);
        return Some(Said::Message {
            from: format!(
                "the helper {}",
                clean_to(from.unwrap_or("(unnamed)"), false, 80)
            ),
            text: whole(body),
        });
    }
    let kind = origin.and_then(|o| o.get("kind")).and_then(Value::as_str);
    if kind.is_some_and(|k| k != "human") {
        return Some(Said::Unread);
    }
    if meta {
        let own = OWN_META.iter().any(|b| t.starts_with(b));
        let (by, text) = match t.strip_prefix("Stop hook feedback:") {
            Some(said) => ("Shown to it by a hook (Stop)", said),
            None => ("Not typed by anyone (a schedule, or Claude Code itself)", t),
        };
        let text = whole(text);
        return (!own && !bookkeeping(t) && !text.is_empty()).then(|| Said::Given {
            by: by.into(),
            text,
            brief: false,
        });
    }
    if let Some(c) = claude_command_to(t, usize::MAX) {
        return (!own_command(&c)).then_some(Said::Person { text: c, image });
    }
    if t.starts_with("[Request interrupted") {
        return Some(Said::Interrupted);
    }
    if let Some(c) = tag("bash-input").filter(|_| t.starts_with("<bash-input>")) {
        let text = format!("! {}", whole(c));
        return Some(Said::Person { text, image });
    }
    if bookkeeping(t) || t.starts_with("<bash-std") {
        return image.then(|| Said::Person {
            text: String::new(),
            image,
        });
    }
    let text = whole(t);
    Some(Said::Person { text, image })
}

/// `<cross-session-message from-name="X" …>body</cross-session-message>` as `(from X) body`.
fn peer_message(s: &str) -> Option<String> {
    let (from, body) = peer_message_to(s, TEXT_MAX)?;
    Some(clean(&format!("(from {from}) {body}"), true))
}
fn peer_message_to(s: &str, max: usize) -> Option<(String, String)> {
    let start = s.find("<cross-session-message")?;
    let rest = &s[start..];
    let open_end = rest.find('>')?;
    let tag = &rest[..open_end];
    let body = &rest[open_end + 1..];
    let body = body
        .split("</cross-session-message>")
        .next()
        .unwrap_or(body);
    let from = tag
        .split("from-name=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap_or("another session");
    Some((clean(from, false), clean_to(body, true, max)))
}

/// A slash command Claude logged (`<command-name>/goal</command-name>…<command-args>x
/// </command-args>`, Claude Code 2.1.353) as `/goal x`: what was typed, so a typed
/// command can be found in the log like a prompt.
fn claude_command(s: &str) -> Option<String> {
    claude_command_to(s, TEXT_MAX)
}
fn claude_command_to(s: &str, max: usize) -> Option<String> {
    let t = s.trim_start();
    if !(t.starts_with("<command-name>") || t.starts_with("<command-message>")) {
        return None;
    }
    let tag = |name: &str| {
        let open = format!("<{name}>");
        let start = t.find(&open)? + open.len();
        let end = t[start..].find(&format!("</{name}>"))?;
        Some(t[start..start + end].trim())
    };
    let name = tag("command-name")?;
    let name = if name.starts_with('/') {
        name.to_owned()
    } else {
        format!("/{name}")
    };
    let line = match tag("command-args").filter(|a| !a.is_empty()) {
        Some(args) => format!("{name} {args}"),
        None => name,
    };
    Some(clean_to(&line, true, max))
}

/// Text Claude logs as a user's that nobody typed: command echoes, reminders.
fn bookkeeping(t: &str) -> bool {
    t.is_empty()
        || t.starts_with("<command-")
        || t.starts_with("<local-command")
        || t.starts_with("<system-reminder>")
        || t.starts_with("Caveat: The messages below were generated by the user while running")
}

/// A user message that is a person's (or orchestrator's) prompt, not Claude's own
/// bookkeeping (command echoes, reminders, interrupt notes).
fn claude_prompt(s: &str) -> Option<String> {
    let t = s.trim_start();
    if bookkeeping(t) {
        return None;
    }
    if t.starts_with("[Request interrupted") {
        return Some("(interrupted)".into());
    }
    Some(clean(s, true))
}

fn codex_line(v: &Value, out: &mut Vec<Entry>) {
    if v.get("type").and_then(Value::as_str) != Some("response_item") {
        return;
    }
    let at = at(v);
    let Some(p) = v.get("payload") else {
        return;
    };
    let entry = |kind, text: String| Entry {
        at: at.clone(),
        kind,
        text,
        ..Default::default()
    };
    let call = || p.get("call_id").and_then(Value::as_str).map(str::to_owned);
    match p.get("type").and_then(Value::as_str) {
        Some("message") => {
            let text: Vec<&str> = p
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| c.get("text").and_then(Value::as_str))
                .collect();
            let text = text.join("\n");
            match p.get("role").and_then(Value::as_str) {
                Some("assistant") => {
                    let t = clean(&text, true);
                    if !t.is_empty() {
                        out.push(entry("said", t));
                    }
                }
                // Injected context (`<environment_context>`, instructions) is not a prompt.
                Some("user") if !text.trim_start().starts_with('<') && !text.trim().is_empty() => {
                    out.push(entry("prompt", clean(&text, true)));
                }
                _ => {}
            }
        }
        Some("function_call" | "custom_tool_call" | "local_shell_call") => {
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("local_shell");
            let input = match p.get("arguments").or(p.get("input")).or(p.get("action")) {
                Some(Value::String(s)) => {
                    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
                }
                Some(v) => v.clone(),
                None => Value::Null,
            };
            let text = match &input {
                Value::String(s) if name == "apply_patch" => patch_files(s),
                Value::String(s) => clean(s, false),
                v => tool_summary(name, v),
            };
            out.push(Entry {
                tool: Some(clean(name, false)),
                call: call(),
                ..entry("tool", text)
            });
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            let (text, ok) = codex_output(p.get("output").unwrap_or(&Value::Null));
            out.push(Entry {
                ok,
                call: call(),
                ..entry("result", result_text(&text))
            });
        }
        _ => {}
    }
}

/// The files an apply_patch touches.
fn patch_files(patch: &str) -> String {
    let files: Vec<&str> = patch
        .lines()
        .filter_map(|l| {
            l.strip_prefix("*** Update File: ")
                .or(l.strip_prefix("*** Add File: "))
                .or(l.strip_prefix("*** Delete File: "))
        })
        .collect();
    clean(&files.join(", "), false)
}

/// A Codex tool output's text and, when it says, whether it succeeded.
fn codex_output(output: &Value) -> (String, Option<bool>) {
    let parsed;
    let output = match output {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v @ Value::Object(_)) => {
                parsed = v;
                &parsed
            }
            _ => return (s.clone(), exit_code(s).map(|c| c == 0)),
        },
        v => v,
    };
    let text = output
        .get("output")
        .or(output.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let code = output
        .get("metadata")
        .and_then(|m| m.get("exit_code"))
        .and_then(Value::as_i64)
        .or_else(|| exit_code(&text));
    let ok = code
        .map(|c| c == 0)
        .or(output.get("success").and_then(Value::as_bool));
    (text, ok)
}
fn exit_code(s: &str) -> Option<i64> {
    s.lines().take(4).find_map(|l| {
        let l = l.trim();
        l.strip_prefix("Exit code: ")
            .or(l.strip_prefix("Process exited with code "))
            .and_then(|n| n.trim().parse().ok())
    })
}

/// Seconds since the epoch of an RFC 3339 UTC timestamp (`2026-12-16T12:34:56.789Z`).
pub fn epoch(ts: &str) -> Option<u64> {
    let b = ts.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| ts.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, s) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let rest = &ts[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest {
        "Z" | "z" => 0,
        r if r.len() == 6 && (r.starts_with('+') || r.starts_with('-')) => {
            let sign = if r.starts_with('-') { -1 } else { 1 };
            sign * (r[1..3].parse::<i64>().ok()? * 3600 + r[4..6].parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + h * 3600 + mi * 60 + s - offset).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b5c2f8e-4a51-4f5a-9d0e-1c2d3e4f5a6b";

    fn ask(id: &str, question: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"AskUserQuestion","input":{{"questions":[{{"question":"{question}","header":"H","multiSelect":false,"options":[{{"label":"A","description":"a"}}]}}]}}}}]}}}}"#
        )
    }
    fn result(id: &str) -> String {
        format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":"The user answered"}}]}}}}"#
        )
    }

    fn answered(bytes: &[u8]) -> Option<String> {
        claude_asks(bytes).answered().map(str::to_owned)
    }

    #[test]
    fn the_newest_answered_ask_is_the_last_call_with_a_result() {
        let lines = |l: &[String]| l.join("\n").into_bytes();
        assert_eq!(
            answered(&lines(&[ask("q1", "First?"), result("q1")])).as_deref(),
            Some("q1")
        );
        // A later call without a result answers nothing new; a newer answered one wins.
        let open = lines(&[ask("q1", "A?"), result("q1"), ask("q2", "B?")]);
        assert_eq!(answered(&open).as_deref(), Some("q1"));
        let both = lines(&[ask("q1", "A?"), result("q1"), ask("q2", "B?"), result("q2")]);
        assert_eq!(answered(&both).as_deref(), Some("q2"));
        // Other tools, sidechains (a subagent's calls), malformed and cut lines are
        // left out; a result for another call answers nothing.
        let sidechain = ask("s1", "Sub?").replacen('{', r#"{"isSidechain":true,"#, 1);
        let other = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b1","name":"Bash","input":{}}]}}"#;
        let noise = lines(&[
            ask("q3", "Third?"),
            sidechain,
            result("s1"),
            other.into(),
            "{not json".into(),
            result("b1"),
            r#"{"type":"user","message":{"content":"plain"}}"#.into(),
            ask("q4", "Cut?")[..40].to_string(),
        ]);
        assert_eq!(answered(&noise), None);
        // A call id past the cap is not an id.
        let long = "x".repeat(200);
        assert_eq!(answered(&lines(&[ask(&long, "Q?"), result(&long)])), None);
    }

    #[test]
    fn a_rejected_ask_is_told_from_an_answered_one() {
        // As 2.1.353 writes an Esc: the result carries is_error.
        let rejected =
            result("q1").replacen(r#""tool_use_id""#, r#""is_error":true,"tool_use_id""#, 1);
        let a =
            claude_asks(format!("{}\n{rejected}\n{}", ask("q1", "A?"), result("b1")).as_bytes());
        assert_eq!(a.calls, ["q1"]);
        assert_eq!(
            a.results,
            [("q1".to_string(), true), ("b1".to_string(), false)]
        );
        assert_eq!(a.answered(), Some("q1"));
    }

    #[test]
    fn lines_from_reads_only_whole_lines_within_the_bound() {
        let dir = std::env::temp_dir().join(format!("cx-tail-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.jsonl");
        fs::write(&path, b"{\"a\":1}\n{\"b\":2}\n{\"partial").unwrap();
        let (bytes, end) = lines_from(&path, None).unwrap();
        assert_eq!(
            (bytes.as_slice(), end),
            (&b"{\"a\":1}\n{\"b\":2}\n"[..], 16)
        );
        // From an offset: only what came after; past the end: the tail again.
        assert_eq!(lines_from(&path, Some(8)).unwrap().0, b"{\"b\":2}\n");
        assert_eq!(lines_from(&path, Some(999)).unwrap().0, bytes);
        // Larger than the bound: the cut first line is dropped, the rest kept.
        let mut big = vec![b'x'; TAIL as usize];
        big.extend_from_slice(b"\n{\"c\":3}\n");
        fs::write(&path, &big).unwrap();
        assert_eq!(lines_from(&path, None).unwrap().0, b"{\"c\":3}\n");
        // A bound that falls exactly on a line start keeps that whole line.
        let mut exact = b"{\"z\":0}\n".to_vec();
        exact.extend(vec![b'y'; TAIL as usize - 1]);
        exact.push(b'\n');
        fs::write(&path, &exact).unwrap();
        assert_eq!(lines_from(&path, None).unwrap().0.len(), TAIL as usize);
        fs::remove_dir_all(&dir).unwrap();
    }

    fn claude_log() -> String {
        [
            r#"{"type":"user","timestamp":"2026-12-16T10:00:00.000Z","message":{"role":"user","content":"Run the tests"}}"#,
            r#"{"type":"user","isMeta":true,"timestamp":"2026-12-16T10:00:00.000Z","message":{"role":"user","content":"meta"}}"#,
            r#"{"type":"assistant","timestamp":"2026-12-16T10:00:01.000Z","message":{"content":[{"type":"thinking","thinking":"secret plan"},{"type":"text","text":"On it.\u001b[31m"}]}}"#,
            r#"{"type":"assistant","timestamp":"2026-12-16T10:00:02.000Z","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test","description":"tests"}}]}}"#,
            r#"{"type":"user","timestamp":"2026-12-16T10:00:09.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"compiling\nerror[E0425]\nmore\nfailed: 1"}]}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent noise"}]}}"#,
            r#"{"type":"assistant","timestamp":"2026-12-16T10:00:10.000Z","message":{"content":[{"type":"tool_use","id":"t2","name":"Edit","input":{"file_path":"/r/src/a.rs","old_string":"x","new_string":"y"}}]}}"#,
        ]
        .join("\n")
            + "\n"
    }

    #[test]
    fn claude_digest_pairs_calls_and_leaves_out_thinking_meta_and_sidechains() {
        let d = digest_lines("claude", claude_log().as_bytes(), 50);
        let kinds: Vec<&str> = d.entries.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["prompt", "said", "tool", "result", "tool"]);
        assert_eq!(d.entries[1].text, "On it.[31m");
        assert!(!d.entries.iter().any(|e| e.text.contains("secret")));
        assert!(!d.entries.iter().any(|e| e.text.contains("noise")));
        let bash = &d.entries[2];
        assert_eq!(
            (bash.tool.as_deref(), bash.text.as_str()),
            (Some("Bash"), "cargo test")
        );
        assert!(!bash.pending, "answered by t1's result");
        let result = &d.entries[3];
        assert_eq!(result.ok, Some(false));
        assert_eq!(result.tool.as_deref(), Some("Bash"));
        assert_eq!(result.text, "compiling\n… 4 lines …\nfailed: 1");
        let edit = &d.entries[4];
        assert!(edit.pending, "no result written yet: still running");
        assert_eq!(edit.text, "/r/src/a.rs");
        assert_eq!(d.last_said.as_deref(), Some("On it.[31m"));
    }

    /// A slash command is logged as Claude's bookkeeping: it shows as what was typed
    /// (`/goal x`), a command, never as a prompt; its output and caveat not at all.
    #[test]
    fn a_slash_command_is_a_command_entry_with_its_arguments() {
        let log = [
            r#"{"type":"user","isMeta":true,"message":{"content":"<local-command-caveat>Caveat: ...</local-command-caveat>"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/goal</command-name>\n            <command-message>goal</command-message>\n            <command-args>Continue from the handoff at /h.md. Done when x.</command-args>"}}"#,
            r#"{"type":"user","message":{"content":"<local-command-stdout>Goal set: Continue</local-command-stdout>"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>\n            <command-message>clear</command-message>\n            <command-args></command-args>"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"<command-message>compact</command-message>\n<command-name>compact</command-name>"}]}}"#,
            r#"{"type":"user","message":{"content":"Please run <command-name>/x</command-name>"}}"#,
        ]
        .join("\n");
        let d = digest_lines("claude", log.as_bytes(), 10);
        let got: Vec<(&str, &str)> = d
            .entries
            .iter()
            .map(|e| (e.kind, e.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "command",
                    "/goal Continue from the handoff at /h.md. Done when x."
                ),
                ("command", "/clear"),
                ("command", "/compact"),
                ("prompt", "Please run <command-name>/x</command-name>"),
            ]
        );
    }

    #[test]
    fn a_message_from_another_session_is_a_prompt_with_its_sender() {
        let line = r#"{"type":"user","isMeta":true,"message":{"content":"Another Claude session sent a message:\n<cross-session-message from=\"uds:/run/x.sock\" from-name=\"orchestrator\" from-mode=\"bypass\">\nCheck the tests\n</cross-session-message>"}}"#;
        let d = digest_lines("claude", line.as_bytes(), 10);
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].kind, "prompt");
        assert_eq!(d.entries[0].text, "(from orchestrator) Check the tests");
    }

    /// What came into a log after a handoff: as Claude 2.1.35x writes each kind (a message
    /// typed while a turn ran, a report and a helper's message come as attachments too).
    #[test]
    fn later_reads_what_came_in_and_leaves_out_the_noise() {
        let user = |rest: &str| format!(r#"{{"type":"user","timestamp":"T",{rest}}}"#);
        let queued = |origin: &str, prompt: &str| {
            format!(
                r#"{{"type":"attachment","timestamp":"T","attachment":{{"type":"queued_command","prompt":{prompt},"origin":{{{origin}}}}}}}"#
            )
        };
        let attached = |rest: &str| {
            format!(r#"{{"type":"attachment","timestamp":"T","attachment":{{{rest}}}}}"#)
        };
        let given = |by: &str, text: &str, brief| {
            Some(Said::Given {
                by: by.into(),
                text: text.into(),
                brief,
            })
        };
        let human = r#""kind":"human""#;
        let note = |id: &str, summary: &str, rest: &str| {
            format!(
                "<task-notification>\\n<task-id>{id}</task-id>\\n<output-file>/t/{id}.output</output-file>\\n<status>completed</status>\\n<summary>{summary}</summary>\\n{rest}</task-notification>"
            )
        };
        let person = |text: &str| Said::Person {
            text: text.into(),
            image: false,
        };
        let long = "x".repeat(TEXT_MAX * 3);
        let cases: Vec<(String, Option<Said>)> = vec![
            (user(r#""message":{"content":"before"}"#), None),
            (
                user(&format!(r#""message":{{"content":"go\non {long}"}}"#)),
                Some(person(&format!("go\non {long}"))),
            ),
            (
                queued(human, r#""typed while it ran""#),
                Some(person("typed while it ran")),
            ),
            (
                queued(human, r#"[{"type":"text","text":"look"},{"type":"image","source":{}}]"#),
                Some(Said::Person {
                    text: "look".into(),
                    image: true,
                }),
            ),
            (
                user(r#""message":{"content":[{"type":"tool_result","tool_use_id":"q","content":"x"}]},"toolUseResult":{"questions":[{"question":"B?"},{"question":"A?"}],"answers":{"A?":"one","B?":"two"},"annotations":{"A?":{"notes":"but small"}}}"#),
                Some(Said::Answers(vec![
                    ("B?".into(), "two".into()),
                    ("A?".into(), "one\nbut small".into()),
                ])),
            ),
            (
                user(r#""message":{"content":[{"type":"tool_result","is_error":true,"content":"The user doesn't want to proceed with this tool use. To tell you how to proceed, the user said:\nuse uv"}]}"#),
                Some(person("use uv")),
            ),
            (
                user(r#""message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}"#),
                Some(Said::Interrupted),
            ),
            (
                user(r#""message":{"content":"<command-name>/deploy</command-name><command-args>now</command-args>"}"#),
                Some(person("/deploy now")),
            ),
            (
                user(&format!(
                    r#""origin":{{"kind":"task-notification"}},"message":{{"content":"{}"}}"#,
                    note("a1", r#"Agent \"W\" finished"#, "<result>All done.\\nSee x.</result>\\n<usage>9</usage>")
                )),
                Some(Said::Report {
                    task: "a1".into(),
                    summary: "Agent \"W\" finished".into(),
                    result: "All done.\nSee x.".into(),
                    output: None,
                }),
            ),
            (
                queued(
                    r#""kind":"task-notification""#,
                    &format!(r#""{}""#, note("b1", "Background command done", "")),
                ),
                Some(Said::Report {
                    task: "b1".into(),
                    summary: "Background command done".into(),
                    result: String::new(),
                    output: Some("/t/b1.output".into()),
                }),
            ),
            (
                queued(
                    r#""kind":"peer","name":"reviewer""#,
                    r#""<agent-message from=\"a9\">two majors</agent-message>""#,
                ),
                Some(Said::Message {
                    from: "the helper reviewer".into(),
                    text: "two majors".into(),
                }),
            ),
            (
                user(r#""isMeta":true,"message":{"content":"Another Claude session sent a message:\n<cross-session-message from=\"uds:/x\" from-name=\"orch\">\nCheck it\n</cross-session-message>"}"#),
                Some(Said::Message {
                    from: "the session orch".into(),
                    text: "Check it".into(),
                }),
            ),
            (
                r#"{"type":"assistant","timestamp":"T","message":{"content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":"On it."},{"type":"tool_use","id":"t","name":"Bash","input":{}}]}}"#.into(),
                Some(Said::Agent("On it.".into())),
            ),
            // Noise: hooks, reminders, tool results, Claude's own commands, other files.
            (user(r#""message":{"content":"<system-reminder>x</system-reminder>"}"#), None),
            (user(r#""message":{"content":[{"type":"tool_result","content":"output"}]}"#), None),
            (user(r#""message":{"content":[{"type":"tool_result","is_error":true,"content":"exit 1"}]}"#), None),
            (user(r#""message":{"content":"<command-name>/model</command-name><command-args>x</command-args>"}"#), None),
            (user(r#""message":{"content":"<local-command-stdout>x</local-command-stdout>"}"#), None),
            (user(r#""isSidechain":true,"message":{"content":"a helper's own"}"#), None),
            (user(r#""isCompactSummary":true,"message":{"content":"This session is being continued"}"#), None),
            // From a sender it does not know, or a content it cannot read: said so.
            (queued(r#""kind":"cron""#, r#""tick""#), Some(Said::Unread)),
            (user(r#""isMeta":true,"origin":{"kind":"new"},"message":{"content":"x"}"#), Some(Said::Unread)),
            (user(r#""message":{"content":[{"type":"document","source":{}}]}"#), Some(Said::Unread)),
            // Their own words, though they begin like Claude's own caveat.
            (user(r#""message":{"content":"Caveat: only on the lab box"}"#), Some(person("Caveat: only on the lab box"))),
            (user(r#""message":{"content":"Caveat: The messages below were generated by the user while running local commands. DO NOT respond"}"#), None),
            (r#"{"type":"file-history-snapshot"}"#.into(), None),
            // What nobody typed but the agent was given: a hook's text, a schedule's prompt.
            (attached(r#""type":"hook_additional_context","hookEvent":"PostToolUse","hookName":"PostToolUse:Bash","content":["Board answer: blue","and large"]"#), given("Shown to it by a hook (PostToolUse:Bash)", "Board answer: blue\nand large", false)),
            (attached(r#""type":"hook_success","hookEvent":"UserPromptSubmit","hookName":"UserPromptSubmit","content":"Load x"}"#.trim_end_matches('}')), given("Shown to it by a hook (UserPromptSubmit)", "Load x", true)),
            (attached(r#""type":"hook_success","hookEvent":"PostToolUse","hookName":"PostToolUse:Bash","content":"","stdout":"{}""#), None),
            (attached(r#""type":"hook_blocking_error","hookEvent":"PreToolUse","hookName":"PreToolUse:Bash","blockingError":{"blockingError":"ask first"}"#), given("Shown to it by a hook (PreToolUse:Bash)", "ask first", false)),
            (attached(r#""type":"hook_blocking_error","hookEvent":"Stop","hookName":"Stop","blockingError":{"blockingError":"not yet"}"#), None),
            (user(r#""isMeta":true,"message":{"content":"Stop hook feedback:\nnot yet"}"#), given("Shown to it by a hook (Stop)", "not yet", false)),
            (user(r#""isMeta":true,"message":{"content":"Check the printer"}"#), given("Not typed by anyone (a schedule, or Claude Code itself)", "Check the printer", false)),
            (r#"{"type":"system","timestamp":"T","subtype":"agents_killed"}"#.into(), given("All its running helpers were stopped", "", false)),
            (attached(r#""type":"task_status","description":"Count","status":"completed","deltaSummary":"41""#), Some(Said::Report { task: String::new(), summary: "\"Count\" completed".into(), result: "41".into(), output: None })),
            // Of a kind it does not know: said so.
            (attached(r#""type":"selected_lines","content":"x""#), Some(Said::Unread)),
            (r#"{"type":"side-message","timestamp":"T","content":"x"}"#.into(), Some(Said::Unread)),
            (r#"{"type":"system","timestamp":"T","subtype":"new","content":"x"}"#.into(), Some(Said::Unread)),
            // Its own bookkeeping, and what a session's start hooks say (the new one's too).
            (attached(r#""type":"hook_additional_context","hookEvent":"SessionStart","hookName":"SessionStart","content":["x"]"#), None),
            (attached(r#""type":"task_status","description":"Count","status":"running""#), None),
            (attached(r#""type":"silent_turn_reminder","text":"x""#), None),
            (user(r#""isMeta":true,"message":{"content":"Base directory for this skill: /s"}"#), None),
            (r#"{"type":"new-counter","timestamp":"T","n":3}"#.into(), None),
            (r#"{"type":"system","timestamp":"T","subtype":"informational","content":"x"}"#.into(), None),
            (r#"{"type":"queue-operation","timestamp":"T","operation":"enqueue","content":"x"}"#.into(), None),
            ("{not json".into(), Some(Said::Unread)),
            ("\0\0\0".into(), None),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        // A line still being written at the end is not read.
        let log: String = cases.iter().map(|(l, _)| format!("{l}\n")).collect();
        fs::write(
            &path,
            format!("{log}{}", user(r#""message":{"content":"half"#)),
        )
        .unwrap();
        let from = cases[0].0.len() as u64 + 1;
        let (got, cut_off, end) = later(&path, from).unwrap();
        assert!(!cut_off);
        let mut byte = 0;
        let want: Vec<Later> = cases
            .into_iter()
            .filter_map(|(line, what)| {
                let here = byte;
                byte += line.len() as u64 + 1;
                Some(Later {
                    at: line.starts_with(r#"{"type"#).then(|| "T".into()),
                    byte: here,
                    what: what?,
                })
            })
            .collect();
        // As far as it was read: from there on, only what is new.
        assert_eq!(end, byte);
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g, w);
        }
        assert_eq!(got.len(), want.len());
        // The byte is where that line starts, as `tail -c +N` (counted from 1) finds it.
        let all = fs::read(&path).unwrap();
        assert!(all[got[1].byte as usize..].starts_with(br#"{"type":"attachment""#));
        assert_eq!(later(&path, all.len() as u64).unwrap().0, []);
        assert!(later(&path, all.len() as u64 + 1).is_err());
    }

    #[test]
    fn codex_digest_reads_calls_outputs_and_skips_injected_context() {
        let log = [
            r#"{"type":"session_meta","payload":{"id":"x"}}"#,
            r#"{"type":"response_item","timestamp":"2026-12-16T10:00:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"}]}}"#,
            r#"{"type":"response_item","timestamp":"2026-12-16T10:00:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Fix the bug"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"reasoning","summary":[{"text":"hidden"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c1","arguments":"{\"command\":[\"bash\",\"-lc\",\"make test\"]}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"{\"output\":\"ok\\n\",\"metadata\":{\"exit_code\":0}}"}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"c2","input":"*** Begin Patch\n*** Update File: src/x.rs\n@@\n*** End Patch"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c3","output":"Exit code: 2\nWall time: 1s"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}}"#,
        ]
        .join("\n");
        let d = digest_lines("codex", log.as_bytes(), 50);
        let kinds: Vec<&str> = d.entries.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            ["prompt", "tool", "result", "tool", "result", "said"]
        );
        assert_eq!(d.entries[0].text, "Fix the bug");
        assert_eq!(d.entries[1].text, "make test");
        assert_eq!(
            (d.entries[2].ok, d.entries[2].text.as_str()),
            (Some(true), "ok")
        );
        assert_eq!(d.entries[2].tool.as_deref(), Some("shell"));
        assert_eq!(d.entries[3].text, "src/x.rs");
        assert!(d.entries[3].pending);
        assert_eq!(d.entries[4].ok, Some(false));
        assert_eq!(d.last_said.as_deref(), Some("Done."));
        assert!(!d.entries.iter().any(|e| e.text.contains("hidden")));
    }

    #[test]
    fn limits_keep_the_newest_entries_and_bound_text() {
        let mut log = String::new();
        for i in 0..30 {
            log += &format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"m{i}"}}]}}}}"#
            );
            log.push('\n');
        }
        let d = digest_lines("claude", log.as_bytes(), 5);
        assert!(d.truncated);
        assert_eq!(d.entries.len(), 5);
        assert_eq!(d.entries[0].text, "m25");
        let long = "é".repeat(TEXT_MAX);
        let c = clean(&format!("a\u{202e}b{long}"), false);
        assert!(c.starts_with("ab") && c.len() <= TEXT_MAX + '…'.len_utf8());
        assert!(c.ends_with('…'));
    }

    #[test]
    fn the_cursor_returns_only_new_whole_lines_and_says_when_the_conversation_changed() {
        let dir = std::env::temp_dir().join(format!("cx-log-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{ID}.jsonl"));
        let first = r#"{"type":"user","message":{"content":"one"}}"#.to_string() + "\n";
        // A line still being written is not read, nor counted in the cursor.
        fs::write(&path, first.clone() + r#"{"type":"assistant","mess"#).unwrap();
        let d = digest_file(&path, "claude", ID, None, 20).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.cursor, format!("{ID}:{}", first.len()));
        let second = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"two"}]}}"#;
        fs::write(&path, first.clone() + second + "\n").unwrap();
        let next = digest_file(&path, "claude", ID, Some(&d.cursor), 20).unwrap();
        assert_eq!(next.entries.len(), 1);
        assert_eq!(next.entries[0].text, "two");
        assert!(!next.reset);
        // After a /clear the cursor names the old conversation: the new one from its start.
        let other = "11111111-2222-3333-4444-555555555555";
        let fresh = digest_file(&path, "claude", other, Some(&d.cursor), 20).unwrap();
        assert!(fresh.reset);
        assert_eq!(fresh.entries.len(), 2);
        assert!(digest_file(&path, "claude", ID, Some("garbage"), 20).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_is_found_by_its_exact_id_only() {
        let root = std::env::temp_dir().join(format!("cx-find-{}", std::process::id()));
        let a = root.join("projects/-home-a");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join(format!("{ID}.jsonl")), "").unwrap();
        fs::write(a.join("other.jsonl"), "").unwrap();
        let name = format!("{ID}.jsonl");
        let found = find_named(&root.join("projects"), 1, &|f| f == name).unwrap();
        assert_eq!(found, a.join(&name));
        // Two files naming it: refused, not guessed.
        let b = root.join("projects/-home-b");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join(&name), "").unwrap();
        assert!(find_named(&root.join("projects"), 1, &|f| f == name).is_err());
        assert!(locate("claude", "../../etc/passwd").is_err());
        assert!(locate("shell", ID).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn timestamps_parse_to_epoch_seconds() {
        assert_eq!(epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch("2026-12-16T10:00:00.123Z"), Some(1797415200));
        assert_eq!(epoch("2026-12-16T11:00:00+01:00"), Some(1797415200));
        assert_eq!(epoch("yesterday"), None);
    }
}
