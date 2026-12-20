//! The agents' folder-trust question, answered by the device that runs the agent.
//!
//! Every Claude or Codex session this device starts (attached or `--detach`, a viewer
//! here or over SSH, on the host or in a container) gets a short watcher: a hidden
//! `cx trust-answer` process, its own session (setsid) with no stdio, so it holds no
//! helper or SSH pipe open. It watches that exact terminal (runtime identity: terminal
//! generation, boot, process) for at most `BOUND` and answers only the trust question
//! (`trust`, `codex-trust` in `agent_control::DIALOGS`), choosing the option by its text,
//! once. It sends nothing once the agent's input box is on screen, and nothing to any
//! other question (permissions, bypass mode, sign-in, updates): those stay the person's,
//! or a `--detach` caller's. Provider config is never written.
use crate::agent_control::{choose, key_bytes, lines_of, screen_text, selected_option, Answer};
use crate::agent_control::{startup_dialog, Dialog};
use crate::model::Session;
use anyhow::{Context, Result};
use std::time::{Duration, Instant};

/// Helpers that answer the trust question themselves report this capability.
pub const CAPABILITY: &str = "trust-answer-v1";
/// How long a watcher looks for the question after the session starts.
pub const BOUND: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);
const PAYLOAD_MAX: usize = 64 * 1024;

/// Whether this cx answers trust questions (debug builds: not with
/// `CX_TEST_NO_TRUST_ANSWER` set, so a fixture can show its guards red).
pub fn enabled() -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os("CX_TEST_NO_TRUST_ANSWER").is_some() {
        return false;
    }
    true
}

/// The only dialogs a watcher answers.
pub fn answers(d: &Dialog) -> bool {
    matches!(d.name, "trust" | "codex-trust")
}

/// The agent's normal input box (or its working footer) is on screen: past any startup
/// question, and where a person may be writing. Claude's live prompt row is `❯` and a
/// no-break space; both agents' footers carry these hints.
pub fn input_box(screen: &[String]) -> bool {
    screen.iter().any(|l| {
        let lower = l.to_lowercase();
        l.starts_with("❯\u{a0}")
            || ["? for shortcuts", "context left", "esc to interrupt"]
                .iter()
                .any(|w| lower.contains(w))
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Look again.
    Wait,
    /// The trust question, held still for one poll: choose this option.
    Answer(&'static str),
    /// The agent is past its startup: stop watching, send nothing.
    Done,
}

/// What a watcher does about this screen. `still`: the same screen as the last poll.
pub fn step(screen: &[String], activity: Option<&str>, still: bool) -> Step {
    if input_box(screen) {
        return Step::Done;
    }
    match startup_dialog(screen) {
        Some(d) if answers(d) => {
            let Answer::Choose(option) = d.answer else {
                return Step::Wait;
            };
            let shown = screen.iter().any(|l| l.to_lowercase().contains(option));
            if still && shown && selected_option(screen).is_some() {
                Step::Answer(option)
            } else {
                Step::Wait
            }
        }
        // Another question is a person's to answer (or a --detach caller's).
        Some(_) => Step::Wait,
        None if matches!(activity, Some("idle" | "running")) => Step::Done,
        None => Step::Wait,
    }
}

/// Still the terminal and process the session started as.
fn same_runtime(start: &Session, now: &Session) -> bool {
    start.terminal.is_some()
        && now.terminal == start.terminal
        && now.boot_id == start.boot_id
        && now.pid == start.pid
        && now.started == start.started
}

/// Start the watcher for a session just created here (Claude and Codex only). Best
/// effort: a watcher that cannot start leaves the question to the person.
pub fn spawn(s: &Session) {
    if cfg!(test) || !enabled() {
        return;
    }
    if s.provider != crate::model::CLAUDE.id && s.provider != crate::model::CODEX.id {
        return;
    }
    use base64::Engine;
    use std::os::unix::process::CommandExt;
    let Ok(json) = serde_json::to_vec(s) else {
        return;
    };
    let payload = base64::engine::general_purpose::STANDARD.encode(json);
    let Ok(exe) = crate::self_exe() else {
        return;
    };
    if payload.len() > PAYLOAD_MAX {
        return;
    }
    let mut c = std::process::Command::new(exe);
    c.args(["trust-answer", &payload])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid is async-signal-safe and touches no memory of this process.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    if let Ok(mut child) = c.spawn() {
        // Reaped here while this process lives (a viewer); else by init.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// `cx trust-answer PAYLOAD` (hidden): the watcher itself.
pub fn run(payload: &str) -> Result<()> {
    use base64::Engine;
    // A hung tmux call never keeps it past its bound.
    std::thread::spawn(|| {
        std::thread::sleep(BOUND + Duration::from_secs(10));
        std::process::exit(0);
    });
    anyhow::ensure!(payload.len() <= PAYLOAD_MAX, "payload too large");
    let start: Session = serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(payload)
            .context("payload")?,
    )?;
    watch(&start);
    Ok(())
}

/// The session as it is now, with its screen and pane, if it is still the one started.
fn look(start: &Session) -> Option<Result<(Session, String, Vec<String>)>> {
    let live = match crate::sessions::observe(&start.id) {
        Ok(Some(live)) => live,
        Ok(None) => return None,
        Err(e) => return Some(Err(e)),
    };
    if !same_runtime(start, &live) {
        return None;
    }
    Some((|| {
        let view = crate::sessions::preview(&live, false, None)?;
        let pane = view["pane_id"].as_str().context("no pane")?.to_string();
        let screen = screen_text(&lines_of(&view), None);
        Ok((live, pane, screen))
    })())
}

fn watch(start: &Session) {
    let began = Instant::now();
    let mut last: Option<Vec<String>> = None;
    let mut first_pane: Option<String> = None;
    while began.elapsed() < BOUND {
        let (live, pane, screen) = match look(start) {
            None => return,
            // Starting up, or a busy server: look again.
            Some(Err(_)) => {
                std::thread::sleep(POLL);
                continue;
            }
            Some(Ok(seen)) => seen,
        };
        if *first_pane.get_or_insert_with(|| pane.clone()) != pane {
            return;
        }
        let still = last.as_ref() == Some(&screen);
        match step(&screen, live.activity.as_deref(), still) {
            Step::Done => return,
            Step::Answer(option) => {
                let dialog = startup_dialog(&screen).expect("a trust question");
                // Each key only while that same terminal and pane still show the trust
                // question; an input box (or anything else) stops it.
                let _ = choose(
                    &start.id,
                    dialog,
                    option,
                    || {
                        let (_, now_pane, screen) = look(start).context("session changed")??;
                        anyhow::ensure!(now_pane == pane, "pane changed");
                        anyhow::ensure!(
                            matches!(step(&screen, None, true), Step::Answer(o) if o == option),
                            "no longer the trust question"
                        );
                        Ok(screen)
                    },
                    |key| {
                        let hex: String =
                            key_bytes(key)?.iter().map(|b| format!("{b:02x}")).collect();
                        crate::sessions::session_pane_input(&live, &pane, &hex, false).map(|_| ())
                    },
                    POLL,
                );
                return;
            }
            Step::Wait => {}
        }
        last = Some(screen);
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &[&str]) -> Vec<String> {
        s.iter().map(|l| l.to_string()).collect()
    }
    /// Claude Code 2.1 (crane, 2026-12-14): the cursor starts on "No, exit".
    fn claude_trust() -> Vec<String> {
        lines(&[
            " Quick safety check: Is this a project you created or one you trust? (Like your",
            " Saying yes trusts that whole repository, including anything added there later,",
            " ❯ No, exit",
            "   Yes, I trust this folder and its repository",
            " Enter to confirm · Esc to cancel",
        ])
    }
    /// Codex 0.174 (captured 2026-12-18 in a private CODEX_HOME).
    fn codex_trust() -> Vec<String> {
        lines(&[
            "  Folder access",
            "  /tmp/proj",
            "  Trust this folder? Codex can read, edit, and run files here, subject to your \
             permission settings. Folder settings",
            "› 1. Trust and continue",
            "  2. Back to Agent Command Center",
            "  enter continue · esc back · ^c quit",
        ])
    }

    #[test]
    fn it_answers_the_trust_questions_once_they_hold_still() {
        assert_eq!(
            step(&claude_trust(), None, true),
            Step::Answer("yes, i trust")
        );
        assert_eq!(step(&claude_trust(), None, false), Step::Wait);
        let codex = codex_trust();
        assert_eq!(startup_dialog(&codex).unwrap().name, "codex-trust");
        assert_eq!(step(&codex, None, true), Step::Answer("trust and continue"));
        let older = lines(&[
            "  Since this folder is version controlled, you may wish to allow Codex to work in \
             this folder without asking for approval.",
            "› 1. Yes, allow Codex to work in this folder without asking for approval",
            "  2. No, ask me to approve edits and commands",
        ]);
        assert_eq!(step(&older, None, true), Step::Answer("yes"));
    }

    #[test]
    fn it_answers_nothing_else() {
        let permission = lines(&[
            " Bash command",
            "   rm -rf build",
            " Do you want to proceed?",
            " ❯ 1. Yes",
            "   2. Yes, and don't ask again for rm commands in /p",
            "   3. No, and tell Claude what to do differently (esc)",
        ]);
        assert_eq!(step(&permission, None, true), Step::Wait);
        let bypass = lines(&[
            " WARNING: Claude Code running in Bypass Permissions mode",
            " ❯ 1. No, exit",
            "   2. Yes, I accept",
        ]);
        assert_eq!(step(&bypass, None, true), Step::Wait);
        for other in [
            lines(&[" Select login method:", " ❯ 1. Claude account"]),
            lines(&["  1. Update now (runs `npm install`)", "› 2. Skip"]),
            lines(&[" Choose the text style", " ❯ 1. Dark mode"]),
            lines(&[" Press Enter to continue"]),
            lines(&["▌ Allow Codex to run python x.py?", "› 1. Yes"]),
        ] {
            assert_eq!(step(&other, None, true), Step::Wait, "{other:?}");
        }
        // No menu cursor, or the option not on screen: nothing to choose.
        let no_cursor = lines(&[" Do you trust the files in this folder?"]);
        assert_eq!(step(&no_cursor, None, true), Step::Wait);
    }

    /// Once the input box shows, nothing is sent, whatever the conversation says.
    #[test]
    fn the_input_box_ends_it() {
        let mut talk = claude_trust();
        talk.push("❯\u{a0}yes, i trust".into());
        assert_eq!(step(&talk, None, true), Step::Done);
        let codex = lines(&[
            "› Trust and continue, it said",
            "  GPT-6.2-Sol default · /tmp/proj",
            "  ← for agents · ? for shortcuts",
        ]);
        assert_eq!(step(&codex, None, true), Step::Done);
        assert_eq!(step(&lines(&["> "]), Some("idle"), true), Step::Done);
        assert_eq!(step(&lines(&["starting"]), None, true), Step::Wait);
    }

    #[test]
    fn the_runtime_must_be_the_one_started() {
        let s: Session = serde_json::from_value(serde_json::json!({
            "id": "cx-1", "name": "w", "directory": "/p", "provider": "claude",
            "host": "h", "account": "a", "pid": 10, "started": "1:2", "boot_id": "b",
            "external": false, "socket": "/s",
            "terminal": {"server_pid": 1, "server_start": "9", "session_id": "$3", "created": "1"},
        }))
        .unwrap();
        assert!(same_runtime(&s, &s));
        let mut other = s.clone();
        other.pid = 11;
        assert!(!same_runtime(&s, &other));
        let mut other = s.clone();
        other.boot_id = "c".into();
        assert!(!same_runtime(&s, &other));
        let mut none = s.clone();
        none.terminal = None;
        assert!(!same_runtime(&none, &none));
    }
}
