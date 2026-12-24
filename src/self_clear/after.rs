//! What came in after a handoff was written, as the file a self-clear has the new
//! conversation read beside it: the user's words whole, answers with their question,
//! helpers' reports shortened, each with its time. The new conversation used to be told to
//! read it from the old log itself, and 49 of 54 got a cut mass of raw lines (12-24).
//!
//! It holds what people said unfiltered, passwords too, so it stays in cx's private state
//! folder, beside the pane's saved history, and never goes into the handoff, which can be
//! committed and pushed.
use crate::session_log::{Later, Said};
use crate::typed::Typed;

/// The most of one message of a person's (assumed: 40,000 characters, some ten pages; more
/// is a pasted log). Past it the message is cut, and says so with where the rest is.
const PERSON: usize = 40_000;
/// The start of a report shown, its first paragraphs being its result (assumed: reports
/// run to a median of 3,800 characters), and of all of them; past that the oldest keep
/// only their first line.
const REPORT: usize = 1500;
const REPORT_ALL: usize = 12_000;
/// The old conversation's last words after what came in.
const REPLY: usize = 600;
/// The most shown of a text a hook gave the agent (assumed: they run to 350 characters, the
/// longest seen 1,500, and can hold a person's words), and of a hook's plain output.
const GIVEN: usize = 6000;
const BRIEF: usize = 200;
/// Reports listed at most, the newest; also of the texts nobody typed.
const REPORTS: usize = 40;
/// Entries of an unknown form named by their place, the rest counted.
const UNREAD: usize = 10;
/// How long before it shows in the log cx can have typed a prompt: one sent while a turn
/// runs waits for the agent to take it (assumed: 30 min).
pub(super) const WAITED: u64 = 30 * 60;
/// How long after cx's last key a dialog's answer can show in the log (assumed: 15 s).
const ANSWERED: u64 = 15;
/// Clocks: both times are cut to the second, and the clock may be set between them.
const SLACK: u64 = 2;

/// Where a file's text comes from and goes to.
pub(super) struct Source<'a> {
    pub handoff: &'a str,
    pub transcript: &'a str,
    /// Seconds east of UTC here.
    pub offset: i64,
    /// When the handoff was last written.
    pub edited: Option<u64>,
    /// What cx itself typed into the session.
    pub typed: Vec<Typed>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Person,
    Report,
    Given,
}
/// One item: its line, what stands under it, and what it counts as.
struct Item {
    head: String,
    body: String,
    kind: Kind,
    byte: u64,
}

/// Where an item is in the log, counted from 1 as `tail -c +N` counts.
fn place(l: &Later) -> u64 {
    l.byte + 1
}

/// `text` as a quote, so a heading in it is not one of the file's.
fn quote(text: &str) -> String {
    text.lines()
        .map(|l| match l.trim_end() {
            "" => ">\n".to_string(),
            l => format!("> {l}\n"),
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

/// Whether cx typed the prompt `text` logged at `at`; each input of cx's counts for one.
fn sent(typed: &mut Vec<Typed>, text: &str, at: u64) -> bool {
    let print = crate::typed::fingerprint(text);
    let found = typed.iter().position(|t| {
        t.text.as_deref() == Some(&print) && t.at <= at + SLACK && at <= t.at + WAITED
    });
    found.map(|i| typed.remove(i)).is_some()
}
/// Leave out of `typed` what the log shows was taken `before` (oldest first).
pub(super) fn take_used<'a>(typed: &mut Vec<Typed>, before: impl Iterator<Item = &'a Later>) {
    for l in before {
        if let (Said::Person { text, .. }, Some(at)) = (&l.what, seconds(l)) {
            sent(typed, text, at);
        }
    }
}
/// Whether cx pressed keys right before an answer or an interruption logged at `at`.
fn pressed(typed: &[Typed], at: u64) -> bool {
    typed
        .iter()
        .any(|t| t.text.is_none() && t.at <= at + SLACK && at <= t.at + ANSWERED)
}

/// The file's items; none when nothing came in.
fn items(later: &[Later], src: &Source, time: &dyn Fn(Option<&str>) -> String) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let mut typed = src.typed.clone();
    // A hook can say the same after every tool call: shown once.
    let mut given: Vec<&str> = Vec::new();
    // The agent's last words since the last thing that came in.
    let mut reply: Option<(&str, u64)> = None;
    let answer = |reply: &mut Option<(&str, u64)>, out: &mut Vec<Item>| {
        if let (Some((text, byte)), Some(last)) = (reply.take(), out.last_mut()) {
            last.body += "\nThe old conversation's last words after that:\n\n";
            last.body += &shortened(text, REPLY, byte);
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
        let byte = place(l);
        let at = seconds(l).unwrap_or(0);
        // What it said to a person stays, whatever came next: it may ask them something.
        // What it said on a report stays only when a person's words follow, or nothing.
        let person = matches!(
            l.what,
            Said::Person { .. } | Said::Answers(_) | Said::Interrupted
        );
        let said = !matches!(l.what, Said::Agent(_) | Said::Unread);
        if said && (person || out.last().is_some_and(|i| i.kind == Kind::Person)) {
            answer(&mut reply, &mut out);
        }
        let (head, body) = match &l.what {
            Said::Agent(text) => {
                // (Its words before anything came in are the end of the turn that asked.)
                if !out.is_empty() {
                    reply = Some((text, byte));
                }
                continue;
            }
            Said::Unread => continue,
            Said::Person { text, image } => {
                let head = match sent(&mut typed, text, at) {
                    true => "Sent through cx",
                    false => "The user",
                };
                let mut body = format!("\n{}", shortened(text, PERSON, byte));
                if *image {
                    body += &format!("\n(With an image: BYTE {byte}.)\n");
                }
                (head.to_string(), body)
            }
            Said::Answers(pairs) => {
                let head = match pressed(&typed, at) {
                    true => "Answered through cx",
                    false => "The user answered",
                };
                let mut body = String::new();
                for (q, a) in pairs {
                    let (q, left) = cut(q, 1500);
                    let more = if left > 0 { " …" } else { "" };
                    let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
                    body += &format!("\nAsked: {q}{more}\n\n{}", shortened(a, PERSON, byte));
                }
                (head.to_string(), body)
            }
            Said::Interrupted => {
                let head = match pressed(&typed, at) {
                    true => "Interrupted through cx",
                    false => "The user interrupted the turn",
                };
                (head.to_string(), String::new())
            }
            Said::Given { by, text, brief } => {
                if !text.is_empty() && given.contains(&text.as_str()) {
                    continue;
                }
                given.push(text);
                let max = if *brief { BRIEF } else { GIVEN };
                let body = match text.is_empty() {
                    true => String::new(),
                    false => format!("\n{}", shortened(text, max, byte)),
                };
                (by.clone(), body)
            }
            Said::Message { from, text } => (
                format!("Message from {from}"),
                format!("\n{}", shortened(text, REPORT, byte)),
            ),
            Said::Report {
                task,
                summary,
                result,
                output,
            } => {
                let head = match summary.is_empty() {
                    true => "A background report".to_string(),
                    false => format!("Report: {summary}"),
                };
                let later_one = !task.is_empty() && last_of(task) != Some(byte);
                let mut body = if later_one && !result.is_empty() {
                    format!("\nIt reported again later. (This one: BYTE {byte}.)\n")
                } else if !result.is_empty() {
                    format!("\n{}", shortened(result, REPORT, byte))
                } else {
                    String::new()
                };
                if let Some(file) = output {
                    body += &format!("\nIts output: {file}\n");
                }
                (head, body)
            }
        };
        out.push(Item {
            head: format!("### {} {head}\n", time(l.at.as_deref())),
            body,
            kind: match &l.what {
                _ if person => Kind::Person,
                Said::Given { .. } => Kind::Given,
                _ => Kind::Report,
            },
            byte,
        });
        reply = None;
    }
    answer(&mut reply, &mut out);
    out
}

fn seconds(l: &Later) -> Option<u64> {
    l.at.as_deref().and_then(crate::session_log::epoch)
}

/// The file's text for what came `later` (oldest first) in the log of `src`; None when
/// nothing did. `cut_off`: the log held more before `later` than cx reads.
pub(super) fn file(later: &[Later], src: &Source, cut_off: bool) -> Option<String> {
    let first = later.iter().find(|l| !matches!(l.what, Said::Agent(_)))?;
    let time = |at: Option<&str>| {
        at.and_then(crate::session_log::epoch)
            .map_or("(no time)".into(), |t| clock(t, src.offset))
    };
    let mut items = items(later, src, &time);
    // The newest reports are shown, older ones by their first line, the oldest counted; the
    // same for the texts nobody typed.
    let mut shorten = |kind: Kind| {
        let mut left = REPORT_ALL;
        let mut listed = 0;
        let mut dropped = Vec::new();
        for i in items.iter_mut().rev().filter(|i| i.kind == kind) {
            listed += 1;
            if listed > REPORTS {
                i.head.clear();
                i.body.clear();
                dropped.push(i.byte);
            } else if i.body.len() > left {
                i.body = format!("\n(Its text is left out for length: BYTE {}.)\n", i.byte);
                left = 0;
            } else {
                left -= i.body.len();
            }
        }
        dropped
    };
    let dropped = shorten(Kind::Report);
    let dropped_given = shorten(Kind::Given);
    let mut list = String::new();
    for i in items.iter().filter(|i| !i.head.is_empty()) {
        list += &format!("\n{}{}", i.head, i.body);
    }
    let unread: Vec<String> = later
        .iter()
        .filter(|l| l.what == Said::Unread)
        .map(|l| place(l).to_string())
        .collect();

    let east = if src.offset < 0 { '-' } else { '+' };
    let zone = src.offset.abs() / 60;
    let mut out = heading(src.handoff);
    out += &format!(
        " It is from the old conversation's log, oldest first (times are local, \
         UTC{east}{:02}:{:02}).",
        zone / 60,
        zone % 60
    );
    if let Some(t) = src
        .edited
        .filter(|t| seconds(first).is_some_and(|f| *t > f + 1))
    {
        out += &format!(
            " But the handoff was written again at {}, so it may already take in what came before \
             then.",
            clock(t, src.offset)
        );
    }
    if items.iter().any(|i| i.head.ends_with(" through cx\n")) {
        out +=
            "\n\nWhat is sent or answered \"through cx\" was not typed in that session: it came \
                by `cx send`, `cx resume` or `cx answer`, from another session, a script or the \
                user. cx cannot tell which.";
    }
    if items.iter().any(|i| i.head.contains(" The user")) {
        out += "\n\n\"The user\" is what was typed in that session with nothing on record that cx \
                typed it.";
    }
    if items.iter().any(|i| i.head.contains(" by a hook (")) {
        out += "\n\nNobody typed there what a hook showed, but it can carry the user's words \
                (their answer on a web page, say). What it told that conversation about itself \
                (its context size, an order to hand off or clear) ended with it and is not \
                about you.";
    }
    if list.contains("BYTE ")
        || !(unread.is_empty() && dropped.is_empty() && dropped_given.is_empty())
    {
        let log = match src.transcript.contains([' ', '\'']) {
            true => super::sh_quote(src.transcript),
            false => src.transcript.to_owned(),
        };
        out += &format!(
            "\n\nA BYTE is a place in that log: `tail -c +BYTE {log} | head -n 1` prints what \
             stands there whole."
        );
    }
    out += "\n";
    if cut_off {
        out += "\nThe log grew by more than cx reads here: the oldest of it is missing.\n";
    }
    if !unread.is_empty() {
        let more = unread.len().saturating_sub(UNREAD);
        out += &format!(
            "\ncx could not make out {} more in it: BYTE {}{}.\n",
            match unread.len() {
                1 => "1 entry".to_string(),
                n => format!("{n} entries"),
            },
            unread[..unread.len() - more].join(", "),
            if more > 0 {
                format!(" and {more} others")
            } else {
                String::new()
            }
        );
    }
    for (gone, what) in [
        (dropped, "reports"),
        (dropped_given, "texts from hooks or schedules"),
    ] {
        if let Some(first) = gone.last() {
            let n = gone.len();
            out += &format!("\n{n} older {what} are not listed, the first at BYTE {first}.\n");
        }
    }
    Some(out + &list)
}

/// How the file begins: what it is, against the handoff, and that it is private.
pub(super) fn heading(handoff: &str) -> String {
    format!(
        "# What came in after the handoff was written\n\ncx wrote this at the clear, for the \
         conversation that goes on from {handoff}. It is newer than that handoff: where the two \
         differ, this holds. What the user asked for or decided here belongs in your next \
         handoff too, in short: the conversation after yours is not given this file. It is \
         unfiltered, so never copy a password or key from it into another file."
    )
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
    fn src(typed: Vec<Typed>) -> Source<'static> {
        Source {
            handoff: "/h.md",
            transcript: LOG,
            offset: -6 * 3600,
            edited: None,
            typed,
        }
    }
    fn shown(what: Vec<Said>) -> String {
        file(&came(what), &src(vec![]), false).unwrap()
    }
    fn at(time: &str) -> u64 {
        crate::session_log::epoch(&format!("2026-12-24T06:{time}Z")).unwrap()
    }

    #[test]
    fn nothing_that_came_in_is_no_file() {
        assert_eq!(file(&[], &src(vec![]), false), None);
        let own = came(vec![Said::Agent("Cycling now.".into())]);
        assert_eq!(file(&own, &src(vec![]), false), None);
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
        // What it is and that it wins, first.
        assert!(got.starts_with("# What came in after the handoff was written\n"));
        assert!(got.contains("newer than that handoff: where the two differ, this holds."));
        assert!(got.contains("goes on from /h.md"));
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

    /// However many they are, a person's messages stay whole; one past the bound is cut, and
    /// says so with where the rest is, counted as the command it names counts.
    #[test]
    fn a_persons_messages_are_never_cut_silently() {
        let many = shown(
            (0..12)
                .map(|i| person(&format!("ask {i} {}end", "word ".repeat(4000))))
                .collect(),
        );
        assert_eq!(many.matches(" end\n").count(), 12);
        assert!(
            !many.contains("Cut short") && !many.contains("BYTE"),
            "{}",
            &many[..900]
        );
        let got = shown(vec![person(&"word ".repeat(9000))]);
        assert!(got.contains("(Cut short: ") && got.contains("BYTE 101.)"));
        assert!(got.contains("`tail -c +BYTE /p/c1.jsonl | head -n 1`"));
    }

    /// Nothing is held back: the file is private, and says so.
    #[test]
    fn a_password_is_kept_and_the_file_says_it_is_private() {
        let got = shown(vec![person("log in as bob, the password is sunflower")]);
        assert!(got.contains("> log in as bob, the password is sunflower\n"));
        assert!(got.contains("never copy a password or key from it into another file"));
        // The file goes to one conversation only: what was asked must go on from there.
        assert!(got.contains("asked for or decided here belongs in your next handoff too"));
    }

    /// Text a hook gave the agent is there (it can carry a person's words), once, under a
    /// heading that is not the user's; a hook's plain output by its start.
    #[test]
    fn a_hooks_text_is_shown_as_that() {
        let hook = |text: &str, brief| Said::Given {
            by: "Shown to it by a hook (PostToolUse:Bash)".into(),
            text: text.into(),
            brief,
        };
        let got = shown(vec![
            person("go on"),
            hook("Board answer: the blue one", false),
            hook("Board answer: the blue one", false),
            hook(&format!("Load the skill {}end", "x ".repeat(400)), true),
        ]);
        let head = "Shown to it by a hook (PostToolUse:Bash)\n\n> Board answer: the blue one\n";
        assert_eq!(got.matches(head).count(), 1, "{got}");
        assert!(got.contains("it can carry the user's words"));
        assert!(got.contains("> Load the skill x") && !got.contains("end\n"));
        assert!(got.contains("BYTE 401.)"));
        // What it said of the old conversation itself is not taken for the new one's.
        let got = shown(vec![
            hook("Context is past 180k: hand off now.", false),
            hook("Board answer: the blue one", false),
        ]);
        assert!(got.contains("(its context size, an order to hand off or clear) ended with it"));
        assert!(got.contains("> Context is past 180k") && got.contains("> Board answer: the blue"));
        assert!(!shown(vec![person("go on")]).contains("a hook"));
        // A flood of them does not push a report out, and the reverse.
        let mut flood: Vec<Said> = (0..60)
            .map(|i| hook(&format!("{i} {}", "word ".repeat(300)), false))
            .collect();
        flood.insert(0, report("a1", "Agent \"W1\" finished", "ok"));
        let got = shown(flood);
        assert!(got.contains("\"W1\" finished\n\n> ok\n"));
        assert!(
            got.contains(
                "\n20 older texts from hooks or schedules are not listed, the first at BYTE 201."
            ),
            "{got}"
        );
    }

    /// Only what a person typed there is headed as the user's: a prompt cx typed is known by
    /// its text and time, each once, an answer by the keys cx pressed right before it.
    #[test]
    fn what_cx_typed_is_not_the_users() {
        let print = |text: &str, at: u64| Typed {
            at,
            text: Some(crate::typed::fingerprint(text)),
        };
        let keys = |at: u64| Typed { at, text: None };
        let answers = || Said::Answers(vec![("Which?".into(), "Red".into())]);
        let what = || {
            vec![
                person("continue"),
                person("\n<pasted_content id=\"1\">\nDo A.\nThen B.\n</pasted_content id=\"1\">\n"),
                person("continue"),
                answers(),
                answers(),
            ]
        };
        let heads = |typed: Vec<Typed>| -> Vec<String> {
            let got = file(&came(what()), &src(typed), false).unwrap();
            let note = got.contains("cx cannot tell which");
            let heads: Vec<String> = got
                .lines()
                .filter_map(|l| Some(l.strip_prefix("### 12-24 ")?[6..].to_string()))
                .collect();
            assert_eq!(note, heads.iter().any(|h| h.ends_with("through cx")));
            heads
        };
        let (user, answered) = ("The user", "The user answered");
        assert_eq!(heads(vec![]), [user, user, user, answered, answered]);
        // cx sent the first `continue` and the paste, and pressed the keys of the last answer.
        assert_eq!(
            heads(vec![
                print("continue", at("14:58")),
                print("Do A. Then B.", at("15:30")),
                keys(at("18:57")),
            ]),
            [
                "Sent through cx",
                "Sent through cx",
                user,
                answered,
                "Answered through cx"
            ]
        );
        let interrupted = |typed| file(&came(vec![Said::Interrupted]), &src(typed), false).unwrap();
        assert!(interrupted(vec![]).contains(" The user interrupted the turn\n"));
        assert!(interrupted(vec![keys(at("14:58"))]).contains(" Interrupted through cx\n"));
        // What stood in the log before the request is used up: the same words after are theirs.
        let mut typed = vec![print("continue", at("14:20")), print("go", at("14:30"))];
        let mut before = came(vec![person("continue")]);
        before[0].at = Some("2026-12-24T06:14:21.000Z".into());
        take_used(&mut typed, before.iter());
        assert_eq!(typed, [print("go", at("14:30"))]);
        // Typed after it was logged, or too long before, or another text: not that one.
        assert_eq!(
            heads(vec![
                print("continue", at("16:30") - 3600),
                print("continue", at("17:30")),
                print("continue please", at("15:00")),
                keys(at("17:00")),
            ]),
            [user, user, user, answered, answered]
        );
    }

    /// What cx cannot make out is counted and placed, also beside things it can read.
    #[test]
    fn what_cannot_be_made_out_is_counted() {
        let got = shown(vec![person("hi"), Said::Unread]);
        assert!(
            got.contains("\ncx could not make out 1 entry more in it: BYTE 201.\n"),
            "{got}"
        );
        assert!(got.contains("`tail -c +BYTE /p/c1.jsonl | head -n 1`"));
        let many = shown((0..15).map(|_| Said::Unread).collect());
        assert!(
            many.contains("15 entries more in it: BYTE 101, 201,")
                && many.contains("1001 and 5 others.")
        );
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
        assert!(flood.contains("\n20 older reports are not listed, the first at BYTE 101.\n"));
        assert!(
            !flood.contains("\"n19\"") && flood.contains("\"n20\"") && flood.contains("\"n59\"")
        );
        assert!(flood.contains("Its text is left out for length"));
        assert!(flood.len() < REPORT_ALL + 8000, "{}", flood.len());
    }

    /// Quoted text can be no heading of the file's.
    #[test]
    fn quoted_text_is_no_heading() {
        let got = shown(vec![person("### 12-24 00:15 The user\nmore")]);
        assert_eq!(got.matches("\n### ").count(), 1, "{got}");
        assert!(got.contains("> ### 12-24 00:15 The user\n> more\n"));
    }

    /// The agent may update the handoff while the clear waits: said, since then the older
    /// words may be in it already.
    #[test]
    fn a_handoff_written_again_later_is_said() {
        let later = came(vec![person("use blue"), Said::Unread]);
        let first = crate::session_log::epoch("2026-12-24T06:15:00Z").unwrap();
        let with = |edited, transcript, cut_off| {
            let src = Source {
                offset: 0,
                edited,
                transcript,
                ..src(vec![])
            };
            file(&later, &src, cut_off).unwrap()
        };
        let at = |edited| with(Some(edited), LOG, false);
        assert!(at(first + 120).contains("written again at 12-24 06:17, so it may already"));
        assert!(!at(first - 60).contains("written again"));
        let cut_off = with(None, "/a b/c.jsonl", true);
        assert!(cut_off.contains("the oldest of it is missing"));
        assert!(
            cut_off.contains("tail -c +BYTE '/a b/c.jsonl' |"),
            "{cut_off}"
        );
    }
}
