//! `cx question ID` and `cx answer ID`: read the question a waiting agent session asks
//! (Claude's AskUserQuestion dialog) and answer it with keys, from another terminal.
//!
//! A refusal with its reason beats a wrong keypress: every answer re-reads the dialog,
//! refuses unless it is still the same one (`tool_use`), presses one key at a time and
//! looks again after each, and stops at the first screen it does not expect. Typing goes
//! only where `cx resume` may type (`agent_control::drivable`), except that the session
//! must be on a question.
//!
//! Claude 2.1.353 writes an AskUserQuestion call to its log either only together with
//! its answer (or its rejection, on Esc) or, when anything else is logged while the
//! dialog is open, long before it, so an open question is read from the screen. Its
//! identity (`tool_use`) is that of the question shown: the dialog (the conversation, the
//! newest answered call, the headers) and the question's number, text and options. The
//! log confirms the answer, matched to its call whenever that was written.
use crate::agent_control::{drivable, find, hex, lines_of, poll, preview, screen_text, TYPING};
use crate::model::{Device, Operation, Session};
use crate::session_log::{self, clean, one_line};
use crate::{store, transport};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Questions and options kept from a dialog or a log, at most.
const QUESTIONS_MAX: usize = 8;
const OPTIONS_MAX: usize = 9;
/// Characters kept per question, header and option.
const TEXT_CAP: usize = 1000;
/// How long one key's effect may take to show on screen.
const SHOW: Duration = Duration::from_secs(6);
/// How long the answer may take to reach the agent's log.
const CONFIRM: Duration = Duration::from_secs(15);
/// The label of a dialog's free-text row while nobody has typed into it.
const OTHER: &str = "Type something else";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Choice {
    pub label: String,
    pub description: String,
}
/// One question of an open dialog. In a dialog read from the screen, only the question
/// on screen has its text and options; the others have their header only (null fields).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Question {
    pub question: Option<String>,
    pub header: String,
    #[serde(rename = "multiSelect")]
    pub multi_select: Option<bool>,
    pub options: Option<Vec<Choice>>,
    /// Answered on screen already (a dialog of several questions), not yet submitted.
    pub answered: bool,
}
/// An open question, as `cx question` prints it.
#[derive(Debug, PartialEq, Serialize)]
pub struct Pending {
    pub provider: &'static str,
    /// The question on screen as shown: `ask-DIALOG-K-QUESTION`, hashes of the dialog
    /// (conversation, newest answered call, headers) and of question K's text and options.
    /// `cx answer` refuses it once the screen no longer shows that question there.
    pub tool_use: String,
    pub questions: Vec<Question>,
    /// The question on screen (1-based), the one `tool_use` names.
    pub current: usize,
}

/// What `cx answer` was asked to do.
#[derive(Debug)]
pub struct Request {
    pub tool_use: String,
    /// 1-based; must be the one `tool_use` names (it is only a check).
    pub question: Option<usize>,
    /// 1-based option numbers (several only for a multi-select question).
    pub options: Vec<usize>,
    pub other: Option<String>,
}
impl Request {
    /// The request from `cx answer`'s arguments as typed, so that a missing or
    /// non-numeric one is refused as JSON like every other refusal.
    pub fn parse(
        tool_use: Option<String>,
        options: &[String],
        other: Option<String>,
        question: Option<String>,
    ) -> Result<Request> {
        let number = |flag: &str, v: &str| {
            v.parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .with_context(|| format!("{flag} {v}: not a number from 1; nothing sent"))
        };
        Ok(Request {
            tool_use: tool_use
                .context("give --tool-use (the one `cx question` printed); nothing sent")?,
            question: question.map(|q| number("--question", &q)).transpose()?,
            options: options
                .iter()
                .map(|o| number("--option", o))
                .collect::<Result<_>>()?,
            other,
        })
    }
}
#[derive(Debug, Default)]
pub struct Answered {
    /// The dialog went to the agent (the last question answered).
    pub submitted: bool,
    /// The call the agent's log shows answered, once it does.
    pub tool_use: Option<String>,
    /// Questions of the dialog still unanswered.
    pub remaining: usize,
}

/// How cx reads and answers one provider's questions.
pub struct Asker {
    pub provider: &'static str,
    /// The open question of a waiting session, from its screen (`view`) and its log;
    /// Err is why there is none.
    pub pending: fn(&Session, &Value) -> std::result::Result<Pending, String>,
    /// Answer it, from the screen the guards checked (`view`), re-reading before and
    /// after every key.
    pub answer: fn(&Device, &Session, &Value, &Request) -> Result<Answered>,
}
/// Providers whose questions cx can read and answer. Codex, opencode and agy plug in
/// here once their dialogs are learned.
pub const ASKERS: &[Asker] = &[Asker {
    provider: "claude",
    pending: claude_pending,
    answer: claude_answer,
}];
fn asker(provider: &str) -> std::result::Result<&'static Asker, String> {
    ASKERS
        .iter()
        .find(|a| a.provider == provider)
        .ok_or_else(|| format!("questions are not supported for {provider}"))
}

/// `cx question ID`: one JSON line, the open question, or `{"question": null, "why"}`
/// and exit 1.
pub fn question(id: &str) -> Result<()> {
    match open_question(id) {
        Ok(p) => println!("{}", serde_json::to_string(&p)?),
        Err(why) => {
            println!("{}", json!({"question": null, "why": why}));
            std::process::exit(1);
        }
    }
    Ok(())
}
fn open_question(id: &str) -> std::result::Result<Pending, String> {
    let d = store::local_device();
    let s = find(&d, id)
        .map_err(|e| format!("{e:#}"))?
        .ok_or_else(|| format!("{id} is not a session on this device"))?;
    let asker = asker(&s.provider)?;
    if s.activity.as_deref() != Some("waiting") {
        return Err(format!(
            "{id} is not waiting on a question ({})",
            s.activity.as_deref().unwrap_or("unknown")
        ));
    }
    let view = preview(&d, &s, false).map_err(|e| format!("{e:#}"))?;
    (asker.pending)(&s, &view)
}

/// `cx answer ID --tool-use T (--option N… | --other TEXT) [--question K]`: one JSON
/// line `{"answered", "submitted", "tool_use", "remaining", "why"}`; exit 1 unless
/// answered.
pub fn answer(id: &str, request: Result<Request>) -> Result<()> {
    let outcome = request.and_then(|r| answer_in(id, &r));
    let line = match &outcome {
        Ok(a) => json!({
            "answered": true, "submitted": a.submitted, "tool_use": a.tool_use,
            "remaining": a.remaining, "why": null,
        }),
        Err(e) => json!({"answered": false, "why": format!("{e:#}")}),
    };
    println!("{line}");
    if outcome.is_err() {
        std::process::exit(1);
    }
    Ok(())
}
fn answer_in(id: &str, request: &Request) -> Result<Answered> {
    anyhow::ensure!(
        request.options.is_empty() != request.other.is_none(),
        "give --option or --other (not both); nothing sent"
    );
    let (d, s, view) = drivable(id, true)?;
    let asker = asker(&s.provider).map_err(|e| anyhow::anyhow!("{e}; nothing sent"))?;
    (asker.answer)(&d, &s, &view, request)
}

// --- Claude ---------------------------------------------------------------------------

/// One row of the question on screen.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    label: String,
    description: String,
    /// A ticked box (multi-select), or the ✔ of the answer chosen (single).
    checked: bool,
}
/// The question on screen.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    question: String,
    multi: bool,
    /// The options, then the free-text row last.
    rows: Vec<Row>,
    /// A multi-select's `Next`/`Submit` row.
    next: bool,
    /// The row under the cursor: an index into `rows`, `rows.len()` for `next`.
    cursor: Option<usize>,
}
impl Shown {
    fn options(&self) -> &[Row] {
        &self.rows[..self.rows.len() - 1]
    }
    fn other(&self) -> usize {
        self.rows.len() - 1
    }
}
/// Claude's AskUserQuestion dialog as the screen shows it.
#[derive(Clone, Debug, PartialEq)]
struct Dialog {
    /// Headers, and whether each is answered (✔).
    tabs: Vec<(String, bool)>,
    /// The open tab: an index into `tabs`, `tabs.len()` for the Submit step.
    active: usize,
    /// The open question (None on the Submit step).
    shown: Option<Shown>,
    /// On the Submit step: the cursor is on "Submit answers".
    on_submit: bool,
}

/// Screen text without SGR sequences.
fn plain(styled: &str) -> String {
    let mut out = String::new();
    let mut chars = styled.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}
/// The text a styled line shows in reverse video (the open tab).
fn reversed(styled: &str) -> String {
    let mut out = String::new();
    let mut on = false;
    let mut chars = styled.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut seq = String::new();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    if c == 'm' {
                        for p in seq.trim_start_matches('[').split(';') {
                            match p {
                                "7" => on = true,
                                "" | "0" | "27" => on = false,
                                _ => {}
                            }
                        }
                    }
                    break;
                }
                seq.push(c);
            }
        } else if on {
            out.push(c);
        }
    }
    out
}
fn text(s: &str) -> String {
    one_line(&clean(s, false), TEXT_CAP)
}

/// A numbered row: (cursor on it, number, the rest).
fn numbered(line: &str) -> Option<(bool, usize, &str)> {
    let t = line.trim_start();
    let (cursor, t) = match t.strip_prefix('❯') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, t),
    };
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let n = t[..digits].parse().ok()?;
    let rest = t[digits..].strip_prefix(". ")?;
    Some((cursor, n, rest.trim()))
}

/// Read the dialog from the screen (`lines` plain, `styled` with SGR, the same rows).
/// Err is why it is not a dialog cx can read.
fn dialog(lines: &[String], styled: &[String]) -> std::result::Result<Dialog, String> {
    let none = || "no question dialog on its screen".to_string();
    let hint = lines
        .iter()
        // (On a free-text row the hint is "enter to submit · … · esc to cancel".)
        .rposition(|l| l.contains("esc to cancel"))
        .ok_or_else(none)?;
    let top = lines[..hint]
        .iter()
        .rposition(|l| l.trim_start().starts_with("Ask ") && l.starts_with("  Ask"))
        .filter(|top| hint - top <= 80)
        .ok_or_else(none)?;
    let head = lines[top].trim();
    let (tabs, active) = if let Some(header) = head.strip_prefix("Ask · ") {
        (vec![(text(header), false)], 0)
    } else {
        let parts: Vec<&str> = head["Ask".len()..]
            .split("   ")
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        let Some((&"Submit", headers)) = parts.split_last() else {
            return Err("its question tabs do not fit the screen".into());
        };
        let tabs: Vec<(String, bool)> = headers
            .iter()
            .map(|h| match h.strip_suffix(" ✔") {
                Some(h) => (text(h), true),
                None => (text(h), false),
            })
            .collect();
        let row = styled
            .get(top)
            .filter(|s| plain(s).trim() == head)
            .ok_or("its screen changed while read")?;
        let open = reversed(row);
        let open = open.trim();
        let open = open.strip_suffix(" ✔").unwrap_or(open);
        let at: Vec<usize> = (0..=tabs.len())
            .filter(|i| tabs.get(*i).map_or("Submit", |t| t.0.as_str()) == open)
            .collect();
        match at[..] {
            [i] => (tabs, i),
            _ => return Err("cannot tell which of its questions is open".into()),
        }
    };
    if tabs.is_empty() || tabs.len() > QUESTIONS_MAX {
        return Err("its dialog has no questions cx can read".into());
    }
    let body = &lines[top + 1..hint];
    if active == tabs.len() {
        let on_submit = body.iter().any(|l| {
            numbered(l)
                .is_some_and(|(cursor, n, rest)| cursor && n == 1 && rest == "Submit answers")
        });
        return Ok(Dialog {
            tabs,
            active,
            shown: None,
            on_submit,
        });
    }
    let mut question = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut boxes = Vec::new();
    let mut next = false;
    let mut cursor = None;
    for line in body {
        let t = line.trim();
        if let Some((on, n, rest)) = numbered(line) {
            if n != rows.len() + 1 || n > OPTIONS_MAX + 1 {
                return Err("its options are not numbered as cx expects".into());
            }
            let (boxed, checked, label) = if let Some(l) = rest.strip_prefix("[ ] ") {
                (true, false, l)
            } else if let Some(l) = rest.strip_prefix("[✔] ") {
                (true, true, l)
            } else if let Some(l) = rest.strip_suffix(" ✔") {
                (false, true, l)
            } else {
                (false, false, rest)
            };
            boxes.push(boxed);
            if on {
                cursor = Some(rows.len());
            }
            rows.push(Row {
                label: text(label),
                description: String::new(),
                checked,
            });
        } else if !rows.is_empty() && matches!(t.trim_start_matches('❯').trim(), "Next" | "Submit")
        {
            next = true;
            if t.starts_with('❯') {
                cursor = Some(rows.len());
            }
        } else if let Some(row) = rows.last_mut().filter(|_| !next) {
            if !t.is_empty() {
                row.description = text(&format!("{} {t}", row.description));
            }
        } else if rows.is_empty() && !t.is_empty() {
            question.push(t.trim_start_matches('│').trim().to_owned());
        }
    }
    if rows.len() < 2 || question.is_empty() {
        return Err("its question is not laid out as cx expects".into());
    }
    // A row after the free-text row (another mode's extra choice): not a layout cx knows.
    if rows[..rows.len() - 1].iter().any(|r| r.label == OTHER) {
        return Err("its last row is not its free-text row: a layout cx does not know".into());
    }
    let multi = boxes[0];
    if boxes.iter().any(|b| *b != multi) || multi != next {
        return Err("its options are not laid out as cx expects".into());
    }
    Ok(Dialog {
        tabs,
        active,
        shown: Some(Shown {
            question: text(&question.join(" ")),
            multi,
            rows,
            next,
            cursor,
        }),
        on_submit: false,
    })
}

/// The dialog's identity: the conversation, the newest answered call (a dialog asked
/// again after an answer or an Esc, which also writes a result, is a new one) and the
/// headers.
fn dialog_token(conversation: &str, answered: Option<&str>, tabs: &[(String, bool)]) -> String {
    let headers: Vec<&str> = tabs.iter().map(|t| t.0.as_str()).collect();
    hash16(&format!(
        "{conversation}\0{}\0{}",
        answered.unwrap_or(""),
        headers.join("\0")
    ))
}
/// One question's identity within its dialog: what the person was shown (its number,
/// text, option labels and descriptions), so an answer never lands on a question nobody
/// saw. Whitespace is left out: the same question wrapped at another width is the same.
fn question_hash(dialog: &str, k: usize, shown: &Shown) -> String {
    let options: Vec<String> = shown
        .options()
        .iter()
        .map(|r| format!("{}\0{}", squeeze(&r.label), squeeze(&r.description)))
        .collect();
    hash16(&format!(
        "{dialog}\0{k}\0{}\0{}",
        squeeze(&shown.question),
        options.join("\0")
    ))
}
fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}
fn hash16(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}
/// `ask-DIALOG-K-QUESTION`: the question K (1-based) of a dialog, as it was shown.
fn token(dialog: &str, k: usize, question: &str) -> String {
    format!("ask-{dialog}-{k}-{question}")
}
fn parse_token(t: &str) -> Option<(&str, usize, &str)> {
    let mut parts = t.strip_prefix("ask-")?.split('-');
    let (d, k, q) = (parts.next()?, parts.next()?, parts.next()?);
    let hex = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let k: usize = k.parse().ok()?;
    (parts.next().is_none() && hex(d) && hex(q) && (1..=QUESTIONS_MAX).contains(&k))
        .then_some((d, k, q))
}

/// The open question from the dialog on screen and the newest answered call in the log.
fn pending_of(
    d: &Dialog,
    answered: Option<&str>,
    conversation: &str,
) -> std::result::Result<Pending, String> {
    let Some(shown) = &d.shown else {
        return Err("its dialog is on its Submit step: submit or cancel it there".into());
    };
    let questions = d
        .tabs
        .iter()
        .enumerate()
        .map(|(i, (header, answered))| {
            let open = (i == d.active).then_some(shown);
            Question {
                question: open.map(|s| s.question.clone()),
                header: header.clone(),
                multi_select: open.map(|s| s.multi),
                options: open.map(|s| {
                    s.options()
                        .iter()
                        .map(|r| Choice {
                            label: r.label.clone(),
                            description: r.description.clone(),
                        })
                        .collect()
                }),
                answered: *answered,
            }
        })
        .collect();
    let dialog = dialog_token(conversation, answered, &d.tabs);
    let k = d.active + 1;
    Ok(Pending {
        provider: "claude",
        tool_use: token(&dialog, k, &question_hash(&dialog, k, shown)),
        questions,
        current: k,
    })
}

/// The session's transcript: its conversation id and path.
fn claude_log(s: &Session) -> std::result::Result<(String, std::path::PathBuf), String> {
    let conversation = s
        .conversation
        .clone()
        .ok_or_else(|| format!("{} reports no conversation", s.id))?;
    let path = session_log::locate("claude", &conversation)
        .map_err(|e| format!("its transcript: {e:#}"))?;
    Ok((conversation, path))
}
/// The AskUserQuestion calls and results in the transcript's tail, and the offset after
/// it.
fn asks_in(path: &std::path::Path) -> std::result::Result<(session_log::Asks, u64), String> {
    let (bytes, end) =
        session_log::lines_from(path, None).map_err(|e| format!("its transcript: {e:#}"))?;
    Ok((session_log::claude_asks(&bytes), end))
}
/// The dialog on screen. A screen taller than preview reads (60 rows) cuts off the
/// dialog drawn at its bottom: refused as such.
fn screen_dialog(view: &Value) -> std::result::Result<Dialog, String> {
    let styled: Vec<String> = view["styled_lines"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let lines = screen_text(&lines_of(view), None);
    dialog(&lines, &styled).map_err(|why| match view["rows"].as_u64() {
        Some(rows) if rows > 60 => {
            format!("{why} (its terminal has {rows} rows; cx reads the first 60)")
        }
        _ => why,
    })
}
fn claude_pending(s: &Session, view: &Value) -> std::result::Result<Pending, String> {
    let d = screen_dialog(view)?;
    let (conversation, path) = claude_log(s)?;
    let (asks, _) = asks_in(&path)?;
    pending_of(&d, asks.answered(), &conversation)
}

/// Longest `--other` cx types (it wraps on screen; each row is compared joined).
const OTHER_MAX: usize = 500;

/// Refuse what the question on screen cannot take, before any key.
fn check_choice(shown: &Shown, r: &Request) -> Result<()> {
    let n = shown.options().len();
    if let Some(bad) = r.options.iter().find(|o| **o == 0 || **o > n) {
        bail!("option {bad} is not one of its {n} options");
    }
    let mut sorted = r.options.clone();
    sorted.sort_unstable();
    sorted.dedup();
    anyhow::ensure!(sorted.len() == r.options.len(), "an option is given twice");
    anyhow::ensure!(
        shown.multi || r.options.len() <= 1,
        "the question takes one option, not {}",
        r.options.len()
    );
    if let Some(t) = &r.other {
        // A tab is a key in the dialog, and bidi controls would show other text than is
        // sent: one plain line only.
        anyhow::ensure!(
            !t.trim().is_empty()
                && !t
                    .chars()
                    .any(|c| c.is_control() || crate::agent_control::is_bidi(c)),
            "--other takes one line of plain text (no tabs, control or bidi characters)"
        );
        anyhow::ensure!(
            t.chars().count() <= OTHER_MAX,
            "--other is over {OTHER_MAX} characters"
        );
    }
    anyhow::ensure!(
        shown.rows.iter().all(|r| !r.checked),
        "the question already has a choice on screen: someone is answering it there"
    );
    let other = &shown.rows[shown.other()];
    anyhow::ensure!(
        other.label == OTHER,
        "its free-text row already holds text: someone is answering it there"
    );
    anyhow::ensure!(
        other.description.is_empty(),
        "a line follows its free-text row: a layout cx does not know"
    );
    Ok(())
}

/// One answer, driven key by key against what the screen shows.
struct Driver<'a> {
    d: &'a Device,
    s: &'a Session,
    pane: String,
    conversation: String,
    /// The transcript, and how far it has been read.
    path: std::path::PathBuf,
    offset: u64,
    answered_before: Option<String>,
    /// AskUserQuestion calls the log has shown (a call may be written long before its
    /// result, or together with it), and the results it showed before the answer began.
    calls: HashSet<String>,
    results_before: HashSet<String>,
    /// The dialog's identity, and the question (0-based) and its hash as shown.
    dialog: String,
    k: usize,
    question: String,
    /// Check, on every read, that question `k` on screen is the one shown (off only to
    /// switch a refused answer back).
    verify: bool,
    pressed: usize,
    /// The last key closed the dialog (so it is not part-answered).
    closed: bool,
    /// The call the log shows newly answered, and whether its result is a rejection
    /// (Esc at the device).
    landed: Option<(String, bool)>,
}
/// One read of the session's screen.
enum Frame {
    Dialog(Dialog),
    /// The screen shows no dialog cx can read; whether the session still reports
    /// waiting on it.
    Gone(String, bool),
    /// The screen could not be read this time (a timeout on a loaded host).
    Unread(String),
}
/// Frames in a row without a dialog that count as closed (with no log entry yet), once
/// the session no longer reports waiting or they have lasted [`GONE_FOR`]: a redraw or a
/// resize blanks a dialog that is still open for a moment.
const GONE: usize = 3;
const GONE_FOR: Duration = Duration::from_secs(2);
impl Driver<'_> {
    /// The dialog now: Err (stop) when someone typed, its pane changed, it is another
    /// dialog, or question `k` is not the one shown.
    fn read(&self) -> Result<Frame> {
        // A loaded host times out a read now and then: look again (reads are safe to
        // retry), but never take it for a closed dialog.
        let live = match find(self.d, &self.s.id) {
            Ok(live) => live.context("the session ended")?,
            Err(e) => return Ok(Frame::Unread(format!("{e:#}"))),
        };
        let view = match preview(self.d, &live, false) {
            Ok(view) => view,
            Err(e) => return Ok(Frame::Unread(format!("{e:#}"))),
        };
        anyhow::ensure!(
            view["pane_id"].as_str() == Some(self.pane.as_str()),
            "its pane changed"
        );
        if let Some(age) = view["typed_seconds"].as_u64().filter(|a| *a < TYPING) {
            bail!("someone typed into it {age} s ago");
        }
        let d = match screen_dialog(&view) {
            Ok(d) => d,
            Err(why) => {
                return Ok(Frame::Gone(
                    why,
                    live.activity.as_deref() == Some("waiting"),
                ));
            }
        };
        let dialog = dialog_token(&self.conversation, self.answered_before.as_deref(), &d.tabs);
        if dialog != self.dialog {
            let now = pending_of(&d, self.answered_before.as_deref(), &self.conversation);
            match now {
                Ok(p) if self.pressed == 0 => bail!(
                    "its question is now {} (`cx question {}`)",
                    p.tool_use,
                    self.s.id
                ),
                _ => bail!("its dialog changed"),
            }
        }
        if let Some(shown) = d
            .shown
            .as_ref()
            .filter(|_| self.verify && d.active == self.k)
        {
            anyhow::ensure!(
                question_hash(&self.dialog, self.k + 1, shown) == self.question,
                "question {} on its screen is not the one `cx question` showed (`cx question {}`)",
                self.k + 1,
                self.s.id
            );
        }
        Ok(Frame::Dialog(d))
    }
    /// The dialog now, which must be readable (a read that timed out is tried again,
    /// within [`SHOW`]).
    fn look(&self) -> Result<Dialog> {
        let start = Instant::now();
        loop {
            match self.read()? {
                Frame::Dialog(d) => return Ok(d),
                Frame::Gone(why, _) => bail!("{why}"),
                Frame::Unread(why) if start.elapsed() >= SHOW => bail!("{why}"),
                Frame::Unread(_) => std::thread::sleep(poll(self.d)),
            }
        }
    }
    /// The dialog shown is still on screen (a read that timed out is tried again, within
    /// [`SHOW`]); a screen without it, or with another one, is not.
    fn still_open(&self) -> bool {
        let start = Instant::now();
        loop {
            match self.read() {
                Ok(Frame::Dialog(_)) => return true,
                Ok(Frame::Unread(_)) if start.elapsed() < SHOW => std::thread::sleep(poll(self.d)),
                _ => return false,
            }
        }
    }
    /// A call newly answered in the log since the answer began (read incrementally).
    fn new_answer(&mut self) -> Result<bool> {
        if self.landed.is_none() {
            let (bytes, end) = session_log::lines_from(&self.path, Some(self.offset))?;
            self.offset = end;
            self.landed = landed(
                &mut self.calls,
                &self.results_before,
                session_log::claude_asks(&bytes),
            );
        }
        Ok(self.landed.is_some())
    }
    /// Look (the dialog is on screen and still the one shown), then press one key.
    fn press(&mut self, bytes: &[u8]) -> Result<()> {
        self.look()?;
        transport::request(
            self.d,
            Operation::SessionPaneInput {
                session: self.s.clone(),
                pane_id: self.pane.clone(),
                hex: hex(bytes),
                typing: false,
                sent: Some(String::new()),
            },
        )?;
        self.pressed += 1;
        Ok(())
    }
    /// Press `bytes`, then wait until the screen shows `done`. Ok(true): the dialog
    /// closed, by a new answer in the log or [`GONE`] frames in a row without it.
    fn key(&mut self, bytes: &[u8], what: &str, done: impl Fn(&Dialog) -> bool) -> Result<bool> {
        self.press(bytes)?;
        let start = Instant::now();
        let mut gone = 0;
        let mut gone_since = start;
        loop {
            std::thread::sleep(poll(self.d));
            if self.new_answer()? {
                self.closed = true;
                return Ok(true);
            }
            match self.read() {
                Ok(Frame::Dialog(d)) if done(&d) => return Ok(false),
                Ok(Frame::Dialog(_)) => gone = 0,
                Ok(Frame::Gone(_, waiting)) => {
                    if gone == 0 {
                        gone_since = Instant::now();
                    }
                    gone += 1;
                    if gone >= GONE && (!waiting || gone_since.elapsed() >= GONE_FOR) {
                        self.closed = true;
                        return Ok(true);
                    }
                }
                Ok(Frame::Unread(_)) => {}
                // A new dialog right after the answer: the answer is in the log first.
                Err(_) if self.new_answer()? => {
                    self.closed = true;
                    return Ok(true);
                }
                Err(e) => return Err(e),
            }
            anyhow::ensure!(start.elapsed() < SHOW, "{what} did not show on its screen");
        }
    }
    /// A key that must leave the dialog open (every key but the one that answers): if it
    /// closed, stop with nothing more pressed, since the next key would go to the agent's
    /// prompt.
    fn step(&mut self, bytes: &[u8], what: &str, done: impl Fn(&Dialog) -> bool) -> Result<()> {
        if self.key(bytes, what, done)? {
            match &self.landed {
                Some((id, true)) => bail!(
                    "its dialog was cancelled at the device after {what} (Claude logged a \
                     rejection, {id}); nothing more sent"
                ),
                _ => bail!("its dialog closed after {what}, before the answer was complete; nothing more sent"),
            }
        }
        Ok(())
    }
    /// Step the cursor to row `to` of the open question, looking after each step.
    fn cursor_to(&mut self, to: usize) -> Result<()> {
        for _ in 0..(OPTIONS_MAX + 4) {
            let d = self.look()?;
            let at = d
                .shown
                .as_ref()
                .and_then(|s| s.cursor)
                .context("no cursor on its screen")?;
            if at == to {
                return Ok(());
            }
            let key: &[u8] = if at < to { b"\x1b[B" } else { b"\x1b[A" };
            let before = at;
            self.step(key, "a cursor step", |d| {
                d.shown.as_ref().and_then(|s| s.cursor) != Some(before)
            })?;
        }
        bail!("could not move its cursor to the row wanted")
    }
    /// Switch to tab `to` (`tabs.len()`: the Submit step), one tab at a time.
    fn tab_to(&mut self, to: usize) -> Result<()> {
        for _ in 0..(QUESTIONS_MAX + 2) {
            let d = self.look()?;
            if d.active == to {
                return Ok(());
            }
            let key: &[u8] = if d.active < to { b"\x1b[C" } else { b"\x1b[D" };
            let before = d.active;
            self.step(key, "switching questions", |d| d.active != before)?;
        }
        bail!("could not switch to the question wanted")
    }
}

fn claude_answer(dev: &Device, s: &Session, view: &Value, r: &Request) -> Result<Answered> {
    let (dialog, k, question) = parse_token(&r.tool_use).with_context(|| {
        format!(
            "{} is not a tool_use from `cx question`; nothing sent",
            r.tool_use
        )
    })?;
    if let Some(q) = r.question.filter(|q| *q != k) {
        bail!(
            "--question {q}: the question `cx question` showed is {k} (it shows one at a time); \
             nothing sent"
        );
    }
    let pane = view["pane_id"]
        .as_str()
        .context("the session shows no pane")?
        .to_owned();
    let (conversation, path) = claude_log(s).map_err(anyhow::Error::msg)?;
    let (asks, offset) = asks_in(&path).map_err(anyhow::Error::msg)?;
    let mut drv = Driver {
        d: dev,
        s,
        pane,
        conversation,
        path,
        offset,
        answered_before: asks.answered().map(str::to_owned),
        calls: asks.calls.into_iter().collect(),
        results_before: asks.results.into_iter().map(|r| r.0).collect(),
        dialog: dialog.to_owned(),
        k: k - 1,
        question: question.to_owned(),
        verify: true,
        pressed: 0,
        closed: false,
        landed: None,
    };
    let k = k - 1;
    let d = drv.look().map_err(|e| e.context("nothing sent"))?;
    let n = d.tabs.len();
    if k >= n {
        bail!("question {} is not one of its {n}; nothing sent", k + 1);
    }
    if d.tabs[k].1 {
        bail!(
            "question {} is answered on screen already (someone answered it there); \
             nothing sent",
            k + 1
        );
    }
    let progress =
        |drv: &Driver, e: anyhow::Error| e.context(sent(drv.pressed, drv.closed, &drv.s.id));
    // Someone moved to another tab there: switch back to the question shown (keys that
    // only show), check it and the choice, and on a refusal switch back again.
    let start = d.active;
    let checked: Result<Shown> = (|| {
        if k != start {
            drv.tab_to(k)?;
        }
        let shown = drv.look()?.shown.context("no question on its screen")?;
        check_choice(&shown, r)?;
        Ok(shown)
    })();
    let shown = match checked {
        Ok(shown) => shown,
        Err(e) if drv.pressed > 0 => {
            drv.verify = false;
            let back = drv.tab_to(start).is_ok();
            return Err(e.context(if back {
                format!(
                    "nothing chosen; its dialog is back on question {}",
                    start + 1
                )
            } else {
                format!(
                    "nothing chosen, but its dialog may show another question (`cx read {} \
                     --screen`)",
                    s.id
                )
            }));
        }
        Err(e) => return Err(e.context("nothing sent")),
    };
    let single = n == 1;
    // The question is answered: the dialog closed (one question) or its tab is ticked.
    let answered = move |d: &Dialog| !single && d.tabs[k].1 && d.active != k;
    let mut closed = drive(&mut drv, &shown, r, k, answered).map_err(|e| progress(&drv, e))?;
    let mut out = Answered::default();
    if !closed {
        let d = drv.look().map_err(|e| progress(&drv, e))?;
        out.remaining = d.tabs.iter().filter(|t| !t.1).count();
        if let Some(open) = d.tabs.iter().position(|t| !t.1) {
            // Claude moves on to the next tab, which may be the Submit step: show the
            // first question still open instead, the one `cx question` reads next.
            drv.tab_to(open).map_err(|e| progress(&drv, e))?;
            return Ok(out);
        }
        // Every question answered: submit, from the Submit step's first row.
        drv.tab_to(n).map_err(|e| progress(&drv, e))?;
        let d = drv.look().map_err(|e| progress(&drv, e))?;
        if !d.on_submit {
            return Err(progress(
                &drv,
                anyhow::anyhow!("its Submit step shows no cursor on Submit"),
            ));
        }
        // Never "done" on screen: Ok only once the dialog has closed.
        closed = drv
            .key(b"\r", "submitting", |_| false)
            .map_err(|e| progress(&drv, e))?;
    }
    out.submitted = closed;
    let start = Instant::now();
    let confirm = |drv: &mut Driver| {
        drv.new_answer().map_err(|e| {
            progress(
                drv,
                e.context("its log could not be read to confirm the answer"),
            )
        })
    };
    while !confirm(&mut drv)? && start.elapsed() < CONFIRM {
        std::thread::sleep(Duration::from_millis(300));
    }
    // A submit is in the log within about a second, so none by now is evidence against
    // it: unless the dialog has left the screen, the answer did not take.
    if drv.landed.is_none() && drv.still_open() && !confirm(&mut drv)? {
        drv.closed = false;
        return Err(progress(
            &drv,
            anyhow::anyhow!(
                "the answer did not take: its dialog is still open and Claude's log shows no answer"
            ),
        ));
    }
    if let Some((id, true)) = &drv.landed {
        // Esc at the device as cx's last key went in: the agent got a rejection.
        return Err(progress(
            &drv,
            anyhow::anyhow!(
                "its dialog was cancelled at the device (Claude logged a rejection, {id}): \
                 the answer did not reach the agent"
            ),
        ));
    }
    out.tool_use = drv.landed.map(|l| l.0);
    Ok(out)
}

/// What an error after `pressed` keys says about them: nothing sent, or how many went in
/// and, unless the dialog is known to have closed, that it may be part-answered.
fn sent(pressed: usize, closed: bool, id: &str) -> String {
    let keys = match pressed {
        0 => return "nothing sent".to_owned(),
        1 => "1 key".to_owned(),
        n => format!("{n} keys"),
    };
    if closed {
        format!("{keys} sent; its dialog closed")
    } else {
        format!("stopped after {keys}: its dialog may be part-answered (`cx read {id} --screen`)")
    }
}
/// The keys of one answer to the open question `k`: every key but the last must leave
/// the dialog open ([`Driver::step`]). Returns whether the last closed it.
fn drive(
    drv: &mut Driver,
    shown: &Shown,
    r: &Request,
    k: usize,
    answered: impl Fn(&Dialog) -> bool + Copy,
) -> Result<bool> {
    let digit = |n: usize| char::from(b'0' + n as u8).to_string();
    let ticked = |row: usize| {
        move |d: &Dialog| {
            d.active == k
                && d.shown
                    .as_ref()
                    .is_some_and(|s| s.rows.get(row).is_some_and(|r| r.checked))
        }
    };
    let other = shown.other();
    if !shown.multi {
        if let Some(n) = r.options.first() {
            // A digit chooses and moves on.
            return drv.key(digit(*n).as_bytes(), "the choice", answered);
        }
        let text = r.other.as_deref().unwrap_or_default();
        drv.cursor_to(other)?;
        // Digits typed on this row are text (2.1.353, checked live), so the text goes
        // as it is.
        drv.step(text.as_bytes(), "the typed answer", |d| {
            typed(d, k, other, text)
        })?;
        return drv.key(b"\r", "the answer", answered);
    }
    // Multi-select: digits tick, then Enter on its Next/Submit row.
    for n in &r.options {
        drv.step(digit(*n).as_bytes(), "the tick", ticked(n - 1))?;
    }
    if let Some(text) = r.other.as_deref() {
        anyhow::ensure!(other < OPTIONS_MAX, "its free-text row has no number key");
        drv.step(digit(other + 1).as_bytes(), "the tick", ticked(other))?;
        drv.cursor_to(other)?;
        drv.step(text.as_bytes(), "the typed answer", |d| {
            typed(d, k, other, text)
        })?;
        // Enter leaves the text row for the Next/Submit row.
        let next = shown.rows.len();
        drv.step(b"\r", "leaving the text row", move |d| {
            d.shown.as_ref().and_then(|s| s.cursor) == Some(next)
        })?;
    }
    drv.cursor_to(shown.rows.len())?;
    drv.key(b"\r", "the answer", answered)
}
/// The answer a log increment shows: a result for an AskUserQuestion call written in it or
/// in any read before (`calls`, kept up to date), that was not there before the answer
/// began.
fn landed(
    calls: &mut HashSet<String>,
    results_before: &HashSet<String>,
    asks: session_log::Asks,
) -> Option<(String, bool)> {
    calls.extend(asks.calls);
    asks.results
        .into_iter()
        .rev()
        .find(|(id, _)| calls.contains(id) && !results_before.contains(id))
}
/// The free-text row shows `text`: its label and the lines it wraps onto, compared
/// without whitespace (a wrap may fall inside a word).
fn typed(d: &Dialog, k: usize, row: usize, text: &str) -> bool {
    d.active == k
        && d.shown.as_ref().is_some_and(|s| {
            s.rows.get(row).is_some_and(|r| {
                squeeze(&format!("{}{}", r.label, r.description)) == squeeze(&self::text(text))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(screen: &str) -> Vec<String> {
        screen.lines().map(str::to_owned).collect()
    }
    /// Styled rows: the tab bar with `open` in reverse video (as Claude draws it, the
    /// space before the label inside), others plain.
    fn styled(screen: &str, open: &str) -> Vec<String> {
        screen
            .lines()
            .map(|l| {
                if l.starts_with("  Ask  ") {
                    l.replacen(&format!(" {open}"), &format!("\x1b[1;7m {open}\x1b[0m"), 1)
                } else {
                    l.to_owned()
                }
            })
            .collect()
    }

    // Captured from Claude Code 2.1.353 (2026-12-19), a 2-question dialog.
    const TWO: &str = "\
────────────────────────────────────────
  Ask  Color   Toppings   Submit

  Pick a color
  ❯ 1. Red
       Red
    2. Green
       Green
    3. Blue
       Blue
    4. Type something else

  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel
────────────────────────────────── q-probe ─";
    const MULTI: &str = "\
────────────────────────────────────────
  Ask  Color ✔   Toppings ✔   Submit

  Pick toppings
    1. [✔] Cheese
           Cheese
    2. [ ] Ham
           Ham
    3. [✔] Olives
           Olives
  ❯ 4. [✔] pineapple
       Next

  ↑/↓ to navigate · enter to confirm · ctrl+g to edit in VS Code · esc to cancel";
    const ONE: &str = "\
────────────────────────────────────────
  Ask · Target

  │ Which deployment target should the nightly build use for the integration
  │ environment?
  ❯ 1. Staging
       The shared staging cluster that mirrors production settings closely,
       including the database replicas and the cache tier
    2. Local
       Your own machine
    3. Type something else

  ↑/↓ to navigate · enter to select · esc to cancel";
    const SUBMIT: &str = "\
────────────────────────────────────────
  Ask  Fruit ✔   Sides ✔   Drink ✔   Submit

  Fruit:  Mango
  Sides:  Fries, Soup
  Drink:  Tea

  ❯ 1. Submit answers
    2. Cancel

  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel";

    #[test]
    fn a_dialog_is_read_from_the_screen() {
        let d = dialog(&lines(TWO), &styled(TWO, "Color")).unwrap();
        assert_eq!(
            d.tabs,
            vec![("Color".into(), false), ("Toppings".into(), false)]
        );
        assert_eq!(d.active, 0);
        let s = d.shown.unwrap();
        assert_eq!(
            (s.question.as_str(), s.multi, s.next, s.cursor),
            ("Pick a color", false, false, Some(0))
        );
        let labels: Vec<&str> = s.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Red", "Green", "Blue", OTHER]);
        assert_eq!(s.rows[0].description, "Red");

        let d = dialog(&lines(ONE), &lines(ONE)).unwrap();
        assert_eq!((d.tabs.len(), d.active), (1, 0));
        let s = d.shown.unwrap();
        assert_eq!(
            s.question,
            "Which deployment target should the nightly build use for the integration environment?"
        );
        assert_eq!(
            s.rows[0].description,
            "The shared staging cluster that mirrors production settings closely, including the \
             database replicas and the cache tier"
        );
        assert_eq!(s.options().len(), 2);

        let d = dialog(&lines(MULTI), &styled(MULTI, "Toppings ✔")).unwrap();
        assert_eq!((d.active, d.tabs[0].1, d.tabs[1].1), (1, true, true));
        let s = d.shown.unwrap();
        assert!(s.multi && s.next);
        assert_eq!(s.cursor, Some(3));
        let checked: Vec<bool> = s.rows.iter().map(|r| r.checked).collect();
        assert_eq!(checked, [true, false, true, true]);
        assert_eq!(s.rows[3].label, "pineapple");

        let d = dialog(&lines(SUBMIT), &styled(SUBMIT, "Submit")).unwrap();
        assert_eq!((d.active, d.shown.is_none(), d.on_submit), (3, true, true));
    }

    #[test]
    fn the_cursor_on_the_free_text_row_is_still_the_dialog() {
        // Captured from Claude Code 2.1.353: the hint changes on that row.
        let on_other = TWO
            .replace("  ❯ 1. Red", "    1. Red")
            .replace("    4. Type something else", "  ❯ 4. Type something else")
            .replace(
                "↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel",
                "enter to submit · ctrl+g to edit in VS Code · esc to cancel",
            );
        let d = dialog(&lines(&on_other), &styled(&on_other, "Color")).unwrap();
        assert_eq!(d.shown.unwrap().cursor, Some(3));
    }

    #[test]
    fn what_is_not_a_readable_dialog_is_refused_with_why() {
        let why = |screen: &str, styled_rows: Vec<String>| {
            dialog(&lines(screen), &styled_rows).unwrap_err()
        };
        assert!(why("❯ \n  ⏵⏵ bypass permissions on", vec![]).contains("no question dialog"));
        // The open tab unknown (no reverse video, or the screen moved under the read).
        assert!(why(TWO, lines(TWO)).contains("which of its questions"));
        assert!(why(TWO, vec![]).contains("changed while read"));
        // Tabs cut off at the right edge.
        let cut = TWO.replace("   Submit", "");
        assert!(why(&cut, styled(&cut, "Color")).contains("do not fit"));
        // Numbering that skips a row.
        let skip = TWO.replace("3. Blue", "5. Blue");
        assert!(why(&skip, styled(&skip, "Color")).contains("numbered"));
        // A numbered row after the free-text row.
        let extra = TWO.replace(
            "    4. Type something else",
            "    4. Type something else\n    5. Chat about this",
        );
        assert!(why(&extra, styled(&extra, "Color")).contains("last row is not its free-text row"));
        // Checkboxes on some rows only.
        let mixed = MULTI.replace("2. [ ] Ham", "2. Ham");
        assert!(why(&mixed, styled(&mixed, "Toppings ✔")).contains("laid out"));
    }

    #[test]
    fn screen_text_is_sanitized_and_capped() {
        let evil = ONE
            .replace("Staging", "Sta\u{202e}ging\u{7}")
            .replace("Your own machine", &"x".repeat(5000));
        let s = dialog(&lines(&evil), &lines(&evil)).unwrap().shown.unwrap();
        assert_eq!(s.rows[0].label, "Staging");
        assert!(s.rows[1].description.chars().count() <= TEXT_CAP);
        assert_eq!(reversed("a\x1b[1;7m Tab ✔ \x1b[0mb"), " Tab ✔ ");
        assert_eq!(plain("\x1b[1mAsk\x1b[0m x"), "Ask x");
    }

    const CONV: &str = "619b6312-51f5-4e66-be61-975751df75ea";

    #[test]
    fn the_open_question_and_its_identity() {
        let d = dialog(&lines(TWO), &styled(TWO, "Color")).unwrap();
        let p = pending_of(&d, Some("toolu_1"), CONV).unwrap();
        assert_eq!(p.current, 1);
        assert_eq!(p.questions[0].question.as_deref(), Some("Pick a color"));
        assert_eq!(p.questions[0].options.as_ref().unwrap().len(), 3);
        // The question not on screen: its header only.
        assert_eq!(
            (
                p.questions[1].header.as_str(),
                p.questions[1].question.as_ref()
            ),
            ("Toppings", None)
        );
        let (dialog_part, k, _) = parse_token(&p.tool_use).unwrap();
        assert_eq!((dialog_part.len(), k), (16, 1));
        // Another tab open: the same dialog, another question, so another identity
        // (an answer to question 1 is never typed into question 2).
        let other_tab = dialog(&lines(MULTI), &styled(MULTI, "Toppings ✔")).unwrap();
        let q = pending_of(&other_tab, Some("toolu_1"), CONV).unwrap();
        assert_eq!(parse_token(&q.tool_use).unwrap().0, dialog_part);
        assert_ne!(q.tool_use, p.tool_use);
        // The same headers asked again with other options or text: another question.
        let swapped = TWO.replace("1. Red", "1. Teal");
        let r = pending_of(
            &dialog(&lines(&swapped), &styled(&swapped, "Color")).unwrap(),
            Some("toolu_1"),
            CONV,
        )
        .unwrap();
        assert_eq!(parse_token(&r.tool_use).unwrap().0, dialog_part);
        assert_ne!(r.tool_use, p.tool_use);
        let reworded = TWO.replace("Pick a color", "Pick a colour");
        let r = pending_of(
            &dialog(&lines(&reworded), &styled(&reworded, "Color")).unwrap(),
            Some("toolu_1"),
            CONV,
        )
        .unwrap();
        assert_ne!(r.tool_use, p.tool_use);
        // Another answer (or Esc) since, or another conversation: another dialog.
        for (answered, conv) in [
            (Some("toolu_2"), CONV),
            (None, CONV),
            (Some("toolu_1"), "0b5c2f8e-4a51-4f5a-9d0e-1c2d3e4f5a6b"),
        ] {
            let t = pending_of(&d, answered, conv).unwrap().tool_use;
            assert_ne!(parse_token(&t).unwrap().0, dialog_part);
        }
        // The Submit step is no open question.
        let s = dialog(&lines(SUBMIT), &styled(SUBMIT, "Submit")).unwrap();
        assert!(pending_of(&s, None, CONV)
            .unwrap_err()
            .contains("Submit step"));
    }

    #[test]
    fn option_descriptions_are_part_of_the_question_shown() {
        let token = |screen: &str| {
            let d = dialog(&lines(screen), &lines(screen)).unwrap();
            pending_of(&d, Some("toolu_1"), CONV).unwrap().tool_use
        };
        let shown = token(ONE);
        // The same labels, another meaning: another question.
        assert_ne!(
            token(&ONE.replace("Your own machine", "The production cluster")),
            shown
        );
        // The same text wrapped at another width: the same question.
        let rewrapped = ONE
            .replace(
                "  │ Which deployment target should the nightly build use for the integration\n  │ environment?",
                "  │ Which deployment target should the nightly build use for the\n  │ integration environment?",
            )
            .replace(
                "closely,\n       including the database",
                "closely, including\n       the database",
            );
        assert_ne!(rewrapped, ONE);
        assert_eq!(token(&rewrapped), shown);
    }

    /// Log lines as Claude 2.1.353 writes them.
    fn ask_line(id: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"AskUserQuestion","input":{{"questions":[]}}}}]}}}}"#
        )
    }
    fn result_line(id: &str, error: bool) -> String {
        format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","is_error":{error},"content":"x"}}]}}}}"#
        )
    }
    const QUEUED: &str = r#"{"type":"queue-operation","operation":"enqueue","content":"x"}"#;

    #[test]
    fn an_answer_is_matched_to_its_call_wherever_the_log_wrote_it() {
        let asks = |l: &[String]| session_log::claude_asks(l.join("\n").as_bytes());
        // The tail read when the answer begins: an earlier answered call, and the open
        // call already written because something else was logged while it was open.
        let before = asks(&[
            ask_line("toolu_old"),
            result_line("toolu_old", false),
            ask_line("toolu_open"),
            QUEUED.into(),
        ]);
        let mut calls: HashSet<String> = before.calls.iter().cloned().collect();
        let results_before: HashSet<String> = before.results.iter().map(|r| r.0.clone()).collect();
        // A later read holds only its result.
        assert_eq!(
            landed(&mut calls, &results_before, asks(&[QUEUED.into()])),
            None
        );
        assert_eq!(
            landed(
                &mut calls,
                &results_before,
                asks(&[result_line("toolu_open", false)])
            ),
            Some(("toolu_open".into(), false))
        );
        // The call written only with its result, in the same read; a rejection is told.
        let mut calls = HashSet::new();
        assert_eq!(
            landed(
                &mut calls,
                &HashSet::new(),
                asks(&[ask_line("toolu_new"), result_line("toolu_new", true)])
            ),
            Some(("toolu_new".into(), true))
        );
        // Results of other tools, or of calls answered before, are no answer.
        let mut calls: HashSet<String> = ["toolu_old".to_string()].into();
        assert_eq!(
            landed(
                &mut calls,
                &results_before,
                asks(&[
                    result_line("toolu_bash", false),
                    result_line("toolu_old", false)
                ])
            ),
            None
        );
    }

    #[test]
    fn tokens_parse_only_as_cx_question_prints_them() {
        let t = token(&"a".repeat(16), 2, &"0".repeat(16));
        assert_eq!(
            parse_token(&t),
            Some(("aaaaaaaaaaaaaaaa", 2, "0000000000000000"))
        );
        for bad in [
            "toolu_01abc".to_string(),
            "ask-0000000000000000".into(),
            token("short", 1, &"0".repeat(16)),
            token(&"a".repeat(16), 0, &"0".repeat(16)),
            token(&"a".repeat(16), 99, &"0".repeat(16)),
            format!("{t}-extra"),
            t.replace('0', "g"),
        ] {
            assert_eq!(parse_token(&bad), None, "{bad}");
        }
    }

    fn request(options: Vec<usize>, other: Option<&str>) -> Request {
        Request {
            tool_use: "ask-0".into(),
            question: None,
            options,
            other: other.map(str::to_owned),
        }
    }

    #[test]
    fn choices_the_question_cannot_take_are_refused_before_any_key() {
        let single = dialog(&lines(TWO), &styled(TWO, "Color"))
            .unwrap()
            .shown
            .unwrap();
        assert!(check_choice(&single, &request(vec![2], None)).is_ok());
        assert!(check_choice(&single, &request(vec![], Some("Mauve"))).is_ok());
        let why = |s: &Shown, r: Request| check_choice(s, &r).unwrap_err().to_string();
        assert!(why(&single, request(vec![0], None)).contains("not one of its 3"));
        assert!(why(&single, request(vec![4], None)).contains("not one of its 3"));
        assert!(why(&single, request(vec![1, 2], None)).contains("takes one option"));
        assert!(why(&single, request(vec![], Some("two\nlines"))).contains("one line"));
        assert!(why(&single, request(vec![], Some("  "))).contains("one line"));
        assert!(why(&single, request(vec![], Some("bell\u{7}"))).contains("control"));
        // A tab is a key in the dialog; bidi controls show other text than is sent.
        assert!(why(&single, request(vec![], Some("a\tb"))).contains("no tabs"));
        assert!(why(&single, request(vec![], Some("ab\u{202e}c"))).contains("bidi"));
        assert!(why(&single, request(vec![], Some(&"x".repeat(501)))).contains("over 500"));
        // Leading digits are text on that row (checked live on 2.1.353).
        assert!(check_choice(&single, &request(vec![], Some("2 servers"))).is_ok());
        let mut multi = dialog(&lines(MULTI), &styled(MULTI, "Toppings ✔"))
            .unwrap()
            .shown
            .unwrap();
        // Someone ticked or typed already.
        assert!(why(&multi, request(vec![2], None)).contains("someone"));
        for r in &mut multi.rows {
            r.checked = false;
        }
        assert!(why(&multi, request(vec![2], None)).contains("free-text row"));
        multi.rows[3].label = OTHER.into();
        assert!(check_choice(&multi, &request(vec![1, 3], None)).is_ok());
        assert!(why(&multi, request(vec![1, 1], None)).contains("twice"));
        // A line after the free-text row: not a layout cx knows.
        let mut tail = multi.clone();
        tail.rows[3].description = "Plan mode".into();
        assert!(why(&tail, request(vec![1], None)).contains("a line follows"));
    }

    #[test]
    fn arguments_cx_checks_are_refused_with_why() {
        let parse = |t: Option<&str>, o: &[&str], q: Option<&str>| {
            Request::parse(
                t.map(str::to_owned),
                &o.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                None,
                q.map(str::to_owned),
            )
            .map_err(|e| format!("{e:#}"))
        };
        let r = parse(Some("ask-a-1-b"), &["1", "3"], Some("1")).unwrap();
        assert_eq!((r.options, r.question), (vec![1, 3], Some(1)));
        assert!(parse(None, &["1"], None)
            .unwrap_err()
            .contains("give --tool-use"));
        for bad in ["abc", "-1", "0"] {
            let why = parse(Some("t"), &[bad], None).unwrap_err();
            assert!(
                why.contains(&format!("--option {bad}: not a number")),
                "{why}"
            );
            assert!(why.ends_with("nothing sent"), "{why}");
        }
        assert!(parse(Some("t"), &["1"], Some("x"))
            .unwrap_err()
            .contains("--question x"));
    }

    #[test]
    fn what_was_sent_is_said_plainly() {
        assert_eq!(sent(0, false, "cx-1"), "nothing sent");
        assert_eq!(
            sent(1, false, "cx-1"),
            "stopped after 1 key: its dialog may be part-answered (`cx read cx-1 --screen`)"
        );
        assert!(sent(3, false, "cx-1").starts_with("stopped after 3 keys:"));
        // A closed or cancelled dialog is not part-answered.
        assert_eq!(sent(1, true, "cx-1"), "1 key sent; its dialog closed");
        assert_eq!(sent(2, true, "cx-1"), "2 keys sent; its dialog closed");
    }

    #[test]
    fn typed_text_is_matched_across_wrapped_rows() {
        let mut d = dialog(&lines(TWO), &styled(TWO, "Color")).unwrap();
        let s = d.shown.as_mut().unwrap();
        s.rows[3].label = "a long answer that wr".into();
        s.rows[3].description = "aps onto the next row".into();
        assert!(typed(
            &d,
            0,
            3,
            "a long answer that wraps onto the next row"
        ));
        assert!(!typed(&d, 0, 3, "a long answer"));
        assert!(!typed(
            &d,
            1,
            3,
            "a long answer that wraps onto the next row"
        ));
    }

    #[test]
    fn only_claude_has_an_asker_for_now() {
        assert!(asker("claude").is_ok());
        for p in ["codex", "opencode", "agy", "shell"] {
            assert_eq!(
                asker(p).err().unwrap(),
                format!("questions are not supported for {p}")
            );
        }
    }
}
