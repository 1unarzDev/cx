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
/// [`TAIL`] bytes: (bytes, the offset after them, whether the start was moved up to the
/// bound). A line cut by the bound is left out; a line still being written is read next
/// time.
fn whole_lines(file: &mut File, len: u64, start: u64) -> Result<(Vec<u8>, u64, bool)> {
    let truncated = len - start > TAIL;
    // When cut, read one byte before the bound: a newline there means the first line
    // read is whole.
    let start = if truncated { len - TAIL - 1 } else { start };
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
    let (bytes, end, _) = whole_lines(&mut file, len, start)?;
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
    let (bytes, end, truncated) = whole_lines(&mut file, len, start)?;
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
        if out.len() + c.len_utf8() > TEXT_MAX {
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

/// `<cross-session-message from-name="X" …>body</cross-session-message>` as `(from X) body`.
fn peer_message(s: &str) -> Option<String> {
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
    Some(clean(&format!("(from {from}) {}", body.trim()), true))
}

/// A slash command Claude logged (`<command-name>/goal</command-name>…<command-args>x
/// </command-args>`, Claude Code 2.1.353) as `/goal x`: what was typed, so a typed
/// command can be found in the log like a prompt.
fn claude_command(s: &str) -> Option<String> {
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
    Some(clean(&line, true))
}

/// A user message that is a person's (or orchestrator's) prompt, not Claude's own
/// bookkeeping (command echoes, reminders, interrupt notes).
fn claude_prompt(s: &str) -> Option<String> {
    let t = s.trim_start();
    if t.is_empty()
        || t.starts_with("<command-")
        || t.starts_with("<local-command")
        || t.starts_with("<system-reminder>")
        || t.starts_with("Caveat:")
    {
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
