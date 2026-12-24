//! What came in after a handoff was written, as the section a self-clear adds to it: the
//! user's words whole, answers with their question, helpers' reports shortened, each with
//! its time. The new conversation used to be told to read it from the old log itself, and
//! 49 of 54 got a cut mass of raw lines (12-24).
use super::secret;
use crate::session_log::{Later, Said};

/// A message of a person's, whole up to this many characters (assumed: 6,000, some two
/// pages; a longer one is mostly a pasted log); with many of them, up to the next that
/// keeps all within `PERSON_ALL`. One cut short says so, and where the rest is.
const PERSON: [usize; 4] = [6000, 2000, 800, 300];
const PERSON_ALL: usize = 24_000;
/// The start of a report shown, its first paragraphs being its result (assumed: reports
/// run to a median of 3,800 characters), and of all of them; past that the oldest keep
/// only their first line.
const REPORT: usize = 1500;
const REPORT_ALL: usize = 12_000;
/// The old conversation's last words after what came in.
const REPLY: usize = 600;
/// Reports listed at most, the newest.
const REPORTS: usize = 40;

/// Whether a note holds such a section (one with items), not only where a log is.
pub(super) fn is_section(note: &str) -> bool {
    note.contains("\n### ")
}

/// One item: its line, what stands under it, and whether it counts as a report.
struct Item {
    head: String,
    body: String,
    report: bool,
    byte: u64,
}

/// Where an item is in the log, counted from 1 as `tail -c +N` counts.
fn place(l: &Later) -> u64 {
    l.byte + 1
}

/// `text` as a quote, so a heading or a marker in it is not one of the handoff's.
fn quote(text: &str) -> String {
    text.lines()
        .map(|l| match l.trim_end() {
            "" => ">\n".to_string(),
            l => format!("> {}\n", l.replace("<!--", "<\\!--")),
        })
        .collect()
}

/// `text` within `max` characters, cut at a line's or a word's end; how many are left out.
fn cut(text: &str, max: usize) -> (&str, usize) {
    let all = text.chars().count();
    if all <= max {
        return (text, 0);
    }
    let end = text
        .char_indices()
        .nth(max)
        .map_or(text.len(), |(at, _)| at);
    let head = &text[..end];
    let least = end / 2;
    let end = head
        .rfind('\n')
        .filter(|at| *at >= least)
        .or_else(|| head.rfind(' ').filter(|at| *at >= least))
        .unwrap_or(end);
    let head = head[..end].trim_end();
    (head, all - head.chars().count())
}

/// A text shortened to `max` as a quote, and where the rest is.
fn shortened(text: &str, max: usize, byte: u64) -> String {
    let (head, left) = cut(text, max);
    let mut out = quote(head);
    if left > 0 {
        // A helper's last line may be the one a program reads (`REPORT repo=…`): kept.
        let last = text.trim_end().lines().last().unwrap_or("");
        if last.starts_with("REPORT ") && !head.ends_with(last) && last.chars().count() <= 600 {
            out += &format!("> …\n{}", quote(last));
        }
        out += &format!("\n(Cut short: {left} more characters, BYTE {byte}.)\n");
    }
    out
}

const LEFT_OUT: &str = "Left out: it may hold a password or a key, and a handoff can end up in \
                        git. Read it in the log, and copy none of it into a file";

/// The section's items, or None when nothing came in.
fn items(later: &[Later], person_max: usize, time: &dyn Fn(Option<&str>) -> String) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    // The agent's last words since the last thing that came in, and since when.
    let mut reply: Option<(&str, u64)> = None;
    let mut asked = "";
    // Once something of theirs is left out, what follows may repeat it: judged as strictly.
    let told = std::cell::Cell::new(false);
    let answer = |reply: &mut Option<(&str, u64)>, out: &mut Vec<Item>| {
        if let (Some((text, byte)), Some(last)) = (reply.take(), out.last_mut()) {
            last.body += "\nThe old conversation's last words after that:\n\n";
            last.body += &if secret::may_hold(text, told.get()) {
                format!("{LEFT_OUT} (BYTE {byte}).\n")
            } else {
                shortened(text, REPLY, byte)
            };
        }
    };
    // A helper reports each time it stops: only its last report is shown.
    let last_of = |task: &str| {
        later
            .iter()
            .rev()
            .find(|l| matches!(&l.what, Said::Report { task: t, .. } if t == task))
            .map(place)
    };
    for l in later {
        let when = time(l.at.as_deref());
        let byte = place(l);
        let add = |out: &mut Vec<Item>, head: String, body: String, report: bool| {
            let head = format!("### {when} {}\n", head.replace("<!--", "<\\!--"));
            out.push(Item {
                head,
                body,
                report,
                byte,
            });
        };
        let hidden = || format!("\n{LEFT_OUT} (BYTE {byte}).\n");
        match &l.what {
            Said::Agent(text) => {
                asked = text;
                // (Its words before anything came in are the end of the turn that asked.)
                if !out.is_empty() {
                    reply = Some((text, byte));
                }
                continue;
            }
            Said::Person { text, image } => {
                answer(&mut reply, &mut out);
                let body = if secret::may_hold(text, true) || secret::may_answer(asked, text) {
                    told.set(true);
                    hidden()
                } else {
                    let mut body = format!("\n{}", shortened(text, person_max, byte));
                    if *image {
                        body += &format!("\n(With an image: BYTE {byte}.)\n");
                    }
                    body
                };
                add(&mut out, "The user".into(), body, false);
            }
            Said::Answers(pairs) => {
                answer(&mut reply, &mut out);
                let mut body = String::new();
                for (q, a) in pairs {
                    body += "\n";
                    let holds = |t: &str| secret::may_hold(t, true);
                    if holds(q) || holds(a) || secret::may_answer(q, a) {
                        told.set(true);
                        body += &format!("{LEFT_OUT} (BYTE {byte}).\n");
                        continue;
                    }
                    let (q, left) = cut(q, 1500);
                    let more = if left > 0 { " …" } else { "" };
                    let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
                    body += &format!("Asked: {}{more}\n\n", q.replace("<!--", "<\\!--"));
                    body += &shortened(a, person_max, byte);
                }
                add(&mut out, "The user answered".into(), body, false);
            }
            Said::Interrupted => {
                answer(&mut reply, &mut out);
                add(
                    &mut out,
                    "The user interrupted the turn".into(),
                    String::new(),
                    false,
                );
            }
            Said::Message { from, text } => {
                let body = if secret::may_hold(text, told.get()) {
                    hidden()
                } else {
                    format!("\n{}", shortened(text, REPORT, byte))
                };
                add(&mut out, format!("Message from {from}"), body, true);
            }
            Said::Report {
                task,
                summary,
                result,
                output,
            } => {
                let holds = |t: &str| secret::may_hold(t, told.get());
                let hide = holds(result) || holds(summary);
                let head = match hide || summary.is_empty() {
                    true => "A background report".to_string(),
                    false => format!("Report: {summary}"),
                };
                let later_one = !task.is_empty() && last_of(task) != Some(byte);
                let mut body = if hide {
                    hidden()
                } else if later_one && !result.is_empty() {
                    format!("\nIt reported again later. (This one: BYTE {byte}.)\n")
                } else if !result.is_empty() {
                    format!("\n{}", shortened(result, REPORT, byte))
                } else {
                    String::new()
                };
                if let Some(file) = output {
                    body += &format!("\nIts output: {file}\n");
                }
                add(&mut out, head, body, true);
            }
        }
        reply = None;
    }
    answer(&mut reply, &mut out);
    out
}

/// The section's text for what came `later` (oldest first) in the log at `transcript`;
/// None when nothing did. `offset`: seconds east of UTC here; `edited`: when the handoff
/// itself was last written; `cut_off`: the log held more before `later` than cx reads.
pub(super) fn section(
    later: &[Later],
    transcript: &str,
    offset: i64,
    edited: Option<u64>,
    cut_off: bool,
) -> Option<String> {
    let first = later.iter().find(|l| !matches!(l.what, Said::Agent(_)))?;
    let secs = |at: Option<&str>| at.and_then(crate::session_log::epoch);
    let time = |at: Option<&str>| secs(at).map_or("(no time)".into(), |t| clock(t, offset));
    let mut items = Vec::new();
    for max in PERSON {
        items = self::items(later, max, &time);
        let said: usize = items
            .iter()
            .filter(|i| !i.report)
            .map(|i| i.body.len())
            .sum();
        if said <= PERSON_ALL {
            break;
        }
    }
    // The newest reports are shown, older ones by their first line, the oldest counted.
    let mut left = REPORT_ALL;
    let mut listed = 0;
    let mut dropped = 0;
    for i in items.iter_mut().rev().filter(|i| i.report) {
        listed += 1;
        if listed > REPORTS {
            i.head.clear();
            i.body.clear();
            dropped += 1;
        } else if i.body.len() > left {
            i.body = format!("\n(Its text is left out for length: BYTE {}.)\n", i.byte);
            left = 0;
        } else {
            left -= i.body.len();
        }
    }
    let east = if offset < 0 { '-' } else { '+' };
    let zone = offset.abs() / 60;
    let mut out = format!(
        "cx added this at the clear, from the old conversation's log: what came in after this \
         handoff was written, oldest first (times are local, UTC{east}{:02}:{:02}). Where it \
         differs from the text above, this is newer.",
        zone / 60,
        zone % 60
    );
    if let Some(t) = edited.filter(|t| secs(first.at.as_deref()).is_some_and(|f| *t > f + 1)) {
        out += &format!(
            " But the handoff was written again at {}, so it may already take in what came before \
             then.",
            clock(t, offset)
        );
    }
    let log = match transcript.contains([' ', '\'']) {
        true => super::sh_quote(transcript),
        false => transcript.to_owned(),
    };
    out += &format!(
        "\n\nAn item cut short or left out names its BYTE in that log: `tail -c +BYTE {log} | head \
         -n 1` prints it whole.\n"
    );
    if cut_off {
        out += "\nThe log grew by more than cx reads here: the oldest of it is missing.\n";
    }
    if dropped > 0 {
        out += &format!("\n{dropped} older reports are not listed.\n");
    }
    for i in items.iter().filter(|i| !i.head.is_empty()) {
        out += &format!("\n{}{}", i.head, i.body);
    }
    Some(out)
}

/// `12-24 00:15` at `t`, `offset` seconds east of UTC.
fn clock(t: u64, offset: i64) -> String {
    let t = (t as i64 + offset) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both point to values of this frame.
    if unsafe { libc::gmtime_r(&t, &mut tm) }.is_null() {
        return "(no time)".into();
    }
    format!(
        "{:02}-{:02} {:02}:{:02}",
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// Seconds east of UTC on this machine at `t`.
pub(super) fn offset_at(t: u64) -> i64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    // SAFETY: both point to values of this frame.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff
}
