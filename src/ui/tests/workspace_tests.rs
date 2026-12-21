use super::*;

/// A dropped remote attach retries at once, then after 0.5, 1, 2 and 4 s, then every
/// 5 s, and its banner counts down to the next attempt (whole seconds, never 0).
#[test]
fn reconnect_backoff_and_banner() {
    let waits: Vec<u64> = (0..8)
        .map(|n| runtime::reconnect_backoff(n).as_millis() as u64)
        .collect();
    assert_eq!(waits, [0, 500, 1000, 2000, 4000, 5000, 5000, 5000]);
    let said = |wait| runtime::reconnect_banner("laptop", wait)[1].clone();
    assert_eq!(
        said(Some(Duration::from_millis(1500))),
        "laptop · next try in 2s · esc leaves"
    );
    assert_eq!(
        said(Some(Duration::ZERO)),
        "laptop · next try in 1s · esc leaves"
    );
    assert_eq!(said(None), "laptop · trying now · esc leaves");
}

/// The reconnect card: a closed rounded frame, every row as wide, the busy comet
/// moving a step each tick (round its cell in eight), still when motion is reduced,
/// and plain ASCII where the terminal has no Unicode.
#[test]
fn reconnect_card_frames_an_orbiting_dot() {
    let lines = runtime::reconnect_banner("laptop", Some(Duration::from_secs(2)));
    let card = runtime::reconnect_card(&lines, 0, false, false);
    let w = |s: &str| ratatui::text::Line::raw(s).width();
    assert_eq!(card.len(), 4);
    assert!(card.iter().all(|l| w(l) == w(&card[0])), "{card:#?}");
    assert!(card[0].starts_with('╭') && card[3].ends_with('╯'));
    assert!(
        card[1].contains("⠇  connection lost · reconnecting"),
        "{card:#?}"
    );
    let dots: std::collections::BTreeSet<String> = (0..8)
        .map(|t| runtime::reconnect_card(&lines, t, false, false)[1].clone())
        .collect();
    assert_eq!(dots.len(), 8, "a new place each tick");
    assert_eq!(
        runtime::reconnect_card(&lines, 8, false, false),
        card,
        "then round again"
    );
    assert_eq!(
        runtime::reconnect_card(&lines, 0, false, true),
        runtime::reconnect_card(&lines, 5, false, true),
        "still when motion is reduced"
    );
    let plain = runtime::reconnect_card(&lines, 1, true, false);
    assert!(plain.iter().all(|l| l.is_ascii()), "{plain:#?}");
}

/// The busy comet: three touching dots of one braille cell, its head a step clockwise
/// each tick and its tail where the head just was (a lone dot read as too faint).
#[test]
fn busy_comet_is_three_dots_chasing_round_the_cell() {
    let bits = |t: usize| motion::comet(t) as u32 - 0x2800;
    for t in 0..8 {
        assert_eq!(bits(t).count_ones(), 3, "tick {t}: {}", motion::comet(t));
        let head_moved = bits(t + 1) & !bits(t);
        let tail_left = bits(t) & !bits(t + 1);
        assert_eq!((head_moved.count_ones(), tail_left.count_ones()), (1, 1));
    }
    let frames: String = (0..8).map(motion::comet).collect();
    assert_eq!(frames, "⠇⠋⠙⠸⢰⣠⣄⡆");
    assert_eq!(motion::comet(8), motion::comet(0));
}

#[test]
fn workspace_picker_shows_every_runtime_in_the_same_folder() {
    let (mut a, _) = queued_app();
    for (id, name) in [("first", "Fix parser"), ("second", "Review renderer")] {
        let mut s = disposable_shell();
        s.id = id.into();
        s.name = name.into();
        s.directory = "/project".into();
        s.provider = "claude".into();
        a.work[0].sessions.push(s);
    }
    a.start_at(0, "/project".into(), "claude".into());
    let screen = capture_app(&a, 120);
    assert!(
        screen.contains("Fix parser") && screen.contains("Review renderer"),
        "both actual sessions must be visible"
    );
}

#[test]
fn workspace_new_agent_does_not_ask_about_unknown_latest_history() {
    let (mut a, _) = queued_app();
    a.start_at(0, "/empty".into(), "claude".into());
    assert!(
        matches!(a.dialog, Some(Dialog::SessionPicker(..))),
        "agent picker offers explicit fresh and history choices"
    );
}

#[test]
fn workspace_duplicate_runtime_reply_is_presented_once() {
    let (mut a, _) = queued_app();
    let s = disposable_shell();
    a.work[0].sessions = vec![s.clone(), s];
    assert_eq!(
        a.session_rows().len(),
        1,
        "duplicate observation must not produce another row"
    );
}

fn pin(a: &mut App, d: usize, s: &Session) {
    a.pins.push(store::SessionPin {
        device: a.devices[d].clone(),
        session: s.clone(),
        pinned_at: 1,
        shared: false,
    });
}
fn observed_reply(a: &mut App, task: Task, sessions: Vec<Session>) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: task.device,
        op: task.op,
        generation: task.generation,
        result: Ok(serde_json::to_value(sessions).unwrap()),
    });
}

#[test]
fn pins_promote_one_runtime_survive_exit_and_never_restart_it() {
    let (mut a, rx) = queued_app();
    let mut s = disposable_shell();
    s.directory = "/z-pinned".into();
    let mut other = s.clone();
    other.id = "other".into();
    other.directory = "/a-other".into();
    a.work[0].sessions = vec![other, s.clone()];
    a.work[0].fetched = transport::now();
    pin(&mut a, 0, &s);
    assert_eq!(a.session_rows().len(), 2);
    assert_eq!(a.session_rows()[0].1.id, s.id);
    a.work[0].sessions.clear();
    assert_eq!(a.session_rows().len(), 1);
    assert_eq!(a.session_status(0, &s), "not seen");
    a.open_session(0, s, false);
    assert!(matches!(a.dialog, Some(Dialog::PinnedEnded(..))));
    assert!(a.pending_attach.is_none() && rx.try_recv().is_err());
    press(&mut a, 'd');
    assert!(rx.try_recv().is_err());
}

#[test]
fn cached_attachment_rejects_reused_id_and_earlier_refresh() {
    let (mut a, rx) = queued_app();
    let s = disposable_shell();
    a.work[0].sessions.push(s.clone());
    a.refresh_sessions_on(0);
    let old = rx.try_recv().unwrap();
    a.open_session(0, s.clone(), false);
    let check = rx.try_recv().unwrap();
    assert!(a.pending_attach.is_none());
    observed_reply(&mut a, old, vec![s.clone()]);
    assert!(
        a.pending_attach.is_none(),
        "older queued observation cannot satisfy click-time verification"
    );
    let mut replacement = s.clone();
    replacement.started = "replacement".into();
    observed_reply(&mut a, check, vec![replacement]);
    assert!(a.pending_attach.is_none() && a.attach_check.is_none());
    assert!(a.notice.contains("ended or changed"));
}

#[test]
fn attachment_checks_real_runtime_before_watch() {
    let (mut a, rx) = queued_app();
    let s = disposable_shell();
    a.work[1].sessions.push(s.clone());
    a.open_session(1, s.clone(), true);
    assert!(a.pending_attach.is_none());
    observed_reply(&mut a, rx.try_recv().unwrap(), vec![s]);
    assert!(matches!(a.pending_attach, Some((1, _, true))));
}

#[test]
fn failed_pin_refresh_preserves_cached_work_without_attaching() {
    let (mut a, rx) = queued_app();
    let s = disposable_shell();
    pin(&mut a, 0, &s);
    a.work[0].sessions.push(s.clone());
    a.open_session(0, s.clone(), false);
    let task = rx.try_recv().unwrap();
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: task.device,
        op: task.op,
        generation: task.generation,
        result: Err(anyhow::anyhow!("fixture offline")),
    });
    assert!(a.pending_attach.is_none() && a.attach_check.is_none());
    assert_eq!(a.session_rows().len(), 1);
    assert_eq!(a.session_status(0, &s), "? stale");
    assert!(a.notice.contains("no attachment started"));
    let mut restored = queued_app().0;
    workspaces::NavigationCache::snapshot(&a).restore(&mut restored);
    assert_eq!(restored.work[0].sessions.len(), 1);
}

#[test]
fn removing_device_discards_indexed_cache_and_old_replies() {
    let (mut a, _) = queued_app();
    let mut third = a.devices[1].clone();
    third.id = "third".into();
    third.target = Some("third-fixture".into());
    a.devices.push(third);
    a.work.push(Cached {
        sessions: vec![],
        loading: false,
        error: None,
        fetched: 0,
    });
    a.policies.push(store::DevicePolicy::default());
    let b = Browser::new(1, "/only-on-removed-device".into());
    a.browser_cache
        .insert((1, b.path.clone(), String::new()), b);
    let old_generation = a.generation;
    let session = disposable_shell();
    a.forget_device_index(1);
    assert_eq!(a.devices[1].id, "third");
    assert!(a.browser_cache.is_empty() && a.clipboard.is_none());
    for old_index in [1, 2] {
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            preview: None,
            device: old_index,
            op: Operation::Sessions,
            generation: old_generation,
            result: Ok(serde_json::to_value(vec![session.clone()]).unwrap()),
        });
    }
    assert!(a.work[1].sessions.is_empty());
    let snapshot = serde_json::to_string(&workspaces::NavigationCache::snapshot(&a)).unwrap();
    assert!(!snapshot.contains("only-on-removed-device"));
}

#[test]
fn unavailable_pin_refresh_targets_its_own_device_even_when_marked_down() {
    let (mut a, rx) = queued_app();
    a.device = 1;
    a.policies[1].availability = store::Availability::UsuallyDown;
    a.dialog = Some(Dialog::PinnedEnded(1, disposable_shell()));
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let task = rx.try_recv().unwrap();
    assert_eq!(task.device, 1);
    assert!(matches!(task.op, Operation::Sessions));
    assert!(rx.try_recv().is_err());
}

#[test]
fn pending_attachment_is_cancelled_by_escape_and_navigation() {
    for key in [KeyCode::Esc, KeyCode::Char('j'), KeyCode::Char('/')] {
        let (mut a, rx) = queued_app();
        let s = disposable_shell();
        a.work[0].sessions.push(s.clone());
        a.open_session(0, s.clone(), false);
        let task = rx.try_recv().unwrap();
        a.key(KeyEvent::new(key, KeyModifiers::NONE));
        assert!(a.attach_check.is_none());
        observed_reply(&mut a, task, vec![s]);
        assert!(
            a.pending_attach.is_none(),
            "late replies must not take the terminal after cancellation"
        );
    }
}

#[test]
fn container_folder_picker_remains_folder_scoped_after_refresh() {
    let (mut a, rx) = queued_app();
    let scope = container_fixture('a', true).scope();
    let mut b = Browser::new(0, "/project-a".into());
    b.container = Some(scope.clone());
    a.browser = Some(b);
    a.view = View::Files;
    let mut s = disposable_shell();
    s.directory = "/project-a".into();
    s.container = Some(scope.clone());
    let mut other = s.clone();
    other.directory = "/project-b".into();
    other.id = "other".into();
    a.work[0].sessions = vec![s.clone(), other.clone()];
    a.sessions_here();
    observed_reply(
        &mut a,
        rx.try_recv().unwrap(),
        vec![s.clone(), other.clone()],
    );
    let Some(Dialog::SessionPicker(_, _, _, _, rows)) = &a.dialog else {
        panic!("picker");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].directory, "/project-a");
    a.open_container_sessions(0, scope);
    observed_reply(&mut a, rx.try_recv().unwrap(), vec![s, other]);
    let Some(Dialog::SessionPicker(_, _, _, _, rows)) = &a.dialog else {
        panic!("picker");
    };
    assert_eq!(rows.len(), 2, "container-wide picker includes both folders");
}

#[test]
fn identity_ignores_title_provider_and_active_pane_when_terminal_is_verified() {
    let mut s = disposable_shell();
    s.terminal = Some(crate::model::TerminalIdentity {
        server_pid: 8,
        server_start: "91".into(),
        session_id: "$0".into(),
        created: "42".into(),
    });
    let mut moved = s.clone();
    moved.pid += 1;
    moved.started = "42:900".into();
    moved.provider = "claude".into();
    moved.name = "new title".into();
    assert_eq!(workspaces::runtime_key(&s), workspaces::runtime_key(&moved));
    moved.terminal.as_mut().unwrap().server_start = "92".into();
    assert_ne!(workspaces::runtime_key(&s), workspaces::runtime_key(&moved));
}

#[test]
fn same_paths_and_ids_on_different_scopes_do_not_merge() {
    let (mut a, _) = queued_app();
    let s = disposable_shell();
    let mut container = s.clone();
    container.container = Some(container_fixture('a', true).scope());
    let mut socket = s.clone();
    socket.socket = Some("/another/socket".into());
    a.work[0].sessions = vec![s.clone(), container, socket];
    a.work[1].sessions = vec![s];
    assert_eq!(a.session_rows().len(), 4);
}

#[test]
fn persistent_navigation_cache_is_instant_scoped_and_not_mutation_authority() {
    let (mut a, _) = file_app();
    a.browser.as_mut().unwrap().preview = Some("not persisted".into());
    a.browser
        .as_mut()
        .unwrap()
        .marked
        .insert("/files/alpha.txt".into());
    let bytes = serde_json::to_vec(&workspaces::NavigationCache::snapshot(&a)).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("not persisted"));
    let (mut b, rx) = queued_app();
    let cache: workspaces::NavigationCache = serde_json::from_slice(&bytes).unwrap();
    cache.restore(&mut b);
    b.open_host_browser(0, "/files".into());
    let browser = b.browser.as_ref().unwrap();
    assert_eq!(browser.entries.len(), 4);
    assert!(browser.loading && browser.marked.is_empty() && browser.preview.is_none());
    assert!(browser.entries.iter().all(|e| e.identity.is_none()));
    assert!(rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::List { .. })));
    let (mut changed, _) = queued_app();
    changed.devices[0].account = "different".into();
    serde_json::from_slice::<workspaces::NavigationCache>(&bytes)
        .unwrap()
        .restore(&mut changed);
    assert!(changed.browser_cache.is_empty());
}

#[test]
fn a_big_folder_persists_its_head_and_size() {
    let (mut a, _) = file_app();
    let b = a.browser.as_mut().unwrap();
    let one = b.entries[0].clone();
    b.entries = (0..100_000)
        .map(|i| Entry {
            name: format!("f{i:06}"),
            path: format!("/files/f{i:06}"),
            ..one.clone()
        })
        .collect();
    b.selected = 50_000;
    let bytes = serde_json::to_vec(&workspaces::NavigationCache::snapshot(&a)).unwrap();
    assert!(bytes.len() < 256 * 1024, "{} bytes", bytes.len());
    let (mut b, rx) = queued_app();
    let cache: workspaces::NavigationCache = serde_json::from_slice(&bytes).unwrap();
    cache.restore(&mut b);
    b.open_host_browser(0, "/files".into());
    let browser = b.browser.as_ref().unwrap();
    // The first screens paint at once; the listing request still goes out.
    assert_eq!(browser.entries.len(), 256);
    assert_eq!(browser.total, Some(100_000));
    assert!(browser.loading);
    assert!(rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::List { .. })));
}

#[test]
fn scheduler_supersedes_navigation_without_discarding_mutations() {
    let (a, _) = queued_app();
    let make = |generation, op| Task {
        device: 0,
        execution: a.devices[0].clone(),
        generation,
        op,
        hover: false,
    };
    let mut tasks = VecDeque::new();
    for n in 1..20 {
        tasks.push_back(make(
            n,
            Operation::List {
                path: format!("/{n}"),
            },
        ));
    }
    tasks.insert(
        5,
        make(
            1,
            Operation::Mkdir {
                path: "/keep".into(),
            },
        ),
    );
    let incoming = make(20, Operation::List { path: "/20".into() });
    let discarded = workspaces::superseded_reads(&mut tasks, &incoming);
    assert_eq!(discarded.len(), 19);
    assert!(matches!(&tasks[0].op, Operation::Mkdir { path } if path == "/keep"));
    assert_eq!(tasks.len(), 1);
    tasks.push_back(make(20, Operation::List { path: "/20".into() }));
    assert!(workspaces::superseded_reads(&mut tasks, &incoming).is_empty());
}

#[test]
fn picker_refresh_keeps_disappeared_selection_instead_of_selecting_new_work() {
    let (mut a, rx) = queued_app();
    let mut s = disposable_shell();
    s.directory = "/project".into();
    s.provider = "codex".into();
    a.work[0].sessions = vec![s.clone()];
    a.start_at(0, "/project".into(), "codex".into());
    let task = rx.try_recv().unwrap();
    let mut other = s.clone();
    other.id = "other".into();
    observed_reply(&mut a, task, vec![other]);
    let Some(Dialog::SessionPicker(_, _, _, _, rows)) = &a.dialog else {
        panic!("picker");
    };
    assert_eq!(rows[a.dialog_selected].id, s.id);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::PinnedEnded(..))));
    assert!(a.pending_attach.is_none());
}

fn identified_shell() -> Session {
    let mut s = disposable_shell();
    s.terminal = Some(crate::model::TerminalIdentity {
        server_pid: 1,
        server_start: "1".into(),
        session_id: "$1".into(),
        created: "1".into(),
    });
    s
}

#[test]
fn identity_checked_sessions_attach_on_enter_without_a_round_trip() {
    // Spec 11 flow 1: Enter attaches directly. The checked attach re-verifies
    // the runtime on the execution host, so no click-time listing is sent.
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.open_device(0);
    let _ = rx.try_iter().count();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.pending_attach, Some((0, _, false))));
    assert!(a.attach_check.is_none() && !a.pane_focused());
    assert!(rx.try_iter().all(|t| !matches!(t.op, Operation::Sessions)));
    // `W` watches read-only through the same direct path.
    a.pending_attach = None;
    press(&mut a, 'W');
    assert!(matches!(a.pending_attach, Some((0, _, true))));
    // Legacy rows without terminal identity keep the verification round trip.
    let (mut b, rx) = queued_app();
    b.work[0].sessions.push(disposable_shell());
    b.view = View::Work;
    b.device = 1;
    b.selected = 0;
    b.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(b.pending_attach.is_none() && b.attach_check.is_some());
    assert!(matches!(rx.try_recv().unwrap().op, Operation::Sessions));
}

/// The view-layer target whose action is `action` in the last frame.
fn view_target(action: &str) -> Rect {
    super::hitmap::with(|m| m.all())
        .into_iter()
        .find(|(_, h)| {
            matches!(h, super::hitmap::Hit::View(i) if super::hitmap::action(*i).as_deref() == Some(action))
        })
        .map(|(r, _)| r)
        .unwrap_or_else(|| panic!("no target {action}"))
}
fn tap_at(a: &mut App, column: u16, row: u16) {
    for kind in [
        MouseEventKind::Down(event::MouseButton::Left),
        MouseEventKind::Up(event::MouseButton::Left),
    ] {
        let event = MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        a.mouse(event, Rect::new(0, 0, 160, 30));
    }
}

#[test]
fn tapping_a_session_tile_focuses_it_then_attaches_it() {
    let (mut a, _) = queued_app();
    let mut second = identified_shell();
    second.id = "cx-second".into();
    second.name = "second shell".into();
    second.terminal.as_mut().unwrap().created = "2".into();
    a.work[0].sessions = vec![identified_shell(), second];
    a.work[0].fetched = transport::now();
    a.open_device(0);
    let mut terminal = ratatui::Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let key = workspaces::runtime_key(&a.work[0].sessions[1]);
    // The first tap focuses the tile, a tap on the focused tile attaches it.
    let rect = view_target(&format!("tile:0:{key}"));
    tap_at(&mut a, rect.x + 4, rect.y + 1);
    assert!(a.pending_attach.is_none());
    assert_eq!(a.selected_session().unwrap().1.id, "cx-second");
    terminal.draw(|f| render(f, &a)).unwrap();
    let rect = view_target(&format!("tile:0:{key}"));
    tap_at(&mut a, rect.x + 4, rect.y + 1);
    assert!(matches!(&a.pending_attach, Some((0, s, false)) if s.id == "cx-second"));
}

#[test]
fn peek_shows_the_live_screen_and_a_tap_on_it_types_inline() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("live-session-pane-v1".into());
    a.open_device(0);
    let _ = rx.try_iter().count();
    assert!(a.refresh_session_preview());
    let task = rx.try_recv().unwrap();
    a.apply(Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: task.op,
        generation: task.generation,
        result: Ok(serde_json::json!({"live":true,"pane_id":"%1","styled_lines":["peeked screen"],"cols":80,"rows":24})),
    });
    press(&mut a, ' ');
    assert!(a.peek);
    let mut terminal = ratatui::Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("peeked screen"), "{text}");
    // A tap on the peeked screen types into it; Ctrl+\ leaves without sending.
    let screen = a.preview_screen();
    let tap = |column, row| MouseEvent {
        kind: MouseEventKind::Down(event::MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let area = Rect::new(0, 0, 160, 30);
    a.mouse(tap(screen.x + 1, screen.y), area);
    assert!(a.pane_focused());
    a.key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
    assert!(!a.pane_focused());
    // While typing, a tap outside the screen stops it: the bar's `ctrl+\` chip
    // (bottom row) and the crumb (top row, toward the hub) alike.
    for row in [29, 0] {
        a.mouse(tap(screen.x + 1, screen.y), area);
        assert!(a.pane_focused());
        a.mouse(tap(2, row), area);
        assert!(!a.pane_focused() && a.peek, "row {row}");
    }
    assert!(rx
        .try_iter()
        .all(|t| !matches!(t.op, Operation::SessionPaneInput { .. })));
    // One Esc is the agent's; Esc Esc stops typing, and one more Esc leaves the peek.
    a.mouse(tap(screen.x + 1, screen.y), area);
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    a.key(esc);
    assert!(a.pane_focused());
    a.key(esc);
    assert!(!a.pane_focused() && a.peek);
    assert_eq!(
        rx.try_iter()
            .filter(|t| matches!(t.op, Operation::SessionPaneInput { .. }))
            .count(),
        1,
        "only the first Esc reached the session"
    );
    a.key(esc);
    assert!(!a.peek);
}

fn live_preview_app() -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("live-session-pane-v1".into());
    a.view = View::Work;
    a.device = 1;
    a.selected = 0;
    assert!(a.refresh_session_preview());
    let task = rx.try_recv().unwrap();
    a.apply(Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: task.op,
        generation: task.generation,
        result: Ok(serde_json::json!({"live":true,"pane_id":"%1","styled_lines":["screen"],"cols":80,"rows":24})),
    });
    (a, rx)
}

#[test]
fn preview_clicks_leave_an_open_text_input_in_charge() {
    let (mut a, rx) = live_preview_app();
    press(&mut a, ' ');
    let mut terminal = ratatui::Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let screen = a.preview_screen();
    // The palette is open over the peek: a tap on the screen beneath it only
    // closes the palette, never focuses the pane or sends the query to it.
    press(&mut a, '/');
    press(&mut a, 'l');
    assert!(a.input == Some(Input::Palette));
    terminal.draw(|f| render(f, &a)).unwrap();
    let tap = |column, row| MouseEvent {
        kind: MouseEventKind::Down(event::MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    a.mouse(tap(screen.x, screen.bottom() - 1), Rect::new(0, 0, 160, 30));
    assert!(!a.pane_focused());
    assert!(rx
        .try_iter()
        .all(|t| !matches!(t.op, Operation::SessionPaneInput { .. })));
}

#[test]
fn palette_sends_a_literal_ctrl_backslash_to_the_last_session_and_reattaches() {
    let (mut a, rx) = live_preview_app();
    assert!(
        !a.action_enabled(Action::SendCtrlBackslash),
        "nothing detached yet"
    );
    // A detach lands on the hub with the session selected: the action is there.
    let s = a.work[0].sessions[0].clone();
    a.returned_from(0, &s);
    assert!(a.action_enabled(Action::SendCtrlBackslash));
    // Before its screen is live there is no pane to send to: it is selected so it
    // loads, and nothing is sent yet.
    a.session_preview = Default::default();
    a.execute(Action::SendCtrlBackslash);
    assert!(
        a.notice.contains("Loading the last session"),
        "{}",
        a.notice
    );
    assert_eq!(a.selected_session().map(|(_, s)| s.id), Some(s.id.clone()));
    assert!(rx
        .try_iter()
        .all(|t| !matches!(t.op, Operation::SessionPaneInput { .. })));
    a.refresh_session_preview();
    if let Some(task) = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::SessionPreview { .. }))
    {
        a.apply(Reply {
            device_id: Some("local".into()),
            execution_target: Some(None),
            preview: None,
            device: 0,
            op: task.op,
            generation: task.generation,
            result: Ok(serde_json::json!({"live":true,"pane_id":"%1","styled_lines":["screen"],"cols":80,"rows":24})),
        });
    }
    a.execute(Action::SendCtrlBackslash);
    let sent: Vec<_> = rx
        .try_iter()
        .filter_map(|t| match t.op {
            Operation::SessionPaneInput { hex, pane_id, .. } => Some((hex, pane_id)),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [("1c".to_string(), "%1".to_string())]);
    // Re-attached, so the follow-up key (nvim Ctrl+\ Ctrl+N) is typed natively.
    assert!(a.pending_attach.is_some() || a.attach_check.is_some());
    assert!(!a.pane_focused());
}

#[test]
fn passive_reports_never_postpone_attachment_but_keys_do() {
    use crossterm::event::{MouseButton, MouseEvent as Mouse};
    let mouse = |kind| {
        Event::Mouse(Mouse {
            kind,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        })
    };
    for passive in [
        mouse(MouseEventKind::Moved),
        mouse(MouseEventKind::Up(MouseButton::Left)),
        Event::FocusLost,
        Event::Resize(80, 24),
    ] {
        assert!(runtime::passive_input(&passive));
    }
    for owning in [
        Event::Key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)),
        Event::Paste("x".into()),
        mouse(MouseEventKind::Down(MouseButton::Left)),
        mouse(MouseEventKind::ScrollDown),
    ] {
        assert!(!runtime::passive_input(&owning));
    }
}

#[test]
fn control_keys_reach_the_pane_with_their_legacy_bytes() {
    let ctrl = |c| encode_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    assert_eq!(ctrl(']'), Some(vec![0x1d]));
    assert_eq!(ctrl('5'), Some(vec![0x1d]));
    assert_eq!(ctrl('4'), Some(vec![0x1c]));
    assert_eq!(ctrl('7'), Some(vec![0x1f]));
    assert_eq!(ctrl(' '), Some(vec![0]));
    assert_eq!(ctrl('o'), Some(vec![0x0f]));
    assert!(session_preview::detach_key(&KeyEvent::new(
        KeyCode::Char('\\'),
        KeyModifiers::CONTROL
    )));
    assert!(session_preview::detach_key(&KeyEvent::new(
        KeyCode::Char('4'),
        KeyModifiers::CONTROL
    )));
    assert!(!session_preview::detach_key(&KeyEvent::new(
        KeyCode::Char(']'),
        KeyModifiers::CONTROL
    )));
}

#[test]
fn keystroke_echo_polls_immediately_and_parsed_screen_is_cached() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("live-session-pane-v1".into());
    a.focus = Focus::Workspace;
    assert!(a.refresh_session_preview());
    let task = rx.try_recv().unwrap();
    let reply = |task: Task, line: &str| Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: task.op,
        generation: task.generation,
        result: Ok(
            serde_json::json!({"live":true,"pane_id":"%1","styled_lines":[line],"cols":80,"rows":24}),
        ),
    };
    a.apply(reply(task, "\u{1b}[31mfirst"));
    let r1 = a.session_preview_revision();
    let _ = capture_app(&a, 160);
    let _ = capture_app(&a, 160);
    assert_eq!(a.session_preview_revision(), r1, "drawing never reparses");
    // A tap on the peeked screen (the same entry point).
    a.type_into_preview();
    assert!(a.pane_focused());
    // Focusing takes one fresh capture; after it lands nothing is due yet.
    a.refresh_session_preview();
    let focus = rx.try_recv().unwrap();
    a.apply(reply(focus, "\u{1b}[31mfirst"));
    assert_eq!(
        a.session_preview_revision(),
        r1,
        "identical capture: no redraw"
    );
    a.refresh_session_preview();
    assert!(rx.try_recv().is_err());
    press(&mut a, 'x');
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::SessionPaneInput { .. }
    ));
    // A keystroke makes the echo capture due at once, without waiting 100 ms.
    a.refresh_session_preview();
    let echo = rx.try_recv().unwrap();
    assert!(matches!(echo.op, Operation::SessionPreview { .. }));
    // Another key while that capture is in flight re-polls right after it lands.
    press(&mut a, 'y');
    let _ = rx.try_recv();
    a.apply(reply(echo, "firstx"));
    assert!(a.session_preview_revision() > r1);
    a.refresh_session_preview();
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::SessionPreview { .. }
    ));
    assert_eq!(a.session_preview_wait(), None, "its reply wakes the loop");
}

#[test]
fn focused_scrollback_and_missing_selection_never_spin_the_event_loop() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("live-session-pane-v1".into());
    a.focus = Focus::Workspace;
    let reply = |task: Task| {
        let lines: Vec<String> = (0..200).map(|n| format!("line {n}")).collect();
        Reply {
            device_id: Some("local".into()),
            execution_target: Some(None),
            preview: None,
            device: 0,
            op: task.op,
            generation: task.generation,
            result: Ok(serde_json::json!({
                "live": true, "pane_id": "%1", "styled_lines": lines,
                "cols": 80, "rows": 24, "history_total": 176, "line_start": 0,
                "cursor_y": 23
            })),
        }
    };
    assert!(a.refresh_session_preview());
    a.apply(reply(rx.try_recv().unwrap()));
    // A tap on the peeked screen (the same entry point).
    a.type_into_preview();
    assert!(a.pane_focused());
    a.refresh_session_preview();
    a.apply(reply(rx.try_recv().unwrap()));
    // Type, so echo polling runs at its fastest interval.
    press(&mut a, 'x');
    let _ = rx.try_recv();
    a.refresh_session_preview();
    if let Ok(echo) = rx.try_recv() {
        a.apply(reply(echo));
    }
    // Lay out the peek (where typing starts) so the wheel lands on its screen.
    a.peek = true;
    let _ = capture_app(&a, 160);
    let (column, row) = (100, 10);
    for _ in 0..5 {
        a.mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            },
            Rect::new(0, 0, 160, 24),
        );
    }
    // The wheel requests one history page; once it lands nothing is due.
    a.refresh_session_preview();
    let page = rx.try_recv().unwrap();
    assert!(matches!(
        page.op,
        Operation::SessionPreview {
            scrollback: true,
            ..
        }
    ));
    a.apply(reply(page));
    a.refresh_session_preview();
    assert!(rx.try_recv().is_err(), "a loaded page is not re-requested");
    // Typing while scrolled back must not make the loop poll with a zero wait.
    std::thread::sleep(Duration::from_millis(20));
    let wait = a.session_preview_wait();
    assert!(
        wait.is_none_or(|w| w > Duration::ZERO),
        "focused scrollback wait {wait:?}"
    );
    // A focused preview whose session vanished requests nothing either.
    a.work[0].sessions.clear();
    assert!(a.session_preview_wait().is_none());
}

#[test]
fn unreachable_or_cached_devices_keep_the_in_cx_round_trip() {
    // An errored device, a startup-cache row (never fetched) and a listing
    // older than a minute must not suspend the viewer into a raw ssh; the
    // errored one is not even tried.
    for case in 0..3 {
        let (mut a, rx) = queued_app();
        a.work[0].sessions.push(identified_shell());
        match case {
            0 => {
                a.work[0].fetched = transport::now();
                a.work[0].error = Some("ssh: connect: Connection refused".into());
            }
            1 => a.work[0].fetched = 0,
            _ => a.work[0].fetched = transport::now().saturating_sub(120),
        }
        // The device's own screen, its first session selected.
        a.view = View::Work;
        a.device = 1;
        a.selected = 0;
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            a.pending_attach.is_none(),
            "case {case} suspended the viewer"
        );
        if case == 0 {
            // Errored: it says why and tries nothing (decision 2026-11-23).
            assert!(a.attach_check.is_none());
            assert!(a.notice.contains("Connection refused"), "{}", a.notice);
            assert!(rx.try_recv().is_err());
            continue;
        }
        assert!(a.attach_check.is_some(), "case {case}");
        assert!(matches!(rx.try_recv().unwrap().op, Operation::Sessions));
    }
}

#[test]
fn a_helper_watch_replaces_polling_and_polling_returns_when_it_ends() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.focus = Focus::Workspace;
    a.refresh_session_preview();
    a.sync_watches();
    let tasks: Vec<Task> = rx.try_iter().collect();
    // An old remote helper (no watch-v1) is never sent a Watch it cannot decode.
    assert!(tasks
        .iter()
        .all(|t| t.device == 0 || !matches!(t.op, Operation::Watch { .. })));
    let watch = tasks
        .into_iter()
        .find(|t| {
            matches!(
                &t.op,
                Operation::Watch {
                    sessions: true,
                    pane: Some(_)
                }
            )
        })
        .expect("the selected local session is watched");
    let screen = |line: &str| serde_json::json!({"live":true,"pane_id":"%1","styled_lines":[line],"cols":80,"rows":24});
    // The reply carries the first screen.
    a.watch_replied(Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: watch.op,
        generation: watch.generation,
        result: Ok(serde_json::json!({"watching": true, "pane": screen("first")})),
    });
    assert!(a.sessions_pushed(0));
    let revision = a.session_preview_revision();
    // Watched: nothing is polled, however long since the last capture.
    std::thread::sleep(Duration::from_millis(300));
    a.refresh_session_preview();
    a.sync_watches();
    assert!(rx.try_recv().is_err(), "a watched screen is never polled");
    // A pushed screen for the selected session applies like a polled one.
    let mut pushed = screen("second");
    pushed["kind"] = "pane".into();
    pushed["session_id"] = "$1".into();
    let (redraw, _) = a.watch_event(None, pushed.clone());
    assert!(redraw && a.session_preview_revision() > revision);
    // One for another session is ignored.
    pushed["session_id"] = "$2".into();
    pushed["styled_lines"] = serde_json::json!(["other"]);
    assert_eq!(a.watch_event(None, pushed), (false, false));
    // A pushed list replaces the device's list.
    let mut more = identified_shell();
    more.id = format!("cx-{}", "b".repeat(64));
    let list = serde_json::json!({"kind": "sessions", "sessions": [identified_shell(), more]});
    assert_eq!(a.watch_event(None, list), (true, true));
    assert_eq!(a.work[0].sessions.len(), 2);
    // The watch ends (control client killed, helper gone): polling resumes at once.
    a.watch_event(None, serde_json::json!({"kind": "closed"}));
    assert!(!a.sessions_pushed(0));
    a.refresh_session_preview();
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::SessionPreview { .. }
    ));
}

fn watched_local_app() -> (App, mpsc::Receiver<Task>, Task) {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.focus = Focus::Workspace;
    a.refresh_session_preview();
    a.sync_watches();
    let watch = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Watch { pane: Some(_), .. }))
        .expect("the selected local session is watched");
    (a, rx, watch)
}

#[test]
fn a_terminal_handoff_ends_the_watch_and_return_watches_again() {
    let (mut a, rx, _) = watched_local_app();
    // Attached, nothing reads helper events: the pane must not keep streaming.
    a.stop_watches();
    let ops: Vec<_> = rx.try_iter().map(|t| t.op).collect();
    assert!(
        matches!(
            ops[..],
            [Operation::Watch {
                sessions: false,
                pane: None
            }]
        ),
        "{ops:?}"
    );
    assert!(!a.sessions_pushed(0));
    a.sync_watches();
    assert!(rx.try_iter().any(|t| matches!(
        t.op,
        Operation::Watch {
            sessions: true,
            pane: Some(_)
        }
    )));
}

#[test]
fn a_pushed_screen_that_overtakes_its_watch_reply_is_kept() {
    let (mut a, _rx, watch) = watched_local_app();
    let screen = |line: &str| serde_json::json!({"live":true,"pane_id":"%1","styled_lines":[line],"cols":80,"rows":24});
    // In-process, the watch thread's first change can reach the loop before
    // the task worker's reply.
    let mut pushed = screen("NEWER");
    pushed["kind"] = "pane".into();
    pushed["session_id"] = "$1".into();
    assert!(a.watch_event(None, pushed).0);
    a.watch_replied(Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: watch.op,
        generation: watch.generation,
        result: Ok(serde_json::json!({"watching": true, "pane": screen("OLDER")})),
    });
    assert_eq!(a.session_preview_lines(), ["NEWER"]);
    assert!(a.sessions_pushed(0));
}

/// A frame the replaced watch sent before the helper ended it (it is drained only
/// after the new watch is asked for) never hides the new watch's first screen, and
/// once the new reply names its watch, the old one's frames are ignored.
#[test]
fn a_replaced_watchs_late_frame_never_overrides_the_new_reply() {
    let (mut a, rx, watch) = watched_local_app();
    let screen = |line: &str, id: u64| serde_json::json!({"live":true,"pane_id":"%1","styled_lines":[line],"cols":80,"rows":24,"watch":id});
    let frame = |line: &str, id: u64| {
        let mut v = screen(line, id);
        v["kind"] = "pane".into();
        v["session_id"] = "$1".into();
        v
    };
    let reply = |a: &mut App, task: Task, value: Value| {
        a.watch_replied(Reply {
            device_id: Some("local".into()),
            execution_target: Some(None),
            preview: None,
            device: 0,
            op: task.op,
            generation: task.generation,
            result: Ok(value),
        })
    };
    reply(
        &mut a,
        watch,
        serde_json::json!({"watching": true, "watch": 1, "pane": screen("BEFORE", 1)}),
    );
    a.stop_watches();
    a.sync_watches();
    let again = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Watch { pane: Some(_), .. }))
        .expect("watched again");
    a.watch_event(None, frame("STALE", 1));
    reply(
        &mut a,
        again,
        serde_json::json!({"watching": true, "watch": 2, "pane": screen("FRESH", 2)}),
    );
    assert_eq!(a.session_preview_lines(), ["FRESH"]);
    assert_eq!(a.watch_event(None, frame("STALE AGAIN", 1)), (false, false));
    assert_eq!(a.session_preview_lines(), ["FRESH"]);
    assert!(a.watch_event(None, frame("NEXT", 2)).0);
    assert_eq!(a.session_preview_lines(), ["NEXT"]);
}

#[test]
fn a_refused_watch_falls_back_to_polling() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions.push(identified_shell());
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.focus = Focus::Workspace;
    a.sync_watches();
    let watch = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Watch { .. }))
        .unwrap();
    a.watch_replied(Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: watch.op,
        generation: watch.generation,
        result: Err(anyhow::anyhow!("tmux control mode unavailable")),
    });
    assert!(!a.sessions_pushed(0));
    a.refresh_session_preview();
    a.sync_watches();
    let ops: Vec<_> = rx.try_iter().map(|t| t.op).collect();
    assert!(ops
        .iter()
        .any(|op| matches!(op, Operation::SessionPreview { .. })));
    assert!(
        !ops.iter().any(|op| matches!(op, Operation::Watch { .. })),
        "no retry before the backoff"
    );
}

#[test]
fn a_hub_tile_keeps_its_pushed_screen_after_the_selection_moves() {
    let (mut a, rx) = queued_app();
    let first = identified_shell();
    let mut second = identified_shell();
    second.id = format!("cx-{}", "b".repeat(64));
    if let Some(t) = second.terminal.as_mut() {
        t.session_id = "$2".into();
        t.created = "2".into();
    }
    a.work[0].sessions = vec![first.clone(), second.clone()];
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.open_device(0);
    a.reconcile_session_selection(Some((0, workspaces::runtime_key(&first))));
    a.refresh_session_preview();
    a.sync_watches();
    let watch = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Watch { pane: Some(_), .. }))
        .expect("the selected tile's screen is watched");
    a.watch_replied(Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: watch.op,
        generation: watch.generation,
        result: Ok(serde_json::json!({"watching": true, "pane": {
            "live": true, "pane_id": "%1", "styled_lines": ["PUSHED-SCREEN"],
            "cols": 80, "rows": 24}})),
    });
    // Another tile selected: the first keeps its last frame from memory, unpolled.
    a.reconcile_session_selection(Some((0, workspaces::runtime_key(&second))));
    a.refresh_session_preview();
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    t.draw(|f| render(f, &a)).unwrap();
    let text: String = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("PUSHED-SCREEN"), "the tile lost its frame");
}

#[test]
fn drawn_tiles_keep_their_screens_past_the_frame_cap() {
    // More sessions than remembered frames: only the drawn tiles are captured, and
    // replies for other sessions never evict a drawn tile's screen.
    let (mut a, rx) = queued_app();
    let sessions: Vec<Session> = (0..40)
        .map(|i| {
            let mut s = identified_shell();
            s.id = format!("cx-{i:064}");
            if let Some(t) = s.terminal.as_mut() {
                t.session_id = format!("${i}");
                t.created = format!("{}", i + 1);
            }
            s
        })
        .collect();
    a.work[0].sessions = sessions.clone();
    a.work[0].fetched = transport::now();
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.open_device(0);
    let _ = rx.try_iter().count();
    let mut t = Terminal::new(TestBackend::new(190, 50)).unwrap();
    t.draw(|f| render(f, &a)).unwrap();
    let screen = |i: usize| format!("SCREEN-{i:02}");
    let reply = |op: Operation| Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op,
        generation: super::session_preview::THUMB_GENERATION,
        result: Ok(serde_json::json!({"lines": []})),
    };
    a.fetch_thumbnails();
    let asked: Vec<Task> = rx.try_iter().collect();
    assert!(
        !asked.is_empty() && asked.len() < 40,
        "asked {}",
        asked.len()
    );
    let index = |op: &Operation| match op {
        Operation::SessionPreview { session, .. } => {
            sessions.iter().position(|s| s.id == session.id).unwrap()
        }
        _ => unreachable!(),
    };
    let drawn: Vec<usize> = asked.iter().map(|t| index(&t.op)).collect();
    for task in asked {
        let i = index(&task.op);
        let mut r = reply(task.op);
        r.result = Ok(serde_json::json!({"lines": [screen(i)], "cols": 80, "rows": 24}));
        a.apply_session_preview(r);
    }
    // Every other session's screen arrives too (say, from an older viewer's round).
    for (i, s) in sessions
        .iter()
        .enumerate()
        .filter(|(i, _)| !drawn.contains(i))
    {
        let mut r = reply(Operation::SessionPreview {
            session: s.clone(),
            scrollback: false,
            history_start: None,
        });
        r.result = Ok(serde_json::json!({"lines": [screen(i)], "cols": 80, "rows": 24}));
        a.apply_session_preview(r);
    }
    t.draw(|f| render(f, &a)).unwrap();
    let text: String = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    for i in drawn {
        assert!(text.contains(&screen(i)), "tile {i} lost its screen");
    }
}

/// A replacing handoff (`--replace`): the old tile sits back, last on its device, and
/// says where it went; the successor carries the old name with its generation. A
/// viewer whose attach returned from the old one attaches the successor at once.
#[test]
fn a_handed_off_session_points_at_its_successor_and_its_viewer_follows() {
    let (mut a, _rx) = queued_app();
    let mut old = identified_shell();
    old.name = "orch".into();
    let mut new = identified_shell();
    new.id = "cx-successor".into();
    new.name = "orch".into();
    new.terminal.as_mut().unwrap().session_id = "$2".into();
    new.generation = Some(2);
    new.replaces = Some(workspaces::runtime_key(&old));
    old.successor = Some(crate::succession::successor_value(
        "m:a",
        &workspaces::runtime_key(&new),
    ));
    a.work[0].sessions = vec![old.clone(), new.clone()];
    a.work[0].fetched = transport::now();
    let keys: Vec<String> = a.slot_sessions(0).iter().map(|s| s.id.clone()).collect();
    assert_eq!(keys, ["cx-successor", "cx-disposable"], "handed off: last");
    let vm = viewmodel::ViewModel::from(&a);
    let id = viewmodel::dev_id(0);
    let tiles: Vec<_> = vm.state.sessions_on(&id).collect();
    assert!(tiles[0].title.starts_with("orch") && tiles[0].title.ends_with(" ²"));
    assert!(!tiles[0].handed_off);
    assert_eq!(tiles[1].title, format!("handed off → {}", tiles[0].title));
    assert!(tiles[1].handed_off);
    // Its viewer follows: the successor attaches with a notice.
    let device = a.devices[0].clone();
    assert!(a.follow_successor(&device, new.clone(), false));
    assert!(matches!(&a.pending_attach, Some((0, s, false)) if s.id == "cx-successor"));
    // A watch follows as a watch: read-only on the successor too.
    assert!(a.follow_successor(&device, new.clone(), true));
    assert!(matches!(&a.pending_attach, Some((0, s, true)) if s.id == "cx-successor"));
    assert!(a.notice.contains("(handed off)"), "{}", a.notice);
    // A device this viewer does not have: nothing to attach.
    a.pending_attach = None;
    let mut elsewhere = device;
    elsewhere.id = "unknown:device".into();
    assert!(!a.follow_successor(&elsewhere, new, false));
    assert!(a.pending_attach.is_none());
}

/// A successor (`--replace`) takes over its predecessor's pin and its slot key, in
/// the same place: the hand-off does not cost the viewer's layout or muscle memory.
#[test]
fn a_successor_takes_over_its_predecessors_pin_and_slot_key() {
    let (mut a, _rx) = queued_app();
    let mut old = identified_shell();
    old.name = "orch".into();
    let mut other = identified_shell();
    other.id = "cx-other".into();
    other.terminal.as_mut().unwrap().session_id = "$3".into();
    let rows = vec![other.clone(), old.clone()];
    a.apply(reply(
        &a,
        0,
        Operation::Sessions,
        Ok(serde_json::json!(rows)),
    ));
    // The viewer pinned the orchestrator, and it holds a key.
    let pin = store::SessionPin {
        device: a.devices[0].clone(),
        session: old.clone(),
        pinned_at: 7,
        shared: false,
    };
    a.pins = store::change_session_pin(&pin, false, |_| false).unwrap();
    let key_of = |a: &App, id: &str| {
        a.slot_keys(0)
            .into_iter()
            .find(|(s, _)| s.id == id)
            .and_then(|(_, k)| k)
    };
    let order = |a: &App| -> Vec<String> {
        a.slot_keys(0)
            .into_iter()
            .map(|(s, _)| s.id.clone())
            .collect()
    };
    assert_eq!(order(&a), ["cx-disposable", "cx-other"]);
    let old_key = key_of(&a, "cx-disposable").unwrap();
    // It hands off to a successor.
    let mut new = identified_shell();
    new.id = "cx-successor".into();
    new.terminal.as_mut().unwrap().session_id = "$2".into();
    new.replaces = Some(workspaces::runtime_key(&old));
    new.generation = Some(2);
    old.successor = Some(crate::succession::successor_value(
        "m:a",
        &workspaces::runtime_key(&new),
    ));
    let rows = vec![other.clone(), old.clone(), new.clone()];
    a.apply(reply(
        &a,
        0,
        Operation::Sessions,
        Ok(serde_json::json!(rows)),
    ));
    assert_eq!(order(&a), ["cx-successor", "cx-other", "cx-disposable"]);
    assert_eq!(key_of(&a, "cx-successor"), Some(old_key), "the key moved");
    let moved = key_of(&a, "cx-disposable").unwrap();
    assert_ne!(moved, old_key);
    assert_ne!(Some(moved), key_of(&a, "cx-other"));
    assert_eq!(a.pinned_at(0, &new), Some(7), "the pin moved, in its place");
    assert_eq!(a.pinned_at(0, &old), None);
    assert_eq!(store::session_pins().unwrap().len(), 1, "saved");
    // The next listing changes nothing.
    a.apply(reply(
        &a,
        0,
        Operation::Sessions,
        Ok(serde_json::json!(rows)),
    ));
    assert_eq!(key_of(&a, "cx-successor"), Some(old_key));
    assert_eq!(a.pinned_at(0, &new), Some(7));
}

/// An attach on another device that returned does not wait on a lookup: the next
/// listing of that device says it handed off, and its viewer follows then (a watch
/// as a watch). No hand-off in it, or a key first, and it stays.
#[test]
fn a_viewer_of_another_devices_session_follows_on_the_next_listing() {
    let (mut a, _rx) = queued_app();
    let mut old = identified_shell();
    old.name = "orch".into();
    let mut new = identified_shell();
    new.id = "cx-successor".into();
    new.terminal.as_mut().unwrap().session_id = "$2".into();
    new.replaces = Some(workspaces::runtime_key(&old));
    let mut marked = old.clone();
    marked.successor = Some(crate::succession::successor_value(
        "remote",
        &workspaces::runtime_key(&new),
    ));
    let until = Instant::now() + Duration::from_secs(10);
    // A listing without a hand-off: nothing yet.
    a.awaiting_follow = Some((1, old.clone(), true, until));
    a.apply(reply(
        &a,
        1,
        Operation::Sessions,
        Ok(serde_json::json!([old.clone()])),
    ));
    assert!(a.pending_attach.is_none());
    assert!(a.awaiting_follow.is_some(), "still waiting");
    // A listing of another device: not this one's.
    let both = serde_json::json!([marked.clone(), new.clone()]);
    a.apply(reply(&a, 0, Operation::Sessions, Ok(both.clone())));
    assert!(a.pending_attach.is_none());
    // Its device's: it follows, read-only as it was.
    a.apply(reply(&a, 1, Operation::Sessions, Ok(both.clone())));
    assert!(matches!(&a.pending_attach, Some((1, s, true)) if s.id == "cx-successor"));
    assert!(a.awaiting_follow.is_none());
    assert!(a.notice.contains("(handed off)"), "{}", a.notice);
    // A key in between: the viewer moved on, no follow.
    a.pending_attach = None;
    a.awaiting_follow = Some((1, old.clone(), false, until));
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    a.apply(reply(&a, 1, Operation::Sessions, Ok(both)));
    assert!(a.pending_attach.is_none());
}

/// A viewer that cannot follow a handoff says which session handed off and why it stays.
#[test]
fn a_viewer_that_cannot_follow_says_who_handed_off_and_why() {
    let (mut a, _rx) = queued_app();
    let mut s = identified_shell();
    s.name = "orch".into();
    a.successor_missing(&s, &crate::follow::not_a_viewer_device("laptop"));
    assert!(
        a.notice.ends_with(
            "handed off, but its successor runs on laptop, not a device here; staying here"
        ),
        "{}",
        a.notice
    );
    assert!(a.notice.contains("orch"), "{}", a.notice);
}

/// A pin and a key move only to a successor its predecessor names back, and only a pin
/// made before the hand-off: one made on the old session after it stays there.
#[test]
fn only_a_named_successor_takes_a_pin_and_key_and_only_one_made_before() {
    let (mut a, _rx) = queued_app();
    let old = identified_shell();
    let mut new = identified_shell();
    new.id = "cx-successor".into();
    new.terminal.as_mut().unwrap().session_id = "$2".into();
    new.replaces = Some(workspaces::runtime_key(&old));
    a.apply(reply(
        &a,
        0,
        Operation::Sessions,
        Ok(serde_json::json!([old.clone()])),
    ));
    let pin = store::SessionPin {
        device: a.devices[0].clone(),
        session: old.clone(),
        pinned_at: 7,
        shared: false,
    };
    a.pins = store::change_session_pin(&pin, false, |_| false).unwrap();
    let key_of = |a: &App, id: &str| {
        a.slot_keys(0)
            .into_iter()
            .find(|(s, _)| s.id == id)
            .and_then(|(_, k)| k)
    };
    let old_key = key_of(&a, "cx-disposable").unwrap();
    // B says it replaces A, but A does not name B: nothing moves.
    let rows = serde_json::json!([old.clone(), new.clone()]);
    a.apply(reply(&a, 0, Operation::Sessions, Ok(rows)));
    assert_eq!(a.pinned_at(0, &old), Some(7));
    assert_eq!(a.pinned_at(0, &new), None);
    assert_eq!(key_of(&a, "cx-disposable"), Some(old_key));
    // The pin was made after A handed off (its snapshot names a successor): it stays.
    let mut marked = old.clone();
    marked.successor = Some(crate::succession::successor_value(
        "m:a",
        &workspaces::runtime_key(&new),
    ));
    let late = store::SessionPin {
        device: a.devices[0].clone(),
        session: marked.clone(),
        pinned_at: 9,
        shared: false,
    };
    a.pins = store::change_session_pin(&late, false, |_| true).unwrap();
    let rows = serde_json::json!([marked.clone(), new.clone()]);
    a.apply(reply(&a, 0, Operation::Sessions, Ok(rows)));
    assert_eq!(a.pinned_at(0, &marked), Some(9), "the later pin stays on A");
    assert_eq!(a.pinned_at(0, &new), None);
}

/// A successor the listing does not hold (past it, or on another device) is looked up in
/// the background: the screen never waits on it, says it is following meanwhile, and
/// follows once found. A key cancels it.
#[test]
fn a_successor_lookup_runs_in_the_background_and_a_key_cancels_it() {
    fn slow(_: &Device, _: &str, _: Vec<String>) -> crate::follow::Follow {
        std::thread::sleep(Duration::from_millis(300));
        let mut next = identified_shell();
        next.id = "cx-far".into();
        let mut device = app().devices[0].clone();
        device.id = "remote".into();
        crate::follow::Follow::To(device, Box::new(next))
    }
    let (mut a, _rx) = queued_app();
    a.resolver = slow;
    let mut old = identified_shell();
    old.name = "orch".into();
    let mut marked = old.clone();
    marked.successor = Some(crate::succession::successor_value("elsewhere:a", "[\"k\"]"));
    let until = Instant::now() + Duration::from_secs(10);
    a.awaiting_follow = Some((1, old.clone(), true, until));
    let started = Instant::now();
    a.apply(reply(
        &a,
        1,
        Operation::Sessions,
        Ok(serde_json::json!([marked.clone()])),
    ));
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "the screen did not wait"
    );
    assert!(a.pending_attach.is_none());
    assert!(a.notice.contains("following"), "{}", a.notice);
    let end = Instant::now() + Duration::from_secs(5);
    while a.pending_attach.is_none() && Instant::now() < end {
        a.poll_following();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(&a.pending_attach, Some((1, s, true)) if s.id == "cx-far"));
    // A key while it looks: the viewer moved on, no follow.
    a.pending_attach = None;
    a.awaiting_follow = Some((1, old, false, until));
    a.apply(reply(
        &a,
        1,
        Operation::Sessions,
        Ok(serde_json::json!([marked])),
    ));
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    std::thread::sleep(Duration::from_millis(400));
    assert!(!a.poll_following());
    assert!(a.pending_attach.is_none());
}

/// Two shells on device 0, listed now; the device keeps pins (`pins-v1`) when `shared`.
fn pin_device(shared: bool) -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = queued_app();
    let mut caps: Vec<String> = vec!["claude".into(), "session-rename-v1".into()];
    if shared {
        caps.push("pins-v1".into());
    }
    a.providers.insert(0, (caps, transport::now()));
    let first = disposable_shell();
    let mut second = disposable_shell();
    second.id = "orchestrator".into();
    second.name = "orchestrator".into();
    second.pid = 4321;
    a.work[0].sessions = vec![first, second];
    a.work[0].fetched = transport::now();
    a.open_device(0);
    let _ = rx.try_iter().count();
    (a, rx)
}
fn select(a: &mut App, id: &str) {
    a.selected = a
        .session_rows()
        .iter()
        .position(|(d, s)| *d == 0 && s.id == id)
        .unwrap();
}
fn shift_p(a: &mut App) {
    a.key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT));
}
fn pin_sets(rx: &mpsc::Receiver<Task>) -> Vec<Task> {
    rx.try_iter()
        .filter(|t| matches!(t.op, Operation::PinSet { .. }))
        .collect()
}
fn answer(a: &mut App, task: Task, result: Result<Value>) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: task.device,
        op: task.op,
        generation: task.generation,
        result,
    });
}
/// The device's next listing: the same sessions, with its pins.
fn listing(a: &mut App, pinned: &[(&str, u64)]) {
    let mut sessions = a.work[0].sessions.clone();
    for s in &mut sessions {
        s.pinned_at = pinned.iter().find(|(id, _)| *id == s.id).map(|(_, at)| *at);
    }
    let task = Task {
        device: 0,
        execution: a.devices[0].clone(),
        op: Operation::Sessions,
        generation: a.generation,
        hover: false,
    };
    answer(a, task, Ok(serde_json::to_value(sessions).unwrap()));
}

/// On a device that keeps pins, `P` pins at once and asks the device (`PinSet` with
/// the exact runtime); the device's answer makes it shared, and a refreshed listing
/// follows. `P` again unpins there too.
#[test]
fn p_on_a_device_with_pins_sends_pin_set_and_keeps_it_shared() {
    let (mut a, rx) = pin_device(true);
    select(&mut a, "orchestrator");
    shift_p(&mut a);
    let s = a.work[0].sessions[1].clone();
    assert!(a.pinned(0, &s));
    assert!(a.notice.contains("on every viewer"), "{}", a.notice);
    let mut sent = pin_sets(&rx);
    assert_eq!(sent.len(), 1);
    let task = sent.remove(0);
    match &task.op {
        Operation::PinSet {
            session,
            pinned: true,
            pinned_at: None,
        } => assert_eq!(
            workspaces::runtime_key(session),
            workspaces::runtime_key(&s)
        ),
        other => panic!("{other:?}"),
    }
    // A listing already in flight (no pin yet) leaves the pin alone.
    listing(&mut a, &[]);
    assert!(a.pinned(0, &s), "an in-flight listing unpinned it");
    answer(&mut a, task, Ok(serde_json::json!({"pinned_at": 77})));
    assert!(a.pins.iter().all(|p| p.shared && p.pinned_at == 77));
    assert!(rx.try_iter().any(|t| matches!(t.op, Operation::Sessions)));
    let stored = store::session_pins().unwrap();
    assert!(stored.len() == 1 && stored[0].shared);
    // Unpin: at once, and on the device.
    listing(&mut a, &[("orchestrator", 77)]);
    select(&mut a, "orchestrator");
    shift_p(&mut a);
    assert!(!a.pinned(0, &s));
    let sent = pin_sets(&rx);
    assert!(matches!(
        sent[..],
        [Task {
            op: Operation::PinSet { pinned: false, .. },
            ..
        }]
    ));
}

/// Another viewer's pin shows here from the device's listing, in its order, with the
/// mark; its unpin there clears it here. No `PinSet` is sent for either.
#[test]
fn a_pin_made_on_another_viewer_shows_here_and_its_unpin_clears_it() {
    let (mut a, rx) = pin_device(true);
    listing(&mut a, &[("orchestrator", 40)]);
    let s = a.work[0].sessions[1].clone();
    assert!(a.pinned(0, &s));
    assert_eq!(a.slot_sessions(0)[0].id, "orchestrator");
    let text = draw_h(&a, 120, 40);
    let label = format!("✦1 {}", session_preview::label(&s));
    assert!(text.contains(&label), "{text}");
    assert_eq!(text.matches('✦').count(), 1, "{text}");
    assert!(!text.contains("pinned here only"), "{text}");
    listing(&mut a, &[]);
    assert!(!a.pinned(0, &s));
    assert!(pin_sets(&rx).is_empty());
}

/// This viewer's pins from before its device kept pins move to it once, on the first
/// listing from a device with `pins-v1`, keeping their pin time; once moved they are
/// shared, and later listings send nothing more.
#[test]
fn viewer_pins_move_to_their_device_once() {
    let (mut a, rx) = pin_device(true);
    let s = a.work[0].sessions[1].clone();
    a.pins = store::change_session_pin(
        &store::SessionPin {
            device: a.devices[0].clone(),
            session: s.clone(),
            pinned_at: 12,
            shared: false,
        },
        false,
        |_| false,
    )
    .unwrap();
    listing(&mut a, &[]);
    assert!(a.pinned(0, &s), "the pin was dropped while it moves");
    let mut sent = pin_sets(&rx);
    assert_eq!(sent.len(), 1);
    let task = sent.remove(0);
    assert!(matches!(
        task.op,
        Operation::PinSet {
            pinned: true,
            pinned_at: Some(12),
            ..
        }
    ));
    answer(&mut a, task, Ok(serde_json::json!({"pinned_at": 12})));
    assert!(a.pins[0].shared);
    listing(&mut a, &[("orchestrator", 12)]);
    listing(&mut a, &[("orchestrator", 12)]);
    assert!(pin_sets(&rx).is_empty(), "moved twice");
    assert!(a.pinned(0, &s));
}

/// A device refusing a pin (its session just ended there): this viewer's record goes
/// back to what it was and the notice says why.
#[test]
fn a_refused_pin_set_puts_the_pin_back() {
    let (mut a, rx) = pin_device(true);
    select(&mut a, "orchestrator");
    shift_p(&mut a);
    let s = a.work[0].sessions[1].clone();
    let task = pin_sets(&rx).remove(0);
    answer(
        &mut a,
        task,
        Err(anyhow::anyhow!("that session is no longer running here")),
    );
    assert!(!a.pinned(0, &s));
    assert!(store::session_pins().unwrap().is_empty());
    assert!(a.notice.contains("no longer running"), "{}", a.notice);
}

/// A device whose cx is older (no `pins-v1`): `P` keeps today's viewer-local pin, sends
/// nothing it would refuse, and the pin says it is here only (notice and tile).
#[test]
fn an_older_device_keeps_pins_here_only_and_says_so() {
    let (mut a, rx) = pin_device(false);
    select(&mut a, "orchestrator");
    shift_p(&mut a);
    let s = a.work[0].sessions[1].clone();
    assert!(a.pinned(0, &s));
    assert!(pin_sets(&rx).is_empty());
    assert!(a.notice.contains("Pinned here only"), "{}", a.notice);
    let stored = store::session_pins().unwrap();
    assert!(stored.len() == 1 && !stored[0].shared);
    // Its listings never clear it (they carry no pins).
    listing(&mut a, &[]);
    assert!(a.pinned(0, &s));
    a.notice.clear();
    let text = draw_h(&a, 120, 40);
    assert!(text.contains("pinned here only"), "{text}");
}

/// On a device that keeps pins (`pins-v1`) the device moves a shared pin to a successor
/// (`pins::annotate`): this viewer follows its listing and moves nothing itself, so the
/// pin is on the successor once, and no `PinSet` fights it. A viewer pin not yet on the
/// device moves here, then to the device on the successor.
#[test]
fn a_shared_pin_follows_the_devices_handoff_move_and_the_viewer_moves_nothing() {
    let (mut a, rx) = queued_app();
    a.providers.insert(
        0,
        (vec!["claude".into(), "pins-v1".into()], transport::now()),
    );
    let old = identified_shell();
    let mut new = identified_shell();
    new.id = "cx-successor".into();
    new.terminal.as_mut().unwrap().session_id = "$2".into();
    new.replaces = Some(workspaces::runtime_key(&old));
    new.generation = Some(2);
    let mut marked = old.clone();
    marked.successor = Some(crate::succession::successor_value(
        "m:a",
        &workspaces::runtime_key(&new),
    ));
    let mut pinned_old = old.clone();
    pinned_old.pinned_at = Some(7);
    a.apply(reply(
        &a,
        0,
        Operation::Sessions,
        Ok(serde_json::json!([pinned_old])),
    ));
    assert!(a.pins.iter().all(|p| p.shared) && a.pins.len() == 1);
    let _ = rx.try_iter().count();
    // The device moved it as it listed the pair: B pinned, A not.
    let mut pinned_new = new.clone();
    pinned_new.pinned_at = Some(7);
    let rows = serde_json::json!([marked.clone(), pinned_new]);
    a.apply(reply(&a, 0, Operation::Sessions, Ok(rows.clone())));
    assert_eq!(a.pinned_at(0, &new), Some(7));
    assert_eq!(a.pinned_at(0, &marked), None);
    assert!(
        !rx.try_iter()
            .any(|t| matches!(t.op, Operation::PinSet { .. })),
        "the viewer sent a pin of its own"
    );
    a.apply(reply(&a, 0, Operation::Sessions, Ok(rows)));
    assert_eq!(store::session_pins().unwrap().len(), 1, "moved once");
    // A viewer-local pin (not on the device yet) of a session that then hands off: it
    // moves here and goes to the device on the successor.
    let (mut a, rx) = queued_app();
    a.providers.insert(
        0,
        (vec!["claude".into(), "pins-v1".into()], transport::now()),
    );
    a.pins_migrated.insert(a.devices[0].id.clone());
    let pin = store::SessionPin {
        device: a.devices[0].clone(),
        session: old.clone(),
        pinned_at: 5,
        shared: false,
    };
    a.pins = store::change_session_pin(&pin, false, |_| true).unwrap();
    let rows = serde_json::json!([marked.clone(), new.clone()]);
    a.apply(reply(&a, 0, Operation::Sessions, Ok(rows)));
    assert_eq!(a.pinned_at(0, &new), Some(5));
    let sent: Vec<_> = rx
        .try_iter()
        .filter(|t| matches!(t.op, Operation::PinSet { .. }))
        .collect();
    assert!(
        matches!(&sent[..], [t] if matches!(&t.op, Operation::PinSet { session, pinned: true, pinned_at: Some(5) } if session.id == "cx-successor")),
        "{:?}",
        sent.iter().map(|t| &t.op).collect::<Vec<_>>()
    );
}
