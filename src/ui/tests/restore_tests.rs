//! The Restore popup: opens by itself once for what a restart ended, one key restores or
//! dismisses one or all, one restore per device at a time.
use super::nav_tests::draw;
use super::*;

fn lost(n: u8, name: &str, provider: &str, working: bool, command: Option<&str>) -> Value {
    serde_json::json!({"id": format!("cx-{:064x}", n), "name": name, "provider": provider,
        "directory": "/w/orca", "working": working, "command": command,
        "saved_at": transport::now() - 90})
}
fn answer(a: &mut App, d: usize, op: Operation, result: Result<Value>) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: d,
        generation: a.generation,
        preview: None,
        op,
        result,
    });
}
/// Two sessions wait here and one on the laptop; the popup has opened and settled.
fn waiting() -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = queued_app();
    a.go_home();
    for d in 0..2 {
        a.providers
            .insert(d, (vec!["restore-v1".into()], transport::now()));
        a.restore_info(d);
    }
    let asked: Vec<usize> = rx
        .try_iter()
        .filter(|t| matches!(t.op, Operation::RestoreList))
        .map(|t| t.device)
        .collect();
    assert_eq!(asked, vec![0, 1]);
    assert!(!a.poll_restores(), "nothing known to wait yet");
    let here = vec![
        lost(1, "Orca lights", "claude", true, None),
        lost(2, "logs", "shell", false, Some("journalctl")),
    ];
    answer(&mut a, 0, Operation::RestoreList, Ok(Value::Array(here)));
    let there = vec![lost(3, "Paper", "claude", false, None)];
    answer(&mut a, 1, Operation::RestoreList, Ok(Value::Array(there)));
    assert!(a.poll_restores());
    // What was being typed as it opened is not a choice.
    press(&mut a, 'X');
    press(&mut a, 'a');
    assert!(a.restores.open && restore_ops(&rx).is_empty());
    std::thread::sleep(Duration::from_millis(750));
    (a, rx)
}
fn restore_ops(rx: &mpsc::Receiver<Task>) -> Vec<(usize, String)> {
    let short = |id: &str| id[id.len() - 1..].to_owned();
    rx.try_iter()
        .filter_map(|t| match t.op {
            Operation::RestoreSession { id } => Some((t.device, format!("+{}", short(&id)))),
            Operation::RestoreDismiss { ids, undo } => Some((
                t.device,
                format!(
                    "{}{}",
                    if undo { '~' } else { '-' },
                    ids.iter().map(|i| short(i)).collect::<Vec<_>>().join("")
                ),
            )),
            _ => None,
        })
        .collect()
}
fn restored(a: &mut App, d: usize, n: u8, result: Result<Value>) {
    let id = format!("cx-{n:064x}");
    answer(a, d, Operation::RestoreSession { id }, result);
}
fn esc(a: &mut App) {
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
}

#[test]
fn it_shows_what_waits_and_esc_leaves_it_for_later() {
    let (mut a, rx) = waiting();
    let shown = draw(&a, 120, 40);
    for s in [
        "Restore sessions",
        "3 sessions ended by a restart",
        "Orca lights",
        "was working, will continue",
        "was running journalctl",
        "Paper",
        "laptop",
        "X dismiss all",
    ] {
        assert!(shown.contains(s), "{s} in\n{shown}");
    }
    esc(&mut a);
    assert!(!a.restores.open);
    assert!(!a.poll_restores(), "not again for the same sessions");
    press(&mut a, 'Z');
    assert!(a.restores.open, "Z brings it back");
    // Another restart while cx is open: a notice, never a popup over what you do.
    esc(&mut a);
    let there = vec![lost(4, "Boat", "claude", false, None)];
    answer(&mut a, 1, Operation::RestoreList, Ok(Value::Array(there)));
    assert!(a.poll_restores());
    assert!(!a.restores.open);
    assert!(a.notice.contains("3 sessions to restore"), "{}", a.notice);
    assert!(restore_ops(&rx).is_empty(), "nothing started by itself");
}

#[test]
fn all_go_out_one_per_device_at_a_time_and_a_failure_stays() {
    let (mut a, rx) = waiting();
    press(&mut a, 'a');
    press(&mut a, 'a');
    assert_eq!(
        restore_ops(&rx),
        vec![(0, "+1".to_string()), (1, "+3".to_string())]
    );
    // One being restored is not dismissed under it.
    press(&mut a, 'x');
    assert!(restore_ops(&rx).is_empty());
    restored(&mut a, 0, 1, Err(anyhow::anyhow!("its folder is gone")));
    assert_eq!(restore_ops(&rx), vec![(0, "+2".to_string())]);
    assert!(draw(&a, 120, 40).contains("not restored: its folder is gone"));
    esc(&mut a);
    restored(&mut a, 0, 2, Ok(serde_json::json!({"session": null})));
    restored(&mut a, 1, 3, Ok(serde_json::json!({"session": null})));
    press(&mut a, 'Z');
    let shown = draw(&a, 120, 40);
    assert!(shown.contains("Orca lights") && !shown.contains("Paper"));
}

#[test]
fn one_or_all_are_restored_or_dismissed_by_a_key() {
    let (mut a, rx) = waiting();
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    press(&mut a, 'x');
    assert_eq!(restore_ops(&rx), vec![(0, "-2".to_string())]);
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(restore_ops(&rx), vec![(0, "+1".to_string())]);
    restored(&mut a, 0, 1, Ok(serde_json::json!({"session": null})));
    press(&mut a, 'X');
    assert_eq!(restore_ops(&rx), vec![(1, "-3".to_string())]);
    assert!(!a.restores.open, "nothing left to choose");
    // The last dismissal can be taken back, from the closed popup too.
    press(&mut a, 'Z');
    assert!(a.restores.open);
    assert!(draw(&a, 120, 40).contains("u brings back 1 session"));
    press(&mut a, 'u');
    assert_eq!(restore_ops(&rx), vec![(1, "~3".to_string())]);
    let op = Operation::RestoreDismiss {
        ids: vec![format!("cx-{:064x}", 3)],
        undo: true,
    };
    answer(&mut a, 1, op, Ok(serde_json::json!({"back": 1})));
    assert!(rx
        .try_iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::RestoreList)));
    let there = vec![lost(3, "Paper", "claude", false, None)];
    answer(&mut a, 1, Operation::RestoreList, Ok(Value::Array(there)));
    assert!(a.restores.open && draw(&a, 120, 40).contains("Paper"));
}

#[test]
fn one_that_ends_right_after_its_restore_is_said_and_shown() {
    let (mut a, rx) = waiting();
    press(&mut a, 'a');
    restored(&mut a, 0, 1, Ok(serde_json::json!({"session": null})));
    restored(&mut a, 0, 2, Ok(serde_json::json!({"session": null})));
    restored(&mut a, 1, 3, Ok(serde_json::json!({"session": null})));
    assert!(!a.restores.open);
    // A listing from before the restore says nothing new.
    let old = lost(1, "Orca lights", "claude", true, None);
    answer(
        &mut a,
        0,
        Operation::RestoreList,
        Ok(Value::Array(vec![old.clone()])),
    );
    assert!(!a.poll_restores());
    let mut failed = old;
    failed["failed_at"] = transport::now().into();
    answer(
        &mut a,
        0,
        Operation::RestoreList,
        Ok(Value::Array(vec![failed])),
    );
    assert!(a.poll_restores());
    assert!(!a.restores.open);
    let said = "Orca lights ended right after it was restored";
    assert!(a.notice.contains(said), "{}", a.notice);
    assert!(!a.poll_restores(), "said once");
    press(&mut a, 'Z');
    assert!(draw(&a, 120, 40).contains("ended right after it was restored"));
    drop(rx);
}

#[test]
fn undo_goes_back_through_each_dismissal() {
    let (mut a, rx) = waiting();
    press(&mut a, 'x');
    press(&mut a, 'x');
    press(&mut a, 'u');
    press(&mut a, 'u');
    press(&mut a, 'u');
    let went: Vec<String> = restore_ops(&rx).into_iter().map(|(_, o)| o).collect();
    assert_eq!(went, ["-1", "-2", "~2", "~1"]);
}

#[test]
fn a_key_acts_on_the_highlighted_session_when_rows_above_it_go() {
    let (mut a, rx) = waiting();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(restore_ops(&rx), vec![(0, "+1".to_string())]);
    restored(&mut a, 0, 1, Ok(serde_json::json!({"session": null})));
    press(&mut a, 'x');
    assert_eq!(restore_ops(&rx), vec![(0, "-2".to_string())]);
}

#[test]
fn over_files_it_says_so_and_takes_no_key() {
    let (mut a, _rx) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/files".into()));
    assert!(a.yazi_active(), "Files is open");
    let l = vec![lost(1, "Orca", "claude", false, None)];
    answer(&mut a, 0, Operation::RestoreList, Ok(Value::Array(l)));
    assert!(a.poll_restores());
    assert!(!a.restores.open);
    assert!(a.notice.contains("1 session to restore"), "{}", a.notice);
}

#[test]
fn it_never_opens_over_what_has_the_keys() {
    let (mut a, _rx) = queued_app();
    a.open_history();
    let l = vec![lost(1, "Orca", "claude", false, None)];
    answer(&mut a, 0, Operation::RestoreList, Ok(Value::Array(l)));
    assert!(!a.poll_restores());
    esc(&mut a);
    assert!(a.poll_restores());
}

/// The look, as text, for review: `cargo test restore_look -- --ignored --nocapture`.
#[test]
#[ignore]
fn restore_look() {
    let (a, _rx) = waiting();
    println!("{}\n{}", draw(&a, 110, 24), draw(&a, 60, 14));
}

#[test]
fn it_renders_at_every_size() {
    let (mut a, _rx) = waiting();
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    for w in 1..=130 {
        for h in [1, 2, 3, 4, 5, 6, 7, 8, 12, 24, 40] {
            draw(&a, w, h);
        }
    }
}
