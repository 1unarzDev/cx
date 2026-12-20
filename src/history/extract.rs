//! Per-provider extractors: stream one transcript (from a byte offset, so a growing
//! file is read once) into a [`Record`] of signals. Only what the agent did or the user
//! typed becomes search text; system prompts, injected skill/CLAUDE.md text, hook output,
//! attachments and tool-result bodies never do (they are where every session says
//! "orca"). Lines are read with a bounded buffer: a line over [`LINE_MAX`] is skipped
//! after its prefix is classified, so a 200 MB transcript costs memory for one line.
use super::{clean, Artifact, Question, Record};
use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, Read};

/// The largest line parsed as JSON; longer ones are classified by their prefix only.
pub(super) const LINE_MAX: usize = 8 << 20;
const PREFIX: usize = 320;
const QUESTIONS_MAX: usize = 24;
const ARTIFACTS_MAX: usize = 16;
const DOMAINS_MAX: usize = 24;
const ACTIONS_MAX: usize = 16;
const FILES_TRACKED: usize = 64;
const PENDING_MAX: usize = 32;
const HANDOFFS_MAX: usize = 8;

/// Which tool result a record still waits for.
pub(super) const WAIT_QUESTION: u8 = 1;
pub(super) const WAIT_ARTIFACT: u8 = 2;

/// Read the complete lines of `r` (positioned at `offset`), calling `f(line, too_long)`
/// for each; a too-long line arrives as its first bytes only. `stop` is asked after
/// each line. Returns the offset after the last complete line: an unterminated tail (a
/// transcript being written) is left for the next pass.
pub(super) fn lines<R: Read>(
    r: R,
    offset: u64,
    mut f: impl FnMut(&[u8], bool),
    mut stop: impl FnMut() -> bool,
) -> std::io::Result<u64> {
    let mut r = std::io::BufReader::with_capacity(256 << 10, r);
    let mut pos = offset;
    let mut done_at = offset;
    let mut line: Vec<u8> = Vec::with_capacity(64 << 10);
    let mut long = false;
    loop {
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            return Ok(done_at);
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let chunk = &buf[..newline.unwrap_or(buf.len())];
        if !long {
            if line.len() + chunk.len() <= LINE_MAX {
                line.extend_from_slice(chunk);
            } else {
                line.truncate(PREFIX);
                let keep = PREFIX.saturating_sub(line.len()).min(chunk.len());
                line.extend_from_slice(&chunk[..keep]);
                long = true;
            }
        }
        let consumed = newline.map_or(buf.len(), |i| i + 1);
        r.consume(consumed);
        pos += consumed as u64;
        if newline.is_some() {
            done_at = pos;
            if !line.is_empty() {
                f(&line, long);
            }
            line.clear();
            long = false;
            if stop() {
                return Ok(done_at);
            }
        }
    }
}

/// A string field that tolerates any JSON value (anything but a string reads as none),
/// so one odd record never fails the line it is in.
#[derive(Default, Debug)]
pub(super) struct LStr(pub Option<String>);
impl<'de> Deserialize<'de> for LStr {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = LStr;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any value")
            }
            fn visit_str<E>(self, v: &str) -> Result<LStr, E> {
                Ok(LStr(Some(v.to_owned())))
            }
            fn visit_string<E>(self, v: String) -> Result<LStr, E> {
                Ok(LStr(Some(v)))
            }
            fn visit_bool<E>(self, _: bool) -> Result<LStr, E> {
                Ok(LStr(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<LStr, E> {
                Ok(LStr(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<LStr, E> {
                Ok(LStr(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<LStr, E> {
                Ok(LStr(None))
            }
            fn visit_unit<E>(self) -> Result<LStr, E> {
                Ok(LStr(None))
            }
            fn visit_none<E>(self) -> Result<LStr, E> {
                Ok(LStr(None))
            }
            fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<LStr, D::Error> {
                d.deserialize_any(V)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<LStr, A::Error> {
                while a.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(LStr(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<LStr, A::Error> {
                while a
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(LStr(None))
            }
        }
        d.deserialize_any(V)
    }
}
impl LStr {
    fn get(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

/// `true` only for a JSON `true`.
#[derive(Default, Debug)]
pub(super) struct LBool(pub bool);
impl<'de> Deserialize<'de> for LBool {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(LBool(matches!(Value::deserialize(d)?, Value::Bool(true))))
    }
}

/// The record's `type` as cheaply as possible: the first key of most Claude records
/// (`{"type":"api-request-blob",...`) and of Codex's second (`"type":"event_msg"`).
fn leading_type(line: &[u8]) -> Option<&str> {
    let rest = line.strip_prefix(br#"{"type":""#)?;
    let end = rest.iter().take(48).position(|&b| b == b'"')?;
    std::str::from_utf8(&rest[..end]).ok()
}
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
/// The value of `"key":"…"` in the first bytes of a line.
fn prefix_value<'a>(line: &'a [u8], key: &[u8]) -> Option<&'a str> {
    let head = &line[..line.len().min(PREFIX)];
    let at = find(head, key)? + key.len();
    let rest = &line[at..];
    let end = rest.iter().take(128).position(|&b| b == b'"')?;
    std::str::from_utf8(&rest[..end]).ok()
}

/// ISO-8601 UTC (`2026-12-16T23:29:35.829Z`, an offset is ignored) as Unix seconds.
pub(super) fn iso_secs(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    Some(days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss)
}
pub(super) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ------------------------------------------------------------------ shared signals

/// Common TLDs: a dotted word counts as a domain only when it ends in one, so file
/// names (`scene.html`, `main.rs`) never do.
const TLDS: &[&str] = &[
    "com", "dev", "io", "ai", "org", "net", "app", "co", "me", "gg", "xyz", "cloud", "site",
    "page", "tech", "info", "us", "uk", "de", "edu", "gov", "so", "workers", "live", "studio",
    "art", "space",
];
/// Domains in a command or URL text (lowercase, capped), in order of appearance.
pub(super) fn domains(text: &str, out: &mut Vec<String>) {
    for raw in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-')) {
        if out.len() >= DOMAINS_MAX {
            return;
        }
        let w = raw
            .trim_matches(|c| c == '.' || c == '-')
            .to_ascii_lowercase();
        let labels: Vec<&str> = w.split('.').collect();
        if labels.len() < 2
            || w.len() > 80
            || labels.iter().any(|l| l.is_empty())
            || !TLDS.contains(labels.last().unwrap())
            || !labels[0].chars().any(|c| c.is_ascii_alphabetic())
        {
            continue;
        }
        if !out.contains(&w) {
            out.push(w);
        }
    }
}
/// The host of an http(s) URL (only the host is kept: paths can hold tokens).
pub(super) fn url_host(text: &str) -> Option<String> {
    let at = text.find("https://").or_else(|| text.find("http://"))?;
    let rest = &text[at..];
    let rest = &rest[rest.find("//")? + 2..];
    let host: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    (host.contains('.') && host.len() <= 80).then(|| host.to_ascii_lowercase())
}
/// The deploying invocation a command runs, as its program and subcommand
/// (`wrangler deploy`): a program that puts something online, invoked to do so. A word
/// only in the arguments (`grep -r deploy .`, `sed 's/x/publish/'`) is none; arguments
/// and `VAR=` assignments are never kept (they can carry tokens).
pub(super) fn deploy_invocation(cmd: &str) -> Option<String> {
    const RUNNERS: &[&str] = &[
        "npx", "bunx", "pnpx", "sudo", "exec", "time", "command", "timeout",
    ];
    for part in cmd.split(['&', ';', '|', '\n', '(', ')']) {
        let mut words = part
            .split_whitespace()
            .skip_while(|w| w.contains('='))
            // Runners, their flags and a timeout's duration.
            .skip_while(|w| {
                RUNNERS.contains(w) || w.starts_with('-') || w.bytes().all(|b| b.is_ascii_digit())
            });
        let plain = |w: &str| {
            w.len() <= 40
                && w.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./@".contains(&b))
        };
        let Some(program) = words.next().filter(|w| plain(w)) else {
            continue;
        };
        // `wrangler@4` is wrangler; a path is its file name.
        let program = program.rsplit('/').next().unwrap_or(program);
        let program = program.split('@').next().unwrap_or(program);
        let sub = words.next().filter(|w| plain(w)).unwrap_or("");
        let deploys = match program {
            "wrangler" => matches!(sub, "deploy" | "publish" | "pages" | "versions"),
            "vercel" => matches!(sub, "" | "deploy" | "--prod"),
            "netlify" | "firebase" | "fly" | "flyctl" | "railway" => sub == "deploy",
            "npm" | "pnpm" | "yarn" | "cargo" | "twine" | "gem" => sub == "publish",
            "docker" | "podman" => sub == "push",
            "gh" => {
                sub == "release"
                    && words
                        .next()
                        .is_some_and(|w| matches!(w, "create" | "upload"))
            }
            p => p.ends_with("deploy.sh") || p.ends_with("publish.sh"),
        };
        if deploys {
            return Some(match sub {
                "" => program.to_owned(),
                s if s.starts_with('-') => program.to_owned(),
                s => format!("{program} {s}"),
            });
        }
    }
    None
}
/// A command without the bodies of its heredocs (a document it writes that mentions
/// a host or a deploy is not one), keeping what runs after them.
fn without_heredocs(cmd: &str) -> String {
    let mut parts = cmd.split("<<");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for rest in parts {
        let (first, body) = rest.split_once('\n').unwrap_or((rest, ""));
        let tag: String = first
            .trim_start_matches('-')
            .trim()
            .chars()
            .take_while(|c| !c.is_whitespace() && !";&|".contains(*c))
            .filter(|c| *c != '\'' && *c != '"')
            .collect();
        // The rest of the heredoc's own line runs; its body ends at the tag line.
        out.push_str(
            first
                .get(first.find(char::is_whitespace).unwrap_or(first.len())..)
                .unwrap_or(""),
        );
        out.push('\n');
        if let Some((_, after)) = body
            .split_once(&format!("\n{tag}\n"))
            .or_else(|| body.strip_prefix(&format!("{tag}\n")).map(|a| ("", a)))
        {
            out.push_str(after);
        }
    }
    out
}
/// A shell command and its description: domains always; when the command itself
/// deploys or publishes, an action (its description, else its program and subcommand).
fn command(r: &mut Record, cmd: &str, description: Option<&str>) {
    // What the command runs, not the heredocs it writes.
    let runs = without_heredocs(cmd);
    let mut cut = runs.len().min(4096);
    while !runs.is_char_boundary(cut) {
        cut -= 1;
    }
    let head = &runs[..cut];
    domains(head, &mut r.domains);
    if let Some(d) = description {
        domains(d, &mut r.domains);
    }
    if r.actions.len() >= ACTIONS_MAX {
        return;
    }
    let Some(program) = deploy_invocation(head) else {
        return;
    };
    let shown = description.map(str::to_owned).unwrap_or(program);
    if let Some(s) = Some(clean(&shown, 160)).filter(|s| !s.is_empty()) {
        if !r.actions.contains(&s) {
            r.actions.push(s);
        }
    }
}
fn wrote(r: &mut Record, path: &str) {
    let path = clean(path, 240);
    if path.is_empty() {
        return;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("handoff")
        && lower.ends_with(".md")
        && r.handoffs_written.len() < HANDOFFS_MAX
        && !r.handoffs_written.contains(&path)
    {
        r.handoffs_written.push(path.clone());
    }
    if let Some(e) = r.file_counts.iter_mut().find(|e| e.0 == path) {
        e.1 += 1;
    } else if r.file_counts.len() < FILES_TRACKED {
        r.file_counts.push((path, 1));
    }
}
fn wait(r: &mut Record, id: &str, kind: u8, index: usize) {
    if r.pending.len() >= PENDING_MAX {
        r.pending.remove(0);
    }
    r.pending.push((id.to_owned(), kind, index as u32));
}
fn take_wait(r: &mut Record, id: &str) -> Option<(u8, usize)> {
    let i = r.pending.iter().position(|p| p.0 == id)?;
    let (_, kind, index) = r.pending.remove(i);
    Some((kind, index as usize))
}
fn waits_for(r: &Record, id: &str) -> bool {
    r.pending.iter().any(|p| p.0 == id)
}
/// A human message: counts a turn, and the first one is the session's ask.
fn human(r: &mut Record, text: &str, at: i64) {
    let t = text.trim();
    if t.is_empty() {
        return;
    }
    r.human_turns += 1;
    if r.first_ask.is_empty() {
        r.first_ask = clean(t, 400);
        r.handoff = handoff_path(t);
    } else if r.asks.len() < 6 {
        // A few later asks (short) also say what the session was for.
        let s = clean(t, 200);
        if !r.asks.contains(&s) {
            r.asks.push(s);
        }
    }
    let _ = at;
}
/// The handoff a first prompt points at (`Read and execute /tmp/x-handoff.md`): a
/// short prompt naming an absolute or `~/` Markdown path.
pub(super) fn handoff_path(text: &str) -> Option<String> {
    if text.len() > 600 {
        return None;
    }
    text.split(|c: char| {
        c.is_whitespace() || c == '`' || c == '"' || c == '\'' || c == '(' || c == ')'
    })
    .map(|w| w.trim_end_matches(['.', ',', ':', ';']))
    .find(|w| (w.starts_with('/') || w.starts_with("~/")) && w.ends_with(".md") && w.len() < 240)
    .map(|w| clean(w, 240))
}
fn question(r: &mut Record, input: &Value, at: i64) -> Option<usize> {
    let qs = input.get("questions")?.as_array()?;
    if r.questions.len() >= QUESTIONS_MAX {
        return None;
    }
    let mut q = Question {
        at,
        ..Default::default()
    };
    for (i, item) in qs.iter().take(4).enumerate() {
        let s = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or_default();
        if i > 0 {
            q.header.push_str(" / ");
            q.text.push_str(" · ");
        }
        q.header.push_str(&clean(s("header"), 40));
        q.text.push_str(&clean(s("question"), 300));
        let options: Vec<String> = item
            .get("options")
            .and_then(Value::as_array)
            .map(|o| {
                o.iter()
                    .take(6)
                    .filter_map(|o| o.get("label").and_then(Value::as_str))
                    .map(|l| clean(l, 40))
                    .collect()
            })
            .unwrap_or_default();
        if !options.is_empty() {
            q.options.push_str(&options.join(" | "));
            q.options.push(' ');
        }
    }
    q.header = clean(&q.header, 120);
    q.text = clean(&q.text, 600);
    q.options = clean(&q.options, 200);
    r.questions.push(q);
    Some(r.questions.len() - 1)
}
fn answers(r: &mut Record, index: usize, value: &Value) {
    let Some(q) = r.questions.get_mut(index) else {
        return;
    };
    let text = match value.get("answers") {
        Some(Value::Object(m)) => m
            .values()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" · "),
        Some(Value::String(s)) => s.clone(),
        _ => return,
    };
    q.answer = clean(&text, 200);
}

// ------------------------------------------------------------------ Claude

#[derive(Deserialize, Default)]
struct CLine {
    #[serde(rename = "type", default)]
    kind: LStr,
    #[serde(default)]
    message: Option<CMsg>,
    #[serde(rename = "isMeta", default)]
    is_meta: LBool,
    #[serde(rename = "isCompactSummary", default)]
    compact: LBool,
    #[serde(rename = "isSidechain", default)]
    sidechain: LBool,
    #[serde(default)]
    origin: Option<Value>,
    #[serde(default)]
    timestamp: LStr,
    #[serde(default)]
    cwd: LStr,
    #[serde(rename = "gitBranch", default)]
    branch: LStr,
    #[serde(default)]
    entrypoint: LStr,
    #[serde(rename = "aiTitle", default)]
    ai_title: LStr,
    #[serde(rename = "customTitle", default)]
    custom_title: LStr,
    #[serde(rename = "agentName", default)]
    agent_name: LStr,
    #[serde(default)]
    summary: LStr,
    #[serde(rename = "continuedInSessionId", default)]
    continued_in: LStr,
    #[serde(rename = "toolUseResult", default)]
    tool_result: Option<Value>,
}
#[derive(Deserialize, Default)]
struct CMsg {
    #[serde(default)]
    content: Option<Content>,
}
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}
impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Content;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("message content")
            }
            fn visit_str<E>(self, v: &str) -> Result<Content, E> {
                Ok(Content::Text(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<Content, E> {
                Ok(Content::Text(v))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Content, A::Error> {
                let mut out = Vec::new();
                while let Some(b) = a.next_element::<Block>()? {
                    out.push(b);
                }
                Ok(Content::Blocks(out))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Content, A::Error> {
                while a
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(Content::Blocks(Vec::new()))
            }
            fn visit_unit<E>(self) -> Result<Content, E> {
                Ok(Content::Blocks(Vec::new()))
            }
        }
        d.deserialize_any(V)
    }
}
#[derive(Deserialize, Default)]
struct Block {
    #[serde(rename = "type", default)]
    kind: LStr,
    #[serde(default)]
    text: LStr,
    #[serde(default)]
    name: LStr,
    #[serde(default)]
    id: LStr,
    #[serde(default)]
    tool_use_id: LStr,
    #[serde(default)]
    input: Option<Value>,
    #[serde(default)]
    content: Option<Value>,
}

/// Claude record types that carry nothing searchable (request mirrors, modes, costs,
/// queue and file-history bookkeeping): skipped from their first bytes.
const CLAUDE_SKIP: &[&str] = &[
    "api-request",
    "api-request-blob",
    "api-request-route",
    "api-request-shape",
    "atis-latch",
    "mode",
    "permission-mode",
    "queue-operation",
    "file-history-snapshot",
    "file-history-delta",
    "tools-used",
    "cost-state",
    "call-started",
    "last-prompt",
    "session-owner",
    "data-flow-records",
    "artifact-autoreact-ledger",
];

/// Whether a user message's text is something a person typed (not a command caveat,
/// an interrupt marker, a task notification or a continuation summary).
fn typed_text(t: &str) -> bool {
    let t = t.trim_start();
    !(t.starts_with('<')
        || t.starts_with("Caveat:")
        || t.starts_with("[Request interrupted")
        || t.starts_with("This session is being continued")
        || t.starts_with("Base directory for this skill"))
}

pub(super) fn claude_line(r: &mut Record, line: &[u8], long: bool) {
    if let Some(t) = leading_type(line) {
        // The mode it last ran in (a resume comes back in it, never in another).
        if t == "permission-mode" {
            if let Some(m) = prefix_value(line, br#""permissionMode":""#) {
                r.yolo = m == "bypassPermissions";
            }
            return;
        }
        if CLAUDE_SKIP.contains(&t) {
            return;
        }
    }
    // A tool result nobody waits for is never parsed (most of a transcript's bytes).
    if find(&line[..line.len().min(PREFIX)], br#""type":"tool_result""#).is_some() {
        match prefix_value(line, br#""tool_use_id":""#) {
            Some(id) if waits_for(r, id) => {}
            _ => return,
        }
    }
    if long {
        return;
    }
    let Ok(l) = serde_json::from_slice::<CLine>(line) else {
        return;
    };
    let at = l.timestamp.get().and_then(iso_secs).unwrap_or(0);
    if at > 0 {
        if r.start == 0 || at < r.start {
            r.start = at;
        }
        r.end = r.end.max(at);
    }
    if r.folder.is_empty() {
        if let Some(c) = l.cwd.get() {
            r.folder = folder(c);
        }
    }
    if let Some(b) = l.branch.get().filter(|b| !b.is_empty() && *b != "HEAD") {
        r.branch = Some(clean(b, 80));
    }
    if r.entrypoint.is_empty() {
        if let Some(e) = l.entrypoint.get() {
            r.entrypoint = clean(e, 24);
        }
    }
    match l.kind.get().unwrap_or_default() {
        "ai-title" => {
            if let Some(t) = l.ai_title.get() {
                r.ai_title = Some(clean(t, 160));
            }
        }
        "custom-title" => {
            if let Some(t) = l.custom_title.get() {
                r.custom_title = Some(clean(t, 160)).filter(|t| !t.is_empty());
            }
        }
        "agent-name" => {
            if let Some(t) = l.agent_name.get() {
                r.agent_name = Some(clean(t, 80)).filter(|t| !t.is_empty());
            }
        }
        // Older transcripts' titles.
        "summary" => {
            if r.ai_title.is_none() {
                if let Some(t) = l.summary.get() {
                    r.ai_title = Some(clean(t, 160));
                }
            }
        }
        "continued-in" => {
            if let Some(id) = l.continued_in.get() {
                r.continued_in = Some(clean(id, 64));
            }
        }
        "user" => claude_user(r, &l, at),
        "assistant" => claude_assistant(r, &l, at),
        _ => {}
    }
}
fn claude_user(r: &mut Record, l: &CLine, at: i64) {
    let Some(content) = l.message.as_ref().and_then(|m| m.content.as_ref()) else {
        return;
    };
    if let Content::Blocks(blocks) = content {
        for b in blocks
            .iter()
            .filter(|b| b.kind.get() == Some("tool_result"))
        {
            let Some((kind, index)) = b.tool_use_id.get().and_then(|id| take_wait(r, id)) else {
                continue;
            };
            match kind {
                WAIT_QUESTION => {
                    if let Some(v) = &l.tool_result {
                        answers(r, index, v);
                    }
                }
                WAIT_ARTIFACT => {
                    let text = b
                        .content
                        .as_ref()
                        .map(|c| c.to_string())
                        .unwrap_or_default();
                    let host = l
                        .tool_result
                        .as_ref()
                        .and_then(|v| v.get("url").and_then(Value::as_str).and_then(url_host))
                        .or_else(|| url_host(&text));
                    if let Some(a) = r.artifacts.get_mut(index) {
                        a.ok = !text.contains("tool_use_error") && !text.starts_with("\"Error");
                        a.host = host;
                    }
                }
                _ => {}
            }
        }
    }
    if l.is_meta.0 || l.compact.0 || l.sidechain.0 {
        return;
    }
    // With `origin` (current Claude Code) only a human one; without, typed-looking text.
    if let Some(o) = &l.origin {
        if o.get("kind").and_then(Value::as_str) != Some("human") {
            return;
        }
    }
    let text = match content {
        Content::Text(t) => t.clone(),
        Content::Blocks(b) => {
            if b.iter().any(|b| b.kind.get() == Some("tool_result")) {
                return;
            }
            b.iter()
                .filter(|b| b.kind.get() == Some("text"))
                .filter_map(|b| b.text.get())
                .collect::<Vec<_>>()
                .join(" ")
        }
    };
    if let Some(cmd) = slash_command(&text) {
        human(r, &cmd, at);
    } else if typed_text(&text) {
        human(r, &text, at);
    }
}
/// A slash command the user typed with arguments (`/plan <ask>`, `/goal Continue from
/// the handoff at …`), which Claude wraps in `<command-name>`/`<command-args>`: the
/// ask is `/cmd args`. Without arguments (`/model`, `/clear`) it is no ask.
fn slash_command(text: &str) -> Option<String> {
    let between = |open: &str, close: &str| {
        let a = text.find(open)? + open.len();
        let b = a + text[a..].find(close)?;
        Some(text[a..b].trim())
    };
    let name = between("<command-name>", "</command-name>")?;
    let args = between("<command-args>", "</command-args>").filter(|a| !a.is_empty())?;
    let name = if name.starts_with('/') {
        name.to_owned()
    } else {
        format!("/{name}")
    };
    Some(format!("{name} {args}"))
}
/// A recorded working folder, exactly (resume runs there); anything that is not a
/// plain absolute path is unknown.
pub(super) fn folder(c: &str) -> String {
    if c.starts_with('/') && c.len() <= 4096 && !c.chars().any(char::is_control) {
        c.to_owned()
    } else {
        String::new()
    }
}
fn claude_assistant(r: &mut Record, l: &CLine, at: i64) {
    let Some(Content::Blocks(blocks)) = l.message.as_ref().and_then(|m| m.content.as_ref()) else {
        return;
    };
    for b in blocks.iter().filter(|b| b.kind.get() == Some("tool_use")) {
        let (Some(name), Some(input)) = (b.name.get(), b.input.as_ref()) else {
            continue;
        };
        let s = |k: &str| input.get(k).and_then(Value::as_str);
        match name {
            "AskUserQuestion" => {
                if let (Some(i), Some(id)) = (question(r, input, at), b.id.get()) {
                    wait(r, id, WAIT_QUESTION, i);
                }
            }
            "Artifact" => {
                let action = s("action").unwrap_or("publish");
                if action != "publish" || r.artifacts.len() >= ARTIFACTS_MAX {
                    continue;
                }
                let file = s("file_path").map(|f| clean(f, 200)).unwrap_or_default();
                let title = s("description")
                    .or(s("title"))
                    .or(s("label"))
                    .map(|t| clean(t, 200))
                    .unwrap_or_default();
                r.artifacts.push(Artifact {
                    at,
                    title,
                    file,
                    host: None,
                    ok: true,
                });
                if let Some(id) = b.id.get() {
                    wait(r, id, WAIT_ARTIFACT, r.artifacts.len() - 1);
                }
            }
            "Bash" => {
                if let Some(c) = s("command") {
                    command(r, c, s("description"));
                }
            }
            "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
                if let Some(p) = s("file_path").or(s("notebook_path")) {
                    wrote(r, p);
                }
                // A host a config edit switches to (`orca.example.dev` → `look.example.dev`).
                if let Some(n) = s("new_string") {
                    if n.len() < 4096 {
                        domains(n, &mut r.domains);
                    }
                }
            }
            "WebFetch" => {
                if let Some(h) = s("url").and_then(url_host) {
                    if r.domains.len() < DOMAINS_MAX && !r.domains.contains(&h) {
                        r.domains.push(h);
                    }
                }
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ Codex

#[derive(Deserialize, Default)]
struct XLine {
    #[serde(rename = "type", default)]
    kind: LStr,
    #[serde(default)]
    timestamp: LStr,
    #[serde(default)]
    payload: Option<Value>,
}

/// Codex rollout lines: `session_meta`, `turn_context`, and `response_item`s (user
/// messages, tool calls). Tool outputs and events are skipped from their first bytes.
pub(super) fn codex_line(r: &mut Record, line: &[u8], long: bool) {
    let head = &line[..line.len().min(PREFIX)];
    if find(head, br#""type":"event_msg""#).is_some()
        || find(head, br#""type":"token_usage_record""#).is_some()
        || find(head, br#""type":"world_state""#).is_some()
        || find(head, br#""type":"reasoning""#).is_some()
    {
        return;
    }
    if find(head, br#""type":"function_call_output""#).is_some()
        || find(head, br#""type":"custom_tool_call_output""#).is_some()
    {
        match prefix_value(line, br#""call_id":""#) {
            Some(id) if waits_for(r, id) => {}
            _ => return,
        }
    }
    if long {
        return;
    }
    let Ok(l) = serde_json::from_slice::<XLine>(line) else {
        return;
    };
    let at = l.timestamp.get().and_then(iso_secs).unwrap_or(0);
    let Some(p) = l.payload else {
        return;
    };
    let s = |k: &str| p.get(k).and_then(Value::as_str);
    match l.kind.get().unwrap_or_default() {
        "session_meta" => {
            if let Some(t) = s("timestamp").and_then(iso_secs) {
                r.start = t;
            }
            if let Some(c) = s("cwd") {
                r.folder = folder(c);
            }
            if let Some(o) = s("originator") {
                r.entrypoint = clean(o, 24);
            }
            // A spawned worker thread (`source: {subagent: …}`) belongs to its parent.
            if p.get("source").is_some_and(|v| v.get("subagent").is_some()) {
                r.subagent = true;
            }
            if let Some(b) = p
                .get("git")
                .and_then(|g| g.get("branch"))
                .and_then(Value::as_str)
            {
                r.branch = Some(clean(b, 80));
            }
            return;
        }
        "turn_context" => {
            if r.folder.is_empty() {
                if let Some(c) = s("cwd") {
                    r.folder = folder(c);
                }
            }
            // The mode it last ran in: no approvals and no sandbox is cx's YOLO.
            r.yolo = s("approval_policy") == Some("never")
                && p.get("sandbox_policy")
                    .and_then(|v| v.get("type"))
                    .and_then(Value::as_str)
                    == Some("danger-full-access");
        }
        "response_item" => codex_item(r, &p, at),
        _ => {}
    }
    if at > 0 {
        if r.start == 0 {
            r.start = at;
        }
        r.end = r.end.max(at);
    }
}
fn codex_item(r: &mut Record, p: &Value, at: i64) {
    let s = |k: &str| p.get(k).and_then(Value::as_str);
    match s("type").unwrap_or_default() {
        "message" if s("role") == Some("user") => {
            let text: Vec<&str> = p
                .get("content")
                .and_then(Value::as_array)
                .map(|c| {
                    c.iter()
                        .filter_map(|c| c.get("text").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            let text = text.join(" ");
            let t = text.trim_start();
            if typed_text(t) && !t.starts_with("# AGENTS.md instructions") {
                human(r, t, at);
            }
        }
        "function_call" | "custom_tool_call" => {
            let name = s("name").unwrap_or_default();
            let args = s("arguments").or(s("input")).unwrap_or_default();
            if name.starts_with("request_user_input") {
                if let Ok(v) = serde_json::from_str::<Value>(args) {
                    if let (Some(i), Some(id)) = (question(r, &v, at), s("call_id")) {
                        wait(r, id, WAIT_QUESTION, i);
                    }
                }
                return;
            }
            let mut cut = args.len().min(16 << 10);
            while !args.is_char_boundary(cut) {
                cut -= 1;
            }
            let args = &args[..cut];
            let cmd = serde_json::from_str::<Value>(args)
                .ok()
                .and_then(|v| match v.get("cmd").or(v.get("command")) {
                    Some(Value::String(c)) => Some(c.clone()),
                    Some(Value::Array(a)) => Some(
                        a.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    _ => None,
                })
                .unwrap_or_else(|| args.to_owned());
            command(r, &cmd, None);
            for l in args.lines() {
                for tag in ["*** Add File: ", "*** Update File: "] {
                    if let Some(path) = l
                        .trim_start_matches("\\n")
                        .find(tag)
                        .map(|i| &l[i + tag.len()..])
                    {
                        let path = path.split("\\n").next().unwrap_or(path);
                        wrote(r, path.trim());
                    }
                }
            }
        }
        "function_call_output" | "custom_tool_call_output" => {
            if let Some((WAIT_QUESTION, index)) = s("call_id").and_then(|id| take_wait(r, id)) {
                let out = s("output").unwrap_or_default();
                if let Ok(v) = serde_json::from_str::<Value>(out) {
                    answers(r, index, &v);
                } else if let Some(q) = r.questions.get_mut(index) {
                    q.answer = clean(out, 200);
                }
            }
        }
        _ => {}
    }
}

/// Antigravity keeps no readable transcript (its conversations are protobuf/SQLite);
/// its own metadata cache lists each one's title, first prompt, workspace and time.
pub(super) fn agy_records(meta: &Value, device: &str) -> Vec<Record> {
    let Some(map) = meta.get("conversations").and_then(Value::as_object) else {
        return Vec::new();
    };
    map.iter()
        .take(20_000)
        .filter_map(|(id, v)| {
            let s = v.get("summary")?;
            let g = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or_default();
            if s.get("Internal").and_then(Value::as_bool) == Some(true)
                || v.get("is_internal").and_then(Value::as_bool) == Some(true)
            {
                return None;
            }
            let folder = s
                .get("WorkspaceURIs")
                .and_then(Value::as_array)
                .and_then(|w| w.first())
                .and_then(Value::as_str)
                .map(|u| u.strip_prefix("file://").unwrap_or(u).to_owned())
                .unwrap_or_default();
            let end = iso_secs(g("UpdatedAt")).unwrap_or(0);
            let mut r = Record {
                provider: "agy".into(),
                id: clean(id, 64),
                device: device.to_owned(),
                folder: self::folder(&folder),
                start: end,
                end,
                ..Default::default()
            };
            let title = g("Title");
            if !title.is_empty() {
                r.ai_title = Some(clean(title, 160));
            }
            let preview = g("Preview");
            if !preview.is_empty() && typed_text(preview) {
                r.first_ask = clean(preview, 400);
                r.handoff = handoff_path(preview);
                r.human_turns = 1;
            }
            Some(r)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lines: &[Value], f: fn(&mut Record, &[u8], bool)) -> Record {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut r = Record::default();
        let end = super::lines(text.as_bytes(), 0, |l, long| f(&mut r, l, long), || false).unwrap();
        assert_eq!(end as usize, text.len());
        r
    }

    #[test]
    fn line_reader_leaves_an_unterminated_tail_and_bounds_long_lines() {
        let long = format!(
            "{{\"type\":\"user\",\"x\":\"{}\"}}",
            "a".repeat(LINE_MAX + 10)
        );
        let text = format!("one\n{long}\ntwo\npartial");
        let mut seen = Vec::new();
        let end = lines(
            text.as_bytes(),
            100,
            |l, long| seen.push((l.len(), long)),
            || false,
        )
        .unwrap();
        assert_eq!(end as usize, 100 + text.len() - "partial".len());
        assert_eq!(seen[0], (3, false));
        assert!(seen[1].1 && seen[1].0 <= PREFIX);
        assert_eq!(seen[2], (3, false));
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn claude_titles_questions_artifacts_and_human_turns() {
        let r = run(
            &[
                serde_json::json!({"type":"user","isMeta":true,"message":{"content":"<local-command-caveat>x"},"timestamp":"2026-12-16T18:00:00Z","cwd":"/home/u/orca-program"}),
                serde_json::json!({"parentUuid":null,"type":"user","origin":{"kind":"human"},"message":{"content":"Read and execute /tmp/orca-assets-handoff-2026-12-16.md"},"timestamp":"2026-12-16T18:01:00Z","cwd":"/home/u/orca-program","gitBranch":"main","entrypoint":"cli"}),
                serde_json::json!({"type":"attachment","attachment":{"type":"skill_listing","content":"orca orca orca"},"timestamp":"2026-12-16T18:01:01Z"}),
                serde_json::json!({"type":"user","isMeta":true,"message":{"content":[{"type":"text","text":"Base directory for this skill: orca"}]}}),
                serde_json::json!({"type":"assistant","timestamp":"2026-12-16T23:29:35Z","message":{"content":[{"type":"thinking","thinking":"secret"},{"type":"tool_use","id":"t1","name":"Artifact","input":{"file_path":"/tmp/orca-plan-page/scene-plan.html","description":"ORCA's Phase 0 plan for procedural scenes"}}]}}),
                serde_json::json!({"type":"user","message":{"content":[{"tool_use_id":"t1","type":"tool_result","content":"Published https://claude.ai/artifact/abc?token=SECRET"}]}}),
                serde_json::json!({"type":"assistant","timestamp":"2026-12-16T23:29:58Z","message":{"content":[{"type":"tool_use","id":"t2","name":"AskUserQuestion","input":{"questions":[{"header":"Licence risk","question":"Are you willing to have the EULA read done now?","options":[{"label":"Go","description":"x"}]}]}}]}}),
                serde_json::json!({"type":"user","message":{"content":[{"tool_use_id":"t2","type":"tool_result","content":"answered"}]},"toolUseResult":{"questions":[],"answers":{"Are you willing…":"Go"}}}),
                serde_json::json!({"type":"user","message":{"content":[{"tool_use_id":"t9","type":"tool_result","content":"orca everywhere in a tool result"}]}}),
                serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"cd site && sed -i 's/orca.example.dev/look.example.dev/' wrangler.jsonc && npx wrangler deploy","description":"Rebuild and deploy to look.example.dev"}}]}}),
                serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t4","name":"Write","input":{"file_path":"/tmp/next-handoff.md","content":"..."}}]}}),
                serde_json::json!({"type":"ai-title","aiTitle":"Orca assets handoff"}),
                serde_json::json!({"type":"api-request-blob","message":{"content":"orca system prompt"}}),
                serde_json::json!({"type":"user","origin":{"kind":"task-notification"},"message":{"content":"<task-notification>done</task-notification>"}}),
            ],
            claude_line,
        );
        assert_eq!(r.ai_title.as_deref(), Some("Orca assets handoff"));
        assert_eq!(r.folder, "/home/u/orca-program");
        assert_eq!(r.branch.as_deref(), Some("main"));
        assert_eq!(r.human_turns, 1);
        assert_eq!(
            r.handoff.as_deref(),
            Some("/tmp/orca-assets-handoff-2026-12-16.md")
        );
        assert_eq!(r.artifacts.len(), 1);
        assert_eq!(r.artifacts[0].file, "/tmp/orca-plan-page/scene-plan.html");
        assert_eq!(r.artifacts[0].host.as_deref(), Some("claude.ai"));
        assert_eq!(r.questions.len(), 1);
        assert_eq!(r.questions[0].header, "Licence risk");
        assert_eq!(r.questions[0].answer, "Go");
        assert!(r.questions[0].at - r.artifacts[0].at == 23);
        assert!(r.domains.contains(&"look.example.dev".to_string()));
        assert!(r
            .actions
            .iter()
            .any(|a| a.contains("deploy to look.example.dev")));
        assert_eq!(r.handoffs_written, vec!["/tmp/next-handoff.md".to_string()]);
        assert!(r.pending.is_empty());
        assert_eq!(r.start, iso_secs("2026-12-16T18:00:00Z").unwrap());
        // Nothing injected, thought or returned by a tool is kept anywhere.
        let all = serde_json::to_string(&r).unwrap();
        for noise in [
            "skill_listing",
            "secret",
            "SECRET",
            "system prompt",
            "everywhere",
            "task-notification",
        ] {
            assert!(!all.contains(noise), "{noise} leaked into the record");
        }
    }

    #[test]
    fn codex_user_messages_skip_injections_and_tool_calls_give_signals() {
        let r = run(
            &[
                serde_json::json!({"timestamp":"2026-12-07T16:55:00Z","type":"session_meta","payload":{"id":"abc","timestamp":"2026-12-07T16:55:00Z","cwd":"/home/u/orca_ml","originator":"codex-tui","git":{"branch":"main"},"base_instructions":"orca orca"}}),
                serde_json::json!({"timestamp":"2026-12-07T16:55:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>orca</environment_context>"}]}}),
                serde_json::json!({"timestamp":"2026-12-07T16:55:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /x\norca"}]}}),
                serde_json::json!({"timestamp":"2026-12-07T16:55:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"train the policy on the new maps"}]}}),
                serde_json::json!({"timestamp":"2026-12-07T16:56:00Z","type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c1","arguments":"{\"cmd\":\"curl -s https://look.example.dev/\"}"}}),
                serde_json::json!({"timestamp":"2026-12-07T16:56:01Z","type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"orca orca"}}),
                serde_json::json!({"timestamp":"2026-12-07T16:56:02Z","type":"event_msg","payload":{"type":"agent_message","message":"orca"}}),
            ],
            codex_line,
        );
        assert_eq!(r.folder, "/home/u/orca_ml");
        assert_eq!(r.human_turns, 1);
        assert_eq!(r.first_ask, "train the policy on the new maps");
        assert!(r.domains.contains(&"look.example.dev".to_string()));
        assert!(!serde_json::to_string(&r).unwrap().contains("orca orca"));
    }

    #[test]
    fn domains_skip_file_names() {
        let mut d = Vec::new();
        domains(
            "open scene.html main.rs and https://look.example.dev/x orca-preview.pages.dev 1.2.3",
            &mut d,
        );
        assert_eq!(d, vec!["look.example.dev", "orca-preview.pages.dev"]);
    }

    #[test]
    fn a_slash_command_with_arguments_is_the_ask() {
        // As Claude Code writes `/plan <ask>` and `/goal …`: no `origin`, wrapped in tags.
        let cmd = |name: &str, args: &str| {
            serde_json::json!({"type":"user","message":{"content":format!(
                "<command-name>/{name}</command-name>\n            <command-message>{name}</command-message>\n            <command-args>{args}</command-args>"
            )},"timestamp":"2026-12-16T18:00:00Z","cwd":"/home/u/proj"})
        };
        let r = run(
            &[cmd(
                "plan",
                "there have been several studies; plan the next phase of the dock",
            )],
            claude_line,
        );
        assert_eq!(r.human_turns, 1);
        assert_eq!(
            r.first_ask,
            "/plan there have been several studies; plan the next phase of the dock"
        );
        let r = run(
            &[cmd(
                "goal",
                "Continue from the handoff at /tmp/dock-handoff.md",
            )],
            claude_line,
        );
        assert_eq!(r.handoff.as_deref(), Some("/tmp/dock-handoff.md"));
        // A bare command (`/model`, `/clear`) is no ask.
        let r = run(&[cmd("model", "")], claude_line);
        assert_eq!((r.human_turns, r.first_ask.as_str()), (0, ""));
    }

    #[test]
    fn a_command_without_a_description_is_stored_as_its_program_only() {
        let bash = |cmd: &str| serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"Bash","input":{"command":cmd}}]}});
        let r = run(
            &[
                bash(
                    "cd ~/site && CLOUDFLARE_API_TOKEN=abc123secret npx wrangler deploy --env prod",
                ),
                bash("git push origin main"),
                bash("cargo build --release && gh pr create --title x"),
                bash("docker push registry.example.dev/team/app:tok3n"),
                // The word only in the arguments: not a deploy.
                bash("grep -r deploy . | head"),
                bash("sed -i 's/x/publish/; s/a/b/' notes.md"),
                bash("cx send w1 \"publish it; then wrangler deploy\""),
                serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"d","name":"Bash","input":{"command":"cat docs/deploy.md","description":"Check site deploy notes"}}]}}),
            ],
            claude_line,
        );
        assert_eq!(r.actions, vec!["wrangler deploy", "docker push"]);
        assert_eq!(
            deploy_invocation("cd ~/site && ./build.sh && npx wrangler pages deploy dist")
                .as_deref(),
            Some("wrangler pages")
        );
        assert_eq!(
            deploy_invocation("cd /tmp && npx -y wrangler@4 pages project create p --branch main")
                .as_deref(),
            Some("wrangler pages")
        );
        assert_eq!(deploy_invocation("gh release view v1"), None);
        let heredoc = "cd site && cat > wrangler.jsonc <<'EOF'\n{\"name\": \"deploy\"}\nEOF\nnpx wrangler deploy && echo ok";
        assert_eq!(
            deploy_invocation(&without_heredocs(heredoc)).as_deref(),
            Some("wrangler deploy")
        );
        let doc = "cat > notes.md <<EOF\nrun wrangler deploy later\nEOF";
        assert_eq!(deploy_invocation(&without_heredocs(doc)), None);
        let all = serde_json::to_string(&r).unwrap();
        assert!(
            !all.contains("abc123secret") && !all.contains("tok3n"),
            "{all}"
        );
        // The host it touched still counts.
        assert!(r.domains.contains(&"registry.example.dev".to_string()));
    }

    #[test]
    fn the_mode_it_last_ran_in_is_recorded() {
        // As Claude Code writes it: `type` first.
        let modes = |ms: &[&str]| {
            let mut r = Record::default();
            for m in ms {
                let line = format!(
                    r#"{{"type":"permission-mode","permissionMode":"{m}","sessionId":"x"}}"#
                );
                claude_line(&mut r, line.as_bytes(), false);
            }
            r.yolo
        };
        assert!(modes(&["bypassPermissions"]));
        assert!(!modes(&["bypassPermissions", "default"]));
        let turn = |approval: &str, sandbox: &str| serde_json::json!({"timestamp":"2026-12-07T16:55:00Z","type":"turn_context","payload":{"cwd":"/w","approval_policy":approval,"sandbox_policy":{"type":sandbox}}});
        assert!(run(&[turn("never", "danger-full-access")], codex_line).yolo);
        assert!(!run(&[turn("on-request", "workspace-write")], codex_line).yolo);
    }

    #[test]
    fn a_folder_is_kept_exactly_or_unknown() {
        assert_eq!(folder("/home/u/my  project-x"), "/home/u/my  project-x");
        let long = format!("/home/u/{}", "a".repeat(300));
        assert_eq!(folder(&long), long, "never truncated: a resume runs there");
        assert_eq!(folder("relative/dir"), "");
        assert_eq!(folder("/home/u/x\u{1b}[2J"), "");
    }
}
