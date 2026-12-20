//! The History panel: Ctrl+R from every screen, live search per device (a device
//! without `history-v1` says it needs a newer cx), Enter resumes the exact conversation
//! on its device, Esc goes back. `history_capture_dump` writes the look for review.
use super::*;

fn ctrl_r(a: &mut App) {
    a.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
}
fn history_ops(rx: &mpsc::Receiver<Task>) -> Vec<(usize, String)> {
    rx.try_iter()
        .filter_map(|t| match t.op {
            Operation::History { query, .. } => Some((t.device, query)),
            _ => None,
        })
        .collect()
}
fn hit(
    id: &str,
    title: &str,
    folder: &str,
    score: f64,
    moment: Option<(&str, &str)>,
) -> serde_json::Value {
    let now = transport::now() as i64;
    serde_json::json!({"provider":"claude","id":id,"device":"workstation","folder":folder,
        "repo":"orca-program","branch":"main","title":title,"start":now-90_000,"end":now-86_000,
        "human_turns":3,"questions":2,"artifacts":1,"automated":false,"repeats":1,
        "moment": moment.map(|(k, t)| serde_json::json!({"kind":k,"text":t,"at":now-86_400})),
        "summary":null,"score":score,"resume":format!("cx claude --resume-id {id} {folder}"),
        "thread":[],"first_ask":"Read and execute /tmp/handoff.md"})
}
fn reply(a: &mut App, d: usize, query: &str, hits: Vec<serde_json::Value>, complete: bool) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: d,
        generation: a.generation,
        preview: None,
        op: Operation::History {
            query: query.into(),
            limit: 30,
            all: false,
        },
        result: Ok(serde_json::json!({"device":"workstation","results":hits,
            "indexed":3810,"total":if complete {3810} else {3900},"complete":complete})),
    });
}
const ARCH: &str = "5f0c2a7e-1b9d-4c3e-8a6f-2d4b7e9c1a03";

#[test]
fn ctrl_r_opens_history_from_every_screen_and_esc_goes_back() {
    let (mut a, rx) = file_app();
    // Files (the yazi layer gives Ctrl+R to cx), a device's screen, the hub.
    for open in [0, 1, 2] {
        match open {
            1 => a.open_device(0),
            2 => a.open_picker(),
            _ => {}
        }
        let _ = rx.try_iter().count();
        let view = (a.view, a.device);
        ctrl_r(&mut a);
        assert!(a.history.is_some(), "screen {open}");
        // This device is asked; the remote one's cx predates history-v1.
        assert_eq!(history_ops(&rx), vec![(0, String::new())], "screen {open}");
        a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(a.history.is_none());
        assert_eq!((a.view, a.device), view, "Esc goes back where it was");
    }
}

#[test]
fn typing_searches_live_one_request_per_device_at_a_time() {
    let (mut a, rx) = queued_app();
    ctrl_r(&mut a);
    assert_eq!(history_ops(&rx).len(), 1);
    for c in "orca".chars() {
        press(&mut a, c);
    }
    // The first request is still out: nothing more is sent until it answers.
    assert!(history_ops(&rx).is_empty());
    reply(&mut a, 0, "", vec![], true);
    assert_eq!(history_ops(&rx), vec![(0, "orca".to_string())]);
    reply(
        &mut a,
        0,
        "orca",
        vec![hit(
            ARCH,
            "Orca assets handoff",
            "/w/orca-program",
            9.0,
            None,
        )],
        false,
    );
    // An index still filling in is asked again, after a moment (never straight away:
    // each ask is an update pass and a ranking on that device).
    assert!(history_ops(&rx).is_empty());
    assert!(!a.poll_history());
    std::thread::sleep(std::time::Duration::from_millis(1600));
    assert!(a.poll_history());
    assert_eq!(history_ops(&rx), vec![(0, "orca".to_string())]);
    reply(
        &mut a,
        0,
        "orca",
        vec![hit(
            ARCH,
            "Orca assets handoff",
            "/w/orca-program",
            9.0,
            None,
        )],
        true,
    );
    assert!(
        history_ops(&rx).is_empty(),
        "a complete answer to this query is final"
    );
    // Keys typed are the query's, never cx's own (`c` would start Claude).
    assert!(nothing_launched(&rx));
}

#[test]
fn enter_resumes_the_exact_conversation_on_its_device() {
    let (mut a, rx) = queued_app();
    ctrl_r(&mut a);
    reply(
        &mut a,
        0,
        "",
        vec![
            hit("aaaaaaaa-1111", "Older", "/w/a", 1.0, None),
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None),
        ],
        true,
    );
    let _ = rx.try_iter().count();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let create = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::Create(s) | Operation::CreateYolo(s) => Some((t.device, s)),
            _ => None,
        })
        .expect("a create");
    assert_eq!(create.0, 0);
    assert_eq!(
        create.1.resume_id.as_deref(),
        Some(ARCH),
        "the best row first"
    );
    assert!(create.1.resume && !create.1.resume_pick);
    assert_eq!(create.1.directory, "/w/orca-program");
    assert!(a.history.is_none());
}

#[test]
#[ignore]
fn history_capture_dump() {
    let Some(dir) = std::env::var_os("CX_HISTORY_CAPTURE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (mut a, _rx) = queued_app();
    a.open_device(0);
    ctrl_r(&mut a);
    super::palette_capture::dump(&dir, "history-empty", &a, 120, 34);
    for c in "orca architecture next steps question artifact".chars() {
        press(&mut a, c);
    }
    let q = "orca architecture next steps question artifact";
    reply(&mut a, 0, q, vec![
        hit(ARCH, "Orca assets handoff", "/home/u/orca-program", 13.9, Some(("artifact+question", "ORCA's Phase 0 plan for procedural scenes, adaptive detail, physics backends, batch runs and packaging → asked: Licence risk / Review load / B0 task / Go"))),
        hit("8d21b6c4-7a35-4e0f-9b12-c6e4f0a8d257", "characterization", "/home/u/orca-program", 4.9, Some(("question", "Real corpus / Program 02 / Next step — You asked for simulation-only validation plus published data…"))),
        hit("3e9a7f10-5c2d-4b86-a4e1-9f07b3c5d6e8", "quick questions", "/home/u/orca-program", 4.1, Some(("question", "Order / Next — Which version of the order should you place now?"))),
        hit("a7c4e2d9-0f6b-4d13-8e5a-1b9c3f7e2a64", "Megascans environment and robot hero preview", "/home/u/orca-program", 2.0, Some(("action", "Rebuild and deploy to look.example.dev"))),
    ], true);
    super::palette_capture::dump(&dir, "history-results", &a, 120, 34);
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    super::palette_capture::dump(&dir, "history-second", &a, 80, 24);
}

fn info_failed(a: &mut App, d: usize) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: d,
        generation: a.generation,
        preview: None,
        op: Operation::Info,
        result: Err(anyhow::anyhow!("ssh: Could not resolve hostname laptop")),
    });
    // As the UI loop does after any Info reply.
    a.history_info(d, Some("ssh: Could not resolve hostname laptop".into()));
}
fn info_ops(rx: &mpsc::Receiver<Task>) -> Vec<usize> {
    rx.try_iter()
        .filter(|t| matches!(t.op, Operation::Info))
        .map(|t| t.device)
        .collect()
}

#[test]
fn an_unreachable_device_says_so_and_is_not_probed_again_in_a_loop() {
    let (mut a, rx) = queued_app();
    a.providers.remove(&1);
    ctrl_r(&mut a);
    let sent: Vec<Task> = rx.try_iter().collect();
    assert!(sent
        .iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::Info)));
    info_failed(&mut a, 1);
    assert_eq!(
        info_ops(&rx),
        Vec::<usize>::new(),
        "no re-probe straight away"
    );
    // This device answers with nothing: "no sessions match", the other one unreachable.
    reply(&mut a, 0, "", vec![], true);
    assert_eq!(info_ops(&rx), Vec::<usize>::new());
    let text = capture_app(&a, 120);
    assert!(text.contains("laptop: unreachable"), "{text}");
    assert!(text.contains("no sessions match"), "{text}");
    assert!(!text.contains("searching"), "{text}");
}

#[test]
fn the_cursor_stays_on_its_conversation_when_another_device_answers() {
    let (mut a, rx) = queued_app();
    // Both devices search.
    a.providers.insert(
        1,
        (
            vec![
                "claude".into(),
                crate::history::CAPABILITY.into(),
                "resume-id-v1".into(),
            ],
            transport::now(),
        ),
    );
    ctrl_r(&mut a);
    reply(
        &mut a,
        0,
        "",
        vec![
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None),
            hit("aaaaaaaa-1111", "Older", "/w/a", 5.0, None),
        ],
        true,
    );
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    // The laptop answers later with a better-scored row: it sorts above.
    reply(
        &mut a,
        1,
        "",
        vec![hit("bbbbbbbb-2222", "Laptop work", "/w/b", 20.0, None)],
        true,
    );
    let _ = rx.try_iter().count();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let create = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::Create(s) | Operation::CreateYolo(s) => Some((t.device, s)),
            _ => None,
        })
        .expect("a create");
    assert_eq!(
        (create.0, create.1.resume_id.as_deref()),
        (0, Some("aaaaaaaa-1111"))
    );
}

#[test]
fn enter_resumes_in_the_conversations_own_mode_never_the_devices_last() {
    for (recorded, want_yolo) in [(false, false), (true, true)] {
        let (mut a, rx) = queued_app();
        store::set_launch_yolo("local", "claude", true).unwrap();
        ctrl_r(&mut a);
        let mut h = hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None);
        h["yolo"] = serde_json::json!(recorded);
        reply(&mut a, 0, "", vec![h], true);
        let _ = rx.try_iter().count();
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let yolo = rx
            .try_iter()
            .find_map(|t| match t.op {
                Operation::Create(_) => Some(false),
                Operation::CreateYolo(_) => Some(true),
                _ => None,
            })
            .expect("a create");
        assert_eq!(yolo, want_yolo, "recorded {recorded}");
    }
}

#[test]
fn ctrl_c_closes_history_and_ctrl_r_opens_it_from_a_text_field() {
    let (mut a, rx) = queued_app();
    ctrl_r(&mut a);
    a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(a.history.is_none());
    assert!(
        !a.quit && a.dialog.is_none(),
        "Ctrl+C over the panel never quits cx"
    );
    a.input = Some(Input::Filter);
    let _ = rx.try_iter().count();
    ctrl_r(&mut a);
    assert!(a.history.is_some());
    assert!(a.input == Some(Input::Filter), "the field stays as it was");
}

#[test]
fn wide_titles_keep_the_right_column_in_place() {
    let (mut a, _rx) = queued_app();
    ctrl_r(&mut a);
    reply(
        &mut a,
        0,
        "",
        vec![
            hit(
                ARCH,
                "架构问题与网页预览的下一步计划和更多内容一直到很长很长的标题为止好吗好的",
                "/w/orca-program",
                9.0,
                None,
            ),
            hit("aaaaaaaa-1111", "Plain title", "/w/a", 5.0, None),
        ],
        true,
    );
    let text = capture_app(&a, 80);
    let rows: Vec<&str> = text.lines().filter(|l| l.contains("claude · ")).collect();
    assert_eq!(rows.len(), 2, "{text}");
    // (A captured row is one symbol per cell: a wide character's second cell is blank.)
    let col = |l: &str| l[..l.find("claude · ").unwrap()].chars().count();
    assert_eq!(col(rows[0]), col(rows[1]), "{text}");
}

#[test]
fn a_new_querys_answer_puts_the_cursor_on_its_best_match() {
    let (mut a, rx) = queued_app();
    ctrl_r(&mut a);
    reply(
        &mut a,
        0,
        "",
        vec![
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None),
            hit("aaaaaaaa-1111", "Older", "/w/a", 5.0, None),
        ],
        true,
    );
    press(&mut a, 'x');
    reply(
        &mut a,
        0,
        "x",
        vec![
            hit("aaaaaaaa-1111", "Older", "/w/a", 12.0, None),
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 3.0, None),
        ],
        true,
    );
    let _ = rx.try_iter().count();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let id = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::Create(s) | Operation::CreateYolo(s) => s.resume_id,
            _ => None,
        })
        .expect("a create");
    assert_eq!(id, "aaaaaaaa-1111", "the typed query's top row");
}

#[test]
fn a_device_failing_keeps_the_cursor_and_a_later_answer_clears_unreachable() {
    let (mut a, rx) = queued_app();
    let caps = vec![
        "claude".into(),
        crate::history::CAPABILITY.into(),
        "resume-id-v1".into(),
    ];
    a.providers.insert(1, (caps.clone(), transport::now()));
    ctrl_r(&mut a);
    reply(
        &mut a,
        1,
        "",
        vec![hit("bbbbbbbb-2222", "Laptop work", "/w/b", 20.0, None)],
        true,
    );
    reply(
        &mut a,
        0,
        "",
        vec![
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None),
            hit("aaaaaaaa-1111", "Older", "/w/a", 5.0, None),
        ],
        true,
    );
    // On the local "Older" row (third), then the laptop drops out.
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    info_failed(&mut a, 1);
    let _ = rx.try_iter().count();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let id = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::Create(s) | Operation::CreateYolo(s) => s.resume_id,
            _ => None,
        })
        .expect("a create");
    assert_eq!(id, "aaaaaaaa-1111");
    // Reachable again: asked at once, not after the backoff.
    ctrl_r(&mut a);
    let _ = rx.try_iter().count();
    info_failed(&mut a, 1);
    assert!(!history_ops(&rx).iter().any(|(d, _)| *d == 1));
    a.providers.insert(1, (caps, transport::now()));
    a.history_info(1, None);
    assert!(history_ops(&rx).iter().any(|(d, _)| *d == 1));
}

/// The conversation Enter resumes now.
fn enter_resume_id(a: &mut App, rx: &mpsc::Receiver<Task>) -> String {
    let _ = rx.try_iter().count();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    rx.try_iter()
        .find_map(|t| match t.op {
            Operation::Create(s) | Operation::CreateYolo(s) => s.resume_id,
            _ => None,
        })
        .expect("a create")
}

#[test]
fn after_typing_a_slower_devices_answer_still_leaves_the_cursor_on_the_best_match() {
    let (mut a, rx) = queued_app();
    a.providers.insert(
        1,
        (
            vec![
                "claude".into(),
                crate::history::CAPABILITY.into(),
                "resume-id-v1".into(),
            ],
            transport::now(),
        ),
    );
    ctrl_r(&mut a);
    press(&mut a, 'x');
    // This device answers first, the laptop later with a better match.
    reply(
        &mut a,
        0,
        "x",
        vec![hit(
            ARCH,
            "Orca assets handoff",
            "/w/orca-program",
            6.0,
            None,
        )],
        true,
    );
    reply(
        &mut a,
        1,
        "x",
        vec![hit("cccccccc-3333", "Laptop match", "/w/c", 15.0, None)],
        true,
    );
    assert_eq!(enter_resume_id(&mut a, &rx), "cccccccc-3333");
}

/// Up on the top row moves nothing, so a later, better answer still takes the cursor.
#[test]
fn up_on_the_top_row_is_not_a_move() {
    let (mut a, rx) = queued_app();
    a.providers.insert(
        1,
        (
            vec![
                "claude".into(),
                crate::history::CAPABILITY.into(),
                "resume-id-v1".into(),
            ],
            transport::now(),
        ),
    );
    ctrl_r(&mut a);
    press(&mut a, 'x');
    reply(
        &mut a,
        0,
        "x",
        vec![hit(
            ARCH,
            "Orca assets handoff",
            "/w/orca-program",
            6.0,
            None,
        )],
        true,
    );
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    reply(
        &mut a,
        1,
        "x",
        vec![hit("cccccccc-3333", "Laptop match", "/w/c", 15.0, None)],
        true,
    );
    assert_eq!(enter_resume_id(&mut a, &rx), "cccccccc-3333");
}

#[test]
fn after_typing_the_full_answer_replacing_a_partial_one_leaves_the_cursor_on_the_best_match() {
    let (mut a, rx) = queued_app();
    ctrl_r(&mut a);
    press(&mut a, 'x');
    // The index is still filling in: a partial answer, then the complete one.
    reply(
        &mut a,
        0,
        "x",
        vec![hit(
            ARCH,
            "Orca assets handoff",
            "/w/orca-program",
            6.0,
            None,
        )],
        false,
    );
    reply(
        &mut a,
        0,
        "x",
        vec![
            hit("cccccccc-3333", "Better match", "/w/c", 15.0, None),
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 6.0, None),
        ],
        true,
    );
    assert_eq!(enter_resume_id(&mut a, &rx), "cccccccc-3333");
}

#[test]
fn a_moved_cursor_stays_on_its_conversation_when_the_same_query_is_answered_again() {
    let (mut a, rx) = queued_app();
    ctrl_r(&mut a);
    press(&mut a, 'x');
    reply(
        &mut a,
        0,
        "x",
        vec![
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None),
            hit("aaaaaaaa-1111", "Older", "/w/a", 5.0, None),
        ],
        false,
    );
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    reply(
        &mut a,
        0,
        "x",
        vec![
            hit("cccccccc-3333", "Better match", "/w/c", 15.0, None),
            hit(ARCH, "Orca assets handoff", "/w/orca-program", 9.0, None),
            hit("aaaaaaaa-1111", "Older", "/w/a", 5.0, None),
        ],
        true,
    );
    assert_eq!(enter_resume_id(&mut a, &rx), "aaaaaaaa-1111");
}
