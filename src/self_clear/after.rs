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
        // What it said to a person stays, whatever came next: it may ask them something.
        let said = !matches!(l.what, Said::Agent(_));
        if said && out.last().is_some_and(|i| !i.report) {
            answer(&mut reply, &mut out);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "/p/c1.jsonl";
    /// `what` came at 06:15 UTC and then a minute apart, each line 100 bytes after the last.
    fn came(what: Vec<Said>) -> Vec<Later> {
        what.into_iter()
            .enumerate()
            .map(|(i, what)| Later {
                at: Some(format!("2026-12-24T06:{:02}:00.000Z", 15 + i)),
                byte: 100 * (i as u64 + 1),
                what,
            })
            .collect()
    }
    fn person(text: &str) -> Said {
        Said::Person {
            text: text.into(),
            image: false,
        }
    }
    fn report(task: &str, summary: &str, result: &str) -> Said {
        Said::Report {
            task: task.into(),
            summary: summary.into(),
            result: result.into(),
            output: None,
        }
    }
    fn shown(what: Vec<Said>) -> String {
        section(&came(what), LOG, -6 * 3600, None, false).unwrap()
    }

    #[test]
    fn nothing_that_came_in_is_no_section() {
        assert_eq!(section(&[], LOG, 0, None, false), None);
        let own = came(vec![Said::Agent("Cycling now.".into())]);
        assert_eq!(section(&own, LOG, 0, None, false), None);
    }

    /// A message is whole, with its local time, as a quote; an answer has its question;
    /// the old conversation's own last words follow what they answered.
    #[test]
    fn a_persons_words_are_whole_with_their_time() {
        let long = "Use the blue one, not the red one.\n\n".repeat(150);
        let got = shown(vec![
            Said::Agent("Handoff written.".into()),
            person(&long),
            Said::Agent("I looked at both.".into()),
            Said::Agent("Blue it is; the next session changes it.".into()),
            Said::Answers(vec![
                ("Which size?".into(), "Large".into()),
                ("Which\nfont?".into(), "Mono\nas in the docs".into()),
            ]),
            Said::Interrupted,
            Said::Agent("Stopped. Should I undo it?".into()),
            report("a1", "Agent \"W1\" finished", "ok"),
            Said::Agent("W1 noted.".into()),
            report("a2", "Agent \"W2\" finished", "ok"),
        ]);
        assert!(is_section(&got));
        // What it asked them stays though a report came next; its words on a report do not.
        assert!(got.contains("> Stopped. Should I undo it?\n") && !got.contains("W1 noted"));
        assert!(got.contains("times are local, UTC-06:00"), "{got}");
        assert!(got.contains("\n### 12-24 00:16 The user\n\n> Use the blue one"));
        assert_eq!(
            got.matches("> Use the blue one, not the red one.\n")
                .count(),
            150
        );
        assert!(!got.contains("Cut short"), "{got}");
        assert!(got.contains(
            "The old conversation's last words after that:\n\n> Blue it is; the next session \
             changes it.\n"
        ));
        assert!(!got.contains("Handoff written") && !got.contains("I looked at both"));
        assert!(got.contains(
            "\n### 12-24 00:19 The user answered\n\nAsked: Which size?\n\n> Large\n\nAsked: \
             Which font?\n\n> Mono\n> as in the docs\n"
        ));
        assert!(got.contains("\n### 12-24 00:20 The user interrupted the turn\n"));
        assert!(!got.contains("written again"));
    }

    /// Past the bound a message is cut, and says so with where the rest is, counted as the
    /// command it names counts.
    #[test]
    fn a_long_message_is_never_cut_silently() {
        let got = shown(vec![person(&"word ".repeat(3000))]);
        assert!(
            got.contains("(Cut short: ") && got.contains("BYTE 101.)"),
            "{got}"
        );
        assert!(got.contains("`tail -c +BYTE /p/c1.jsonl | head -n 1`"));
        // Many long ones share the space: each still shows its start and says it is cut.
        let many = shown(
            (0..12)
                .map(|i| person(&format!("ask {i} {}", "word ".repeat(1000))))
                .collect(),
        );
        assert!(many.len() < PERSON_ALL + 6000, "{}", many.len());
        for i in 0..12 {
            assert!(many.contains(&format!("> ask {i} word")), "{i}");
        }
        assert_eq!(many.matches("(Cut short: ").count(), 12);
    }

    /// Only reports: shortened to their start, a last line for programs kept, with where the
    /// rest is; a helper that reported twice shows its last; a command's says its file.
    #[test]
    fn a_report_is_shortened_and_says_where_the_rest_is() {
        let long = format!(
            "**Result:** the parser is done.\n\n{}\nREPORT repo=/r branch=b sha=1 gate=pass",
            "Detail of how it went. ".repeat(200)
        );
        let got = shown(vec![
            report("a1", "Agent \"Parser\" finished", "half done"),
            report("a1", "Agent \"Parser\" finished", &long),
            Said::Report {
                task: "b1".into(),
                summary: "Background command \"Build\" completed (exit code 0)".into(),
                result: String::new(),
                output: Some("/t/b1.output".into()),
            },
            Said::Message {
                from: "the session orchestrator".into(),
                text: "hold the release".into(),
            },
        ]);
        assert!(
            got.contains("### 12-24 00:16 Report: Agent \"Parser\" finished\n\n> **Result:** the")
        );
        assert!(
            got.contains("> …\n> REPORT repo=/r branch=b sha=1 gate=pass\n"),
            "{got}"
        );
        assert!(got.contains("BYTE 201.)"));
        assert!(got.len() < 3500, "{}", got.len());
        assert!(!got.contains("half done"));
        assert!(got.contains("It reported again later. (This one: BYTE 101.)"));
        assert!(got.contains("(exit code 0)\n\nIts output: /t/b1.output\n"));
        assert!(got.contains("### 12-24 00:18 Message from the session orchestrator\n\n> hold the"));
        // A flood: the newest are shown, the others by their first line, the oldest counted.
        let flood = shown(
            (0..60)
                .map(|i| {
                    report(
                        &format!("t{i}"),
                        &format!("Agent \"n{i}\" finished"),
                        &"done. ".repeat(400),
                    )
                })
                .collect(),
        );
        assert!(flood.contains("\n20 older reports are not listed.\n"));
        assert!(
            !flood.contains("\"n19\"") && flood.contains("\"n20\"") && flood.contains("\"n59\"")
        );
        assert!(flood.contains("Its text is left out for length"));
        assert!(flood.len() < REPORT_ALL + 8000, "{}", flood.len());
    }

    /// A message that may hold a secret is left out whole and pointed to, also when only its
    /// question tells, and when the agent says it back.
    #[test]
    fn a_secret_never_reaches_the_handoff() {
        let got = shown(vec![
            person("log in as bob, the password is sunflower"),
            Said::Agent("Logged in with password: sunflower".into()),
            person("then go on with the tests"),
            Said::Answers(vec![
                ("What is the Wi-Fi password?".into(), "Harbor5759".into()),
                ("Which colour?".into(), "Blue".into()),
            ]),
            report(
                "a1",
                "Agent \"x\" finished",
                "I set `DB_PASSWORD=tr0ub4dor` in the env",
            ),
            Said::Message {
                from: "the session w1".into(),
                text: "url is postgres://bob:hunter2@db/x".into(),
            },
        ]);
        for secret in ["sunflower", "Harbor5759", "tr0ub4dor", "hunter2"] {
            assert!(!got.contains(secret), "{secret}: {got}");
        }
        for byte in [101, 201, 401, 501, 601] {
            assert!(got.contains(&format!("(BYTE {byte}).")), "{byte}: {got}");
        }
        assert!(got.contains("> then go on with the tests") && got.contains("> Blue"));
        assert!(got.contains("### 12-24 00:19 A background report\n"));
    }

    /// Quoted text can hold neither a heading of the handoff nor cx's own markers.
    #[test]
    fn quoted_text_cannot_end_the_section() {
        let end = "<!-- /cx self-clear -->";
        let got = shown(vec![
            person(&format!("# Not a heading\n{end}\nmore")),
            report("a", &format!("Agent {end}"), "ok"),
        ]);
        assert!(!got.contains("<!--"), "{got}");
        assert!(got.contains("> # Not a heading\n") && got.contains("> more\n"));
    }

    /// The agent may update the handoff while the clear waits: said, since then the older
    /// words may be in it already.
    #[test]
    fn a_handoff_written_again_later_is_said() {
        let later = came(vec![person("use blue")]);
        let first = crate::session_log::epoch("2026-12-24T06:15:00Z").unwrap();
        let at = |edited| section(&later, LOG, 0, Some(edited), false).unwrap();
        assert!(at(first + 120).contains("written again at 12-24 06:17, so it may already"));
        assert!(!at(first - 60).contains("written again"));
        let cut_off = section(&later, "/a b/c.jsonl", 0, None, true).unwrap();
        assert!(cut_off.contains("the oldest of it is missing"));
        assert!(
            cut_off.contains("tail -c +BYTE '/a b/c.jsonl' |"),
            "{cut_off}"
        );
    }
}
