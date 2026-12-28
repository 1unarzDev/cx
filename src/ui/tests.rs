use super::*;
use ratatui::backend::TestBackend;
mod container_agent_tests;
mod dead_tests;
mod history_tests;
mod nav_tests;
mod palette_capture;
mod places_tests;
mod restore_tests;
mod workspace_tests;
fn app() -> App {
    crate::store::isolate_test_state();
    let (tx, _) = mpsc::sync_channel(32);
    App::new(
        vec![Device {
            id: "local".into(),
            name: "workstation".into(),
            target: None,
            account: "tester".into(),
            host: "workstation".into(),
            status: "unknown".into(),
            observed_at: 0,
        }],
        tx,
    )
}
fn queued_app() -> (App, mpsc::Receiver<Task>) {
    let (tx, rx) = mpsc::sync_channel(64);
    let mut devices = app().devices;
    let mut remote = devices[0].clone();
    remote.id = "remote".into();
    remote.name = "laptop".into();
    remote.account = "bob".into();
    remote.host = "laptop".into();
    remote.target = Some("laptop".into());
    devices.push(remote);
    let mut a = App::new(devices, tx);
    for d in 0..a.devices.len() {
        a.providers
            .insert(d, (vec!["claude".into(), "codex".into()], transport::now()));
    }
    (a, rx)
}
fn file_app() -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = queued_app();
    let mut b = Browser::new(0, "/files".into());
    b.entries = ["alpha.txt", "beta.txt", "gamma.txt", ".secret"]
        .iter()
        .map(|name| Entry {
            name: (*name).into(),
            path: format!("/files/{name}"),
            kind: "file".into(),
            size: 15,
            identity: Some(format!("identity-{name}")),
            hidden: name.starts_with('.'),
            rename_name: Some((*name).into()),
            modified: None,
            mode: None,
            target_kind: None,
        })
        .collect();
    a.browser = Some(b);
    a.view = View::Files;
    (a, rx)
}
fn bksp(a: &mut App) {
    a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
}
fn press(a: &mut App, c: char) {
    a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
}

#[test]
fn device_access_marker_and_toggle_guard_are_clear() {
    let (mut a, _) = queued_app();
    a.work[1].fetched = transport::now();
    a.policies[1].access = store::AccessMode::Core;
    a.open_device(1);
    let rendered = capture_app(&a, 80);
    assert!(rendered.contains("laptop"));
    assert!(!rendered.contains("single-direction"), "{rendered}");
    a.policies[1].access = store::AccessMode::Directed;
    let rendered = capture_app(&a, 80);
    assert!(rendered.contains("single-direction"), "{rendered}");
    // The hub has no device scope: `b` says so and changes nothing.
    a.open_picker();
    a.run_cmd(keymap::Cmd::EditAccess);
    assert!(a.notice.contains("Select one remote device"));
    assert!(a.edge.is_none());
}

/// T6: `B` on a device screen opens the edge editor for the viewer's link to
/// it (edges.json is the one access policy); it never flips the posture.
#[test]
fn access_key_opens_the_viewer_link_in_the_edge_editor() {
    let (mut a, _) = queued_app();
    a.policies[1].access = store::AccessMode::Core;
    a.open_device(1);
    press(&mut a, 'B');
    assert_eq!(a.edge.as_ref().map(|e| e.id.as_str()), Some("0-1"));
    assert_eq!(a.policies[1].access, store::AccessMode::Core);
    a.edge = None;
    press(&mut a, 'E');
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.dialog.is_none());
    assert_eq!(a.edge.as_ref().map(|e| e.id.as_str()), Some("0-1"));
}

#[test]
fn device_edit_menu_is_remote_only_and_offers_address_or_remove() {
    let (mut app, _) = queued_app();
    app.policies[1].access = store::AccessMode::Core;
    app.open_device(1);
    press(&mut app, 'E');
    assert!(matches!(app.dialog, Some(Dialog::EditDevice(1))));
    assert!(capture_app(&app, 120).contains("Access · edit the link policy"));
    press(&mut app, 'G');
    assert_eq!(app.dialog_selected, 3);
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    // The viewer itself has no address to edit.
    app.open_device(0);
    press(&mut app, 'E');
    assert!(app.dialog.is_none());
}
fn expand_network_observers(a: &mut App) {
    for d in 0..a.devices.len() {
        a.network_expanded.insert(a.peer_key(d));
        a.network_expanded
            .insert(App::network_key(serde_json::json!([
                "lan",
                a.devices[d].id
            ])));
    }
}
fn select_network_route(a: &mut App, d: usize, address: &str) {
    expand_network_observers(a);
    a.network_selected = a
        .network_rows()
        .iter()
        .position(|r| r["_device"] == d && r["address"] == address)
        .expect("visible route");
}
fn select_network_peer(a: &mut App, d: usize) {
    a.network_selected = a
        .network_rows()
        .iter()
        .position(|r| r["_peer"] == d)
        .expect("visible peer");
}
fn network_fixture(a: &mut App) {
    a.view = View::Network;
    a.focus = Focus::Workspace;
    a.network.insert(0, serde_json::json!({"internet":{"state":"unknown"}, "candidates":[
            {"address":"192.0.2.2","interface":"eth0","source":"neighbor","link_state":"STALE","ssh":{"state":"unknown"}},
            {"address":"192.0.2.1","interface":"eth0","source":"neighbor","link_state":"REACHABLE","observed_at":transport::now(),"ssh":{"state":"open"}}
        ]}));
    select_network_route(a, 0, "192.0.2.1");
}
fn observer_network_fixture(a: &mut App) {
    a.view = View::Network;
    a.focus = Focus::Workspace;
    let mut candidates = vec![
        serde_json::json!({"address":"192.0.2.20","interface":"eth0","lladdr":"02:11:22:33:44:55","link_state":"REACHABLE","source":"neighbor"}),
        serde_json::json!({"address":"2001:db8::20","interface":"eth0","lladdr":"02:11:22:33:44:55","link_state":"STALE","source":"neighbor"}),
        serde_json::json!({"address":"192.0.2.21","interface":"eth1","lladdr":"02:11:22:33:44:55","link_state":"STALE","source":"neighbor"}),
        serde_json::json!({"address":"2001:db8::21","interface":"eth1","lladdr":"02:11:22:33:44:55","link_state":"STALE","source":"neighbor"}),
        serde_json::json!({"address":"192.0.2.30","interface":"eth0","link_state":"STALE","source":"neighbor"}),
        serde_json::json!({"address":"192.0.2.31","interface":"eth0","link_state":"STALE","source":"neighbor"}),
    ];
    candidates.extend((100..111).map(|i| serde_json::json!({"address":format!("192.0.2.{i}"),"interface":"eth0","link_state":"FAILED","source":"neighbor"})));
    a.network.insert(0,serde_json::json!({"candidates_observed_at":transport::now(),"candidates":candidates,"internet":{"state":"unknown"}}));
    a.network.insert(1,serde_json::json!({"candidates_observed_at":transport::now(),"candidates":[
            {"address":"192.0.2.20","interface":"eth0","lladdr":"02:11:22:33:44:55","link_state":"STALE","source":"neighbor"},
            {"address":"192.0.2.22","interface":"eth0","lladdr":"02:11:22:33:44:55","link_state":"STALE","source":"neighbor"}
        ],"internet":{"state":"unknown"}}));
}
#[test]
fn relative_markdown_click_uses_document_host_and_restores_parent() {
    let (mut a, rx) = file_app();
    let source = "# Top\n[same](one.md) [same](../two%20file.md#section)\n\nOriginal document";
    let b = a.browser.as_mut().unwrap();
    b.device = 1;
    b.selected = 2;
    b.preview_path = Some("/remote/docs/index.md".into());
    b.preview = Some(source.into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown","text":source}),
    ));
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| render(f, &a)).unwrap();
    let target = "../two%20file.md#section";
    let point = *link_cells(a.browser.as_ref().unwrap())
        .iter()
        .find(|(_, _, tag)| *tag == markdown_link_tag(target))
        .unwrap();
    assert_eq!(
        t.backend().buffer()[(point.0, point.1)].bg,
        Color::Reset,
        "private hit-test tags never reach terminal"
    );
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(event::MouseButton::Left),
        column: point.0,
        row: point.1,
        modifiers: KeyModifiers::NONE,
    };
    assert!(a.preview_mouse(mouse, Rect::new(0, 0, 80, 24)));
    assert_eq!(a.dialog_selected, 1);
    a.dialog = None;
    assert!(a.preview_mouse(
        MouseEvent {
            modifiers: KeyModifiers::SHIFT,
            ..mouse
        },
        Rect::new(0, 0, 80, 24)
    ));
    let task = rx.try_recv().unwrap();
    assert_eq!(task.device, 1);
    assert!(matches!(&task.op,Operation::Preview{path} if path=="/remote/docs/../two file.md"));
    let linked = "# Section\nLinked destination\n\n# Section";
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        op: task.op,
        preview: None,
        result: Ok(serde_json::json!({"kind":"markdown","text":linked})),
    });
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
    assert_eq!(
        a.browser.as_ref().unwrap().preview_path.as_deref(),
        Some("/remote/docs/../two file.md")
    );
    assert_eq!(a.browser.as_ref().unwrap().preview_history.len(), 1);
    assert!(markdown_anchor_scroll(a.browser.as_ref().unwrap(), "section-1").is_some());
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    let back = rx.try_recv().unwrap();
    assert_eq!(back.device, 1);
    assert!(matches!(&back.op,Operation::Preview{path} if path=="/remote/docs/index.md"));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        op: back.op,
        preview: None,
        result: Ok(serde_json::json!({"kind":"markdown","text":source})),
    });
    assert_eq!(a.browser.as_ref().unwrap().selected, 2);
    assert!(a
        .browser
        .as_ref()
        .unwrap()
        .preview
        .as_deref()
        .unwrap()
        .contains("Original document"));
    assert_eq!(a.browser.as_ref().unwrap().path, "/files");
    t.draw(|f| render(f, &a)).unwrap();
    let point = *link_cells(a.browser.as_ref().unwrap())
        .iter()
        .find(|(_, _, tag)| *tag == markdown_link_tag("one.md"))
        .unwrap();
    assert!(a.preview_mouse(
        MouseEvent {
            column: point.0,
            row: point.1,
            modifiers: KeyModifiers::CONTROL,
            ..mouse
        },
        Rect::new(0, 0, 80, 24)
    ));
    assert!(
        matches!(rx.try_recv().unwrap().op,Operation::Preview{path} if path=="/remote/docs/one.md")
    );
}

#[test]
fn leaving_linked_preview_discards_history_even_in_cached_locations() {
    let (mut a, _rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.preview_history
        .push(("/old.md".into(), 5, PreviewFind::default()));
    b.preview_restore = Some((5, PreviewFind::default()));
    b.preview_anchor = Some("old".into());
    a.open_browser(0, "/other".into());
    let old = a
        .browser_cache
        .get(&(0, "/files".into(), String::new()))
        .unwrap();
    assert!(old.preview_history.is_empty());
    assert!(old.preview_restore.is_none());
    assert!(old.preview_anchor.is_none());
    a.open_browser(0, "/files".into());
    let b = a.browser.as_mut().unwrap();
    b.preview_history
        .push(("/old.md".into(), 5, PreviewFind::default()));
    a.refresh_browser();
    assert!(a.browser.as_ref().unwrap().preview_history.is_empty());
}

#[test]
fn markdown_links_math_and_click_picker_are_safe() {
    let (mut a, _tasks) = file_app();
    let source = "# [Docs](https://example.org/docs) [Bad](javascript:alert(1))\n\n- first second third fourth fifth sixth\n  continued bullet text\n\nInline $x^2 + \\alpha$ and `\\alpha`\n\n$$\n\\frac{a}{b} + \\sqrt{x}\n$$\n\n~~~text\n[code](https://ignored) $x^2$\n~~~";
    let b = a.browser.as_mut().unwrap();
    b.preview = Some(source.into());
    b.preview_path = Some("/fixture/document.md".into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown", "text":source}),
    ));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let b = a.browser.as_ref().unwrap();
    assert!(!link_cells(b).is_empty());
    let position = link_cells(b)[0];
    assert!(a.preview_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(event::MouseButton::Left),
            column: position.0,
            row: position.1,
            modifiers: KeyModifiers::NONE
        },
        Rect::new(0, 0, 80, 24)
    ));
    assert!(
        matches!(&a.dialog,Some(Dialog::Links(links)) if links.len()==2 && links[0].target=="https://example.org/docs")
    );
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.notice.contains("unsupported URI scheme"));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    let b = a.browser.as_ref().unwrap();
    let display = preview_display_lines(b, source)
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !ascii() {
        assert!(display.contains("x² + α"), "{display}");
        assert!(display.contains("√"), "{display}");
    }
    assert!(display.contains("[code](https://ignored) $x^2$"));
    assert!(!display.contains("[Docs]"));
    assert!(a.browser.as_ref().unwrap().preview.is_some());
    a.text = "Inline".into();
    a.update_preview_search();
    terminal.draw(|f| render(f, &a)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut nonlink = None;
    for y in 0..24 {
        for x in 0..80 {
            if buffer[(x, y)].symbol() == "I"
                && buffer[(x, y)].modifier.contains(Modifier::UNDERLINED)
            {
                nonlink = Some((x, y));
            }
        }
    }
    let (x, y) = nonlink.expect("highlighted ordinary search text");
    assert!(!a.preview_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(event::MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE
        },
        Rect::new(0, 0, 80, 24)
    ));
    assert!(a.dialog.is_none());
}
#[test]
fn markdown_lists_continuations_unicode_and_code_keep_layout() {
    for width in [12, 20, 40] {
        let mut b = Browser::new(0, "/fixture".into());
        let source="1. 漢字 one two three four five six\n   continued words below\n  - nested words one two three four\n\n~~~sh\n- literal code bullet\n~~~";
        b.preview_rich = Some(RichPreview::from_value(
            &serde_json::json!({"kind":"markdown","text":source}),
        ));
        b.preview_viewport.set((width, 20));
        let lines = preview_display_lines(&b, source);
        let contents = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        assert!(
            contents.iter().any(|l| l.starts_with("   continued")),
            "{contents:?}"
        );
        assert!(contents.iter().any(|l| l.contains("literal code bullet")));
        assert!(lines.iter().all(|l| l.width() <= usize::from(width)
            || l.spans.iter().any(|s| s.content.contains("literal code"))));
    }
    let raw = preview_inline_tagged(
        "Unsupported $\\begin{matrix}x_1\\end{matrix}$ and escaped \\$x^2\\$ and `x^2`",
        false,
    );
    let content = raw.iter().map(|s| s.content.as_ref()).collect::<String>();
    assert!(content.contains("$\\begin{matrix}x_1\\end{matrix}$"));
    assert!(content.contains("\\$x^2\\$"));
    assert_eq!(
        preview_inline_tagged("Costs $5 and $10", false)
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        "Costs $5 and $10"
    );
}

#[test]
fn markdown_bullet_wrap_has_hanging_indent() {
    let mut b = Browser::new(0, "/fixture".into());
    b.preview_viewport.set((16, 8));
    let source = "- one two three four five six";
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown", "text":source}),
    ));
    let lines = preview_display_lines(&b, source);
    let mut terminal = Terminal::new(TestBackend::new(16, 8)).unwrap();
    terminal
        .draw(|f| f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), f.area()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(0, 1)].symbol(), " ");
    assert_eq!(buffer[(1, 1)].symbol(), " ");
    assert_ne!(buffer[(2, 1)].symbol(), " ");
}

#[test]
fn network_observer_tree_preserves_every_distinct_route_without_merging() {
    let (mut a, _rx) = queued_app();
    observer_network_fixture(&mut a);
    assert_eq!(a.network_rows().len(), 2, "observers start collapsed");
    let before = a.network_candidates();
    expand_network_observers(&mut a);
    let rows = a.network_rows();
    let routes: Vec<_> = rows.iter().filter(|r| r["address"].is_string()).collect();
    assert_eq!(routes.len(), before.len());
    assert_eq!(
        routes
            .iter()
            .map(|r| r["_key"].to_string())
            .collect::<BTreeSet<_>>()
            .len(),
        before.len()
    );
    assert_eq!(
        routes
            .iter()
            .filter(|r| r["link_state"] == "FAILED")
            .count(),
        11
    );
    assert_eq!(
        routes
            .iter()
            .filter(|r| r["address"] == "192.0.2.20")
            .count(),
        2,
        "same address from separate observers stays separate"
    );
    assert!(routes.iter().all(|r| !r["_group"].is_string()));
    assert_eq!(a.network_candidates(), before);
    a.device = 2;
    assert!(a
        .network_rows()
        .iter()
        .filter(|r| !r["_peer"].is_u64())
        .all(|r| r["_device"] == 1));
}
#[test]
fn network_friendly_names_require_unique_fresh_authenticated_mac_and_ip() {
    let (mut a, _rx) = queued_app();
    observer_network_fixture(&mut a);
    let authenticated = serde_json::json!({"interfaces":{"data":[{"address":"02:11:22:33:44:55","addr_info":[{"local":"192.0.2.20"},{"local":"2001:db8::20"}]}]},"internet":{"state":"unknown"}});
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        op: Operation::Network,
        result: Ok(authenticated.clone()),
        preview: None,
    });
    let c = a
        .network_candidates()
        .into_iter()
        .find(|c| c["_device"] == 0 && c["address"] == "192.0.2.20")
        .unwrap();
    assert_eq!(a.known_neighbor(&c), Some(1));
    let mut wrong_mac = c.clone();
    wrong_mac["lladdr"] = serde_json::json!("02:aa:bb:cc:dd:ee");
    assert_eq!(a.known_neighbor(&wrong_mac), None);
    let mut absent_mac = c.clone();
    absent_mac["lladdr"] = Value::Null;
    assert_eq!(a.known_neighbor(&absent_mac), None);
    expand_network_observers(&mut a);
    assert!(a.network_rows().iter().any(|r| r["_known_peer"] == 1));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        op: Operation::Network,
        result: Ok(authenticated),
        preview: None,
    });
    assert_eq!(
        a.known_neighbor(&c),
        None,
        "shared authenticated MAC+IP is ambiguous"
    );
    a.network.get_mut(&0).unwrap()["_authenticated_at"] = Value::Null;
    a.network.get_mut(&1).unwrap()["_authenticated_at"] =
        serde_json::json!(transport::now().saturating_sub(91));
    assert_eq!(a.known_neighbor(&c), None);
    a.network.get_mut(&1).unwrap()["_authenticated_at"] = serde_json::json!(transport::now());
    let mut stale = c;
    stale["_snapshot"] = serde_json::json!(transport::now().saturating_sub(91));
    assert_eq!(a.known_neighbor(&stale), None);
}
#[test]
fn network_device_has_direct_terminal_without_creating_a_tmux_session() {
    let (mut a, rx) = queued_app();
    observer_network_fixture(&mut a);
    a.dialog = Some(Dialog::Peer(1));
    a.dialog_selected = 4;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        a.pending_terminal.as_ref().map(|d| d.id.as_str()),
        Some("remote")
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn named_neighbors_are_visible_and_manual_add_preserves_selected_observer() {
    let (mut a, _rx) = queued_app();
    observer_network_fixture(&mut a);
    a.network.get_mut(&1).unwrap()["candidates"][0]["hostname"] =
        serde_json::json!("bramble-arm-node.local");
    expand_network_observers(&mut a);
    // Neighbours are found in the palette, by name.
    a.open_palette("bramble");
    let text = capture_app(&a, 120);
    assert!(
        text.contains("bramble-arm-node.local"),
        "hostname missing from the palette: {text}"
    );
    a.input = None;
    a.text.clear();
    a.device = 2;
    select_network_peer(&mut a, 1);
    a.execute(Action::Add);
    for c in "robot@bramble-arm-node.local".chars() {
        press(&mut a, c);
    }
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        a.pending_add_via.as_ref().map(|d| d.id.as_str()),
        Some("remote")
    );
}

#[test]
fn network_enrolled_peers_exist_without_lan_and_capture_execution_identity() {
    let (mut a, rx) = queued_app();
    a.view = View::Network;
    a.device = 1;
    assert!(a.network_candidates().is_empty());
    let rows = a.network_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["_peer"], 0);
    a.device = 2;
    assert_eq!(a.network_rows()[0]["_peer"], 1);
    a.network_selected = 0;
    a.open_neighbor();
    assert!(matches!(a.dialog, Some(Dialog::Peer(1))));
    a.device = 2; // Action identity was captured before scope changed.
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
    assert!(rx
        .try_iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::List { .. })));
    assert!(a.pending_add.is_none());
}
#[test]
fn network_peer_checks_bounded_cached_offline_and_no_redraw_requests() {
    let (mut a, rx) = queued_app();
    a.view = View::Network;
    a.device = 2;
    a.providers.clear();
    for index in 2..7 {
        let mut d = a.devices[1].clone();
        d.id = format!("peer-{index}");
        a.devices.push(d);
        a.work.push(Cached {
            sessions: vec![],
            loading: false,
            error: None,
            fetched: 0,
        });
    }
    a.refresh();
    let tasks: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        tasks
            .iter()
            .filter(|t| matches!(t.op, Operation::Info))
            .count(),
        1
    );
    assert!(tasks
        .iter()
        .filter(|t| matches!(t.op, Operation::Network | Operation::NetworkCandidates))
        .all(|t| t.device < a.devices.len()));
    assert_eq!(a.peer_inflight.len(), 1);
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        op: Operation::Info,
        result: Err(anyhow::anyhow!("offline")),
        preview: None,
    });
    assert_eq!(a.peer_inflight.len(), 0);
    assert!(a.peer_status(1).contains("unavailable"));
    let next: Vec<_> = rx.try_iter().collect();
    assert!(next.is_empty());
    a.peer_evidence
        .insert(1, (transport::now().saturating_sub(100), true));
    assert!(a.peer_status(1).contains("cached helper"));
    let text = capture_app(&a, 120);
    assert!(text.contains("laptop"));
    assert!(rx.try_recv().is_err(), "drawing never dispatches");
}
#[test]
fn add_device_modal_is_compact_and_keeps_contextual_keys() {
    let (mut a, _rx) = queued_app();
    a.execute(Action::Add);
    let text = capture_app(&a, 100);
    assert!(text.contains("Add by SSH address"));
    assert!(!text.contains("Enter confirm"));
    assert!(!text.contains("Escape cancel"));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.input.is_none());
    assert!(a.pending_add.is_none());
}
#[test]
fn network_numeric_order_stale_port_and_linklocal_enrollment() {
    let (mut a, _rx) = queued_app();
    network_fixture(&mut a);
    let stale = serde_json::json!({"address":"fe80::1","interface":"eth0","observed_at":transport::now().saturating_sub(100),"ssh":{"state":"tcp_reachable"}});
    assert_eq!(neighbor_ssh(&stale, transport::now()), "unknown");
    assert!(!neighbor_connectable(&stale));
    a.network.insert(0, serde_json::json!({"candidates":[{"address":"192.0.2.100","interface":"eth0"},{"address":"192.0.2.2","interface":"eth0"}]}));
    assert_eq!(a.network_candidates()[0]["address"], "192.0.2.2");
}
#[test]
fn new_session_shortcut_chooses_before_launching_at_home() {
    // A device's screen is no folder's: `s` asks where first (its home on top), and
    // `⏎` there starts the shell; `n` opens the New card there instead, starting nothing.
    let (mut a, rx) = queued_app();
    a.device = 2;
    a.view = View::Work;
    press(&mut a, 's');
    assert_eq!(a.launch_where, Some((1, "shell", false)));
    assert!(a.input == Some(Input::Palette));
    assert!(nothing_launched(&rx), "the folder comes first");
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.view == View::Work);
    assert!(a.dialog.is_none());
    assert!(a.browser.is_none());
    assert!(rx.try_iter().any(|task| task.device == 1 && matches!(task.op, Operation::Create(ref c) if c.directory == "~" && c.provider == "shell")));
    a.creating = false;
    press(&mut a, 'n');
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(1, p)) if p == "~"));
    assert!(nothing_launched(&rx));
}
/// The device screen's New card decides no folder: its letters (and Enter) ask where
/// first, Esc there brings the card back, and the mode step follows the folder.
#[test]
fn device_card_types_ask_where_and_esc_returns_to_the_card() {
    let (mut a, rx) = queued_app();
    a.here = Some("/work/proj".into());
    a.open_device(0);
    let _ = rx.try_iter().count();
    press(&mut a, 'n');
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/work/proj"));
    let text = capture_app(&a, 100);
    assert!(text.contains("folder next"), "{text}");
    // `c`: the folder list (the card's default on top), nothing started.
    press(&mut a, 'c');
    assert!(a.dialog.is_none());
    assert_eq!(a.launch_where, Some((0, "claude", false)));
    assert!(nothing_launched(&rx));
    assert!(capture_app(&a, 100).contains("claude in"));
    // Esc: the card again, still asking where next.
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/work/proj"));
    assert!(a.launch_where.is_none());
    press(&mut a, 'c');
    assert_eq!(a.launch_where, Some((0, "claude", false)));
    // `⏎` on the top row: claude's mode, once, for that folder.
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(&a.dialog, Some(Dialog::Permissions(0, p, provider, false, false)) if p == "/work/proj" && provider == "claude"),
        "{:?}",
        a.dialog.as_ref().map(|_| ())
    );
    assert!(nothing_launched(&rx));
    a.dialog = None;
    // A shell from the card: where, then at once; its Shift still has nothing to resume.
    press(&mut a, 'n');
    press(&mut a, 'S');
    assert!(a.notice.contains("nothing to resume"), "{}", a.notice);
    assert!(a.launch_where.is_none());
    press(&mut a, 's');
    assert_eq!(a.launch_where, Some((0, "shell", false)));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let (d, _, c) = launched(&rx);
    assert_eq!(
        (d, c.provider.as_str(), c.directory.as_str()),
        (0, "shell", "/work/proj")
    );
    a.creating = false;
    // Tab on the card picks its folder: the card there, now decided (letters start).
    press(&mut a, 'n');
    a.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(a.card_where.is_some());
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/work/proj"));
    assert!(!capture_app(&a, 100).contains("folder next"));
    press(&mut a, 's');
    assert_eq!(launched(&rx).2.directory, "/work/proj");
    a.creating = false;
    // Enter on an empty device's screen: the same card, asking where.
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::SessionChooser(0, _))));
    assert!(a.card_open);
}
/// Files' New card is its folder's: a letter starts there at once.
#[test]
fn files_card_still_starts_in_the_browser_folder() {
    let (mut a, rx) = file_app();
    a.here = Some("/work/proj".into());
    let _ = rx.try_iter().count();
    a.session_shortcut();
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/files"));
    assert!(!capture_app(&a, 100).contains("folder next"));
    press(&mut a, 's');
    assert!(a.launch_where.is_none() && a.input.is_none());
    let (d, _, c) = launched(&rx);
    assert_eq!(
        (d, c.provider.as_str(), c.directory.as_str()),
        (0, "shell", "/files")
    );
}
/// Files' `e`: the send sheet (what is selected, else the hovered entry) says the
/// folder comes next; a device letter opens that device's last Files folder, whose
/// status line says Enter sends there.
#[test]
fn files_send_key_is_shown_and_opens_the_devices_last_folder() {
    let (mut a, _rx) = file_app();
    a.file_locations.insert(1, "/srv/drop".into());
    let text = capture_app(&a, 120);
    assert!(text.contains("e send to"), "{text}");
    // Nothing marked: the hovered entry.
    press(&mut a, 'e');
    assert!(a.send_pick);
    let text = capture_app(&a, 120);
    assert!(text.contains("send alpha.txt to"), "{text}");
    assert!(text.contains("pick a device, then its folder"), "{text}");
    press(&mut a, 'p');
    assert!(!a.send_pick);
    assert!(a.destination_active);
    let b = a.browser.as_ref().unwrap();
    assert_eq!((b.device, b.path.as_str()), (1, "/srv/drop"));
    assert_eq!(a.clipboard.as_ref().unwrap().entries[0].name, "alpha.txt");
    let text = capture_app(&a, 120);
    assert!(
        text.contains("⏎ sends alpha.txt here · Esc cancels"),
        "{text}"
    );
    // A device Files never showed: its home.
    let (mut a, _rx) = file_app();
    press(&mut a, 'e');
    press(&mut a, 'p');
    assert_eq!(a.browser.as_ref().unwrap().path, "~");
    // An empty folder has nothing to send.
    let (mut a, _rx) = file_app();
    a.browser.as_mut().unwrap().entries.clear();
    press(&mut a, 'e');
    assert!(!a.send_pick);
}
#[test]
fn palette_files_always_asks_for_execution_device() {
    let (mut a, rx) = queued_app();
    a.device = 2;
    a.view = View::Work;
    a.input = Some(Input::Palette);
    a.text = "Files".into();
    a.palette_selected = 0;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        a.dialog,
        Some(Dialog::Device(ChooseDevice::Files))
    ));
    assert!(a.browser.is_none());
    assert!(rx.try_recv().is_err());
}
#[test]
fn palette_network_picker_includes_all_and_scopes_queries_after_choice() {
    // A refresh scoped to one device queries only that device; the hub's own
    // scope (no device) refreshes them all.
    let (mut a, rx) = queued_app();
    a.view = View::Network;
    a.device = 2;
    a.refresh();
    let tasks: Vec<_> = rx.try_iter().collect();
    assert!(!tasks.is_empty());
    assert!(
        tasks.iter().all(|task| task.device == 1),
        "{:?}",
        tasks.iter().map(|t| t.device).collect::<Vec<_>>()
    );
    a.open_picker();
    let _ = rx.try_iter().count();
    for w in &mut a.work {
        w.loading = false;
    }
    a.refresh();
    let devices: std::collections::BTreeSet<_> = rx.try_iter().map(|t| t.device).collect();
    assert_eq!(devices.len(), 2);
}
#[test]
fn palette_add_gateway_and_cancel_keep_the_selected_view() {
    let (mut a, rx) = queued_app();
    a.device = 1;
    a.execute_palette(Action::Files);
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(a.device, 1);
    assert!(a.browser.is_none());
    assert!(rx.try_recv().is_err());
    a.execute_palette(Action::Add);
    assert_eq!(
        a.device_choices(ChooseDevice::AddGateway),
        vec![None, Some(1)]
    );
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.pending_add_via.as_ref().unwrap().id, a.devices[1].id);
    assert!(a.input == Some(Input::Add));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.execute_palette(Action::Add);
    a.dialog_selected = 0;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.pending_add_via.is_none());
}
/// Tab in the add prompt chooses one-way; the prompt says which it is at every width, the
/// choice goes with the device, and Escape forgets it.
#[test]
fn add_prompt_chooses_which_way_keys_go() {
    let (mut a, _rx) = queued_app();
    let press = |a: &mut App, code| a.key(KeyEvent::new(code, KeyModifiers::NONE));
    let shown = |a: &App, width| {
        let mut t = Terminal::new(TestBackend::new(width, 24)).unwrap();
        t.draw(|f| render(f, a)).unwrap();
        t.backend().to_string()
    };
    a.input = Some(Input::Add);
    for width in [48, 80] {
        assert!(shown(&a, width).contains("both ways: it can log in to yours"));
    }
    press(&mut a, KeyCode::Tab);
    for width in [48, 80] {
        assert!(shown(&a, width).contains("one-way: it can't log in to yours"));
    }
    press(&mut a, KeyCode::Esc);
    assert!(!a.add_one_way);
    a.input = Some(Input::Add);
    a.text = "robot@host".into();
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.pending_add.as_deref(), Some("robot@host"));
    assert!(a.add_one_way);
    // Changing an endpoint changes no access: no choice there.
    let (mut a, _rx) = queued_app();
    a.input = Some(Input::Add);
    a.pending_edit = Some(1);
    press(&mut a, KeyCode::Tab);
    assert!(!a.add_one_way && !shown(&a, 80).contains("Tab ·"));
}
#[test]
fn palette_scope_and_device_chooser_render_at_terminal_widths() {
    for width in [48, 80, 120] {
        let (mut a, _) = queued_app();
        a.device = 2;
        a.input = Some(Input::Palette);
        a.text = "Containers".into();
        assert!(capture_app(&a, width).contains("Containers"));
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let text = capture_app(&a, width);
        assert!(text.contains("All devices"), "{width}: {text}");
        assert!(text.contains("laptop"), "{width}: {text}");
    }
}
#[test]
fn focused_network_only_lists_and_refreshes_the_selected_observer() {
    let (mut a, rx) = queued_app();
    observer_network_fixture(&mut a);
    a.device = 2;
    let rows = a.network_rows();
    assert!(
        rows.iter().all(|r| r["_device"] == 1),
        "focused view leaked other devices"
    );
    assert!(
        rows.iter().any(|r| r["address"] == "192.0.2.22"),
        "focused neighbors hidden behind collapsed host"
    );
    a.refresh();
    let tasks: Vec<_> = rx.try_iter().collect();
    assert!(!tasks.is_empty());
    assert!(
        tasks.iter().all(|task| task.device == 1),
        "focused refresh queried another host"
    );
    assert!(a.peer_checks.iter().all(|d| *d == 1));
    a.device = 0;
    assert_eq!(
        a.network_rows()
            .iter()
            .filter(|r| r["_peer"].is_u64())
            .count(),
        a.devices.len()
    );
}

#[test]
fn network_all_scope_batches_every_host_and_captures_neighbor_owner() {
    let (mut a, rx) = queued_app();
    network_fixture(&mut a);
    let template = a.devices[1].clone();
    for i in 2..7 {
        let mut d = template.clone();
        d.id = format!("remote-{i}");
        a.devices.push(d);
    }
    a.refresh();
    // (The hub's refresh also lists each device's sessions.)
    let tasks: Vec<_> = rx
        .try_iter()
        .filter(|t| !matches!(t.op, Operation::Sessions))
        .collect();
    assert_eq!(tasks.len(), 8);
    assert_eq!(a.network_inflight.len(), 4);
    assert_eq!(a.network_refresh_queue.len(), 3);
    for op in [Operation::Network, Operation::NetworkCandidates] {
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 0,
            generation: a.generation,
            op,
            result: Err(anyhow::anyhow!("offline")),
            preview: None,
        });
    }
    let next: Vec<_> = rx.try_iter().collect();
    assert_eq!(next.len(), 2);
    assert!(next.iter().all(|t| t.device == 4));
    assert_eq!(a.network_inflight.len(), 4);
    a.network.insert(1, serde_json::json!({"candidates":[{"address":"192.0.2.1","interface":"eth0","source":"neighbor","ssh":{"state":"unknown"}}]}));
    select_network_route(&mut a, 1, "192.0.2.1");
    a.open_neighbor();
    assert_eq!(a.network_add_target, Some((1, "192.0.2.1".into())));
    a.device = 1;
    press(&mut a, 'u');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.pending_add.as_deref(), Some("u@192.0.2.1"));
    assert_eq!(a.pending_add_via.as_ref().unwrap().id, "remote");
    assert!(rx.try_recv().is_err());
}
#[test]
fn network_fleet_reply_preserves_selected_owner_at_duplicate_address() {
    let (mut a, _rx) = queued_app();
    network_fixture(&mut a);
    a.network.insert(1, serde_json::json!({"candidates":[{"address":"192.0.2.1","interface":"eth0","source":"neighbor"}]}));
    select_network_route(&mut a, 1, "192.0.2.1");
    a.apply(Reply { device_id: None, execution_target: None,device:0, generation:a.generation, op:Operation::NetworkCandidates, result:Ok(serde_json::json!({"candidates":[{"address":"192.0.2.0","interface":"eth0","source":"neighbor"}]})), preview:None});
    assert_eq!(a.network_rows()[a.network_selected]["address"], "192.0.2.1");
    assert_eq!(a.network_device(), Some(1));
}
#[test]
fn network_neighbors_sorted_and_unknown_is_honest() {
    let mut a = app();
    network_fixture(&mut a);
    assert_eq!(a.network_candidates()[0]["address"], "192.0.2.1");
    a.open_palette("192.0.2");
    let rows = a.palette_view();
    let neighbor = rows
        .iter()
        .find(|r| r.section == "Neighbors")
        .expect("neighbours in the palette");
    assert!(neighbor.detail.contains("port open"), "{}", neighbor.detail);
    assert!(neighbor.detail.contains("authentication unknown"));
    assert!(neighbor
        .detail
        .contains("Internet unknown · source neighbor"));
    assert!(capture_app(&a, 100).contains("192.0.2.1"));
}
#[test]
fn network_neighbor_enter_starts_account_without_manual_check() {
    let (mut a, rx) = queued_app();
    network_fixture(&mut a);
    a.open_palette("192.0.2.1");
    let at = a
        .palette_view()
        .iter()
        .position(|r| r.section == "Neighbors")
        .unwrap();
    a.palette_selected = at;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err());
    assert!(a.input == Some(Input::Add));
    assert!(a.dialog.is_none());
    assert_eq!(a.network_add_target, Some((0, "192.0.2.1".into())));
    assert!(!capture_app(&a, 100).contains("Check SSH"));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.pending_add.is_none());
}
#[test]
fn network_auto_ssh_is_bounded_cached_and_scoped_without_redraw_work() {
    let (mut a, rx) = queued_app();
    a.view = View::Network;
    a.device = 1;
    let candidates: Vec<_> = (1..=50).map(|i| serde_json::json!({"address":format!("192.0.2.{i}"), "interface":"eth0", "ssh":{"state":"unknown"}})).collect();
    let snapshot = serde_json::json!({"observed_at":transport::now(), "candidates":candidates});
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        op: Operation::NetworkCandidates,
        result: Ok(snapshot.clone()),
        preview: None,
    });
    let tasks: Vec<_> = rx.try_iter().collect();
    assert_eq!(tasks.len(), 4);
    assert!(tasks
        .iter()
        .all(|t| t.device == 0 && matches!(t.op, Operation::ProbeCandidate { .. })));
    assert_eq!(a.neighbor_queue.len(), 28);
    assert_eq!(a.neighbor_budget, 0);
    a.queue_neighbor_checks();
    a.pump_neighbor_checks();
    capture_app(&a, 120);
    assert!(rx.try_recv().is_err());
    let task = &tasks[0];
    let Operation::ProbeCandidate { address, interface } = &task.op else {
        panic!("probe");
    };
    let evidence = serde_json::json!({"address":address, "interface":interface, "observed_at":transport::now(), "ssh":{"state":"tcp_reachable"}});
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        op: task.op.clone(),
        result: Ok(evidence),
        preview: None,
    });
    assert_eq!(rx.try_iter().count(), 1);
    assert_eq!(a.neighbor_probes.len(), 4);
    a.device = 2;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation + 1,
        op: tasks[1].op.clone(),
        result: Err(anyhow::anyhow!("offline")),
        preview: None,
    });
    assert!(rx.try_recv().is_err());
    assert!(a.input.is_none());
    assert!(a.dialog.is_none());
    assert!(a.neighbor_queue.is_empty());
    a.device = 1;
    a.neighbor_budget = 32;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        op: Operation::NetworkCandidates,
        result: Ok(snapshot),
        preview: None,
    });
    assert!(a
        .network_candidates()
        .iter()
        .any(|c| c["address"] == *address && neighbor_ssh(c, transport::now()) == "port open"));
    assert!(!rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::ProbeCandidate {address:ref ip,..} if ip == address)));
}
#[test]
fn network_auto_ssh_ignores_stale_unnumeric_and_missing_interface() {
    let (mut a, rx) = queued_app();
    a.view = View::Network;
    a.apply(Reply { device_id: None, execution_target: None,device:0, generation:a.generation, op:Operation::NetworkCandidates, result:Ok(serde_json::json!({"observed_at":transport::now().saturating_sub(91),"candidates":[{"address":"192.0.2.1","interface":"eth0"}]})), preview:None});
    a.apply(Reply { device_id: None, execution_target: None,device:0, generation:a.generation, op:Operation::NetworkCandidates, result:Ok(serde_json::json!({"observed_at":transport::now(),"candidates":[{"address":"example.test","interface":"eth0"},{"address":"192.0.2.2"},{"address":"192.0.2.3","interface":"bad iface"}]})), preview:None});
    assert!(rx.try_recv().is_err());
    assert!(a.neighbor_probes.is_empty());
}
#[test]
fn queued_neighbor_check_does_not_outlive_snapshot() {
    let (mut a, rx) = queued_app();
    a.view = View::Network;
    a.network.insert(0, serde_json::json!({"candidates_observed_at":transport::now().saturating_sub(91),"candidates":[{"address":"192.0.2.1","interface":"eth0"}]}));
    let candidate = a.network_candidates()[0].clone();
    a.neighbor_queue.push_back((0, candidate));
    a.pump_neighbor_checks();
    assert!(rx.try_recv().is_err());
    assert!(a.neighbor_queue.is_empty());
}
#[test]
fn network_connect_account_input_owns_keys_and_scope() {
    let (mut a, _rx) = queued_app();
    network_fixture(&mut a);
    a.open_neighbor();
    for c in "root".chars() {
        press(&mut a, c);
    }
    assert_eq!(a.text, "root");
    assert!(a.dialog.is_none());
    a.device = 2;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.pending_add.as_deref(), Some("root@192.0.2.1"));
    assert_eq!(a.pending_add_via.as_ref().unwrap().id, "local");
}
#[test]
fn network_offline_invalidates_previous_evidence_and_scope_does_not_block() {
    let (mut a, rx) = queued_app();
    network_fixture(&mut a);
    a.refresh();
    a.device = 2;
    a.refresh();
    let tasks: Vec<_> = rx.try_iter().collect();
    assert!(tasks
        .iter()
        .any(|t| t.device == 0 && matches!(t.op, Operation::Network)));
    assert!(tasks
        .iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::Network)));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation + 1,
        op: Operation::Network,
        result: Err(anyhow::anyhow!("offline")),
        preview: None,
    });
    assert_eq!(a.network[&0]["internet"]["state"], "unknown");
    assert_eq!(a.network[&0]["candidates"][1]["ssh"]["state"], "unknown");
    assert!(!a.network_inflight.contains(&0));
    assert!(a.network_inflight.contains(&1));
}
#[test]
fn failed_cached_session_keeps_refresh_visible_at_small_widths() {
    let (mut a, _) = queued_app();
    a.work[0].sessions.push(disposable_shell());
    a.work[0].error = Some("account@execution-device: Device unreachable over SSH · check its connection, then Refresh: helper closed before response".into());
    a.open_device(0);
    for width in [48, 80, 120] {
        let text = capture_app(&a, width);
        // The device view says why and offers its reload verb at every width.
        assert!(text.contains("reload"), "{width}: {text}");
        if width >= 80 {
            assert!(text.contains("unreachable"), "{width}: {text}");
        }
    }
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        op: Operation::Sessions,
        generation: a.generation,
        result: Ok(serde_json::json!([])),
        preview: None,
    });
    assert!(a.work[0].sessions.is_empty() && a.work[0].error.is_none());
}
#[test]
fn shell_stop_requires_confirmation_and_rejects_external_and_agent_rows() {
    let (mut a, rx) = queued_app();
    let session: Session = serde_json::from_value(serde_json::json!({
            "id":"cx-fixture","name":"shell · fixture","directory":"/fixture","provider":"shell",
            "account":"tester","host":"workstation","pid":123,"started":"start","boot_id":"boot","external":false
        })).unwrap();
    a.work[0].sessions.push(session.clone());
    a.open_device(0);
    let _ = rx.try_iter().count();
    // `⌫` asks inline; any other key keeps the session.
    bksp(&mut a);
    assert!(a.stop_armed.is_some());
    assert!(rx.try_recv().is_err());
    press(&mut a, 'y');
    assert!(a.stop_armed.is_none());
    assert!(rx.try_recv().is_err(), "`y` must never confirm a stop");
    bksp(&mut a);
    bksp(&mut a);
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::StopSession { pid: 123, .. }
    ));
    // Its tile left at once (the stop answers later).
    a.finish_leave();
    assert!(a.work[0].sessions.is_empty());
    restore_stopped(&mut a, 0, session);
    a.work[0].sessions[0].external = true;
    bksp(&mut a);
    assert!(a.stop_armed.is_none());
    assert!(rx.try_recv().is_err());
    a.work[0].sessions[0].external = false;
    a.work[0].sessions[0].provider = "codex".into();
    bksp(&mut a);
    assert!(a.stop_armed.is_some());
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err());
}

#[test]
fn file_device_selection_retargets_only_the_focused_location() {
    let (mut a, rx) = file_app();
    a.other_browser = Some(Browser::new(0, "/destination".into()));
    // A device's files (its letter, then `f`) retarget the focused location only.
    a.open_files(1);
    assert_eq!(
        a.browser.as_ref().unwrap().device,
        1,
        "Files must follow selected device"
    );
    assert_eq!(a.browser.as_ref().unwrap().path, "~");
    assert_eq!(a.other_browser.as_ref().unwrap().path, "/destination");
    assert!(rx
        .try_iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::List { .. })));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
}
#[test]
fn transfer_shortcut_captures_selection_and_opens_destination_picker() {
    let (mut a, _rx) = file_app();
    press(&mut a, ' ');
    // `e`: the send-to sheet (yazi leaves e unbound); a device letter then sends.
    press(&mut a, 'e');
    assert!(a.send_pick);
    a.send_pick = false;
    a.execute(Action::TransferTo);
    assert!(matches!(
        a.dialog,
        Some(Dialog::Device(ChooseDevice::Destination))
    ));
    assert_eq!(a.clipboard.as_ref().unwrap().entries[0].name, "alpha.txt");
    assert!(!a.clipboard.as_ref().unwrap().cut);
    assert_eq!(a.browser.as_ref().unwrap().device, 0);
    a.chosen_device(1, ChooseDevice::Destination);
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
    assert_eq!(a.other_browser.as_ref().unwrap().device, 0);
    assert_eq!(a.device, 2);
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.view = View::Files;
    a.focus = Focus::Workspace;
    // yazi's `w` (tasks) lists the transfers.
    press(&mut a, 'w');
    assert!(matches!(a.dialog, Some(Dialog::Jobs)));
}
#[test]
fn device_switch_restores_folder_and_does_not_consume_cut_clipboard() {
    let (mut a, _rx) = file_app();
    a.file_locations.insert(0, "/files".into());
    press(&mut a, 'x');
    a.browser.as_mut().unwrap().preview = Some("preview".into());
    a.open_files(1);
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
    a.open_files(0);
    assert_eq!(a.browser.as_ref().unwrap().device, 0);
    assert_eq!(a.browser.as_ref().unwrap().path, "/files");
    assert!(a.clipboard.as_ref().unwrap().cut);
    assert_eq!(a.clipboard.as_ref().unwrap().device, 0);
    a.execute(Action::TransferTo);
    assert!(a.clipboard.as_ref().unwrap().cut);
    assert!(matches!(
        a.dialog,
        Some(Dialog::Device(ChooseDevice::Destination))
    ));
}
#[test]
fn escape_clearing_selection_does_not_discard_inflight_directory_listing() {
    let (mut a, _rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.loading = true;
    b.marked.insert("/files/alpha.txt".into());
    let generation = a.generation;
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.apply(Reply { device_id: None, execution_target: None, preview:None, device: 0, op: Operation::List { path: "/files".into() }, generation,
            result: Ok(serde_json::json!({"path":"/files", "entries":[{"name":"fresh.txt","path":"/files/fresh.txt","kind":"file","size":1}]})) });
    assert!(!a.browser.as_ref().unwrap().loading);
    assert_eq!(a.visible_entries()[0].name, "fresh.txt");
}
#[test]
fn opening_remote_files_from_all_devices_keeps_execution_context_on_enter() {
    let (mut a, rx) = queued_app();
    a.device = 0;
    a.open_browser(1, "/project".into());
    assert_eq!(a.device, 2);
    // Back to the hub and into that device's files again: the same location.
    a.open_picker();
    let _ = rx.try_iter().count();
    a.open_files(1);
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
    assert_eq!(a.browser.as_ref().unwrap().path, "/project");
    assert!(!rx
        .try_iter()
        .any(|t| t.device == 0 && matches!(t.op, Operation::List { .. })));
}
#[test]
fn menu_navigation_counts_edges_and_text_ownership() {
    let (mut a, _rx) = queued_app();
    // A device's sessions: a digit is a session key (never a count, so `3` means the
    // same whatever runs); Home and End reach the first and last tile.
    a.view = View::Work;
    a.device = 1;
    for i in 0..4 {
        let mut session = disposable_shell();
        session.id = format!("navigation-{i}");
        a.work[0].sessions.push(session);
    }
    a.selected = 0;
    press(&mut a, '3');
    press(&mut a, 'j');
    assert_eq!(a.selected, 1, "a digit nobody holds became a count");
    // (`g` is a session slot here; Home and End reach the ends.)
    a.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    assert_eq!(a.selected, 0);
    a.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(
        a.selected, 3,
        "End is the last tile, not a hidden stop after it"
    );
    a.focus = Focus::Workspace;
    a.view = View::Containers;
    a.containers.insert(
        0,
        vec![container_fixture('a', true), container_fixture('b', true)],
    );
    press(&mut a, '2');
    press(&mut a, 'j');
    assert_eq!(a.container_selected, 2);
    press(&mut a, 'g');
    press(&mut a, 'g');
    assert_eq!(a.container_selected, 0);
    press(&mut a, 'G');
    assert_eq!(a.container_selected, a.container_rows().len() - 1);
    a.providers.insert(
        0,
        (
            vec!["claude".into(), "codex".into(), "containers-v1".into()],
            transport::now(),
        ),
    );
    a.dialog = Some(Dialog::SessionChooser(0, "~".into()));
    a.dialog_selected = 0;
    press(&mut a, '2');
    press(&mut a, 'l');
    assert_eq!(a.dialog_selected, 2);
    press(&mut a, 'g');
    press(&mut a, 'g');
    assert_eq!(a.dialog_selected, 0);
    press(&mut a, 'G');
    assert_eq!(a.dialog_selected, 3);
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    // A text field owns every key, counts and motions included.
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/files".into()));
    a.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for c in "2gg".chars() {
        press(&mut a, c);
    }
    assert_eq!(a.text, "2gg");
    assert!(a.navigation.is_idle());
}
#[test]
fn escaping_a_filter_edit_cancels_it_so_the_next_f_starts_fresh() {
    let (mut a, _rx) = file_app();
    let filter = |a: &App| a.browser.as_ref().unwrap().filter.clone();
    // Type a filter, then Esc. The live filter reverts to empty and the input
    // buffer clears, instead of leaving the half-typed text applied.
    press(&mut a, 'f');
    for c in "alpha".chars() {
        press(&mut a, c);
    }
    assert_eq!(filter(&a), "alpha");
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.input.is_none());
    assert_eq!(filter(&a), "");
    assert_eq!(a.text, "");
    // A second `f` opens a fresh, empty edit rather than the old text.
    press(&mut a, 'f');
    assert_eq!(a.text, "");
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    // Refining a committed filter and then cancelling restores the committed
    // value rather than clearing or leaving the half-typed refinement.
    press(&mut a, 'f');
    for c in "alpha".chars() {
        press(&mut a, c);
    }
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(filter(&a), "alpha");
    press(&mut a, 'f');
    assert_eq!(a.text, "alpha");
    a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for c in "beta".chars() {
        press(&mut a, c);
    }
    assert_eq!(filter(&a), "beta");
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(filter(&a), "alpha");
    assert_eq!(a.text, "");
}
#[test]
fn transfer_filter_and_counted_detail_navigation_preserve_job_identity() {
    let (mut a, rx) = queued_app();
    a.jobs.insert(0,serde_json::json!({"jobs":[
            {"key":"a","updated":3,"status":"failed","source_display":"alpha.txt","actual_destinations":["/target/alpha.txt"],"error":"retry later"},
            {"key":"b","updated":2,"status":"complete","source_display":"beta.txt"},
            {"key":"c","updated":1,"status":"running","source_display":"gamma.txt"}]}));
    a.dialog = Some(Dialog::Jobs);
    press(&mut a, '2');
    press(&mut a, 'j');
    assert_eq!(a.dialog_selected, 2);
    press(&mut a, 'g');
    press(&mut a, 'g');
    assert_eq!(a.dialog_selected, 0);
    press(&mut a, 'G');
    assert_eq!(a.dialog_selected, 2);
    press(&mut a, '/');
    for c in "alpha".chars() {
        press(&mut a, c);
    }
    assert_eq!(a.job_rows().len(), 1);
    assert_eq!(a.job_rows()[0].1["key"], "a");
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::Jobs)));
    assert!(rx.try_recv().is_err());
    capture_app(&a, 48);
    a.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    press(&mut a, 'G');
    assert_eq!(a.dialog_scroll, a.dialog_scroll_max.get());
    press(&mut a, 'g');
    press(&mut a, 'g');
    assert_eq!(a.dialog_scroll, 0);
    press(&mut a, '3');
    press(&mut a, 'j');
    assert_eq!(a.dialog_scroll, 3.min(a.dialog_scroll_max.get()));
    assert_eq!(a.dialog_selected, 0);
    assert!(rx.try_recv().is_err());
}
#[test]
fn yazi_motion_counts_and_delete_yes_no_do_not_leak_into_inputs() {
    let (mut a, rx) = file_app();
    // yazi has no counts: digits switch tabs (there is one, so nothing moves).
    press(&mut a, '2');
    press(&mut a, 'j');
    press(&mut a, 'j');
    assert_eq!(a.browser.as_ref().unwrap().selected, 2);
    press(&mut a, 'g');
    press(&mut a, 'g');
    assert_eq!(a.browser.as_ref().unwrap().selected, 0);
    press(&mut a, 'G');
    assert_eq!(a.browser.as_ref().unwrap().selected, 2);
    press(&mut a, 'd');
    press(&mut a, 'n');
    assert!(a.dialog.is_none() && rx.try_recv().is_err());
    press(&mut a, 'd');
    press(&mut a, 'y');
    // `d` trashes; `D` deletes for good.
    assert!(matches!(rx.try_recv().unwrap().op, Operation::Trash { .. }));
    press(&mut a, 'f');
    press(&mut a, '5');
    press(&mut a, 'j');
    assert_eq!(a.text, "5j");
}
#[test]
fn space_advances_range_shrinks_and_escape_preserves_then_clears_marks() {
    let (mut a, _) = file_app();
    press(&mut a, ' ');
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    press(&mut a, 'v');
    press(&mut a, 'j');
    assert_eq!(a.browser.as_ref().unwrap().marked.len(), 3);
    press(&mut a, 'k');
    assert_eq!(a.browser.as_ref().unwrap().marked.len(), 2);
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().visual_anchor.is_none());
    assert_eq!(a.browser.as_ref().unwrap().marked.len(), 2);
    // A pause: a second Esc in quick succession would go to the hub.
    a.last_esc = None;
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().marked.is_empty() && a.view == View::Files);
}
#[test]
fn hidden_and_filter_do_not_lose_selected_paths_or_turn_text_into_actions() {
    let (mut a, _) = file_app();
    assert_eq!(a.visible_entries().len(), 3);
    press(&mut a, '.');
    assert_eq!(a.visible_entries().len(), 4);
    a.browser.as_mut().unwrap().selected = 3;
    press(&mut a, ' ');
    press(&mut a, '.');
    assert_eq!(a.chosen_entries()[0].name, ".secret");
    press(&mut a, 'f');
    press(&mut a, 'b');
    assert_eq!(a.visible_entries().len(), 1);
    assert!(a
        .browser
        .as_ref()
        .unwrap()
        .marked
        .contains("/files/.secret"));
    press(&mut a, 'd');
    assert!(a.dialog.is_none() && a.input == Some(Input::Filter));
    a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(a.visible_entries().len(), 3);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.input.is_none() && a.browser.as_ref().unwrap().preview.is_none());
}
#[test]
fn delete_defaults_to_cancel_and_uses_captured_identity() {
    // yazi's confirm: `n` (or any key but y/Enter) cancels; the identity is the one
    // captured when D was pressed.
    let (mut a, rx) = file_app();
    press(&mut a, 'D');
    let text = draw_text(&a);
    assert!(
        text.contains("Permanently delete 1 selected file?"),
        "{text}"
    );
    press(&mut a, 'n');
    assert!(rx.try_recv().is_err());
    press(&mut a, 'D');
    a.browser.as_mut().unwrap().entries[0].identity = Some("replacement".into());
    press(&mut a, 'y');
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Remove { path, expected_identity: Some(id) }
            if path == "/files/alpha.txt" && id == "identity-alpha.txt")
    );
}
#[test]
fn rename_is_one_component_and_input_owns_file_shortcuts() {
    let (mut a, rx) = file_app();
    press(&mut a, 'r');
    assert_eq!(a.text, "alpha.txt");
    a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for c in "../oops".chars() {
        press(&mut a, c);
    }
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.input == Some(Input::Rename) && rx.try_recv().is_err());
    a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for c in "cxd.txt".chars() {
        press(&mut a, c);
    }
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Rename { name, expected_identity: Some(_), .. } if name == "cxd.txt")
    );
    assert!(a.clipboard.is_none());
}
/// Browse to an empty `/destination` (its listing, not the source folder's).
fn to_empty_destination(a: &mut App) {
    let b = a.browser.as_mut().unwrap();
    b.path = "/destination".into();
    b.entries = Vec::new().into();
}
/// The clipboard's names as they stand in `/destination` already (a listing with
/// alpha.txt and beta.txt there).
fn to_crowded_destination(a: &mut App) {
    let b = a.browser.as_mut().unwrap();
    b.path = "/destination".into();
    b.entries = b
        .entries
        .iter()
        .filter(|e| e.name == "alpha.txt" || e.name == "beta.txt")
        .map(|e| Entry {
            path: format!("/destination/{}", e.name),
            identity: None,
            ..e.clone()
        })
        .collect();
}
fn transfers(rx: &mpsc::Receiver<Task>) -> Vec<crate::model::TransferSpec> {
    rx.try_iter()
        .filter_map(|t| match t.op {
            Operation::Transfer(s) => Some(s),
            _ => None,
        })
        .collect()
}
/// A paste onto names already in the folder asks first: replace all, keep both
/// (numbered copies; where ⏎ lands) or cancel, each one key; nothing is sent until
/// it is answered. A paste with no clash, or a copy into its own folder, never asks.
#[test]
fn a_paste_onto_taken_names_asks_replace_keep_both_or_cancel() {
    // Esc cancels: nothing sent.
    let (mut a, rx) = file_app();
    press(&mut a, ' ');
    press(&mut a, ' ');
    press(&mut a, 'y');
    to_crowded_destination(&mut a);
    press(&mut a, 'p');
    assert!(
        matches!(&a.dialog, Some(Dialog::PasteConflict(n)) if n == &["alpha.txt", "beta.txt"]),
        "asked"
    );
    assert!(transfers(&rx).is_empty(), "nothing sent while it asks");
    let text = draw_h(&a, 100, 30);
    assert!(
        text.contains("2 names are already there")
            && text.contains("r Replace all")
            && text.contains("b Keep both")
            && text.contains("esc Cancel")
            && text.contains("alpha.txt"),
        "{text}"
    );
    if std::env::var_os("CX_PRINT").is_some() {
        println!("{text}");
    }
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.dialog.is_none());
    assert!(transfers(&rx).is_empty(), "cancelled");
    assert!(a.clipboard.is_some(), "the clipboard stays for another try");
    // ⏎ on the default keeps both.
    press(&mut a, 'p');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let sent = transfers(&rx);
    assert_eq!(sent.len(), 1, "the first of the serialized batch");
    assert_eq!(sent[0].conflict, "rename");
    // `r` replaces them all.
    let (mut a, rx) = file_app();
    press(&mut a, 'y');
    to_crowded_destination(&mut a);
    press(&mut a, 'p');
    press(&mut a, 'r');
    let sent = transfers(&rx);
    assert_eq!(
        (sent[0].conflict.as_str(), sent[0].destination_path.as_str()),
        ("overwrite", "/destination")
    );
    assert_eq!(a.conflict, 2, "the standing policy is left as it was");
    // A move within the device never replaces: keep both or cancel.
    let (mut a, rx) = file_app();
    press(&mut a, 'x');
    to_crowded_destination(&mut a);
    press(&mut a, 'p');
    assert_eq!(a.paste_choices().len(), 2);
    press(&mut a, 'r');
    assert!(
        a.dialog.is_some() && transfers(&rx).is_empty(),
        "r is not offered"
    );
    press(&mut a, 'b');
    assert_eq!(transfers(&rx)[0].conflict, "rename");
    // No clash: straight through. A copy into its own folder: numbered, no question.
    for crowded in [false, true] {
        let (mut a, rx) = file_app();
        press(&mut a, 'y');
        if !crowded {
            to_empty_destination(&mut a);
        }
        press(&mut a, 'p');
        assert!(a.dialog.is_none());
        assert_eq!(transfers(&rx)[0].conflict, "rename");
    }
}
#[test]
fn copy_batch_stays_in_folder_and_paste_is_nonmodal_and_serialized() {
    let (mut a, rx) = file_app();
    press(&mut a, ' ');
    press(&mut a, ' ');
    press(&mut a, 'y');
    assert!(a.dialog.is_none());
    assert_eq!(a.clipboard.as_ref().unwrap().entries.len(), 2);
    to_empty_destination(&mut a);
    press(&mut a, 'p');
    let first = rx.try_recv().unwrap();
    let Operation::Transfer(ref spec) = first.op else {
        panic!()
    };
    assert_eq!(spec.source_path, "/files/alpha.txt");
    assert!(!spec.cut);
    assert_eq!(spec.destination_path, "/destination");
    assert_eq!(spec.conflict, "rename");
    assert_eq!(a.file_queue.len(), 1);
    // Progress shows in the status line (yazi's), not a drawer or dialog.
    assert!(!a.transfer_drawer && a.dialog.is_none());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: first.op,
        generation: a.generation,
        result: Ok(serde_json::json!({"status":"queued"})),
    });
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Transfer(s) if s.source_path=="/files/beta.txt")
    );
}
#[test]
fn cut_captures_identity_and_queued_quit_requires_intent() {
    let (mut a, rx) = file_app();
    press(&mut a, 'x');
    to_empty_destination(&mut a);
    press(&mut a, 'p');
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Transfer(s) if s.cut && s.source_identity.as_deref()==Some("identity-alpha.txt"))
    );
    a.request_quit();
    assert!(!a.quit);
    assert!(matches!(a.dialog, Some(Dialog::PendingExit(_))));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!a.quit);
}
#[test]
fn restart_restores_browser_host_search_focus_and_copy_without_preview_content() {
    let fixture = tempfile::tempdir().unwrap();
    let (mut a, _rx) = queued_app();
    a.device = 2;
    a.view = View::Files;
    a.focus = Focus::Workspace;
    a.browser = Some(Browser::new(1, "/recordings/日本語".into()));
    let browser = a.browser.as_mut().unwrap();
    browser.search = "record".into();
    browser.preview = Some("SYNTHETIC_PRIVATE_PREVIEW".into());
    browser.entries.push(Entry {
        name: "record.bin".into(),
        path: "/recordings/日本語/record.bin".into(),
        kind: "file".into(),
        size: 5,
        identity: None,
        hidden: false,
        rename_name: None,
        modified: None,
        mode: None,
        target_kind: None,
    });
    a.clipboard = Some(Clipboard {
        container: None,
        id: "fixture".into(),
        device: 1,
        entries: vec![browser.entries[0].clone()],
        cut: false,
        source_label: "fixture".into(),
    });
    let name = save_restart_at(&a, fixture.path()).unwrap();
    let bytes = std::fs::read(fixture.path().join(&name)).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("SYNTHETIC_PRIVATE_PREVIEW"));
    let (mut restored, _) = queued_app();
    restored.devices.swap(0, 1);
    restore_restart_at(&mut restored, &name, fixture.path()).unwrap();
    assert_eq!(restored.device, 1);
    assert!(restored.view == View::Files && restored.focus == Focus::Workspace);
    let browser = restored.browser.as_ref().unwrap();
    assert_eq!(browser.device, 0);
    assert_eq!(browser.search, "record");
    assert_eq!(browser.path, "/recordings/日本語");
    assert!(browser.preview.is_none());
    assert_eq!(restored.clipboard.as_ref().unwrap().device, 0);
    assert!(!fixture.path().join(name).exists());
}
#[test]
fn rejected_cut_retains_clipboard_and_late_mutation_errors_remain_visible() {
    let (mut a, rx) = file_app();
    press(&mut a, 'x');
    press(&mut a, 'p');
    let task = rx.try_recv().unwrap();
    a.generation += 1;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: task.op,
        generation: task.generation,
        result: Err(anyhow::anyhow!(
            "Unsupported directory move; source retained"
        )),
    });
    assert!(a
        .clipboard
        .as_ref()
        .is_some_and(|c| c.cut && c.entries.len() == 1));
    assert!(a.notice.contains("source retained"));
    let old = a.generation;
    a.generation += 1;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Rename {
            path: "/files/alpha.txt".into(),
            name: "beta.txt".into(),
            expected_identity: None,
        },
        generation: old,
        result: Err(anyhow::anyhow!("destination exists")),
    });
    assert!(a.notice.contains("destination exists"));
}
fn capture_app(a: &App, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
    terminal.draw(|f| render(f, a)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width as usize)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn update_menu_and_notices_identify_the_running_binary() {
    let label = ACTIONS
        .iter()
        .find(|(action, _)| *action == Action::Update)
        .unwrap()
        .1;
    assert!(label.contains(concat!("cx v", env!("CARGO_PKG_VERSION"))));
    for width in [48, 80, 120] {
        let (mut a, _rx) = file_app();
        a.input = Some(Input::Palette);
        a.text = "update".into();
        let rendered = capture_app(&a, width);
        assert!(
            rendered.contains(concat!("Update cx v", env!("CARGO_PKG_VERSION"))),
            "{rendered}"
        );
    }
    for result in [
        Ok(crate::update::CheckOutcome::Current),
        Ok(crate::update::CheckOutcome::Offline),
        Ok(crate::update::CheckOutcome::Skipped),
        Err(anyhow::anyhow!(
            "synthetic failure; no raw detail displayed"
        )),
    ] {
        let text = update_check_notice(&result);
        assert!(text.starts_with(concat!("cx v", env!("CARGO_PKG_VERSION"), " ")));
        assert!(!text.contains("synthetic failure"));
    }
    assert!(update_check_notice(&Ok(crate::update::CheckOutcome::Offline)).contains("retry"));
    assert!(update_check_notice(&Ok(crate::update::CheckOutcome::Current)).contains("up to date"));
    assert_eq!(
        notifications::area("notice", Rect::new(0, 0, 2, 1)).width,
        0
    );
}
#[test]
fn long_failed_transfer_details_scroll_and_modal_keys_own_footer() {
    let (mut a, _rx) = file_app();
    let destination = format!("/output/{}/recording-1", "long-path/".repeat(30));
    a.jobs.insert(0, serde_json::json!({"jobs":[{"key":"fixture","status":"failed","error":"Disk full · free space then retry","route":"fixture route","source_host":"tester@workstation","destination_host":"bob@laptop","source_display":format!("/source/{}", "nested/".repeat(30)),"actual_destinations":[destination]}]}));
    a.dialog = Some(Dialog::Jobs);
    for width in [48, 80] {
        let first = capture_app(&a, width);
        assert!(first.contains("Disk full") && first.contains("Route:"));
        assert!(!first
            .lines()
            .skip(21)
            .collect::<String>()
            .contains("Copy / cut"));
        let mut reached = false;
        for _ in 0..30 {
            if capture_app(&a, width).contains("recording-1") {
                reached = true;
                break;
            }
            a.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        }
        assert!(
            reached,
            "actual renamed destination must be reachable by scrolling"
        );
        a.dialog_scroll = 0;
    }
}
#[test]
fn recursive_delete_warning_is_visible_and_detail_scrolling_cannot_confirm() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.entries[0].kind = "directory".into();
    b.marked
        .extend(["/files/alpha.txt".into(), "/files/beta.txt".into()]);
    // yazi's confirm, with cx's warning when a folder is in it; only y/Enter confirm.
    press(&mut a, 'D');
    let text = capture_app(&a, 120);
    assert!(
        text.contains("No undo")
            && text.contains("folders include their contents.")
            && text.contains("(N)o"),
        "{text}"
    );
    a.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(a.yz.popup.is_none() && rx.try_recv().is_err());
    press(&mut a, 'D');
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.yz.popup.is_none() && rx.try_recv().is_err());
}
#[test]
fn changing_session_labels_preserves_row_order_and_selection() {
    let (mut a, _) = queued_app();
    for (id, name) in [("one", "alpha"), ("two", "zeta")] {
        a.work[0].sessions.push(
            serde_json::from_value(serde_json::json!({
                "id":id,"name":name,"directory":"/tmp","provider":"shell",
                "account":a.devices[0].account,"host":a.devices[0].host,
                "pid":1,"started":"x","boot_id":"boot","external":false,"socket":null
            }))
            .unwrap(),
        );
    }
    a.selected = 1;
    let before: Vec<_> = a.session_rows().iter().map(|(_, s)| s.id.clone()).collect();
    a.work[0].sessions[0].name = "running zsh".into();
    a.work[0].sessions[1].name = "A native task name".into();
    assert_eq!(
        before,
        a.session_rows()
            .iter()
            .map(|(_, s)| s.id.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(a.selected_session().unwrap().1.id, "two");
}
#[test]
fn restart_preserves_selected_session_identity_when_devices_reorder() {
    let fixture = tempfile::tempdir().unwrap();
    let (mut a, _) = queued_app();
    for d in 0..2 {
        a.work[d].sessions.push(serde_json::from_value(serde_json::json!({"id":format!("session-{d}"),"name":format!("session-{d}"),"directory":"/tmp","provider":"shell","account":a.devices[d].account,"host":a.devices[d].host,"pid":1,"started":"x","boot_id":"boot","external":false,"socket":null})).unwrap());
    }
    a.search = "session-1".into();
    a.selected = a
        .session_rows()
        .iter()
        .position(|(_, s)| s.id == "session-1")
        .unwrap();
    let name = save_restart_at(&a, fixture.path()).unwrap();
    let (mut restored, _) = queued_app();
    restored.devices.swap(0, 1);
    restored.work[0].sessions = a.work[1].sessions.clone();
    restored.work[1].sessions = a.work[0].sessions.clone();
    restore_restart_at(&mut restored, &name, fixture.path()).unwrap();
    assert_eq!(restored.selected_session().unwrap().1.id, "session-1");
}
#[test]
fn restored_file_identity_survives_page_one_clamping() {
    let fixture = tempfile::tempdir().unwrap();
    let (mut a, _) = queued_app();
    let mut browser = Browser::new(0, "/recordings".into());
    browser.entries = (0..1200)
        .map(|i| Entry {
            name: format!("f{i:04}"),
            path: format!("/recordings/f{i:04}"),
            kind: "file".into(),
            size: 1,
            identity: None,
            hidden: false,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        })
        .collect();
    browser.selected = 1100;
    a.browser = Some(browser);
    a.view = View::Files;
    let name = save_restart_at(&a, fixture.path()).unwrap();
    let (mut restored, _rx) = queued_app();
    restore_restart_at(&mut restored, &name, fixture.path()).unwrap();
    for (offset, end, next) in [(0, 1000, Some(1000)), (1000, 1200, None)] {
        let entries=(offset..end).map(|i|serde_json::json!({"name":format!("f{i:04}"),"path":format!("/recordings/f{i:04}"),"kind":"file","size":1})).collect::<Vec<_>>();
        restored.apply(Reply {
            device_id: None,
            execution_target: None,
            preview: None,
            device: 0,
            op: Operation::ListPage {
                path: "/recordings".into(),
                offset,
                limit: 1000,
            },
            generation: 0,
            result: Ok(
                serde_json::json!({"path":"/recordings","entries":entries,"next_offset":next}),
            ),
        });
    }
    let browser = restored.browser.as_ref().unwrap();
    assert_eq!(browser.entries[browser.selected].path, "/recordings/f1100");
}
#[test]
fn restart_rejects_unsafe_names_symlinks_and_expires() {
    let fixture = tempfile::tempdir().unwrap();
    let (a, _) = queued_app();
    let name = save_restart_at(&a, fixture.path()).unwrap();
    let (mut restored, _) = queued_app();
    assert!(restore_restart_at(&mut restored, "../anything", fixture.path()).is_err());
    let link = "viewer-restart-123.json";
    std::os::unix::fs::symlink(fixture.path().join(&name), fixture.path().join(link)).unwrap();
    assert!(restore_restart_at(&mut restored, link, fixture.path()).is_err());
    let mut value: Value =
        serde_json::from_slice(&std::fs::read(fixture.path().join(&name)).unwrap()).unwrap();
    value["expires_at"] = serde_json::json!(0);
    std::fs::write(
        fixture.path().join(&name),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    assert!(restore_restart_at(&mut restored, &name, fixture.path()).is_err());
}
#[test]
fn failed_restart_handoffs_are_consumed_and_stale_ones_swept() {
    let fixture = tempfile::tempdir().unwrap();
    let (a, _) = queued_app();
    let name = save_restart_at(&a, fixture.path()).unwrap();
    let mut value: Value =
        serde_json::from_slice(&std::fs::read(fixture.path().join(&name)).unwrap()).unwrap();
    value["expires_at"] = serde_json::json!(0);
    std::fs::write(
        fixture.path().join(&name),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    let (mut restored, _) = queued_app();
    assert!(restore_restart_at(&mut restored, &name, fixture.path()).is_err());
    assert!(
        !fixture.path().join(&name).exists(),
        "expired handoff left behind"
    );
    let fresh = save_restart_at(&a, fixture.path()).unwrap();
    let old = fixture.path().join("viewer-restart-1-2.json");
    std::fs::write(&old, b"{}").unwrap();
    let unrelated = fixture.path().join("devices.json");
    std::fs::write(&unrelated, b"[]").unwrap();
    let past = std::time::SystemTime::now() - Duration::from_secs(3600);
    for path in [&old, &unrelated] {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
    assert_eq!(
        sweep_stale_restarts(fixture.path(), Duration::from_secs(600)),
        1
    );
    assert!(!old.exists() && unrelated.exists() && fixture.path().join(fresh).exists());
}
#[test]
fn queued_palette_input_prevents_restart_before_and_after_dispatch() {
    let (mut a, _) = queued_app();
    assert!(restart_ready(&a, Duration::from_secs(4), false));
    assert!(!restart_ready(&a, Duration::from_secs(4), true));
    a.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(a.input == Some(Input::Palette));
    assert!(!restart_ready(&a, Duration::from_secs(4), false));
}
#[test]
fn later_directory_pages_cannot_retarget_the_selected_file() {
    let (mut a, _rx) = queued_app();
    let mut browser = Browser::new(0, "/files".into());
    browser.restore_selection = Some("/files/z".into());
    a.browser = Some(browser);
    a.view = View::Files;
    for (offset, name, next) in [(0, "z", Some(1)), (1, "a", None)] {
        a.apply(Reply { device_id: None, execution_target: None,preview:None,device:0,op:Operation::ListPage{path:"/files".into(),offset,limit:1},generation:0,result:Ok(serde_json::json!({"path":"/files","entries":[{"name":name,"path":format!("/files/{name}"),"kind":"file","size":1}],"next_offset":next}))});
    }
    let browser = a.browser.as_ref().unwrap();
    assert_eq!(browser.entries[browser.selected].path, "/files/z");
}
#[test]
fn restart_waits_for_inputs_dialogs_and_mutation_responses() {
    let (mut a, _) = queued_app();
    assert!(can_restart(&a));
    a.input = Some(Input::Search);
    assert!(!can_restart(&a));
    a.input = None;
    a.dialog = Some(Dialog::Provider(0, None));
    assert!(!can_restart(&a));
    a.dialog = None;
    a.creating = true;
    assert!(!can_restart(&a));
    a.creating = false;
    a.pending_requests.set(1);
    assert!(!can_restart(&a));
}
#[test]
fn progress_reordering_preserves_job_cancellation_identity() {
    let (mut a, rx) = queued_app();
    a.dialog = Some(Dialog::Jobs);
    a.jobs.insert(
        0,
        serde_json::json!({"jobs":[
            {"key":"a", "status":"running", "updated":2},
            {"key":"b", "status":"running", "updated":1}]}),
    );
    assert_eq!(a.job_rows()[a.dialog_selected].1["key"], "a");
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::TransferJobs,
        generation: 0,
        result: Ok(serde_json::json!({"jobs":[
                {"key":"a", "status":"running", "updated":2},
                {"key":"b", "status":"running", "updated":3}]})),
    });
    a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(matches!(rx.try_recv().unwrap().op, Operation::TransferCancel {key} if key == "a"));
}
#[test]
fn obsolete_network_reply_releases_loading_on_success_and_error() {
    let (mut a, _rx) = queued_app();
    a.generation = 5;
    for result in [Ok(serde_json::json!({})), Err(anyhow::anyhow!("offline"))] {
        a.network_loading = true;
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            preview: None,
            device: 1,
            op: Operation::Network,
            generation: 0,
            result,
        });
        assert!(!a.network_loading);
    }
}
#[test]
fn an_old_info_still_offers_agents_without_waiting_for_a_recheck() {
    let (mut a, rx) = queued_app();
    a.providers.insert(
        1,
        (
            vec!["claude".into(), "codex".into()],
            transport::now().saturating_sub(3600),
        ),
    );
    // Opening the chooser starts a recheck, but the choice works at once.
    a.open_session_chooser(1, "/folder".into());
    assert!(matches!(rx.try_recv().unwrap().op, Operation::Info));
    let codex = a
        .host_session_choices(1)
        .iter()
        .position(|c| c.provider == "codex")
        .expect("codex offered from the last Info");
    a.dialog_selected = codex;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        a.dialog,
        Some(Dialog::Permissions(1, _, ref p, false, false)) | Some(Dialog::SessionPicker(1, _, None, ref p, _)) if p == "codex"
    ));
    // The recheck's answer replaces it: a provider gone is no longer offered.
    a.dialog = Some(Dialog::SessionChooser(1, "/folder".into()));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 1,
        op: Operation::Info,
        generation: 0,
        result: Ok(serde_json::json!({"capabilities":["claude"]})),
    });
    assert_eq!(a.provider_choices(1), vec!["shell", "claude"]);
}
#[test]
fn launch_choices_follow_execution_device_and_unknown_hides_agents() {
    let (mut a, _rx) = queued_app();
    a.providers
        .insert(1, (vec!["codex".into()], transport::now()));
    assert_eq!(a.provider_choices(0), vec!["shell", "claude", "codex"]);
    assert_eq!(a.provider_choices(1), vec!["shell", "codex"]);
    a.open_browser(1, "~".into());
    assert!(a.provider_choices(1).contains(&"codex"));
    assert!(!a.provider_choices(1).contains(&"claude"));
    a.dialog = Some(Dialog::Provider(1, None));
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.launch_provider.as_deref(), Some("codex"));
    a.providers.insert(1, (vec![], transport::now()));
    assert_eq!(a.provider_choices(1), vec!["shell"]);
    assert!(!a.provider_choices(1).contains(&"codex"));
    assert!(a.provider_choices(1).contains(&"shell"));
    a.providers.remove(&1);
    assert_eq!(a.provider_choices(1), vec!["shell"]);
    a.providers.insert(
        1,
        (vec!["codex".into()], transport::now().saturating_sub(61)),
    );
    assert_eq!(a.provider_choices(1), vec!["shell", "codex"]);
}
#[test]
fn provider_results_survive_navigation_but_failed_checks_hide_agents() {
    let (mut a, _rx) = queued_app();
    a.generation = 8;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 1,
        op: Operation::Info,
        generation: 0,
        result: Ok(serde_json::json!({"capabilities":["tmux", "codex"]})),
    });
    assert_eq!(a.provider_choices(1), vec!["shell", "codex"]);
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 1,
        op: Operation::Info,
        generation: 1,
        result: Err(anyhow::anyhow!("unreachable")),
    });
    assert_eq!(a.provider_choices(1), vec!["shell"]);
}
#[test]
fn new_from_files_starts_current_execution_location_and_attaches_on_reply() {
    let (mut a, rx) = queued_app();
    a.browser = Some(Browser::new(1, "/project/remote".into()));
    a.browser.as_mut().unwrap().search = "recording".into();
    a.view = View::Files;
    a.focus = Focus::Workspace;
    a.execute(Action::New);
    assert!(
        matches!(&a.dialog, Some(Dialog::Provider(1, Some(path))) if path == "/project/remote")
    );
    a.dialog_selected = 2;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::SessionPicker(..))));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::Permissions(..))));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let task = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Create(_)))
        .unwrap();
    assert_eq!(task.device, 1);
    let Operation::Create(spec) = &task.op else {
        panic!("expected direct create, not browser reset")
    };
    assert_eq!(spec.directory, "/project/remote");
    assert_eq!(spec.provider, "codex");
    let session = serde_json::json!({"id":"new","name":"Codex","directory":"/project/remote","provider":"codex","account":"bob","host":"laptop","pid":1,"started":"x","boot_id":"boot","external":false,"socket":null});
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 1,
        op: task.op,
        generation: 0,
        result: Ok(session),
    });
    assert!(a.pending_attach.is_some());
    assert_eq!(a.browser.as_ref().unwrap().search, "recording");
    assert!(a.view == View::Files);
}
#[test]
fn actions_are_workspace_only_and_do_not_duplicate_shell_launch() {
    let (mut a, _) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/project".into()));
    assert!(a
        .palette()
        .iter()
        .any(|(action, _)| *action == Action::Command));
    assert!(a
        .palette()
        .iter()
        .any(|(action, _)| *action == Action::Mkdir));
    assert_eq!(
        a.palette()
            .iter()
            .filter(|(a, _)| *a == Action::New)
            .count(),
        1
    );
    assert!(!a
        .palette()
        .iter()
        .any(|(_, label)| label.contains("Start here")));
    press(&mut a, ':');
    assert!(a.input == Some(Input::Palette) && a.palette_run_mode() && a.text == "run: ");
}
#[test]
fn new_shortcut_chooses_profile_and_preserves_focused_folder() {
    let (mut a, rx) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(1, "/projects/robot".into()));
    a.device = 1;
    a.focus = Focus::Workspace;
    // `!` Enter (yazi's n is find-next, T is cx's transfers): the chooser for this folder.
    press(&mut a, '!');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(1,path)) if path == "/projects/robot"));
    assert!(rx.try_recv().is_err());
    // `s` is Shell everywhere: the device screen's verb and the card's letter (`n` `s` = new shell).
    press(&mut a, 's');
    assert!(a.dialog.is_none());
    assert!(rx.try_iter().any(|task| task.device == 1 && matches!(task.op, Operation::Create(ref c) if c.directory == "/projects/robot" && c.provider == "shell")));
}
#[test]
fn moving_to_client_only_host_drops_unavailable_launch_profile() {
    let (mut a, rx) = queued_app();
    a.view = View::Files;
    a.focus = Focus::Workspace;
    a.browser = Some(Browser::new(1, "/server/files".into()));
    a.launch_provider = Some("codex".into());
    a.providers
        .insert(1, (vec!["shell".into()], transport::now()));
    press(&mut a, '!');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(1, path)) if path == "/server/files"));
    assert!(a.launch_provider.is_none());
    assert!(rx.try_recv().is_err());
    assert_eq!(a.provider_choices(1), vec!["shell"]);
}
#[test]
fn command_input_pins_host_folder_and_owns_printable_shortcuts() {
    let (mut a, _) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/projects/quoted ' robot".into()));
    press(&mut a, ':');
    assert_eq!(
        a.command_target,
        Some((0, "/projects/quoted ' robot".into()))
    );
    for c in "printf n:hjl".chars() {
        press(&mut a, c);
    }
    assert_eq!(a.text, "run: printf n:hjl");
    assert_eq!(a.palette_run_command(), "printf n:hjl");
    a.browser = Some(Browser::new(1, "/elsewhere".into()));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let (device, command) = a.pending_command_panel.as_ref().unwrap();
    assert_eq!(*device, 0);
    assert_eq!(command.directory, "/projects/quoted ' robot");
    assert_eq!(command.command, "printf n:hjl");
    assert!(a.input.is_none() && a.text.is_empty());
    assert!(!can_restart(&a));
}
#[test]
fn long_command_scrolls_and_supports_cursor_edits() {
    let (mut a, _) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/files".into()));
    press(&mut a, ':');
    for c in "x".repeat(200).chars() {
        press(&mut a, c);
    }
    for c in "TAIL".chars() {
        press(&mut a, c);
    }
    let text = capture_app(&a, 80);
    assert!(text.contains("TAIL"));
    a.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
    assert!(a.text.ends_with("TAI"));
    // Home lands at the start of the command, after the `run: ` prefix.
    a.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    press(&mut a, '☃');
    assert!(a.palette_run_command().starts_with('☃'), "{}", a.text);
    a.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert!(a.palette_run_command().starts_with("☃x"));
    assert!(a.palette_run_mode());
}
fn container_fixture(tag: char, dev: bool) -> crate::containers::Container {
    serde_json::from_value(serde_json::json!({"engine":"fixture","id":tag.to_string().repeat(64),"name":if dev{"robot_dev"}else{"server_service"},"image":"fixture:latest","state":"running","started_at":"fingerprint","devcontainer":dev,"evidence":if dev{"Dev Containers labels"}else{"Docker container"},"user":"robot","folder":"/workspace","workspace":null,"config":null,"network":"host","networks":["host"],"ports":{},"allowed":false})).unwrap()
}
#[test]
fn container_mutations_pin_scope_while_commands_stay_in_terminal() {
    let (mut a, rx) = file_app();
    let scope = container_fixture('a', true).scope();
    a.open_container_browser(0, scope.clone());
    let _ = rx.try_iter().collect::<Vec<_>>();
    assert!(!a.action_enabled(Action::Command));
    assert!(a.command_context().is_none());
    a.send(
        0,
        Operation::Mkdir {
            path: "/workspace/new".into(),
        },
    );
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::ContainerFileAction { scope: c, .. } if c == scope)
    );
    a.queue_file_actions(vec![
        (
            0,
            Operation::Remove {
                path: "/workspace/a".into(),
                expected_identity: Some("proof".into()),
            },
        ),
        (
            0,
            Operation::Rename {
                path: "/workspace/b".into(),
                name: "c".into(),
                expected_identity: Some("proof".into()),
            },
        ),
    ]);
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::ContainerFileAction { scope: c, .. } if c == scope)
    );
    a.open_host_browser(0, "/workspace".into());
    let _ = rx.try_iter().collect::<Vec<_>>();
    a.file_busy = false;
    a.start_next_file_action();
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::ContainerFileAction { scope: c, .. } if c == scope)
    );
}
#[test]
fn identical_host_and_container_paths_use_independent_locations_and_cache() {
    let (mut a, rx) = queued_app();
    a.open_host_browser(0, "/workspace".into());
    let host_generation = a.generation;
    let sa = container_fixture('a', true).scope();
    let sb = container_fixture('b', true).scope();
    a.open_container_browser(0, sa.clone());
    a.open_browser(0, "/workspace/sub".into());
    assert_eq!(a.browser.as_ref().unwrap().container.as_ref(), Some(&sa));
    a.open_container_browser(0, sb.clone());
    assert_eq!(a.browser.as_ref().unwrap().path, "/workspace");
    a.open_host_browser(0, "/workspace".into());
    assert!(a.browser.as_ref().unwrap().container.is_none());
    assert!(a.generation > host_generation);
    a.open_container_browser(0, sa);
    assert_eq!(a.browser.as_ref().unwrap().path, "/workspace/sub");
    let tasks = rx.try_iter().collect::<Vec<_>>();
    assert!(tasks.iter().any(|t| matches!(t.op, Operation::List { .. })));
    assert!(tasks
        .iter()
        .any(|t| matches!(&t.op,Operation::ContainerFiles{scope,..} if scope.id==sb.id)));
}
#[test]
fn stale_container_reply_cannot_replace_current_scope_even_with_same_generation() {
    let (mut a, _rx) = queued_app();
    let sa = container_fixture('a', true).scope();
    let sb = container_fixture('b', true).scope();
    a.open_container_browser(0, sb.clone());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        generation: a.generation,
        op: Operation::ContainerFiles {
            scope: sa,
            operation: Box::new(Operation::List {
                path: "/workspace".into(),
            }),
        },
        result: Ok(serde_json::json!({"path":"/WRONG","entries":[]})),
    });
    assert_eq!(a.browser.as_ref().unwrap().path, "/workspace");
    assert_eq!(a.browser.as_ref().unwrap().container.as_ref(), Some(&sb));
}
#[test]
fn container_tree_collapses_and_ordinary_containers_only_offer_opt_in() {
    let (mut a, rx) = queued_app();
    a.view = View::Containers;
    a.focus = Focus::Workspace;
    a.device = 1;
    a.containers.insert(
        0,
        vec![container_fixture('a', true), container_fixture('b', false)],
    );
    assert_eq!(a.container_rows().len(), 3);
    a.container_selected = 2;
    a.open_container_actions();
    assert!(matches!(&a.dialog,Some(Dialog::ContainerActions(_,c)) if !c.devcontainer));
    assert_eq!(
        container_action_labels(&container_fixture('b', false)),
        vec!["Enable access"]
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::ContainerConfirm(..))) && a.dialog_selected == 0);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err());
    a.container_tree_motion(false);
    assert_eq!(a.container_rows().len(), 1);
    a.container_tree_motion(true);
    assert_eq!(a.container_rows().len(), 3);
    a.move_selection(1);
    assert_eq!(a.container_selected, 1);
    a.move_selection(1);
    assert_eq!(a.container_selected, 2);
}
#[test]
fn container_menus_keep_shell_available_until_scoped_agents_are_observed() {
    let (mut a, rx) = queued_app();
    let c = container_fixture('a', true);
    assert_eq!(
        container_action_labels(&c),
        vec!["Devcontainer terminal", "Files", "Stop"]
    );
    a.open_container_browser(0, c.scope());
    let _ = rx.try_iter().collect::<Vec<_>>();
    a.browser.as_mut().unwrap().path = "/workspace/src".into();
    let mut session = disposable_shell();
    session.container = Some(c.scope());
    a.work[0].sessions.push(session);
    a.view = View::Work;
    a.device = 1;
    a.selected = 0;
    press(&mut a, 'n');
    assert!(matches!(a.dialog, Some(Dialog::ContainerProvider(..))));
    a.dialog = None;
    a.view = View::Files;
    a.execute(Action::New);
    assert!(matches!(a.dialog, Some(Dialog::ContainerProvider(..))));
    // The Shell tile names the key that picks it.
    let text = draw_text(&a);
    assert!(
        text.contains("[n] Container") && !text.contains("[s] "),
        "{text}"
    );
    press(&mut a, 'x');
    press(&mut a, 'c');
    assert!(rx
        .try_iter()
        .all(|t| matches!(t.op, Operation::ContainerProviders { .. })));
    press(&mut a, 'n');
    assert!(
        matches!(rx.try_recv().unwrap().op,Operation::ContainerCreate{request,yolo:false,..} if request.provider=="shell")
    );
}
#[test]
fn devcontainer_startup_captures_host_folder_and_requires_confirmation() {
    let (mut a, rx) = file_app();
    assert!(a.action_enabled(Action::DevcontainerUp));
    a.execute(Action::DevcontainerUp);
    assert!(matches!(&a.dialog, Some(Dialog::DevcontainerUp(0, path)) if path == "/files"));
    assert_eq!(a.dialog_selected, 0);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err());
    a.execute(Action::DevcontainerUp);
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::DevcontainerUp { workspace } if workspace == "/files")
    );
    a.open_container_browser(0, container_fixture('a', true).scope());
    assert!(!a.action_enabled(Action::DevcontainerUp));
}
#[test]
fn browser_cache_distinguishes_docker_engines() {
    let a = container_fixture('a', true).scope();
    let mut b = a.clone();
    b.engine = "other-engine".into();
    assert_ne!(browser_scope_key(Some(&a)), browser_scope_key(Some(&b)));
}
#[test]
fn session_chooser_device_focus_never_inherits_other_browser_or_search() {
    let (mut a, rx) = file_app();
    a.device = 2;
    a.focus = Focus::Workspace;
    a.browser.as_mut().unwrap().search = "alpha".into();
    // The chooser (palette "New session", Files `n`) scoped to the device.
    a.view = View::Work;
    a.session_shortcut();
    assert!(matches!(&a.dialog,Some(Dialog::SessionChooser(1,path)) if path=="~"));
    assert!(rx.try_recv().is_err());
    press(&mut a, 'l');
    assert_eq!(a.dialog_selected, 1);
    press(&mut a, 'h');
    assert_eq!(a.dialog_selected, 0);
    // A device's card asks where first (the default on top), then a type never
    // launched here asks its mode once (the card has no picker step).
    press(&mut a, 'x');
    assert_eq!(a.launch_where, Some((1, "codex", false)));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(&a.dialog,Some(Dialog::Permissions(1,path,provider,false,false)) if path=="~" && provider=="codex")
    );
}
#[test]
fn session_chooser_missing_provider_stays_open_and_devcontainer_routes_to_tree() {
    let (mut a, rx) = queued_app();
    a.device = 2;
    a.providers
        .insert(1, (vec!["containers-v1".into()], transport::now()));
    // The chooser (palette "New session", Files `n`) scoped to the device.
    a.view = View::Work;
    a.session_shortcut();
    press(&mut a, 'c');
    assert!(matches!(a.dialog, Some(Dialog::SessionChooser(..))));
    assert!(rx.try_recv().is_err());
    press(&mut a, 'd');
    assert!(a.view == View::Containers);
    assert_eq!(a.device, 2);
    assert!(rx
        .try_iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::Containers)));
}
#[test]
fn session_chooser_hides_unavailable_profiles_and_preserves_selection_on_check() {
    let (mut a, rx) = queued_app();
    a.device = 2;
    a.focus = Focus::Workspace;
    a.providers.remove(&1);
    // The chooser (palette "New session", Files `n`) scoped to the device.
    a.view = View::Work;
    a.session_shortcut();
    assert!(matches!(rx.try_recv().unwrap().op, Operation::Info));
    let text = capture_app(&a, 100);
    assert!(text.contains("Shell"), "{text}");
    assert!(
        !text.contains("Claude") && !text.contains("Codex"),
        "{text}"
    );
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        preview: None,
        op: Operation::Info,
        result: Ok(serde_json::json!({"capabilities":["codex","containers-v1"]})),
    });
    assert_eq!(
        a.host_session_choices(1)[a.dialog_selected].provider,
        "shell"
    );
    let text = capture_app(&a, 100);
    assert!(
        text.contains("Codex") && text.contains("Devcontainer"),
        "{text}"
    );
    assert!(!text.contains("Claude"), "{text}");
    press(&mut a, 'c');
    assert!(matches!(a.dialog, Some(Dialog::SessionChooser(..))));
    press(&mut a, 'x');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(a.dialog, Some(Dialog::Permissions(_, _, ref p, false, false)) if p == "codex")
    );
}
#[test]
fn watch_key_attaches_highlighted_session_read_only_and_is_contextual() {
    let (mut a, rx) = queued_app();
    a.device = 2;
    a.focus = Focus::Workspace;
    a.view = View::Work;
    a.work[1].sessions=vec![serde_json::from_value(serde_json::json!({"id":"watch-proof","name":"fixture","directory":"/workspace","provider":"shell","account":"bob","host":"laptop","pid":123,"started":"proof","boot_id":"boot","external":false,"socket":null})).unwrap()];
    press(&mut a, 'W');
    assert!(a.pending_attach.is_none());
    let task = rx.try_recv().unwrap();
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: task.device,
        op: task.op,
        generation: task.generation,
        result: Ok(serde_json::to_value(&a.work[1].sessions).unwrap()),
    });
    assert!(matches!(&a.pending_attach,Some((1,s,true)) if s.id=="watch-proof"));
    a.pending_attach = None;
    a.focus = Focus::Workspace;
    press(&mut a, 'W');
    assert!(a.pending_attach.is_none());
    a.focus = Focus::Workspace;
    a.view = View::Files;
    press(&mut a, 'W');
    assert!(a.pending_attach.is_none());
}
#[test]
fn host_launch_does_not_offer_to_resume_same_path_container_session() {
    let (mut a, rx) = queued_app();
    let mut s:Session=serde_json::from_value(serde_json::json!({"id":"container-proof","name":"fixture","directory":"/workspace","provider":"shell","account":"tester","host":"workstation","pid":123,"started":"proof","boot_id":"boot","external":false,"socket":null})).unwrap();
    s.container = Some(container_fixture('a', true).scope());
    a.work[0].sessions = vec![s];
    a.start_at(0, "/workspace".into(), "shell".into());
    assert!(!matches!(a.dialog, Some(Dialog::SessionPicker(..))));
    assert!(rx
        .try_iter()
        .any(|t| matches!(t.op,Operation::Create(ref c) if c.directory=="/workspace")));
}
#[test]
fn real_info_response_retains_native_command_capability() {
    let (mut a, _) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(1, "/remote/folder".into()));
    a.apply(Reply { device_id: None, execution_target: None, preview:None, device: 1, op: Operation::Info, generation: a.generation,
            result: Ok(serde_json::json!({"capabilities": ["shell", "tmux", "native-command-v1", "unrecognized"]})) });
    assert_eq!(a.provider_choices(1), vec!["shell"]);
    assert_eq!(a.providers[&1].0, vec!["native-command-v1"]);
    press(&mut a, ':');
    assert!(a.input == Some(Input::Palette) && a.palette_run_mode() && a.text == "run: ");
    assert_eq!(a.command_target, Some((1, "/remote/folder".into())));
}
#[test]
fn command_cancel_and_unsupported_remote_never_dispatch() {
    let (mut a, _) = queued_app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/files".into()));
    press(&mut a, ':');
    press(&mut a, 'n');
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.pending_command.is_none() && a.command_target.is_none());
    a.browser = Some(Browser::new(1, "/remote".into()));
    a.providers.remove(&1);
    press(&mut a, ':');
    assert!(a.input.is_none() && a.pending_command.is_none());
    assert!(a.notice.contains("Checking"));
    a.providers
        .insert(1, (vec!["native-command-v1".into()], transport::now()));
    press(&mut a, ':');
    assert!(a.input == Some(Input::Palette) && a.palette_run_mode() && a.text == "run: ");
}
#[test]
fn new_session_from_all_explicitly_selects_execution_provider_directory() {
    let (mut a, rx) = queued_app();
    assert!(a.action_enabled(Action::New));
    assert_eq!(
        ACTIONS
            .iter()
            .filter(|(_, label)| label.starts_with("Files"))
            .count(),
        1
    );
    a.execute(Action::New);
    assert!(matches!(a.dialog, Some(Dialog::Device(ChooseDevice::New))));
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::Provider(1, None))));
    a.dialog_selected = 2;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().device, 1);
    assert_eq!(a.launch_provider.as_deref(), Some("codex"));
    let sessions = rx.try_recv().unwrap();
    assert!(matches!(sessions.op, Operation::Sessions));
    let list = rx.try_recv().unwrap();
    assert!(matches!(list.op, Operation::List { .. }));
    a.browser.as_mut().unwrap().path = "/projects/test".into();
    press(&mut a, '!');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::SessionChooser(..))));
    press(&mut a, 'x');
    assert!(matches!(a.dialog, Some(Dialog::Permissions(..))));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let task = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Create(_)))
        .unwrap();
    assert_eq!(task.device, 1);
    let Operation::Create(spec) = task.op else {
        panic!("expected create")
    };
    assert_eq!(spec.provider, "codex");
    assert_eq!(spec.directory, "/projects/test");
}
#[test]
fn agent_permissions_are_per_launch_cancelable_and_yolo_dispatches_distinct_operation() {
    let (mut a, rx) = queued_app();
    for provider in ["codex", "claude"] {
        a.create_at(0, "/folder".into(), provider.into());
        assert!(matches!(a.dialog, Some(Dialog::Permissions(..))));
        assert_eq!(a.dialog_selected, 0);
        a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(rx.try_recv().is_err());
        a.create_at(0, "/folder".into(), provider.into());
        a.dialog_selected = 1;
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            matches!(rx.try_recv().unwrap().op, Operation::CreateYolo(c) if c.provider == provider && c.directory == "/folder")
        );
        a.creating = false;
        // The chooser preselects the mode last used for this agent on this device.
        a.create_at(0, "/folder".into(), provider.into());
        assert_eq!(a.dialog_selected, 1);
        a.dialog_selected = 0;
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(rx.try_recv().unwrap().op, Operation::Create(_)));
        a.creating = false;
    }
}
#[test]
fn permission_dialog_render_sizes_and_old_helper_refusal() {
    let (mut a, rx) = queued_app();
    for (width, height) in [(48, 24), (80, 24), (120, 40)] {
        a.create_at(1, "/robot/networking".into(), "codex".into());
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| render(f, &a)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(text.contains("Default") && text.contains("YOLO"));
        assert!(text.contains("sandbox"));
        if let Some(directory) = std::env::var_os("CX_PERMISSIONS_CAPTURE_DIR") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            let buffer = terminal.backend().buffer();
            let rows = buffer
                .content
                .chunks(usize::from(width))
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            std::fs::write(directory.join(format!("{width}x{height}.txt")), rows).unwrap();
        }
    }
    a.providers
        .insert(1, (vec!["codex".into()], transport::now()));
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(a.dialog, Some(Dialog::Permissions(..))));
    assert!(!rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::CreateYolo(_))));
    a.providers.insert(
        1,
        (
            vec!["codex".into(), "session-yolo-v1".into()],
            transport::now(),
        ),
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::CreateYolo(_)
    ));
}
#[test]
fn agent_stop_confirms_exact_provider_and_refuses_old_helper() {
    let (mut a, rx) = queued_app();
    let mut session = disposable_shell();
    session.provider = "claude".into();
    a.work[1].sessions.push(session);
    a.open_device(1);
    a.providers
        .insert(1, (vec!["stop-session-v1".into()], transport::now()));
    bksp(&mut a);
    assert!(a.stop_armed.is_none(), "an old helper cannot stop an agent");
    let _ = rx.try_iter().collect::<Vec<_>>();
    a.providers
        .insert(1, (vec!["stop-agent-session-v1".into()], transport::now()));
    bksp(&mut a);
    assert!(a.stop_armed.is_some());
    bksp(&mut a);
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::StopAgentSession {provider, ..} if provider == "claude")
    );
}
#[test]
fn matching_live_session_offers_reuse_and_explicit_new() {
    let (mut a, rx) = queued_app();
    let session: Session=serde_json::from_value(serde_json::json!({"id":"same","name":"existing","directory":"/project","provider":"codex","account":"bob","host":"laptop","pid":1,"started":"x","boot_id":"boot","external":false,"socket":null})).unwrap();
    a.work[1].sessions.push(session);
    a.start_at(1, "/project".into(), "codex".into());
    assert!(matches!(a.dialog, Some(Dialog::SessionPicker(..))));
    assert!(a.pending_attach.is_none());
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.pending_attach.is_none());
    for task in rx.try_iter() {
        assert!(matches!(task.op, Operation::Sessions));
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            preview: None,
            device: task.device,
            op: task.op,
            generation: task.generation,
            result: Ok(serde_json::to_value(&a.work[1].sessions).unwrap()),
        });
    }
    assert_eq!(a.pending_attach.take().unwrap().1.id, "same");
    assert!(rx.try_recv().is_err());
    a.start_at(1, "/project".into(), "codex".into());
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        a.dialog,
        Some(Dialog::Permissions(_, _, _, false, _))
    ));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let Operation::Create(fresh) = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::Create(_)))
        .unwrap()
        .op
    else {
        panic!("expected fresh create")
    };
    assert!(!fresh.resume);
}
fn destination_transfer_fixture() -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = queued_app();
    a.view = View::Files;
    a.focus = Focus::Workspace;
    let mut source = Browser::new(1, "/source".into());
    source.loading = false;
    source.entries.push(Entry {
        name: "sample.txt".into(),
        path: "/source/sample.txt".into(),
        kind: "file".into(),
        size: 12,
        identity: None,
        hidden: false,
        rename_name: None,
        modified: None,
        mode: None,
        target_kind: None,
    });
    a.browser = Some(source);
    a.execute(Action::Copy);
    a.other_browser = a.browser.take();
    let mut destination = Browser::new(0, "/receive".into());
    destination.loading = false;
    destination.entries.push(Entry {
        name: "nested".into(),
        path: "/receive/nested".into(),
        kind: "directory".into(),
        size: 0,
        identity: None,
        hidden: false,
        rename_name: None,
        modified: None,
        mode: None,
        target_kind: None,
    });
    a.browser = Some(destination);
    a.destination_active = true;
    (a, rx)
}
#[test]
fn destination_enter_transfers_displayed_folder_once_and_releases_on_failure() {
    let (mut a, rx) = destination_transfer_fixture();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let task = rx.try_recv().unwrap();
    let Operation::Transfer(spec) = &task.op else {
        panic!("expected transfer")
    };
    assert_eq!(spec.destination_path, "/receive");
    assert_eq!(a.browser.as_ref().unwrap().path, "/receive");
    assert_eq!(a.active_transfer_keys().len(), 1);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err(), "double Enter must not submit again");
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: task.device,
        generation: task.generation,
        op: task.op,
        result: Err(anyhow::anyhow!("fixture failure")),
    });
    assert!(a.active_transfer_keys().is_empty());
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(rx.try_recv().unwrap().op, Operation::Transfer(_)));
}
#[test]
fn destination_navigation_and_non_destination_enter_keep_their_meaning() {
    let (mut a, rx) = destination_transfer_fixture();
    a.key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().path, "/receive/nested");
    assert!(!matches!(rx.try_recv().unwrap().op, Operation::Transfer(_)));
    while rx.try_recv().is_ok() {}
    a.browser.as_mut().unwrap().loading = true;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err());
    a.destination_active = false;
    a.browser.as_mut().unwrap().loading = false;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.pending_transfers.is_empty());
}

#[test]
fn transfer_locations_stay_independent_and_submit_real_spec() {
    let (mut a, rx) = queued_app();
    a.view = View::Files;
    let mut source = Browser::new(1, "/recordings".into());
    source.entries.push(Entry {
        name: "test.bin".into(),
        path: "/recordings/test.bin".into(),
        kind: "file".into(),
        size: 3,
        identity: None,
        hidden: false,
        rename_name: None,
        modified: None,
        mode: None,
        target_kind: None,
    });
    a.browser = Some(source);
    a.execute(Action::Copy);
    assert!(a.dialog.is_none());
    assert_eq!(a.browser.as_ref().unwrap().path, "/recordings");
    a.execute(Action::Destination);
    a.dialog_selected = 0;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.destination_active);
    assert_eq!(a.other_browser.as_ref().unwrap().device, 1);
    a.browser.as_mut().unwrap().path = "/receive".into();
    while rx.try_recv().is_ok() {}
    assert_eq!(a.conflict_policy(), "rename");
    a.execute(Action::Conflict);
    assert_eq!(a.conflict_policy(), "skip");
    a.execute(Action::Conflict);
    assert_eq!(a.conflict_policy(), "overwrite");
    a.execute(Action::Paste);
    let task = rx.try_recv().unwrap();
    assert_eq!(task.device, 0);
    let Operation::Transfer(spec) = task.op else {
        panic!("expected durable transfer")
    };
    assert_eq!(spec.source.id, "remote");
    assert_eq!(spec.destination.id, "local");
    assert_eq!(spec.source_path, "/recordings/test.bin");
    assert_eq!(spec.destination_path, "/receive");
    assert_eq!(spec.conflict, "overwrite");
    assert!(a.dialog.is_none() && a.transfer_drawer);
    a.dialog = None;
    a.focus = Focus::Workspace;
    a.cycle_focus(true);
    assert!(!a.destination_active);
    assert_eq!(a.browser.as_ref().unwrap().path, "/recordings");
    a.cycle_focus(false);
    assert!(a.destination_active);
    a.cycle_focus(false);
    assert!(!a.destination_active, "Tab alternates the two locations");
}
#[test]
fn jobs_cancel_owner_and_retry_same_idempotency_spec() {
    let (mut a, rx) = queued_app();
    let spec = crate::model::TransferSpec {
        source_container: None,
        destination_container: None,
        cut: false,
        source_identity: None,
        source: a.devices[1].clone(),
        source_path: "/data/source".into(),
        destination: a.devices[0].clone(),
        destination_path: "/destination".into(),
        conflict: "skip".into(),
        key: "test-transfer".into(),
    };
    a.submitted.insert(spec.key.clone(), spec);
    a.jobs.insert(0,serde_json::json!({"jobs":[{"key":"test-transfer","status":"running","source_host":"bob@laptop","destination_host":"tester@workstation","route":"direct on laptop","bytes":2,"total":10}]}));
    a.dialog = Some(Dialog::Jobs);
    a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    let task = rx.try_recv().unwrap();
    assert_eq!(task.device, 0);
    assert!(matches!(task.op,Operation::TransferCancel { key } if key=="test-transfer"));
    a.jobs.get_mut(&0).unwrap()["jobs"][0]["status"] = serde_json::json!("failed");
    a.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    let Operation::TransferRetry { key } = rx.try_recv().unwrap().op else {
        panic!("real retry operation required")
    };
    assert_eq!(key, "test-transfer");
}
#[test]
fn reverse_tab_cycles_focus_and_leaves_search() {
    // A transfer's two locations reverse with Shift+Tab, leaving a search.
    let (mut a, _rx) = file_app();
    a.other_browser = Some(Browser::new(1, "/destination".into()));
    a.input = Some(Input::Search);
    a.text = "abc".into();
    a.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert!(a.input.is_none());
    assert!(a.destination_active);
    assert_eq!(a.browser.as_ref().unwrap().path, "/destination");
}
#[test]
fn horizontal_folder_keys_enter_and_leave_without_previewing_files() {
    for (forward, backward) in [
        (KeyCode::Right, KeyCode::Left),
        (KeyCode::Char('l'), KeyCode::Char('h')),
    ] {
        let mut a = app();
        a.view = View::Files;
        a.focus = Focus::Workspace;
        a.browser = Some(Browser::new(0, "/fixture".into()));
        a.browser.as_mut().unwrap().entries = vec![Entry {
            name: "child".into(),
            path: "/fixture/child".into(),
            kind: "directory".into(),
            size: 0,
            identity: None,
            hidden: false,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        }]
        .into();
        a.key(KeyEvent::new(forward, KeyModifiers::NONE));
        assert_eq!(a.browser.as_ref().unwrap().path, "/fixture/child");
        a.browser.as_mut().unwrap().parent = Some("/fixture".into());
        a.key(KeyEvent::new(backward, KeyModifiers::NONE));
        assert_eq!(a.browser.as_ref().unwrap().path, "/fixture");
        a.browser.as_mut().unwrap().entries[0].kind = "file".into();
        let generation = a.generation;
        a.key(KeyEvent::new(forward, KeyModifiers::NONE));
        assert_eq!(a.generation, generation);
        assert!(a.browser.as_ref().unwrap().preview.is_none());
    }
}
#[test]
fn clipped_directory_find_has_a_distinct_noncolor_modifier() {
    let (mut a, _tasks) = file_app();
    a.focus = Focus::Workspace;
    let b = a.browser.as_mut().unwrap();
    b.search = "needle".into();
    b.entries.truncate(1);
    let matching = b.entries[0].clone();
    b.entries[0].name = "ordinary".into();
    b.entries[0].kind = "directory".into();
    let mut matching = matching;
    matching.name = format!("visible-{}-needle", "élong".repeat(30));
    matching.kind = "directory".into();
    b.entries.push(matching);
    b.selected = 0;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| render(frame, &a)).unwrap();
    let buffer = terminal.backend().buffer();
    let found = (0..24).any(|y| {
        (0..72).any(|x| {
            (0..8)
                .map(|i| buffer[(x + i, y)].symbol())
                .collect::<String>()
                == "visible-"
                && (0..8).all(|i| buffer[(x + i, y)].modifier.contains(Modifier::UNDERLINED))
        })
    });
    assert!(
        found,
        "clipped directory match must remain visibly distinct without color"
    );
}

#[test]
fn long_unicode_file_find_keeps_visible_match_positions() {
    let (mut a, _tasks) = file_app();
    a.focus = Focus::Workspace;
    let b = a.browser.as_mut().unwrap();
    b.search = "needle".into();
    b.entries.truncate(1);
    b.entries[0].name = format!("needle-{}-終.txt", "élong".repeat(30));
    b.selected = 0;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| render(frame, &a)).unwrap();
    let buffer = terminal.backend().buffer();
    let found = (0..24).any(|y| {
        (0..74).any(|x| {
            (0..6)
                .map(|i| buffer[(x + i, y)].symbol())
                .collect::<String>()
                == "needle"
                && (0..6).all(|i| buffer[(x + i, y)].modifier.contains(Modifier::UNDERLINED))
        })
    });
    assert!(
        found,
        "visible filename match lost its highlight after clipping"
    );
}

#[test]
fn file_find_highlights_without_filtering_and_wraps_between_files() {
    let (mut a, _tasks) = file_app();
    a.focus = Focus::Workspace;
    let b = a.browser.as_mut().unwrap();
    b.entries = ["alpha-alpha.txt", "other.txt", "a-long-pha.txt", ".alpha"]
        .iter()
        .enumerate()
        .map(|(i, name)| Entry {
            name: (*name).into(),
            path: format!("/fixture/{i}"),
            kind: "file".into(),
            size: 0,
            identity: None,
            hidden: name.starts_with('.'),
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        })
        .collect();
    b.marked.insert("/fixture/1".into());
    let before: Vec<_> = a.visible_entries().iter().map(|e| e.path.clone()).collect();
    a.key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    for c in "alpha".chars() {
        a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(
        a.visible_entries()
            .iter()
            .map(|e| e.path.clone())
            .collect::<Vec<_>>(),
        before
    );
    let matches = |a: &App| browser_matches(a.browser.as_ref().unwrap()).len();
    assert_eq!(matches(&a), 2);
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|frame| render(frame, &a)).unwrap();
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .filter(|cell| cell.modifier.contains(Modifier::UNDERLINED))
            .count()
            >= 10
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.input.is_none());
    assert!(a.browser.as_ref().unwrap().preview.is_none());
    for (key, expected) in [('n', 2), ('n', 0), ('N', 2), ('N', 0)] {
        a.key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        assert_eq!(a.browser.as_ref().unwrap().selected, expected);
        assert!(!a.creating);
    }
    a.browser.as_mut().unwrap().search = "missing".into();
    a.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert_eq!(a.visible_entries().len(), 3);
    assert_eq!(a.browser.as_ref().unwrap().selected, 0);
    assert!(a.browser.as_ref().unwrap().marked.contains("/fixture/1"));
    a.browser.as_mut().unwrap().filter = "other".into();
    assert_eq!(a.visible_entries().len(), 1);
    a.browser.as_mut().unwrap().filter.clear();
    assert_eq!(matches(&a), 0);
    a.browser.as_mut().unwrap().search = "alpha".into();
    assert_eq!(matches(&a), 2);
    // The same cached query: showing hidden rows invalidates it.
    a.browser.as_mut().unwrap().show_hidden = true;
    assert_eq!(matches(&a), 3);
}

#[test]
fn fuzzy_search_is_live_and_selection_survives_arrow_keys() {
    let mut a = app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/fixture".into()));
    a.browser.as_mut().unwrap().entries = vec![
        Entry {
            name: "recording-first.bin".into(),
            path: "/fixture/a".into(),
            kind: "file".into(),
            size: 0,
            identity: None,
            hidden: false,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        },
        Entry {
            name: "recording-second.bin".into(),
            path: "/fixture/b".into(),
            kind: "file".into(),
            size: 0,
            identity: None,
            hidden: false,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        },
        Entry {
            name: "other".into(),
            path: "/fixture/c".into(),
            kind: "file".into(),
            size: 0,
            identity: None,
            hidden: false,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        },
    ]
    .into();
    a.key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    for c in "rcb".chars() {
        a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(a.visible_entries().len(), 3);
    assert_eq!(a.browser.as_ref().unwrap().search, "rcb");
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| render(f, &a)).unwrap();
    let bottom = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    // yazi's find box (top centre).
    assert!(bottom.contains("Find next:"));
    assert!(bottom.contains("rcb"));
}
#[test]
fn ctrl_c_exits_from_every_modal() {
    for input in [
        None,
        Some(Input::Search),
        Some(Input::Palette),
        Some(Input::Add),
        Some(Input::Mkdir),
    ] {
        let mut a = app();
        a.input = input;
        a.help = true;
        a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(a.quit);
    }
}
#[test]
fn printable_navigation_is_text_in_inputs() {
    let mut a = app();
    a.input = Some(Input::Search);
    for c in "hjkl?q/".chars() {
        a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(a.text, "hjkl?q/");
    assert!(!a.quit);
    assert!(!a.help);
}
#[test]
fn enter_file_previews_never_launches() {
    let mut a = app();
    a.view = View::Files;
    a.browser = Some(Browser::new(0, "/tmp".into()));
    a.browser.as_mut().unwrap().entries = vec![Entry {
        name: "file".into(),
        path: "/tmp/file".into(),
        kind: "file".into(),
        size: 1,
        identity: None,
        hidden: false,
        rename_name: None,
        modified: None,
        mode: None,
        target_kind: None,
    }]
    .into();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.pending_attach.is_none());
}
#[test]
fn hostile_controls_are_not_rendered() {
    assert_eq!(safe_text("\x1b]52;secret\x07"), "�]52;secret�");
}
#[test]
fn stale_directory_reply_cannot_retarget_browser() {
    let mut a = app();
    a.browser = Some(Browser::new(0, "/new".into()));
    a.generation = 2;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::List {
            path: "/old".into(),
        },
        generation: 1,
        result: Ok(serde_json::json!({"path":"/old","entries":[]})),
    });
    assert_eq!(a.browser.unwrap().path, "/new");
}
#[test]
fn empty_session_action_respects_loading_errors_search_and_focus() {
    // A device with no sessions: Enter opens the full chooser where its keys start,
    // except while one is being created or the device failed.
    let (mut a, rx) = queued_app();
    a.devices.truncate(1);
    a.work.truncate(1);
    a.onboarding_dismissed = true;
    a.view = View::Work;
    a.device = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "~"));
    assert!(!rx.try_iter().any(|t| matches!(t.op, Operation::Create(_))));
    for state in ["error", "creating"] {
        let (mut a, rx) = queued_app();
        a.view = View::Work;
        a.device = 1;
        match state {
            "error" => a.work[0].error = Some("offline".into()),
            "creating" => a.creating = true,
            _ => unreachable!(),
        }
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(a.dialog.is_none(), "{state}");
        assert!(
            !rx.try_iter().any(|t| matches!(t.op, Operation::Create(_))),
            "{state}"
        );
    }
}
#[test]
fn selected_file_context_follows_focused_pane_and_keeps_destination() {
    // Two locations of a transfer: the crumb names the focused one's device and
    // folder; switching panes switches the context, never a stale one.
    let (mut a, _rx) = file_app();
    a.other_browser = Some(Browser::new(1, "/output".into()));
    for (switch, host, path) in [
        (false, "workstation", "/files"),
        (true, "laptop", "/output"),
    ] {
        if switch {
            a.switch_pane();
        }
        let text = capture_app(&a, 120);
        let crumb = text.lines().next().unwrap();
        assert!(crumb.contains(host) && crumb.contains(path), "{crumb}");
    }
    assert_eq!(a.other_browser.as_ref().unwrap().path, "/files");
}
#[test]
fn terminal_sizes_render_without_panic() {
    for (w, h) in [(80, 24), (120, 40), (40, 15), (25, 8)] {
        let a = app();
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| render(f, &a)).unwrap();
        let content = t
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(content.contains("cx"));
    }
}
#[test]
fn opaque_parent_and_browser_state_are_preserved() {
    let mut a = app();
    a.open_browser(0, "/recordings".into());
    let b = a.browser.as_mut().unwrap();
    b.selected = 7;
    b.search = "robot".into();
    b.parent = Some("cx-bytes:Lw==".into());
    a.open_browser(0, "/other".into());
    a.open_browser(0, "/recordings".into());
    assert_eq!(a.browser.as_ref().unwrap().selected, 7);
    assert_eq!(a.browser.as_ref().unwrap().search, "robot");
    a.parent_directory();
    assert_eq!(a.browser.as_ref().unwrap().path, "cx-bytes:Lw==");
}
#[test]
fn bounded_queue_never_blocks_or_leaves_checking() {
    let (tx, _rx) = mpsc::sync_channel(1);
    let mut a = app();
    a.tx = tx;
    assert!(a.send(0, Operation::Info));
    a.refresh_work();
    assert!(!a.work[0].loading);
    assert!(a.notice.contains("busy"));
}
#[test]
fn labels_cannot_spoof_rows_or_direction() {
    assert_eq!(safe_label("name\n\t\u{202e}abc"), "name���abc");
}
#[test]
fn maximum_png_preview_is_visible() {
    use base64::Engine;
    let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        1280,
        960,
        image::Rgba([220, 30, 20, 255]),
    ));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let value = serde_json::json!({"kind":"image", "title":"PNG",
            "image":{"width":1280,"height":960,"png":base64::engine::general_purpose::STANDARD.encode(png.into_inner())}});
    assert!(
        RichPreview::from_value(&value).raster.is_some(),
        "valid maximum-size preview disappeared"
    );
}
#[test]
fn preview_loading_does_not_search_placeholder() {
    let (mut a, _rx) = file_app();
    a.focus = Focus::Workspace;
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("Loading preview…".into());
    b.preview_pending_page = Some(1);
    press(&mut a, '/');
    assert!(a.input.is_none());
    assert!(a.notice.contains("loading"));
    assert!(a.browser.as_ref().unwrap().preview_find.query.is_empty());
    a.browser.as_mut().unwrap().preview_pending_page = None;
    press(&mut a, '/');
    assert!(a.input == Some(Input::PreviewSearch));
}
#[test]
fn preview_search_owns_keys_and_preserves_browser_state() {
    let (mut a, rx) = file_app();
    a.focus = Focus::Workspace;
    let b = a.browser.as_mut().unwrap();
    b.search = "alpha".into();
    b.preview = Some("opening\nneedle needle\nlast n e e d l e".into());
    let _ = capture_app(&a, 80);
    press(&mut a, '/');
    for c in "needle".chars() {
        press(&mut a, c);
    }
    let b = a.browser.as_ref().unwrap();
    assert_eq!(b.preview_find.matches.len(), 3);
    assert_eq!(b.search, "alpha");
    assert!(capture_app(&a, 80).contains("Search"));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().preview.is_some());
    press(&mut a, 'n');
    assert_eq!(a.browser.as_ref().unwrap().preview_find.selected, 1);
    press(&mut a, 'n');
    press(&mut a, 'n');
    assert_eq!(a.browser.as_ref().unwrap().preview_find.selected, 0);
    press(&mut a, 'N');
    assert_eq!(a.browser.as_ref().unwrap().preview_find.selected, 2);
    assert!(
        rx.try_recv().is_err(),
        "preview n must not create a session or reopen a file"
    );
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().preview.is_some());
    assert!(a.browser.as_ref().unwrap().preview_find.query.is_empty());
    // A pause: a second Esc in quick succession would go to the hub.
    a.last_esc = None;
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().preview.is_none());
    assert_eq!(a.browser.as_ref().unwrap().search, "alpha");
    assert_eq!(a.browser.as_ref().unwrap().selected, 0);
}
#[test]
fn preview_search_unicode_styles_and_missing_matches() {
    let mut lines = vec![Line::from(vec![
        Span::styled("東京 ", Style::default()),
        Span::styled("Café café", Style::default().fg(Color::Green)),
    ])];
    let matches = preview_matches(&lines, "CAFÉ");
    assert_eq!(
        matches,
        vec![(0, vec![3, 4, 5, 6]), (0, vec![8, 9, 10, 11])]
    );
    let find = PreviewFind {
        query: "CAFÉ".into(),
        matches,
        selected: 1,
        reveal: std::cell::Cell::new(false),
    };
    highlight_preview_matches(&mut lines, &find);
    assert!(lines[0]
        .spans
        .iter()
        .any(|span| span.style.add_modifier.contains(Modifier::UNDERLINED)));
    assert!(lines[0].spans.iter().all(|span| span.style.bg.is_none()));
    assert!(preview_matches(&lines, "unavailable").is_empty());
    assert!(preview_matches(&lines, "").is_empty());
    assert_eq!(
        lines[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        "東京 Café café"
    );
}
#[test]
fn preview_g_gg_clamp_wrapping_and_resize() {
    for width in [48, 80, 120] {
        let (mut a, _) = file_app();
        a.focus = Focus::Workspace;
        a.browser.as_mut().unwrap().preview = Some(
            "FIRST WRAPPED LINE\n".to_owned() + &"東京 word ".repeat(300) + "\nWRAPPED LAST LINE",
        );
        let _ = capture_app(&a, width);
        press(&mut a, 'G');
        assert!(capture_app(&a, width).contains("WRAPPED LAST LINE"));
        press(&mut a, 'j');
        assert!(capture_app(&a, width).contains("WRAPPED LAST LINE"));
        let _ = capture_app(&a, 120);
        assert!(capture_app(&a, 120).contains("WRAPPED LAST LINE"));
        press(&mut a, 'g');
        press(&mut a, 'g');
        assert_eq!(a.browser.as_ref().unwrap().preview_scroll.get(), 0);
        assert!(capture_app(&a, width).contains("FIRST WRAPPED LINE"));
    }
}
#[test]
fn preview_search_survives_refresh_and_reveals_on_resize() {
    let (mut a, _) = file_app();
    a.focus = Focus::Workspace;
    let b = a.browser.as_mut().unwrap();
    b.preview_path = Some("/files/alpha.txt".into());
    b.preview = Some("word ".repeat(350) + "needle");
    let _ = capture_app(&a, 120);
    press(&mut a, '/');
    for c in "needle".chars() {
        press(&mut a, c);
    }
    assert!(capture_app(&a, 120).contains("needle"));
    assert!(capture_app(&a, 48).contains("needle"));
    a.browser.as_mut().unwrap().preview_pending_page = Some(1);
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        op: Operation::Preview {
            path: "/files/alpha.txt".into(),
        },
        preview: None,
        result: Ok(serde_json::json!({"kind":"text","text":"new needle contents"})),
    });
    assert!(a.input == Some(Input::PreviewSearch));
    assert_eq!(a.browser.as_ref().unwrap().preview_find.query, "needle");
    assert_eq!(a.browser.as_ref().unwrap().preview_find.matches.len(), 1);
    assert!(capture_app(&a, 80).contains("new needle contents"));
}
#[test]
fn preview_g_keeps_last_lines_visible() {
    let (mut a, _) = file_app();
    a.focus = Focus::Workspace;
    a.browser.as_mut().unwrap().preview = Some(
        (0..100)
            .map(|i| format!("line {i:03}\n"))
            .collect::<String>()
            + "FINAL PREVIEW LINE",
    );
    assert!(capture_app(&a, 80).contains("line 000"));
    press(&mut a, 'G');
    assert!(
        capture_app(&a, 80).contains("FINAL PREVIEW LINE"),
        "G must reach visible content rather than a blank preview"
    );
    assert_eq!(a.browser.as_ref().unwrap().selected, 0);
}
#[test]
fn pdf_pages_coalesce_keys_and_preserve_last_page_on_failure() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.preview_path = Some("/files/book.pdf".into());
    b.preview = Some("".into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":1,"pages":3,"image":{"width":1,"height":1,"rgba":"/////w=="}}),
    ));
    a.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::PreviewPage { page: 2, .. }
    ));
    press(&mut a, 'j');
    press(&mut a, 'j');
    assert!(
        rx.try_recv().is_err(),
        "only one page render may be in flight"
    );
    assert_eq!(a.browser.as_ref().unwrap().preview_requested_page, 3);
    a.apply(Reply { device_id: None, execution_target: None,device:0,generation:a.generation,op:Operation::PreviewPage {path:"/files/book.pdf".into(),page:2},preview:None,result:Ok(serde_json::json!({"kind":"pdf","page":2,"pages":3,"text":"","image":{"width":1,"height":1,"rgba":"/////w=="}}))});
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::PreviewPage { page: 3, .. }
    ));
    assert_eq!(
        a.browser
            .as_ref()
            .unwrap()
            .preview_rich
            .as_ref()
            .unwrap()
            .page,
        1
    );
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        op: Operation::PreviewPage {
            path: "/files/book.pdf".into(),
            page: 3,
        },
        preview: None,
        result: Err(anyhow::anyhow!("renderer unavailable")),
    });
    assert_eq!(
        a.browser
            .as_ref()
            .unwrap()
            .preview_rich
            .as_ref()
            .unwrap()
            .page,
        1
    );
    assert!(a.browser.as_ref().unwrap().preview_pending_page.is_none());
    let generation = a.generation;
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation,
        op: Operation::PreviewPage {
            path: "/files/book.pdf".into(),
            page: 3,
        },
        preview: None,
        result: Ok(serde_json::json!({"kind":"pdf","page":3,"pages":3})),
    });
    assert!(a.browser.as_ref().unwrap().preview.is_none());
}
#[test]
fn key_release_does_not_advance_selection_twice() {
    let (mut a, _rx) = file_app();
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    a.key(KeyEvent::new_with_kind(
        KeyCode::Down,
        KeyModifiers::NONE,
        event::KeyEventKind::Release,
    ));
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    a.key(KeyEvent::new_with_kind(
        KeyCode::Down,
        KeyModifiers::NONE,
        event::KeyEventKind::Repeat,
    ));
    assert_eq!(a.browser.as_ref().unwrap().selected, 2);
}

#[test]
fn list_mouse_navigation_uses_panel_and_modal_ownership() {
    let (mut a, _rx) = file_app();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 8,
        modifiers: KeyModifiers::NONE,
    };
    assert!(a.mouse(wheel, Rect::new(0, 0, 80, 24)));
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    assert!(!a.mouse(MouseEvent { row: 0, ..wheel }, Rect::new(0, 0, 80, 24)));
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    assert!(!a.mouse(
        MouseEvent {
            modifiers: KeyModifiers::CONTROL,
            ..wheel
        },
        Rect::new(0, 0, 80, 24)
    ));
    a.help = true;
    assert!(a.mouse(wheel, Rect::new(0, 0, 80, 24)));
    assert_eq!(a.help_scroll, 1);
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    a.help = false;
    a.input = Some(Input::Rename);
    a.text = "name".into();
    assert!(a.mouse(wheel, Rect::new(0, 0, 80, 24)));
    assert_eq!(a.text, "name");
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
}

/// Over SSH every wheel report is a detent: two scrolls bunched in one packet both
/// move.
#[test]
fn over_ssh_bunched_wheel_reports_all_count() {
    let mut reports = WheelReports::default();
    reports.remote = true;
    let start = Instant::now();
    let down = Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 8,
        modifiers: KeyModifiers::NONE,
    });
    assert!(reports.accepts(&down, start));
    assert!(reports.accepts(&down, start + Duration::from_micros(20)));
}

#[test]
fn wheel_bursts_keep_direction_position_modifiers_and_keyboard_distinct() {
    let mut reports = WheelReports::default();
    let start = Instant::now();
    let down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 8,
        modifiers: KeyModifiers::NONE,
    };
    assert!(reports.accepts(&Event::Mouse(down), start));
    assert!(!reports.accepts(&Event::Mouse(down), start + Duration::from_micros(20)));
    let up = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        ..down
    };
    assert!(reports.accepts(&Event::Mouse(up), start + Duration::from_micros(30)));
    let other = MouseEvent { row: 9, ..up };
    assert!(reports.accepts(&Event::Mouse(other), start + Duration::from_micros(40)));
    let modified = MouseEvent {
        modifiers: KeyModifiers::SHIFT,
        ..other
    };
    assert!(reports.accepts(&Event::Mouse(modified), start + Duration::from_micros(50)));
    let key = Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert!(reports.accepts(&key, start + Duration::from_micros(60)));
    assert!(reports.accepts(&Event::Mouse(modified), start + Duration::from_micros(70)));
    assert!(reports.accepts(
        &Event::Mouse(modified),
        start + WHEEL_BURST + Duration::from_micros(70)
    ));
    // The cutoff is anchored to the accepted tick, not extended by duplicates.
    assert!(!reports.accepts(
        &Event::Mouse(modified),
        start + WHEEL_BURST + Duration::from_micros(80)
    ));
    assert!(reports.accepts(
        &Event::Mouse(modified),
        start + 2 * WHEEL_BURST + Duration::from_micros(70)
    ));
}

#[test]
fn physical_wheel_trace_selects_one_adjacent_row_per_tick_in_both_lists() {
    // User capture: ten physical down ticks produced sixteen reports.
    let milliseconds = [
        2259.40, 3031.42, 3031.44, 3675.38, 3675.39, 4445.36, 5156.38, 5156.40, 5878.41, 5878.42,
        6620.37, 7374.35, 7374.36, 7993.32, 7993.32, 8694.36,
    ];
    for view in [View::Files, View::Work] {
        let (mut a, _rx) = file_app();
        if view == View::Files {
            let template = a.browser.as_ref().unwrap().entries[0].clone();
            a.browser.as_mut().unwrap().entries = (0..24)
                .map(|i| {
                    let mut entry = template.clone();
                    entry.name = format!("file{i:02}");
                    entry.path = format!("/files/file{i:02}");
                    entry
                })
                .collect();
        } else {
            a.view = View::Work;
            a.work[0].sessions = (0..24)
                .map(|i| {
                    let mut session = disposable_shell();
                    session.id = format!("wheel-{i:02}");
                    session.name = session.id.clone();
                    session
                })
                .collect();
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| render(f, &a)).unwrap();
        let mut reports = WheelReports::default();
        let start = Instant::now();
        let wheel = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 40,
            row: 8,
            modifiers: KeyModifiers::NONE,
        };
        for ms in milliseconds {
            if reports.accepts(
                &Event::Mouse(wheel),
                start + Duration::from_secs_f64(ms / 1000.0),
            ) {
                a.mouse(wheel, Rect::new(0, 0, 80, 24));
            }
        }
        let selected = if view == View::Files {
            a.browser.as_ref().unwrap().selected
        } else {
            a.selected
        };
        assert_eq!(selected, 10, "ten physical ticks must move ten rows");
        let up_ms = [
            9492.34, 10121.33, 10706.35, 10706.36, 11295.31, 11936.35, 11936.36, 12548.32,
            12548.33, 13222.01, 14015.34, 14015.36, 14672.30, 14672.32, 14715.27, 14715.29,
        ];
        for ms in up_ms {
            let up = MouseEvent {
                kind: MouseEventKind::ScrollUp,
                ..wheel
            };
            if reports.accepts(
                &Event::Mouse(up),
                start + Duration::from_secs_f64(ms / 1000.0),
            ) {
                a.mouse(up, Rect::new(0, 0, 80, 24));
            }
        }
        let selected = if view == View::Files {
            a.browser.as_ref().unwrap().selected
        } else {
            a.selected
        };
        assert_eq!(
            selected, 0,
            "ten physical up ticks, including 43 ms apart, must return to the first row"
        );
    }
}

#[test]
fn file_search_wheel_moves_adjacent_rows_without_jumping_matches() {
    let (mut a, _rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.entries[2].name = "zalpha.txt".into();
    b.search = "alpha".into();
    a.input = Some(Input::Search);
    a.text = "alpha".into();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 8,
        modifiers: KeyModifiers::NONE,
    };
    assert!(a.mouse(wheel, Rect::new(0, 0, 80, 24)));
    assert_eq!(
        a.browser.as_ref().unwrap().selected,
        1,
        "one wheel tick must select beta, even between search matches"
    );
    assert_eq!(a.text, "alpha");
    assert!(a.input == Some(Input::Search));
    assert_eq!(a.browser.as_ref().unwrap().search, "alpha");
    assert!(a.mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            ..wheel
        },
        Rect::new(0, 0, 80, 24)
    ));
    assert_eq!(a.browser.as_ref().unwrap().selected, 0);
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(
        a.browser.as_ref().unwrap().selected,
        2,
        "search keyboard navigation still selects the next match"
    );
}

#[test]
fn confirmation_wheel_does_not_arm_delete_or_navigate_files() {
    let (mut a, rx) = file_app();
    a.execute(Action::Delete);
    assert_eq!(a.dialog_selected, 0);
    assert!(a.mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 40,
            row: 10,
            modifiers: KeyModifiers::NONE
        },
        Rect::new(0, 0, 80, 24)
    ));
    assert_eq!(a.dialog_selected, 0);
    assert_eq!(a.browser.as_ref().unwrap().selected, 0);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.dialog.is_none());
    assert!(
        rx.try_recv().is_err(),
        "wheel plus Enter must retain default Cancel"
    );
}

#[test]
fn fullscreen_pdf_from_two_locations_has_mouse_target() {
    let (mut a, rx) = file_app();
    a.other_browser = Some(Browser::new(1, "/destination".into()));
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("".into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":1,"pages":3,"image":{"width":1,"height":1,"rgba":"/////w=="}}),
    ));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    assert!(a.mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 40,
            row: 10,
            modifiers: KeyModifiers::NONE
        },
        Rect::new(0, 0, 80, 24)
    ));
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::PreviewPage { page: 2, .. }
    ));
}

#[test]
fn preview_click_focus_and_wheel_keep_file_selection() {
    let (mut a, _rx) = file_app();
    a.browser.as_mut().unwrap().preview = Some((0..100).map(|i| format!("line {i}\n")).collect());
    capture_app(&a, 80);
    let selected = a.browser.as_ref().unwrap().selected;
    a.focus = Focus::Workspace;
    let mut mouse = MouseEvent {
        kind: MouseEventKind::Down(event::MouseButton::Left),
        column: 40,
        row: 10,
        modifiers: KeyModifiers::NONE,
    };
    assert!(a.mouse(mouse, Rect::new(0, 0, 80, 24)));
    assert!(a.focus == Focus::Workspace);
    mouse.kind = MouseEventKind::ScrollDown;
    assert!(a.mouse(mouse, Rect::new(0, 0, 80, 24)));
    assert_eq!(a.browser.as_ref().unwrap().preview_scroll.get(), 1);
    assert_eq!(a.browser.as_ref().unwrap().selected, selected);
    a.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().preview_scroll.get() > 1);
}

#[test]
fn pending_pdf_keeps_full_workspace_panel() {
    let (mut a, _rx) = file_app();
    a.other_browser = Some(Browser::new(1, "/destination".into()));
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("PDF".into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":1,"pages":3,"image":{"width":1,"height":1,"rgba":"/////w=="}}),
    ));
    let before = capture_app(&a, 80);
    a.browser.as_mut().unwrap().preview_pending_page = Some(2);
    let pending = capture_app(&a, 80);
    assert!(!before.contains("NORMAL"));
    assert!(!pending.contains("NORMAL"), "{pending}");
    assert!(pending.contains("page 2"));
}

#[test]
fn pending_pdf_page_down_remains_single_page() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("PDF".into());
    b.preview_path = Some("/book.pdf".into());
    b.preview_requested_page = 2;
    b.preview_pending_page = Some(2);
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":1,"pages":12,"image":{"width":1,"height":1,"rgba":"/////w=="}}),
    ));
    a.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().preview_requested_page, 3);
    assert!(rx.try_recv().is_err());
}

#[test]
fn pdf_mouse_wheel_is_scoped_to_preview() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("".into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":1,"pages":3,"image":{"width":1,"height":1,"rgba":"/////w=="}}),
    ));
    let _ = capture_app(&a, 80);
    let mut event = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 1,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert!(!a.preview_mouse(event, Rect::new(0, 0, 80, 24)));
    assert!(rx.try_recv().is_err());
    event.column = 40;
    event.row = 10;
    assert!(a.preview_mouse(event, Rect::new(0, 0, 80, 24)));
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::PreviewPage { page: 2, .. }
    ));
    a.help = true;
    assert!(!a.preview_mouse(event, Rect::new(0, 0, 80, 24)));
}
#[test]
fn host_update_reloads_metadata_and_preview_without_replaying_work() {
    let (mut a, rx) = file_app();
    let mut b = Browser::new(1, "/remote".into());
    b.preview = Some("".into());
    b.preview_path = Some("/remote/book.pdf".into());
    b.preview_requested_page = 2;
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":2,"pages":3}),
    ));
    a.browser = Some(b);
    a.host_updated(transport::HostUpdate {
        target: "laptop".into(),
        version: "0.1.10".into(),
    });
    let tasks = rx.try_iter().collect::<Vec<_>>();
    assert!(tasks.iter().all(|t| t.device == 1));
    assert!(tasks.iter().any(|t| matches!(t.op, Operation::Info)));
    assert!(tasks
        .iter()
        .any(|t| matches!(t.op, Operation::PreviewPage { page: 2, .. })));
    assert!(tasks.iter().all(|t| matches!(
        t.op,
        Operation::Info
            | Operation::Sessions
            | Operation::TransferJobs
            | Operation::PreviewPage { .. }
    )));
    assert_eq!(a.browser.as_ref().unwrap().path, "/remote");
    assert!(a.pending_attach.is_none() && !a.creating);
}
#[test]
fn old_helper_page_check_does_not_loop() {
    let (mut a, rx) = file_app();
    a.browser = Some(Browser::new(1, "/remote".into()));
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("".into());
    b.preview_requested_page = 2;
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","page":1}),
    ));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        op: Operation::Info,
        preview: None,
        result: Ok(serde_json::json!({"version":"0.1.9","capabilities":["codex"]})),
    });
    assert!(
        rx.try_recv().is_err(),
        "unsupported page capability must not create an Info retry loop"
    );
}
#[test]
fn pdf_scroll_requests_the_next_page() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.preview = Some("PDF".into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"pdf","title":"PDF · page 1","page":1,"pages":3}),
    ));
    a.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert!(
        rx.try_iter()
            .any(|t| matches!(t.op, Operation::PreviewPage { page: 2, .. })),
        "PDF scrolling never requests another page"
    );
}
#[test]
fn half_block_fallback_averages_instead_of_sampling() {
    // A black/white 1-pixel checkerboard at a quarter size is even grey, not speckle.
    let (w, h) = (8usize, 8usize);
    let mut bytes = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            bytes.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let lines = raster_lines(w, h, &bytes, Rect::new(0, 0, 4, 2));
    for span in lines.iter().flat_map(|l| &l.spans) {
        assert_eq!(span.style.fg, Some(Color::Rgb(127, 127, 127)), "{span:?}");
        assert_eq!(span.style.bg, Some(Color::Rgb(127, 127, 127)), "{span:?}");
    }
}
#[test]
fn rich_preview_rejects_bad_images_and_keeps_transparent_pixels_default() {
    use base64::Engine;
    let valid = serde_json::json!({"kind":"image","title":"PNG 2x2", "image":{"width":2,"height":2,"rgba":base64::engine::general_purpose::STANDARD.encode([255u8,0,0,255,0,0,0,0,0,255,0,255,0,0,255,255])}});
    let rich = RichPreview::from_value(&valid);
    let (w, h, bytes) = rich.raster.unwrap();
    let lines = raster_lines(w, h, &bytes, Rect::new(0, 0, 2, 1));
    assert_eq!(lines[0].spans[0].style.fg, Some(Color::Rgb(255, 0, 0)));
    assert_eq!(lines[0].spans[0].style.bg, Some(Color::Rgb(0, 255, 0)));
    assert_eq!(lines[0].spans[1].content, "▄");
    assert_eq!(lines[0].spans[1].style.bg, None);
    for image in [
        serde_json::json!({"width":0,"height":1,"rgba":""}),
        serde_json::json!({"width":161,"height":1,"rgba":""}),
        serde_json::json!({"width":1,"height":1,"rgba":"bad"}),
        serde_json::json!({"width":1,"height":1,"rgba":"AA=="}),
    ] {
        assert!(RichPreview::from_value(&serde_json::json!({"image":image}))
            .raster
            .is_none());
    }
    assert!(raster_lines(w, h, &bytes, Rect::new(0, 0, 0, 0)).is_empty());
}
#[test]
fn markdown_table_search_clamps_stored_selection_after_resize() {
    let (mut a, _tasks) = file_app();
    let source = "| Key | Note |\n| --- | --- |\n| Key | A |\n| Key | B |";
    let b = a.browser.as_mut().unwrap();
    b.preview = Some(source.into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown", "text":source}),
    ));
    b.preview_viewport.set((8, 20));
    b.preview_find.query = "Key".into();
    b.preview_find.matches = preview_matches(&preview_display_lines(b, source), "Key");
    assert_eq!(b.preview_find.matches.len(), 5);
    b.preview_find.selected = 4;
    b.preview_viewport.set((80, 20));
    a.next_preview_match(1);
    assert_eq!(a.browser.as_ref().unwrap().preview_find.matches.len(), 3);
    assert_eq!(a.browser.as_ref().unwrap().preview_find.selected, 0);
    a.browser.as_mut().unwrap().preview_find.selected = 4;
    a.next_preview_match(-1);
    assert_eq!(a.browser.as_ref().unwrap().preview_find.selected, 1);
}

#[test]
fn table_body_stops_before_a_pipe_in_a_code_fence() {
    let (mut a, _tasks) = file_app();
    let source = "| A | B |\n| --- | --- |\n```python | extra\n| literal | value |\n```";
    let b = a.browser.as_mut().unwrap();
    b.preview = Some(source.into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown", "text":source}),
    ));
    b.preview_viewport.set((80, 20));
    let lines = preview_display_lines(b, source);
    let opening = lines[2]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    let code = lines[3]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    assert!(opening.contains("python") && !opening.contains("```"));
    assert!(code.contains("| literal | value |"));
}

#[test]
fn markdown_table_cells_keep_inline_emphasis_and_width() {
    let (mut a, _tasks) = file_app();
    let source = "| Name | Note |\n| --- | --- |\n| _italic_ | `a|b` |";
    let b = a.browser.as_mut().unwrap();
    b.preview = Some(source.into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown", "text":source}),
    ));
    b.preview_viewport.set((80, 20));
    let lines = preview_display_lines(b, source);
    assert!(lines[2]
        .spans
        .iter()
        .any(|s| s.content == "italic" && s.style.add_modifier.contains(Modifier::ITALIC)));
    let text = lines[2]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    assert!(text.contains("a|b") && !text.contains('`') && !text.contains('_'));
    b.preview_viewport.set((8, 20));
    let narrow = preview_display_lines(b, source);
    assert!(narrow[2]
        .spans
        .iter()
        .any(|s| s.content == "italic" && s.style.add_modifier.contains(Modifier::ITALIC)));
}

#[test]
fn markdown_tables_resize_and_code_blocks_remain_literal() {
    let (mut a, _tasks) = file_app();
    let source = "| Device | Count |\n| :--- | ---: |\n| workstation | 42 |\n\n~~~python\nprint(\"hello\")\n| not | a table |\n| --- | --- |\n~~~";
    let b = a.browser.as_mut().unwrap();
    b.preview = Some(source.into());
    b.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"markdown", "text":source}),
    ));
    b.preview_viewport.set((80, 20));
    let wide = preview_display_lines(b, source);
    assert_eq!(wide.len(), source.lines().count());
    let rendered = wide
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    assert!(!rendered[0].starts_with('|'));
    assert!(rendered[0].contains("Device") && rendered[2].contains("42"));
    assert!(rendered[4].contains("python") && !rendered[4].contains("~~~"));
    assert!(rendered[6].contains("| not | a table |"));
    b.preview_viewport.set((12, 20));
    let narrow = preview_display_lines(b, source);
    let row = narrow[2]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    assert!(row.contains("Device: workstation") && row.contains("Count: 42"));
    assert_eq!(narrow.len(), wide.len());
    b.preview_find.query = "42".into();
    b.preview_find.matches = preview_matches(&narrow, "42");
    b.preview_viewport.set((80, 20));
    a.next_preview_match(1);
    assert_eq!(a.browser.as_ref().unwrap().preview_find.matches.len(), 1);
    assert_eq!(a.browser.as_ref().unwrap().preview_find.matches[0].0, 2);
}

#[test]
fn markdown_underscore_emphasis_preserves_identifiers_and_code() {
    let lines = preview_lines("_italic words_ and __strong words__\nfile_name_here and `_literal_`\n\\_escaped_ and _ unmatched\n_élégant_", "markdown");
    assert!(lines[0]
        .spans
        .iter()
        .any(|s| s.content == "italic words" && s.style.add_modifier.contains(Modifier::ITALIC)));
    assert!(lines[0]
        .spans
        .iter()
        .any(|s| s.content == "strong words" && s.style.add_modifier.contains(Modifier::BOLD)));
    assert_eq!(
        lines[1]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        "file_name_here and _literal_"
    );
    assert!(!lines[1]
        .spans
        .iter()
        .any(|s| s.style.add_modifier.contains(Modifier::ITALIC)));
    assert!(!lines[2]
        .spans
        .iter()
        .any(|s| s.style.add_modifier.contains(Modifier::ITALIC)));
    assert!(lines[3]
        .spans
        .iter()
        .any(|s| s.content == "élégant" && s.style.add_modifier.contains(Modifier::ITALIC)));
}

#[test]
fn markdown_preview_styles_without_controls_or_active_content() {
    let lines=preview_lines("# Heading\n- **strong** and `code`\n```rust\nfn main() {}\n```\n<img src='https://example.test'>\n\x1b[31m", "markdown");
    assert!(lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert!(lines[1]
        .spans
        .iter()
        .any(|s| s.content == "strong" && s.style.add_modifier.contains(Modifier::BOLD)));
    let rendered = lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .map(|s| s.content.as_ref())
        .collect::<String>();
    assert!(!rendered.contains('\x1b'));
    assert!(rendered.contains("https://example.test"));
}
#[test]
fn preview_reply_is_scoped_and_content_is_not_serialized() {
    let (mut a, _rx) = file_app();
    let reply = || serde_json::json!({"text":"# Safe","kind":"markdown","title":"Heading"});
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 1,
        op: Operation::Preview {
            path: "/remote".into(),
        },
        generation: a.generation,
        result: Ok(reply()),
    });
    assert!(a.browser.as_ref().unwrap().preview.is_none());
    // Only a requested preview applies (open_preview records the path).
    a.browser.as_mut().unwrap().preview_path = Some("/files/a".into());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Preview {
            path: "/files/a".into(),
        },
        generation: a.generation,
        result: Ok(reply()),
    });
    assert!(a.browser.as_ref().unwrap().preview_rich.is_some());
    let encoded = serde_json::to_string(a.browser.as_ref().unwrap()).unwrap();
    assert!(!encoded.contains("Heading") && !encoded.contains("# Safe"));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().preview_rich.is_none());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Preview {
            path: "/files/a".into(),
        },
        generation: a.generation - 1,
        result: Ok(reply()),
    });
    assert!(a.browser.as_ref().unwrap().preview.is_none());
}
fn disposable_shell() -> Session {
    serde_json::from_value(serde_json::json!({"id":"cx-disposable", "name":"Disposable shell", "directory":"/tmp/cx-disposable", "provider":"shell", "host":"workstation", "account":"tester", "pid":1234,"started":"100", "boot_id":"test-boot", "external":false,"socket":"cx"})).unwrap()
}
#[test]
fn stop_shell_confirmation_protects_agents_and_captures_runtime_identity() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions = vec![disposable_shell()];
    a.providers
        .insert(0, (vec!["stop-session-v1".into()], transport::now()));
    a.open_device(0);
    let _ = rx.try_iter().count();
    // The default is keep: Enter (right under `⌫`) answers no.
    bksp(&mut a);
    assert!(a.stop_armed.is_some());
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.stop_armed.is_none());
    assert!(!rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::StopSession { .. })));
    // The identity captured when asked is the one stopped.
    let kept = a.work[0].sessions[0].clone();
    bksp(&mut a);
    a.work[0].sessions[0].pid = 9999;
    bksp(&mut a);
    assert!(
        matches!(rx.try_recv().unwrap().op,Operation::StopSession{id,pid:1234,started,boot_id,all_panes:true} if id=="cx-disposable" && started=="100" && boot_id=="test-boot")
    );
    assert!(a.pending_attach.is_none());
    restore_stopped(&mut a, 0, kept);
    a.work[0].sessions[0].pid = 1234;
    a.work[0].sessions[0].provider = "codex".into();
    bksp(&mut a);
    assert!(a.stop_armed.is_some());
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.work[0].sessions[0].provider = "shell".into();
    a.work[0].sessions[0].external = true;
    bksp(&mut a);
    assert!(a.stop_armed.is_none());
}
#[test]
fn preview_and_confirmation_capture_sizes() {
    use base64::Engine;
    for (width, height) in [(120, 40), (80, 24), (48, 24)] {
        let (mut a, _rx) = file_app();
        a.browser.as_mut().unwrap().preview =
            Some("# Recording\n- **Robot** capture\n```rust\nfn main() {}\n```".into());
        a.browser.as_mut().unwrap().preview_rich = Some(RichPreview::from_value(
            &serde_json::json!({"kind":"markdown","title":"README.md"}),
        ));
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let write = |terminal: &Terminal<TestBackend>, name: &str| {
            if let Some(directory) = std::env::var_os("CX_PREVIEW_CAPTURE_DIR") {
                let directory = std::path::PathBuf::from(directory);
                std::fs::create_dir_all(&directory).unwrap();
                let buffer = terminal.backend().buffer();
                let text = buffer
                    .content
                    .chunks(usize::from(width))
                    .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                std::fs::write(directory.join(format!("{width}x{height}-{name}.txt")), text)
                    .unwrap();
                let cells=buffer.content.iter().map(|cell|serde_json::json!({"text":cell.symbol(),"fg":format!("{:?}",cell.fg),"bg":format!("{:?}",cell.bg),"modifier":format!("{:?}",cell.modifier)})).collect::<Vec<_>>();
                std::fs::write(directory.join(format!("{width}x{height}-{name}.json")),serde_json::to_vec(&serde_json::json!({"width":width,"height":height,"cells":cells,"backend":"Ratatui TestBackend fixture; not physical emulator"})).unwrap()).unwrap();
            }
        };
        terminal.draw(|f| render(f, &a)).unwrap();
        write(&terminal, "markdown");
        let rgba = (0..32 * 20)
            .flat_map(|i| {
                [
                    if i % 32 < 16 { 255 } else { 0 },
                    if i / 32 < 10 { 180 } else { 0 },
                    180,
                    if i % 5 == 0 { 0 } else { 255 },
                ]
            })
            .collect::<Vec<u8>>();
        a.browser.as_mut().unwrap().preview_rich = Some(RichPreview::from_value(
            &serde_json::json!({"kind":"image","title":"PNG 32x20","image":{"width":32,"height":20,"rgba":base64::engine::general_purpose::STANDARD.encode(rgba)}}),
        ));
        terminal.draw(|f| render(f, &a)).unwrap();
        write(&terminal, "image");
        a.browser.as_mut().unwrap().preview = None;
        a.dialog = Some(Dialog::Delete(
            0,
            vec![a.browser.as_ref().unwrap().entries[0].clone()],
        ));
        terminal.draw(|f| render(f, &a)).unwrap();
        write(&terminal, "delete");
        a.dialog = Some(Dialog::RemoveDevice(1));
        terminal.draw(|f| render(f, &a)).unwrap();
        write(&terminal, "remove-device");
    }
}
#[test]
fn boxed_confirmation_variant_captures() {
    for (width, height) in [(120, 40), (80, 24), (48, 24), (36, 24)] {
        for (variant, name) in [
            (ConfirmationLayout::Separate, "a-separate"),
            (ConfirmationLayout::Joined, "b-joined"),
            (ConfirmationLayout::Compact, "c-compact"),
        ] {
            for stop in [false, true] {
                for selected in [0, 1] {
                    let (mut a, _rx) = file_app();
                    a.dialog = Some(if stop {
                        Dialog::RemoveDevice(1)
                    } else {
                        Dialog::Delete(0, vec![a.browser.as_ref().unwrap().entries[0].clone()])
                    });
                    a.dialog_selected = selected;
                    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                    terminal
                        .draw(|frame| {
                            render(frame, &a);
                            let detail = if stop {
                                "Remove laptop from cx?\nbob@laptop"
                            } else {
                                "Deletion cannot be undone.\ntester@workstation\n• alpha.txt"
                            };
                            let rect = confirmation_popup(frame.area(), detail);
                            let inner = Rect::new(
                                rect.x + 2,
                                rect.y + 1,
                                rect.width.saturating_sub(4),
                                rect.height.saturating_sub(2),
                            );
                            let rows = Layout::default()
                                .direction(Direction::Vertical)
                                .constraints([
                                    Constraint::Min(2),
                                    Constraint::Length(1),
                                    Constraint::Length(3),
                                    Constraint::Length(1),
                                ])
                                .split(inner);
                            confirmation_buttons(
                                frame,
                                rows[2],
                                selected,
                                false,
                                variant,
                                if stop {
                                    ["Keep device", "Remove device"]
                                } else {
                                    ["Cancel", "Delete"]
                                },
                            );
                        })
                        .unwrap();
                    let buffer = terminal.backend().buffer();
                    let text = buffer
                        .content
                        .chunks(usize::from(width))
                        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n");
                    assert!(text.contains(if stop {
                        "Remove laptop"
                    } else {
                        "Deletion cannot be"
                    }));
                    assert!(text.contains(if stop {
                        "bob@laptop"
                    } else {
                        "tester@workstation"
                    }));
                    assert!(
                        text.contains(if stop { "Keep" } else { "Cancel" })
                            && text.contains(if stop { "Remove" } else { "Delete" })
                    );
                    if let Some(directory) = std::env::var_os("CX_CONFIRMATION_CAPTURE_DIR") {
                        let directory = std::path::PathBuf::from(directory);
                        std::fs::create_dir_all(&directory).unwrap();
                        let file = format!(
                            "{width}x{height}-{name}-{}-{}",
                            if stop { "stop-shell" } else { "delete" },
                            if selected == 0 { "cancel" } else { "confirm" }
                        );
                        std::fs::write(directory.join(format!("{file}.txt")), text).unwrap();
                        let cells=buffer.content.iter().map(|cell|serde_json::json!({"text":cell.symbol(),"fg":format!("{:?}",cell.fg),"bg":format!("{:?}",cell.bg),"modifier":format!("{:?}",cell.modifier)})).collect::<Vec<_>>();
                        std::fs::write(directory.join(format!("{file}.json")),serde_json::to_vec(&serde_json::json!({"width":width,"height":height,"cells":cells,"backend":"TestBackend fixture; not physical emulator"})).unwrap()).unwrap();
                    }
                }
            }
        }
    }
}
#[test]
fn larger_image_preview_uses_workspace_without_changing_locations() {
    use base64::Engine;
    let (mut a, _rx) = file_app();
    a.other_browser = Some(Browser::new(1, "/other-device".into()));
    let browser = a.browser.as_mut().unwrap();
    browser.selected = 1;
    browser.preview = Some("Image preview".into());
    browser.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"image","title":"Photo","image":{"width":2,"height":2,"rgba":base64::engine::general_purpose::STANDARD.encode([255u8;16])}}),
    ));
    let text = capture_app(&a, 80);
    assert!(
        text.contains("workstation") && !text.contains("NORMAL"),
        "{text}"
    );
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    assert_eq!(a.other_browser.as_ref().unwrap().path, "/other-device");
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.browser.as_ref().unwrap().preview.is_none());
    assert_eq!(a.browser.as_ref().unwrap().selected, 1);
    assert_eq!(a.other_browser.as_ref().unwrap().device, 1);
    let lines = raster_lines(2, 2, &[255u8; 16], Rect::new(0, 0, 20, 10));
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[0].spans.len(), 20);
}
#[test]
fn native_bitmap_geometry_tracks_workspace_and_suppresses_overlays() {
    use base64::Engine;
    let (mut a, _rx) = file_app();
    let browser = a.browser.as_mut().unwrap();
    browser.preview = Some("Image".into());
    browser.preview_rich = Some(RichPreview::from_value(
        &serde_json::json!({"kind":"image","title":"PNG","image":{"width":2,"height":2,"rgba":base64::engine::general_purpose::STANDARD.encode([255u8;16])}}),
    ));
    let screen = Rect::new(0, 0, 80, 24);
    // The native image goes where the frame drew the preview surface: under the
    // crumb row, above the footer.
    capture_app(&a, 80);
    let area = native_preview_area(&a, screen).expect("preview surface");
    assert!(
        area.y >= 2 && area.bottom() <= 23 && area.width >= 60,
        "{area:?}"
    );
    a.set_notice("Preview notification".into());
    assert!(native_preview_area(&a, screen).is_none());
    assert!(a.expire_notice(a.notice_deadline.unwrap()));
    a.help = true;
    assert!(native_preview_area(&a, screen).is_none());
    a.help = false;
    for input in [Input::Palette, Input::Search, Input::Filter, Input::Rename] {
        a.input = Some(input);
        assert!(native_preview_area(&a, screen).is_none());
    }
    a.input = None;
    a.dialog = Some(Dialog::Jobs);
    assert!(native_preview_area(&a, screen).is_none());
    a.dialog = None;
    a.view = View::Work;
    assert!(native_preview_area(&a, screen).is_none());
    a.view = View::Files;
    assert!(native_preview_area(&a, Rect::new(0, 0, 35, 24)).is_none());
    assert!(native_preview_area(&a, Rect::new(0, 0, 80, 9)).is_none());
}
#[test]
fn accepted_preview_responses_change_native_identity_even_when_metadata_matches() {
    let (mut a, _rx) = file_app();
    a.browser.as_mut().unwrap().preview_path = Some("/files/alpha.txt".into());
    for revision in [1, 2] {
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 0,
            op: Operation::Preview {
                path: "/files/alpha.txt".into(),
            },
            generation: a.generation,
            preview: None,
            result: Ok(serde_json::json!({"kind":"text","title":"same","text":"same"})),
        });
        assert_eq!(a.browser.as_ref().unwrap().preview_revision, revision);
    }
    let encoded = serde_json::to_string(a.browser.as_ref().unwrap()).unwrap();
    assert!(!encoded.contains("preview_revision"));
    let before = a.browser.as_ref().unwrap().preview_revision;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        op: Operation::Preview {
            path: "/remote".into(),
        },
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!({"text":"stale"})),
    });
    assert_eq!(a.browser.as_ref().unwrap().preview_revision, before);
}

#[test]
fn scoped_sessions_have_evidence_based_devcontainer_labels_at_all_widths() {
    let (mut a, _rx) = queued_app();
    let c = container_fixture('a', true);
    a.containers.insert(0, vec![c.clone()]);
    let mut session = disposable_shell();
    session.container = Some(c.scope());
    session.name = "robot_dev · shell".into();
    session.directory = c.folder.clone();
    a.work[0].sessions.push(session.clone());
    a.work[0].fetched = transport::now();
    a.open_device(0);
    for width in [80, 120] {
        let text = capture_app(&a, width);
        if let Some(dir) = std::env::var_os("CX_SESSION_LABEL_CAPTURE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{width}-sessions.txt")), &text).unwrap();
        }
        // The tile's title names the container it runs in.
        assert!(text.contains("devcontainer"), "{width}: {text}");
        assert!(!text.contains("[shell]"));
    }
    assert_eq!(session.provider, "shell");
    let mut ordinary = c.clone();
    ordinary.devcontainer = false;
    a.containers.insert(0, vec![ordinary]);
    assert_eq!(menus::session_label(&a, 0, &session), "Docker");
    a.containers.clear();
    assert_eq!(menus::session_label(&a, 0, &session), "container");
    a.containers.insert(0, vec![c]);
    session.container.as_mut().unwrap().engine = "different-engine".into();
    assert_eq!(menus::session_label(&a, 0, &session), "container");
    session.provider = "codex".into();
    assert_eq!(menus::session_label(&a, 0, &session), "codex");
}
#[test]
fn scoped_session_refresh_requests_inventory_once_for_labels_without_launching() {
    let (mut a, rx) = queued_app();
    let mut session = disposable_shell();
    session.container = Some(container_fixture('a', true).scope());
    for _ in 0..2 {
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 0,
            op: Operation::Sessions,
            generation: a.generation,
            preview: None,
            result: Ok(serde_json::to_value(vec![session.clone()]).unwrap()),
        });
    }
    let tasks = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(tasks.len(), 1);
    assert!(matches!(tasks[0].op, Operation::Containers));
    assert!(a.pending_attach.is_none() && !a.creating);
}

#[test]
fn notices_expire_and_repeated_messages_restart_the_timeout() {
    let (mut app, _rx) = file_app();
    app.set_notice("Transfer complete".into());
    let first = app.notice_deadline.unwrap();
    assert!(!app.expire_notice(first - Duration::from_millis(1)));
    // Re-emitting the same text must not inherit the old deadline.
    app.notice_deadline = Some(Instant::now() - Duration::from_secs(1));
    app.set_notice("Transfer complete".into());
    let renewed = app.notice_deadline.unwrap();
    assert!(!app.expire_notice(renewed - Duration::from_millis(1)));
    assert!(app.expire_notice(renewed));
    assert!(app.notice.is_empty());
    assert!(!app.expire_notice(renewed + Duration::from_secs(10)));
    app.set_notice(String::new());
    assert!(app.notice_deadline.is_none());
}

#[test]
fn floating_notifications_are_typed_bounded_and_restore_the_scene() {
    for width in [48, 80, 120] {
        for (kind, label, color) in [
            (NoticeKind::Info, "Info", tok(Tok::Info).fg),
            (NoticeKind::Success, "Success", tok(Tok::Ok).fg),
            (NoticeKind::Warning, "Warning", tok(Tok::Warn).fg),
            (NoticeKind::Error, "Error", tok(Tok::Err).fg),
        ] {
            let (mut app, _rx) = file_app();
            let baseline = capture_app(&app, width);
            app.set_notice_as(kind, "A notification with a clear type".into());
            let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
            terminal.draw(|frame| render(frame, &app)).unwrap();
            let buffer = terminal.backend().buffer();
            let text = capture_app(&app, width);
            assert!(text.contains(label));
            assert!(text.contains("notification") && text.contains("type"));
            if std::env::var_os("NO_COLOR").is_none() {
                assert!(buffer.content.iter().any(|cell| Some(cell.fg) == color));
            }
            if let Some(dir) = std::env::var_os("CX_NOTIFICATION_CAPTURE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(format!("{width}-{label}.txt")), &text).unwrap();
                let cells = buffer.content.iter().map(|cell| serde_json::json!({
                    "text": cell.symbol(), "fg": format!("{:?}", cell.fg),
                    "bg": format!("{:?}", cell.bg), "modifier": format!("{:?}", cell.modifier)
                })).collect::<Vec<_>>();
                std::fs::write(
                    dir.join(format!("{width}-{label}.json")),
                    serde_json::to_vec(
                        &serde_json::json!({"width": width, "height": 24, "cells": cells}),
                    )
                    .unwrap(),
                )
                .unwrap();
            }
            assert!(app.expire_notice(app.notice_deadline.unwrap()));
            assert_eq!(capture_app(&app, width), baseline);
        }
    }
    for size in [(2, 1), (36, 10), (48, 24), (120, 40)] {
        let available = Rect::new(5, 3, size.0, size.1);
        let text = "測試 robot_error_no_spaces_".repeat(100);
        let rect = notifications::area(&text, available);
        if !rect.is_empty() {
            assert!(rect.x >= available.x && rect.y >= available.y);
            assert!(rect.right() <= available.right() && rect.bottom() <= available.bottom());
            assert!(rect.height <= 8 && rect.width <= 60);
        }
    }
}
#[test]
fn notification_types_follow_results_and_typed_inputs_keep_ownership() {
    assert_eq!(
        update_notice_kind(&Ok(crate::update::CheckOutcome::Offline)),
        NoticeKind::Warning
    );
    assert_eq!(
        update_notice_kind(&Ok(crate::update::CheckOutcome::Current)),
        NoticeKind::Success
    );
    assert_eq!(
        update_notice_kind(&Err(anyhow::anyhow!("fixture"))),
        NoticeKind::Error
    );
    let (mut app, _rx) = file_app();
    app.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: app.generation,
        preview: None,
        op: Operation::List {
            path: "/files".into(),
        },
        result: Err(anyhow::anyhow!("fixture file request failed")),
    });
    assert_eq!(app.notice_kind, NoticeKind::Error);
    app.input = Some(Input::Search);
    app.text = "folder".into();
    app.rename_cursor = app.text.len();
    app.set_notice_as(NoticeKind::Warning, "Still searching".into());
    press(&mut app, 'd');
    assert_eq!(app.text, "folderd");
    assert!(app.input == Some(Input::Search));
    assert!(capture_app(&app, 80).contains("Still searching"));
}

#[test]
fn notification_animation_eases_in_out_and_stops_polling_fast_when_settled() {
    let start = Instant::now();
    let end = start + Duration::from_secs(5);
    let samples = [0, 65, 130, 195, 260, 2500, 4740, 4805, 4870, 4935, 5000];
    let mut captures = Vec::new();
    let (mut app, _rx) = file_app();
    app.set_notice_as(NoticeKind::Success, "Transfer complete".into());
    app.notice_started = Some(start);
    app.notice_deadline = Some(end);
    let baseline = {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        app.notice.clear();
        terminal
            .draw(|frame| rendering::render_at(frame, &app, None, start))
            .unwrap();
        let b = terminal.backend().buffer().clone();
        app.notice = "Transfer complete".into();
        b
    };
    for ms in samples {
        let now = start + Duration::from_millis(ms);
        let appearance = notifications::appearance(Some(start), Some(end), now);
        assert!((0.0..=1.0).contains(&appearance.opacity));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| rendering::render_at(frame, &app, None, now))
            .unwrap();
        let b = terminal.backend().buffer();
        if ms == 0 || ms == 5000 {
            assert_eq!(b, &baseline);
        }
        captures.push(b.clone());
        if let Some(dir) = std::env::var_os("CX_ANIMATION_CAPTURE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let cells = b.content.iter().map(|c| serde_json::json!({"text":c.symbol(),"fg":format!("{:?}",c.fg),"bg":format!("{:?}",c.bg)})).collect::<Vec<_>>();
            std::fs::write(
                dir.join(format!("{ms:04}.json")),
                serde_json::to_vec(&serde_json::json!({"width":80,"height":24,"cells":cells}))
                    .unwrap(),
            )
            .unwrap();
        }
    }
    assert_ne!(captures[1], captures[2]);
    assert_ne!(captures[8], captures[9]);
    assert_eq!(captures[4], captures[5]);
    assert_eq!(
        notifications::poll_interval(Some(start), Some(end), start + Duration::from_millis(100)),
        Duration::from_millis(33)
    );
    assert_eq!(
        notifications::poll_interval(Some(start), Some(end), start + Duration::from_secs(1)),
        Duration::from_millis(100)
    );
    assert!(!notifications::animating(Some(start), Some(end), end));
    // All phases also stay bounded in a narrow terminal.
    for ms in samples {
        let mut terminal = Terminal::new(TestBackend::new(48, 24)).unwrap();
        terminal
            .draw(|frame| {
                rendering::render_at(frame, &app, None, start + Duration::from_millis(ms))
            })
            .unwrap();
    }
}

#[test]
fn unreachable_notices_are_once_per_device_until_successful_contact() {
    let (mut app, _rx) = queued_app();
    let failure = |op, device, generation| Reply {
        device_id: None,
        execution_target: None,
        op,
        device,
        generation,
        preview: None,
        result: Err(anyhow::Error::new(
            transport::ConnectionFailure::Unreachable,
        )),
    };
    app.apply(failure(Operation::Sessions, 1, app.generation));
    assert!(app.notice.is_empty());
    assert!(app.work[1].error.is_some());
    app.apply(failure(Operation::Info, 1, app.generation));
    assert!(app.notice.is_empty());
    for op in [
        Operation::Info,
        Operation::Sessions,
        Operation::Network,
        Operation::Containers,
        // (Background requests too: the hub ticker reports the device, no toast.)
        Operation::Watch {
            sessions: true,
            pane: None,
        },
        Operation::Jobs,
        Operation::TransferJobs,
        Operation::PeerIdentity,
    ] {
        app.apply(failure(op, 1, app.generation));
        assert!(app.notice.is_empty());
    }
    assert!(app.container_errors.contains_key(&1));
    // A Files listing of a device the ticker already names: no toast repeating it.
    app.apply(failure(
        Operation::List {
            path: "/files".into(),
        },
        1,
        app.generation,
    ));
    assert!(app.notice.is_empty(), "{}", app.notice);
    app.apply(failure(Operation::Sessions, 0, app.generation));
    assert!(app.notice.is_empty());
    app.apply(Reply {
        device_id: None,
        execution_target: None,
        op: Operation::List {
            path: "/files".into(),
        },
        device: 1,
        generation: app.generation,
        preview: None,
        result: Err(anyhow::anyhow!("Permission denied for this file operation")),
    });
    assert!(app.notice.contains("Permission denied"));
    assert!(app.unavailable_notified.is_empty());
    // A genuinely successful helper response clears the cached passive error.
    app.apply(Reply {
        device_id: None,
        execution_target: None,
        op: Operation::Sessions,
        device: 1,
        generation: app.generation,
        preview: None,
        result: Ok(serde_json::json!([])),
    });
    assert!(!app.unavailable_notified.contains(&app.devices[1].id));
    app.set_notice(String::new());
    app.apply(failure(Operation::Sessions, 1, app.generation));
    assert!(app.notice.is_empty());
}

#[test]
fn stale_errors_and_quiet_neighbor_checks_do_not_consume_the_first_device_notice() {
    let (mut app, _rx) = queued_app();
    app.generation = 2;
    for (op, generation) in [
        (
            Operation::List {
                path: "/stale".into(),
            },
            1,
        ),
        (
            Operation::ProbeCandidate {
                address: "192.0.2.1".into(),
                interface: None,
            },
            2,
        ),
    ] {
        app.apply(Reply {
            device_id: None,
            execution_target: None,
            op,
            device: 1,
            generation,
            preview: None,
            result: Err(anyhow::Error::new(transport::ConnectionFailure::Timeout)),
        });
        assert!(app.notice.is_empty());
        assert!(app.unavailable_notified.is_empty());
    }
    app.apply(Reply {
        device_id: None,
        execution_target: None,
        op: Operation::Info,
        device: 1,
        generation: 2,
        preview: None,
        result: Err(anyhow::Error::new(transport::ConnectionFailure::Timeout)),
    });
    assert!(app.notice.is_empty());
    let deadline = app.notice_deadline;
    app.apply(Reply {
        device_id: None,
        execution_target: None,
        op: Operation::Sessions,
        device: 1,
        generation: 1,
        preview: None,
        result: Ok(serde_json::json!([])),
    });
    assert!(app.unavailable_notified.is_empty());
    app.apply(Reply {
        device_id: None,
        execution_target: None,
        op: Operation::Sessions,
        device: 1,
        generation: 2,
        preview: None,
        result: Err(anyhow::Error::new(
            transport::ConnectionFailure::Unreachable,
        )),
    });
    assert_eq!(app.notice_deadline, deadline);
}

#[test]
fn container_clipboard_survives_navigation_and_submits_both_scopes() {
    for cut in [false, true] {
        let (mut a, rx) = file_app();
        let source = container_fixture('a', true).scope();
        let destination = container_fixture('b', true).scope();
        a.browser.as_mut().unwrap().container = Some(source.clone());
        a.execute(if cut { Action::Cut } else { Action::Copy });
        assert_eq!(
            a.clipboard.as_ref().unwrap().container.as_ref(),
            Some(&source)
        );
        assert!(a
            .clipboard
            .as_ref()
            .unwrap()
            .source_label
            .contains("robot_dev"));
        a.open_scoped_browser(1, "/files".into(), Some(destination.clone()));
        let _ = rx.try_iter().collect::<Vec<_>>();
        a.browser.as_mut().unwrap().loading = false;
        a.destination_active = true;
        a.focus = Focus::Workspace;
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let task = rx.try_recv().unwrap();
        let Operation::ScopedTransfer(spec) = task.op else {
            panic!("container paths must use the scoped protocol")
        };
        assert_eq!(spec.source_container, Some(source));
        assert_eq!(spec.destination_container, Some(destination));
        assert_eq!(spec.source_path, "/files/alpha.txt");
        assert_eq!(spec.destination_path, "/files");
        assert_eq!(spec.cut, cut);
        assert_eq!(spec.source_identity.is_some(), cut);
        assert_eq!(task.device, 0, "viewer owns relay submission");
        assert!(a.transfer_drawer);
    }
}
#[test]
fn destination_picker_separates_host_from_allowed_running_containers() {
    let (mut a, rx) = file_app();
    a.execute(Action::Copy);
    let a_container = container_fixture('a', true);
    let ordinary = container_fixture('b', false);
    let mut stopped = container_fixture('c', true);
    stopped.state = "exited".into();
    a.containers
        .insert(1, vec![stopped, ordinary, a_container.clone()]);
    a.chosen_device(1, ChooseDevice::Destination);
    assert!(matches!(a.dialog, Some(Dialog::DestinationScope(1, _))));
    assert_eq!(a.destination_containers(1).len(), 1);
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(a.destination_active && a.other_browser.is_some());
    assert_eq!(
        a.browser.as_ref().unwrap().container,
        Some(a_container.scope())
    );
    assert!(a.clipboard.is_some());
    assert!(rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::ContainerFiles { .. })));
}
#[test]
fn scoped_mutation_failure_releases_queue_after_navigation_and_preserves_clipboard() {
    let (mut a, rx) = file_app();
    a.execute(Action::Copy);
    let scope = container_fixture('a', true).scope();
    a.browser.as_mut().unwrap().container = Some(scope.clone());
    a.queue_file_actions(vec![(
        0,
        Operation::Remove {
            path: "/files/alpha.txt".into(),
            expected_identity: Some("original".into()),
        },
    )]);
    let task = rx.try_recv().unwrap();
    a.open_host_browser(1, "/output".into());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: task.device,
        generation: task.generation,
        op: task.op,
        preview: None,
        result: Err(anyhow::anyhow!("Permission denied inside container")),
    });
    assert!(!a.file_busy);
    assert!(a.notice.contains("Permission denied"));
    assert!(a.clipboard.is_some());
    assert!(a.browser.as_ref().unwrap().container.is_none());
}
#[test]
fn rebuild_is_devcontainer_only_explicit_and_refreshes_after_failure() {
    let (mut a, rx) = queued_app();
    let mut c = container_fixture('a', true);
    c.workspace = Some("/robot/project".into());
    c.config = Some("/robot/project/.devcontainer/devcontainer.json".into());
    assert!(container_action_labels(&c).contains(&"Rebuild"));
    assert!(!container_action_labels(&container_fixture('b', false)).contains(&"Rebuild"));
    a.dialog = Some(Dialog::ContainerConfirm(0, c.clone(), "Rebuild".into()));
    a.dialog_selected = 0;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_recv().is_err());
    a.dialog = Some(Dialog::ContainerConfirm(0, c, "Rebuild".into()));
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let task = rx.try_recv().unwrap();
    assert!(matches!(task.op, Operation::DevcontainerRebuild { .. }));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: task.device,
        generation: task.generation,
        op: task.op,
        preview: None,
        result: Err(anyhow::anyhow!("CLI build failed")),
    });
    assert!(a.notice.contains("CLI build failed"));
    assert!(
        rx.try_iter()
            .all(|t| !matches!(t.op, Operation::DevcontainerRebuild { .. })),
        "failure must not replay rebuild"
    );
}
#[test]
fn container_transfer_and_rebuild_layouts_are_bounded_at_supported_widths() {
    for width in [48, 80, 120] {
        let (mut a, _) = file_app();
        let mut c = container_fixture('a', true);
        c.workspace = Some("/robot/project".into());
        c.config = Some("/robot/project/.devcontainer/devcontainer.json".into());
        a.containers.insert(0, vec![c.clone()]);
        for (name, dialog) in [
            ("destination", Dialog::DestinationScope(0, vec![c.clone()])),
            (
                "rebuild",
                Dialog::ContainerConfirm(0, c.clone(), "Rebuild".into()),
            ),
        ] {
            a.dialog = Some(dialog);
            let text = capture_app(&a, width);
            assert!(text
                .lines()
                .all(|line| Line::from(line).width() <= width as usize));
            assert!(text.contains(if name == "destination" {
                "Host files"
            } else {
                "Rebuild"
            }));
            if let Some(dir) = std::env::var_os("CX_CONTAINER_TRANSFER_CAPTURE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(format!("{name}-{width}.txt")), text).unwrap();
                let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
                terminal.draw(|frame| render(frame, &a)).unwrap();
                let cells = terminal.backend().buffer().content.iter().map(|c| serde_json::json!({"text":c.symbol(),"fg":format!("{:?}",c.fg),"bg":format!("{:?}",c.bg)})).collect::<Vec<_>>();
                std::fs::write(
                    dir.join(format!("{name}-{width}.json")),
                    serde_json::to_vec(
                        &serde_json::json!({"width":width,"height":24,"cells":cells}),
                    )
                    .unwrap(),
                )
                .unwrap();
            }
        }
    }
}

#[test]
fn narrow_rebuild_details_scroll_without_changing_confirmation() {
    let (mut a, _) = queued_app();
    a.dialog = Some(Dialog::ContainerConfirm(
        0,
        container_fixture('a', true),
        "Rebuild".into(),
    ));
    let initial = capture_app(&a, 48);
    assert!(a.dialog_scroll_max.get() > 0);
    a.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert!(a.dialog_scroll > 0);
    assert_eq!(a.dialog_selected, 0);
    let scrolled = capture_app(&a, 48);
    assert_ne!(scrolled, initial);
}

#[test]
fn failed_session_refresh_preserves_stale_cache_and_rechecks_attachment() {
    let (mut a, _rx) = queued_app();
    a.work[1].sessions.push(disposable_shell());
    a.work[1].fetched = transport::now();
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        op: Operation::Sessions,
        generation: a.generation,
        preview: None,
        result: Err(anyhow::Error::new(
            transport::ConnectionFailure::Unreachable,
        )),
    });
    assert_eq!(a.work[1].sessions.len(), 1);
    // An unreachable device's cached tile only says why (decision 2026-11-23).
    a.open_session(1, disposable_shell(), false);
    assert!(a.pending_attach.is_none());
    assert!(a.attach_check.is_none());
    assert!(a.notice.starts_with("Not attached · "), "{}", a.notice);
    assert_eq!(a.work[1].fetched, 0);
    assert!(a.work[1].error.is_some());
}

#[test]
fn session_refresh_rechecks_cached_devices_outside_selected_view() {
    let (mut a, rx) = queued_app();
    a.device = 1;
    a.view = View::Files;
    a.work[1].sessions.push(disposable_shell());
    a.refresh_work();
    assert!(
        rx.try_iter()
            .any(|t| t.device == 1 && matches!(t.op, Operation::Sessions)),
        "remote cached shells were never checked while viewing local files"
    );
}

#[test]
fn complete_container_scan_prunes_stopped_missing_and_restarted_sessions() {
    let (mut a, _rx) = queued_app();
    let live = container_fixture('a', true);
    for (id, scope) in [
        ("live", live.scope()),
        ("missing", container_fixture('b', true).scope()),
        ("restarted", {
            let mut s = live.scope();
            s.started_at = "old-boot".into();
            s
        }),
    ] {
        let mut s = disposable_shell();
        s.id = id.into();
        s.container = Some(scope);
        a.work[1].sessions.push(s);
    }
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        op: Operation::Containers,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!({"containers":[live],"complete":true,"truncated":false})),
    });
    assert_eq!(
        a.work[1]
            .sessions
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        vec!["live"]
    );
}

#[test]
fn startup_opens_launch_directory_on_local_device() {
    let (mut a, rx) = queued_app();
    a.open_startup_directory(std::path::PathBuf::from("/projects/launch here"));
    assert_eq!(a.device, 1);
    assert!(a.view == View::Files);
    let browser = a.browser.as_ref().unwrap();
    assert_eq!(browser.device, 0);
    assert_eq!(browser.path, "/projects/launch here");
    assert!(rx.try_iter().any(|t| t.device == 0
        && matches!(t.op, Operation::List {path} if path == "/projects/launch here")));
}

#[test]
fn incomplete_container_scan_preserves_unverified_sessions() {
    let (mut a, _rx) = queued_app();
    let mut session = disposable_shell();
    session.container = Some(container_fixture('a', true).scope());
    a.work[1].sessions.push(session);
    for complete in [false, true] {
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 1,
            op: Operation::Containers,
            generation: a.generation,
            preview: None,
            result: Ok(serde_json::json!({"containers":[],"complete":complete,"truncated":true})),
        });
        assert_eq!(a.work[1].sessions.len(), 1);
    }
}

#[test]
fn reply_for_removed_device_is_ignored_and_reordered_reply_tracks_identity() {
    let (mut a, _rx) = queued_app();
    let remote = a.devices[1].clone();
    a.devices.remove(1);
    a.work.remove(1);
    a.policies.remove(1);
    a.apply(Reply {
        device_id: Some(remote.id.clone()),
        execution_target: None,
        device: 1,
        op: Operation::Sessions,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!([disposable_shell()])),
    });
    assert!(a.work[0].sessions.is_empty());
    let (mut a, _rx) = queued_app();
    a.devices.swap(0, 1);
    a.work.swap(0, 1);
    a.policies.swap(0, 1);
    a.apply(Reply {
        device_id: Some(remote.id),
        execution_target: None,
        device: 1,
        op: Operation::Sessions,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!([disposable_shell()])),
    });
    assert_eq!(a.work[0].sessions.len(), 1);
    assert!(a.work[1].sessions.is_empty());
}

#[test]
fn startup_preserves_non_utf8_directory_identity() {
    use std::os::unix::ffi::OsStringExt;
    let (mut a, rx) = queued_app();
    let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(
        b"/project/invalid-\xff".to_vec(),
    ));
    a.open_startup_directory(path.clone());
    let task = rx
        .try_iter()
        .find(|t| matches!(t.op, Operation::List { .. }))
        .unwrap();
    let Operation::List { path: encoded } = task.op else {
        unreachable!()
    };
    assert_eq!(crate::files::decode_path(&encoded).unwrap(), path);
}

#[test]
fn container_pruning_preserves_selected_session_identity() {
    let (mut a, _rx) = queued_app();
    a.device = 2;
    let live = container_fixture('a', true);
    for (id, tag) in [("a-stale", 'b'), ("b-selected", 'a'), ("c-other", 'a')] {
        let mut s = disposable_shell();
        s.id = id.into();
        s.container = Some(container_fixture(tag, true).scope());
        a.work[1].sessions.push(s);
    }
    a.selected = 1;
    assert_eq!(a.selected_session().unwrap().1.id, "b-selected");
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        op: Operation::Containers,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!({"containers":[live],"complete":true,"truncated":false})),
    });
    assert_eq!(a.selected_session().unwrap().1.id, "b-selected");
    assert_eq!(a.selected, 0);
}

#[test]
fn session_activity_and_agent_task_details_render_without_relabeling() {
    let (mut a, _rx) = queued_app();
    a.device = 1;
    a.view = View::Work;
    a.focus = Focus::Workspace;
    let mut s = disposable_shell();
    s.activity = Some("working".into());
    s.agent_tasks = vec![crate::model::AgentTask {
        id: "task-id".into(),
        name: "Ada".into(),
        task: Some("Review device lifecycle".into()),
        status: "open".into(),
    }];
    a.work[0].sessions.push(s);
    a.work[0].fetched = transport::now();
    {
        let width = 120;
        let capture = capture_app(&a, width);
        // A shell at work runs; `working` is an agent's word.
        assert!(capture.contains("running"), "{width}: {capture}");
        if let Some(dir) = std::env::var_os("CX_TEST_CAPTURE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("sessions-{width}.txt")), capture).unwrap();
        }
    }
    let id = a.selected_session().unwrap().1.id;
    a.view = View::Work;
    press(&mut a, 'S');
    assert!(matches!(a.dialog, Some(Dialog::AgentTasks(..))));
    let capture = capture_app(&a, 120);
    assert!(capture.contains("Ada") && capture.contains("Review device lifecycle"));
    if let Some(dir) = std::env::var_os("CX_TEST_CAPTURE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        for width in [48, 80, 120] {
            std::fs::write(
                dir.join(format!("agent-tasks-{width}.txt")),
                capture_app(&a, width),
            )
            .unwrap();
        }
    }
    assert_eq!(a.selected_session().unwrap().1.id, id);
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.dialog.is_none());
}

#[test]
fn agent_task_dialog_tracks_refresh_and_closes_when_session_disappears() {
    let (mut a, _rx) = queued_app();
    a.work[0].sessions.push(disposable_shell());
    a.view = View::Work;
    a.device = 1;
    a.selected = 0;
    press(&mut a, 'S');
    let mut session = disposable_shell();
    session.agent_tasks.push(crate::model::AgentTask {
        id: "new-child".into(),
        name: "Reviewer".into(),
        task: Some("Review fresh state".into()),
        status: "open".into(),
    });
    a.apply(Reply {
        device_id: Some(a.devices[0].id.clone()),
        execution_target: None,
        device: 0,
        op: Operation::Sessions,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!([session])),
    });
    assert!(matches!(&a.dialog, Some(Dialog::AgentTasks(_,s)) if s.agent_tasks.len()==1));
    a.apply(Reply {
        device_id: Some(a.devices[0].id.clone()),
        execution_target: None,
        device: 0,
        op: Operation::Sessions,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!([])),
    });
    assert!(a.dialog.is_none());
}

#[test]
fn stale_activity_does_not_keep_a_session_spinning() {
    let (mut a, _rx) = queued_app();
    a.device = 1;
    let mut s = disposable_shell();
    s.activity = Some("running".into());
    a.work[0].sessions.push(s);
    a.work[0].fetched = transport::now().saturating_sub(6);
    assert!(!session_activity_current(&a, 0));
    let capture = capture_app(&a, 120);
    assert!(
        !capture.contains("running") && !capture.contains("working"),
        "{capture}"
    );
}

#[test]
fn replies_from_previous_ssh_target_cannot_restore_old_sessions_or_containers() {
    let (mut a, _) = queued_app();
    let prior = a.devices[1].clone();
    a.work[1].sessions.push(disposable_shell());
    a.containers.insert(1, vec![container_fixture('a', true)]);
    let mut updated = prior.clone();
    updated.target = Some("replacement-host".into());
    a.replace_device_endpoint(1, updated);
    assert!(a.work[1].sessions.is_empty() && a.containers.is_empty());
    for (op, result) in [
        (Operation::Sessions, serde_json::json!([disposable_shell()])),
        (
            Operation::Containers,
            serde_json::json!({"containers":[container_fixture('a', true)],"complete":true}),
        ),
    ] {
        a.apply(Reply {
            device_id: Some(prior.id.clone()),
            execution_target: Some(prior.target.clone()),
            device: 1,
            op,
            generation: a.generation,
            preview: None,
            result: Ok(result),
        });
    }
    assert!(a.work[1].sessions.is_empty());
    assert!(!a.containers.contains_key(&1));
    a.apply(Reply {
        device_id: Some(prior.id),
        execution_target: Some(Some("replacement-host".into())),
        device: 1,
        op: Operation::Sessions,
        generation: a.generation,
        preview: None,
        result: Ok(serde_json::json!([disposable_shell()])),
    });
    assert_eq!(a.work[1].sessions.len(), 1);
}

#[test]
fn endpoint_or_device_index_changes_clear_all_host_scoped_views_and_loading() {
    let (mut a, _) = queued_app();
    let c = container_fixture('a', true);
    a.containers.insert(1, vec![c.clone()]);
    a.container_errors.insert(1, "old host".into());
    a.containers_loading.insert(1);
    a.container_locations
        .insert((1, c.id.clone()), "/old".into());
    a.rebuilding.insert((1, c.id));
    a.container_collapsed.insert(1);
    a.file_locations.insert(1, "/old".into());
    a.browser_cache.insert(
        (1, "/old".into(), String::new()),
        Browser::new(1, "/old".into()),
    );
    a.provider_loading.insert(1);
    a.peer_inflight.insert(1);
    a.network_inflight.insert(1);
    a.network_candidates_inflight.insert(1);
    a.network_refresh_queue.push_back(1);
    a.jobs.insert(1, serde_json::json!({"jobs":[]}));
    a.work[1].loading = true;
    let generation = a.generation;
    a.invalidate_device_views();
    assert!(
        a.containers.is_empty() && a.container_errors.is_empty() && a.containers_loading.is_empty()
    );
    assert!(
        a.container_locations.is_empty()
            && a.rebuilding.is_empty()
            && a.container_collapsed.is_empty()
    );
    assert!(a.file_locations.is_empty() && a.browser_cache.is_empty());
    assert!(a.provider_loading.is_empty() && a.peer_inflight.is_empty());
    assert!(
        a.network_inflight.is_empty()
            && a.network_candidates_inflight.is_empty()
            && a.network_refresh_queue.is_empty()
    );
    assert!(a.jobs.is_empty() && !a.work[1].loading);
    assert!(a.generation > generation);
}

#[test]
fn removal_reindexes_queued_actions_and_never_inherits_old_container_views() {
    let (mut a, _) = queued_app();
    let mut third = a.devices[1].clone();
    third.id = "third".into();
    third.target = Some("third-host".into());
    a.devices.push(third);
    a.policies.push(store::DevicePolicy::default());
    a.work.push(Cached {
        sessions: vec![],
        loading: true,
        error: None,
        fetched: 0,
    });
    a.containers.insert(1, vec![container_fixture('a', true)]);
    a.containers.insert(2, vec![container_fixture('b', true)]);
    a.containers_loading.insert(2);
    a.file_queue.push_back((
        1,
        Operation::Mkdir {
            path: "/removed".into(),
        },
    ));
    a.file_queue.push_back((
        2,
        Operation::Mkdir {
            path: "/third".into(),
        },
    ));
    a.device = 2;
    a.remove_device_state(1);
    assert_eq!(a.devices[1].id, "third");
    assert!(a.containers.is_empty() && a.containers_loading.is_empty());
    assert!(!a.work[1].loading);
    assert_eq!(a.file_queue.len(), 1);
    assert_eq!(a.file_queue.front().unwrap().0, 1);
    assert!(
        matches!(&a.file_queue.front().unwrap().1, Operation::Mkdir { path } if path == "/third")
    );
}

#[test]
fn rejected_old_host_file_reply_releases_queue_and_endpoint_changes_drop_clipboard() {
    let (mut a, rx) = queued_app();
    let prior = a.devices[1].clone();
    let mut updated = prior.clone();
    updated.target = Some("replacement-host".into());
    a.clipboard = Some(Clipboard {
        container: None,
        id: "old-host".into(),
        device: 1,
        entries: vec![],
        cut: true,
        source_label: "old-host".into(),
    });
    a.file_busy = true;
    a.replace_device_endpoint(1, updated);
    assert!(a.clipboard.is_none());
    a.file_queue.push_back((
        0,
        Operation::Remove {
            path: "/synthetic-fixture".into(),
            expected_identity: None,
        },
    ));
    a.apply(Reply {
        device_id: Some(prior.id),
        execution_target: Some(prior.target),
        preview: None,
        device: 1,
        op: Operation::Remove {
            path: "/old-synthetic-fixture".into(),
            expected_identity: None,
        },
        generation: a.generation,
        result: Ok(serde_json::json!({})),
    });
    let next = rx.try_recv().unwrap();
    assert_eq!(next.device, 0);
    assert!(a.file_queue.is_empty());
    assert!(a.file_busy);
}

#[test]
fn unknown_native_folder_never_becomes_a_command_or_new_session_path() {
    let (mut a, rx) = queued_app();
    let mut session = disposable_shell();
    session.provider = "codex".into();
    session.directory.clear();
    a.work[0].sessions.push(session);
    a.device = 1;
    a.view = View::Work;
    a.focus = Focus::Workspace;
    assert!(a.command_context().is_none());
    // An unknown folder renders as evidence, never as a path.
    a.work[0].fetched = transport::now();
    assert!(capture_app(&a, 120).contains("? folder"));
    a.execute(Action::New);
    assert!(matches!(a.dialog, Some(Dialog::Provider(0, None))));
    assert!(!rx.try_iter().any(|t| matches!(t.op, Operation::Create(_))));
}

#[test]
fn terminal_startup_loader_animates_in_files_and_sessions_and_clears_on_failure() {
    let (mut a, _) = queued_app();
    a.creating = true;
    a.set_notice("Creating shell on workstation…".into());
    for view in [View::Files, View::Work] {
        a.view = view;
        for width in [48, 80, 120] {
            a.transfer_frame = 0;
            let first = capture_app(&a, width);
            assert!(first.contains("Starting terminal"), "{first}");
            assert!(!first.contains("Creating shell on workstation"));
            a.transfer_frame = 1;
            assert_ne!(first, capture_app(&a, width));
        }
    }
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Create(CreateSession {
            key: "loader-failure".into(),
            directory: "~".into(),
            provider: "shell".into(),
            name: String::new(),
            resume: false,
            resume_pick: false,
            claude_account: None,
            model: None,
            effort: None,
            resume_id: None,
        }),
        generation: a.generation,
        result: Err(anyhow::anyhow!("terminal exited during startup")),
    });
    assert!(!a.creating);
    assert!(a.pending_attach.is_none());
    let screen = capture_app(&a, 120);
    assert!(!screen.contains("Starting terminal"));
    assert!(screen.contains("terminal exited during startup"));
}

#[test]
fn background_inventory_reconciliation_preserves_selection_and_invalidates_changed_hosts() {
    let (mut a, _rx) = queued_app();
    a.device = 2;
    a.work[1].sessions.push(disposable_shell());
    a.containers.insert(1, vec![container_fixture('a', true)]);
    let local = a.devices[0].clone();
    let mut remote = a.devices[1].clone();
    remote.target = Some("verified-portable-endpoint".into());
    let mut added = remote.clone();
    added.id = "new-core".into();
    added.name = "new core".into();
    added.target = Some("new-core".into());
    assert!(a.reconcile_devices(vec![local.clone(), added.clone(), remote.clone()]));
    assert_eq!(a.devices[a.device - 1].id, remote.id);
    assert!(a.work[1].sessions.is_empty());
    assert!(!a.containers.contains_key(&1));
    assert_eq!(a.devices.len(), a.work.len());
    assert_eq!(a.devices.len(), a.policies.len());
    assert!(a.reconcile_devices(vec![local, added]));
    assert_eq!(a.device, 0);
    assert_eq!(a.devices.len(), 2);
    assert_eq!(a.devices.len(), a.work.len());
}

#[test]
fn outside_terminals_move_only_with_a_verified_relay() {
    let (mut a, rx) = queued_app();
    let mut s = disposable_shell();
    s.id = "ext-0123456789abcdef".into();
    s.external = true;
    s.origin = Some(crate::model::ExternalOrigin {
        kind: "terminal".into(),
        tty: "/dev/pts/7".into(),
        leader: crate::model::ProcessIdentity {
            pid: 1234,
            start_ticks: "100".into(),
            native_id: None,
        },
        holder: Some(crate::model::ProcessIdentity {
            pid: 1200,
            start_ticks: "90".into(),
            native_id: None,
        }),
    });
    a.work[0].sessions = vec![s.clone()];
    a.focus = Focus::Workspace;
    a.view = View::Work;
    let enter = |a: &mut App| a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    // Without fresh capabilities CX checks first and never guesses.
    enter(&mut a);
    assert!(a.pending_attach.is_none());
    assert!(!rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::AdoptSession { .. })));
    press(&mut a, 'w');
    assert!(a.pending_attach.is_none());
    a.providers.insert(
        0,
        (
            vec!["adopt-session-v1".into(), "adopt-reptyr-v1".into()],
            transport::now(),
        ),
    );
    // The move is sent asynchronously; a local one gets its sudo password
    // through the broker the event loop services, so nothing blocks here.
    assert!(a.devices[0].target.is_none());
    enter(&mut a);
    assert!(a.pending_attach.is_none());
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::AdoptSession { id, origin, boot_id }
            if id == "ext-0123456789abcdef" && origin.leader.pid == 1234 && boot_id == "test-boot"
    ));
    assert!(a.creating);
    a.creating = false;
    // A remote move with the relay is also sent straight to the helper.
    a.devices[0].target = Some("laptop".into());
    enter(&mut a);
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::AdoptSession { id, .. } if id == "ext-0123456789abcdef"
    ));
    a.devices[0].target = None;
    a.creating = false;
    // Without the relay a default-server tmux row keeps its ordinary attach…
    a.providers
        .insert(0, (vec!["adopt-session-v1".into()], transport::now()));
    a.work[0].sessions[0].id = "$3".into();
    enter(&mut a);
    assert!(a.pending_attach.is_none());
    assert!(a.attach_check.is_some());
    assert!(matches!(rx.try_recv().unwrap().op, Operation::Sessions));
    // …while a bare terminal has nothing to attach to.
    a.work[0].sessions[0].id = "ext-0123456789abcdef".into();
    enter(&mut a);
    assert!(a.pending_attach.is_none());
    assert!(rx.try_recv().is_err());
}

#[test]
fn unified_picker_offers_explicit_native_history() {
    let (mut a, rx) = queued_app();
    a.providers
        .insert(0, (vec!["claude".into()], transport::now()));
    a.start_at(0, "/work".into(), "claude".into());
    assert!(matches!(a.dialog, Some(Dialog::SessionPicker(..))));
    a.dialog_selected = 1;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(&a.dialog, Some(Dialog::Permissions(0, p, prov, true, true)) if p == "/work" && prov == "claude")
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(rx.try_iter().any(|task| matches!(task.op, Operation::Create(spec) if spec.resume && spec.resume_pick && spec.provider == "claude")));
}

#[test]
fn selected_snapshot_rejects_late_reply_and_clears_when_hidden() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions = vec![disposable_shell()];
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.work[0].sessions[0].terminal = Some(crate::model::TerminalIdentity {
        server_pid: 1,
        server_start: "1".into(),
        session_id: "$1".into(),
        created: "1".into(),
    });
    a.work[0].fetched = transport::now();
    assert!(a.refresh_session_preview());
    let first = rx.try_recv().unwrap();
    a.work[0].sessions[0].terminal.as_mut().unwrap().created = "replacement".into();
    assert!(a.refresh_session_preview());
    assert!(
        rx.try_recv().is_err(),
        "a moved selection settles before fetching"
    );
    std::thread::sleep(session_preview::SELECT_DEBOUNCE + Duration::from_millis(5));
    a.refresh_session_preview();
    let second = rx.try_recv().unwrap();
    let reply = |task: Task| Reply {
        device_id: Some("local".into()),
        execution_target: Some(None),
        preview: None,
        device: 0,
        op: task.op,
        generation: task.generation,
        result: Ok(serde_json::json!({"lines":["fixture snapshot"]})),
    };
    a.apply(reply(first));
    assert!(!a.refresh_session_preview()); // Newer request remains in flight.
    a.apply(reply(second));
    // (Tiles are drawn on their device's screen.)
    a.view = View::Work;
    a.device = 1;
    let mut terminal = ratatui::Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let rendered: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(rendered.contains("fixture snapshot"));
    a.view = View::Files;
    assert!(a.refresh_session_preview());
    terminal.draw(|f| render(f, &a)).unwrap();
    let rendered: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(!rendered.contains("fixture snapshot"));
    a.view = View::Files;
    assert!(!a.refresh_session_preview());
    assert!(rx.try_recv().is_err());
}

#[test]
fn selected_snapshot_labels_preserve_titles_and_disambiguate_fallbacks() {
    let mut s = disposable_shell();
    assert_eq!(session_preview::label(&s), "Disposable shell");
    s.name = "shell".into();
    let label = session_preview::label(&s);
    assert!(label.contains("cx-disposable") && label.contains("shell"));
}

#[test]
fn selected_snapshot_requires_live_terminal_and_helper_support() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions = vec![disposable_shell()];
    a.work[0].fetched = transport::now();
    assert!(!a.refresh_session_preview());
    a.work[0].sessions[0].terminal = Some(crate::model::TerminalIdentity {
        server_pid: 1,
        server_start: "1".into(),
        session_id: "$1".into(),
        created: "1".into(),
    });
    assert!(!a.refresh_session_preview()); // Older helper.
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("session-preview-v1".into());
    a.work[0].fetched = 0;
    assert!(!a.refresh_session_preview());
    a.work[0].fetched = transport::now();
    assert!(a.refresh_session_preview());
    assert!(!a.refresh_session_preview());
    assert!(matches!(
        rx.try_recv().unwrap().op,
        Operation::SessionPreview { .. }
    ));
}

#[test]
fn live_pane_focus_input_return_and_runtime_invalidation() {
    let (mut a, rx) = queued_app();
    a.work[0].sessions = vec![disposable_shell()];
    a.providers
        .get_mut(&0)
        .unwrap()
        .0
        .push("live-session-pane-v1".into());
    a.work[0].sessions[0].terminal = Some(crate::model::TerminalIdentity {
        server_pid: 1,
        server_start: "1".into(),
        session_id: "$1".into(),
        created: "1".into(),
    });
    a.work[0].fetched = transport::now();
    a.open_device(0);
    let _ = rx.try_iter().count();
    assert!(a.refresh_session_preview());
    let task = rx.try_recv().unwrap();
    a.apply(Reply {device_id:Some("local".into()),execution_target:Some(None),preview:None,device:0,op:task.op,generation:task.generation,result:Ok(serde_json::json!({"live":true,"pane_id":"%1","styled_lines":["\u{1b}[31mlive screen"],"cursor_x":2,"cursor_y":0,"cursor_visible":true,"bracketed_paste":true,"application_cursor":true}))});
    // A tap on the peeked screen types into it (the same entry point).
    a.type_into_preview();
    assert!(a.pane_focused());
    assert!(rx.try_recv().is_err());
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert!(
        matches!(rx.try_recv().unwrap().op,Operation::SessionPaneInput{hex,..} if hex=="1b4f41")
    );
    a.session_pane_paste("ok");
    assert!(
        matches!(rx.try_recv().unwrap().op,Operation::SessionPaneInput{hex,..} if hex=="1b5b3230307e6f6b1b5b3230317e")
    );
    a.work[0].sessions[0].pid = 999;
    a.work[0].sessions[0].started = "changed".into();
    a.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(
        matches!(rx.try_recv().unwrap().op,Operation::SessionPaneInput{hex,pane_id,..} if hex=="78" && pane_id=="%1")
    );
    let mut terminal = ratatui::Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("live screen"));
    assert!(
        text.contains(" ctrl+\\  done   esc esc  done  typing into the session"),
        "{text}"
    );
    // Ctrl+] (legacy 0x1d, crossterm Ctrl+5) and Ctrl+O now reach the pane.
    for (code, hex) in [(']', "1d"), ('5', "1d"), ('o', "0f")] {
        a.key(KeyEvent::new(KeyCode::Char(code), KeyModifiers::CONTROL));
        assert!(a.pane_focused(), "Ctrl+{code} must not leave input");
        assert!(
            matches!(rx.try_recv().unwrap().op, Operation::SessionPaneInput { hex: sent, .. } if sent == hex),
            "Ctrl+{code}"
        );
    }
    // One Esc is the application's (an agent's interrupt, vim's normal mode); Esc Esc
    // leaves without sending the second. Every Ctrl+\ encoding leaves, sending nothing.
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    a.key(esc);
    assert!(a.pane_focused(), "one Esc stays in the session");
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::SessionPaneInput { hex, .. } if hex == "1b")
    );
    a.key(esc);
    assert!(!a.pane_focused(), "Esc Esc leaves input");
    assert!(rx.try_recv().is_err());
    for key in [
        KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL),
    ] {
        assert!(a.focus_session_pane());
        a.key(key);
        assert!(!a.pane_focused(), "{key:?} did not leave input");
        assert!(rx.try_recv().is_err());
    }
    assert!(a.focus_session_pane());
    a.work[0].sessions.clear();
    a.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(!a.pane_focused());
    assert!(rx.try_recv().is_err());
}

#[test]
fn info_reply_keeps_live_terminal_capability_and_preview_enabled() {
    let (mut a, rx) = queued_app();
    let mut s = disposable_shell();
    s.terminal = Some(crate::model::TerminalIdentity {
        server_pid: 42,
        server_start: "10".into(),
        session_id: "$1".into(),
        created: "20".into(),
    });
    a.work[0].sessions = vec![s];
    a.work[0].fetched = transport::now();
    a.apply(Reply { device_id: None, execution_target: None, preview: None, device: 0,
        op: Operation::Info, generation: a.generation,
        result: Ok(serde_json::json!({"capabilities":["shell","session-preview-v1","live-session-pane-v1"]})) });
    assert!(
        a.providers[&0]
            .0
            .iter()
            .any(|s| s == "live-session-pane-v1"),
        "Info reply discarded live terminal support"
    );
    a.refresh_session_preview();
    assert!(
        rx.try_iter()
            .any(|t| matches!(t.op, Operation::SessionPreview { .. })),
        "valid helper never receives preview request"
    );
}

#[test]
fn session_hover_selects_rendered_row_without_opening() {
    // Spec P16: hover never selects. A click selects the rendered row (via
    // the hit map); tapping the already-selected row is Enter.
    let (mut a, _rx) = file_app();
    let mut terminal = ratatui::Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let buffer = terminal.backend().buffer();
    let y = (0..30)
        .find(|y| {
            (0..60)
                .map(|x| buffer[(x, *y)].symbol())
                .collect::<String>()
                .contains("beta.txt")
        })
        .expect("second row rendered");
    // The current column (yazi's 1:4:3: x20-99 at 160 columns).
    let at = |kind| MouseEvent {
        kind,
        column: 30,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    let area = Rect::new(0, 0, 160, 30);
    assert!(
        !a.mouse(at(MouseEventKind::Moved), area),
        "motion must not redraw"
    );
    assert_eq!(
        a.browser.as_ref().unwrap().selected,
        0,
        "hover selected a row"
    );
    assert!(a.mouse(at(MouseEventKind::Down(event::MouseButton::Left)), area));
    a.mouse(at(MouseEventKind::Up(event::MouseButton::Left)), area);
    assert_eq!(
        a.browser.as_ref().unwrap().selected,
        1,
        "click did not select the rendered row"
    );
    assert!(a.browser.as_ref().unwrap().preview_path.is_none());
    // The second tap on the selected row is Enter (opens), not another select.
    terminal.draw(|f| render(f, &a)).unwrap();
    assert!(a.mouse(at(MouseEventKind::Down(event::MouseButton::Left)), area));
    assert!(a.mouse(at(MouseEventKind::Up(event::MouseButton::Left)), area));
    assert_eq!(
        a.browser.as_ref().unwrap().preview_path.as_deref(),
        Some("/files/beta.txt")
    );
}

#[test]
fn adoption_continues_after_availability_without_second_enter() {
    let (mut a, rx) = queued_app();
    a.providers.clear();
    let mut s = disposable_shell();
    s.id = "ext-proof".into();
    s.external = true;
    s.origin = Some(crate::model::ExternalOrigin {
        kind: "terminal".into(),
        tty: "/dev/pts/1".into(),
        leader: crate::model::ProcessIdentity {
            pid: 42,
            start_ticks: "1".into(),
            native_id: None,
        },
        holder: Some(crate::model::ProcessIdentity {
            pid: 40,
            start_ticks: "1".into(),
            native_id: None,
        }),
    });
    a.work[0].sessions = vec![s.clone()];
    a.open_session(0, s, false);
    let task = rx.try_recv().unwrap();
    assert!(matches!(task.op, Operation::Info));
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Info,
        generation: task.generation,
        result: Ok(serde_json::json!({"capabilities":["adopt-reptyr-v1"]})),
    });
    assert!(
        rx.try_iter()
            .any(|t| matches!(t.op, Operation::AdoptSession { .. })),
        "availability finished but open intent was lost"
    );
}
#[test]
fn loader_content_has_equal_vertical_padding_inside_panel() {
    let (mut a, _) = queued_app();
    a.creating = true;
    let text = capture_app(&a, 120);
    let lines: Vec<_> = text.lines().collect();
    let top = lines
        .iter()
        .position(|l| l.contains("New session") && (l.contains('─') || l.contains('━')))
        .unwrap();
    let first = lines
        .iter()
        .position(|l| l.contains("Starting terminal"))
        .unwrap();
    let last = lines
        .iter()
        .position(|l| l.contains("Preparing the first screen"))
        .unwrap();
    let bottom = (last + 1..lines.len())
        .find(|i| lines[*i].contains(&"─".repeat(40)) || lines[*i].contains(&"━".repeat(40)))
        .unwrap();
    assert_eq!(
        first - top - 1,
        bottom - last - 1,
        "loader content is not vertically centered"
    );
}

#[test]
fn ascii_capability_renders_no_unicode_and_keeps_focus_cues() {
    use super::caps::{with_caps, Caps, ColorDepth};
    let ascii = Caps {
        unicode: false,
        color: ColorDepth::None,
        ..Caps::default()
    };
    let (files, _rx) = file_app();
    let (sessions, _rx2) = queued_app();
    for (name, app) in [("files", &files), ("sessions", &sessions)] {
        for (w, h) in [(40, 20), (80, 24), (120, 40)] {
            with_caps(ascii, || {
                let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
                t.draw(|f| render(f, app)).unwrap();
                let buffer = t.backend().buffer();
                let text = buffer
                    .content
                    .chunks(w as usize)
                    .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(text.is_ascii(), "{name} {w}x{h}:\n{text}");
                // The focused zone is `[LABEL]` or its selection `>` / `[ ]` (ASCII), and
                // keycaps are bold letters: no cell is reversed (a reversed cell is a
                // painted background on a transparent terminal).
                assert!(
                    text.contains("> ") || text.contains('['),
                    "{name} {w}x{h}:\n{text}"
                );
                assert!(buffer
                    .content
                    .iter()
                    .any(|c| c.modifier.contains(Modifier::BOLD)));
                assert!(!buffer
                    .content
                    .iter()
                    .any(|c| c.modifier.contains(Modifier::REVERSED)));
                assert!(buffer
                    .content
                    .iter()
                    .all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
            });
        }
    }
}

/// Spec 5: exactly one focused region. With a modal overlay open, the panels
/// behind it lose the heavy border, the accent chip and the accent selection.
#[test]
fn only_the_overlay_looks_focused_while_it_owns_input() {
    let draw = |a: &App| {
        let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
        t.draw(|f| render(f, a)).unwrap();
        t.backend().buffer().clone()
    };
    // A focused zone label: its bar `▌` right before the label's capitals.
    let bars = |b: &ratatui::buffer::Buffer| {
        let w = usize::from(b.area.width);
        (0..b.content.len().saturating_sub(1))
            .filter(|&i| (i + 1) % w != 0)
            .filter(|&i| b.content[i].symbol() == "▌")
            .filter(|&i| {
                b.content[i + 1]
                    .symbol()
                    .chars()
                    .all(|c| c.is_ascii_uppercase())
            })
            .count()
    };
    // The focused zone label's cell, found on the hub without overlays (the palette
    // has a `SESSIONS` heading of its own).
    let at = std::cell::Cell::new(None);
    let label = |b: &ratatui::buffer::Buffer| {
        let (x, y) = at.get().unwrap_or_else(|| {
            let p = (0..b.area.height)
                .flat_map(|y| (0..b.area.width).map(move |x| (x, y)))
                .find(|&(x, y)| b[(x, y)].symbol() == "S" && b[(x + 1, y)].symbol() == "E")
                .unwrap();
            at.set(Some(p));
            p
        });
        b[(x, y)].clone()
    };
    let (mut a, _) = queued_app();
    a.work[0].sessions.push(disposable_shell());
    a.open_device(0);
    // The tiles' `SESSIONS` label is the focused zone's.
    let base = draw(&a);
    assert_eq!(bars(&base), 1, "one focused zone without overlays");
    assert!(label(&base).modifier.contains(Modifier::BOLD));
    // The palette dims the screen behind it: its zones drop the focused treatment.
    a.input = Some(Input::Palette);
    let over = draw(&a);
    let behind = label(&over);
    assert!(
        !behind.modifier.contains(Modifier::BOLD),
        "focused label behind the palette"
    );
    assert_ne!(behind.fg, label(&base).fg);
    a.input = None;
    // Help owns the frame: one focused block, its own.
    a.help = true;
    assert_eq!(bars(&draw(&a)), 1);
}

/// 16 colors: the focused row of a dialog list is bold accent ink with no cell behind
/// it (terminals are often transparent); its bar marks it.
#[test]
fn ansi16_focused_row_paints_no_background() {
    let c = caps::Caps {
        color: caps::ColorDepth::Ansi16,
        ..caps::Caps::default()
    };
    let style = theme::selection_for(true, c);
    assert!(style.add_modifier.contains(Modifier::BOLD));
    assert!(!style.add_modifier.contains(Modifier::REVERSED));
    assert_eq!(style.bg, None);
}

fn page(dir: &str, from: usize, to: usize, next: Option<usize>, total: usize) -> Value {
    let entries = (from..to)
        .map(|i| serde_json::json!({"name":format!("e{i:06}"),"path":format!("{dir}/e{i:06}"),"kind":"file","size":i,
            "identity":r#"{"size":0,"modified":1999999999,"device":1,"inode":1}"#}))
        .collect::<Vec<_>>();
    serde_json::json!({"path":dir,"display_path":dir,"entries":entries,"next_offset":next,
        "order":crate::files::LIST_ORDER,"total":total})
}
#[test]
fn ordered_listing_pages_append_incrementally_beyond_the_old_cap() {
    let (mut a, rx) = queued_app();
    a.browser = Some(Browser::new(0, "/big".into()));
    a.view = View::Files;
    let total = 24_000;
    let mut offset = 0;
    while offset < total {
        let end = (offset + 4000).min(total);
        let next = (end < total).then_some(end);
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            preview: None,
            device: 0,
            op: if offset == 0 {
                Operation::List {
                    path: "/big".into(),
                }
            } else {
                Operation::ListPage {
                    path: "/big".into(),
                    offset: offset as u64,
                    limit: 4000,
                }
            },
            generation: a.generation,
            result: Ok(page("/big", offset, end, next, total)),
        });
        // Search caches extend with each page instead of being rebuilt from scratch.
        a.browser.as_mut().unwrap().search = "e0000".into();
        assert!(!browser_matches(a.browser.as_ref().unwrap()).is_empty());
        a.browser.as_mut().unwrap().search.clear();
        offset = end;
    }
    let b = a.browser.as_ref().unwrap();
    assert_eq!(a.visible_entries().len(), total);
    assert_eq!(b.entries[total - 1].name, "e023999");
    assert_eq!(
        b.entries[0].modified,
        Some(1),
        "seconds from the identity's nanoseconds"
    );
    // Continuations asked for the larger page once the helper reported its order.
    let limits: Vec<u32> = rx
        .try_iter()
        .filter_map(|t| match t.op {
            Operation::ListPage { limit, .. } => Some(limit),
            _ => None,
        })
        .collect();
    assert!(
        !limits.is_empty() && limits.iter().all(|l| *l == 4000),
        "{limits:?}"
    );
}
/// A continuation whose snapshot the helper no longer holds lists again from the top,
/// keeping the selection (a reread at the old offset would duplicate or skip rows).
#[test]
fn listing_restart_relists_from_the_top_and_keeps_the_selection() {
    let (mut a, rx) = queued_app();
    a.browser = Some(Browser::new(0, "/big".into()));
    a.view = View::Files;
    let reply = |a: &App, op, value| Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op,
        generation: a.generation,
        result: Ok(value),
    };
    let first = reply(
        &a,
        Operation::List {
            path: "/big".into(),
        },
        page("/big", 0, 4000, Some(4000), 6000),
    );
    a.apply(first);
    a.browser.as_mut().unwrap().selected = 7;
    rx.try_iter().count();
    let restart = reply(
        &a,
        Operation::ListPage {
            path: "/big".into(),
            offset: 4000,
            limit: 4000,
        },
        serde_json::json!({"restart":true,"entries":[],"next_offset":null,"truncated":true}),
    );
    a.apply(restart);
    let sent: Vec<_> = rx.try_iter().map(|t| t.op).collect();
    assert!(
        matches!(sent.as_slice(), [Operation::List { path }] if path == "/big"),
        "{sent:?}"
    );
    let b = a.browser.as_ref().unwrap();
    assert_eq!(b.entries.len(), 4000, "the restart reply adds no rows");
    assert!(b.loading);
    assert_eq!(b.restore_selection.as_deref(), Some("/big/e000007"));
}
#[test]
fn streamed_preview_chunks_extend_the_retained_layout() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.entries[0].size = 300_000;
    let first: String = (0..10).map(|i| format!("line {i}\n")).collect();
    b.preview_path = Some("/files/alpha.txt".into());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Preview { path: "/files/alpha.txt".into() },
        generation: a.generation,
        result: Ok(serde_json::json!({"text":first,"truncated":true,"binary":false,"kind":"text","title":"x"})),
    });
    let read = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::ReadChunk {
                offset, identity, ..
            } => Some((offset, identity)),
            _ => None,
        })
        .expect("truncated text starts streaming");
    assert_eq!(read, (0, "identity-alpha.txt".into()));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render(f, &a)).unwrap();
    let chunk = |offset: u64, from: usize, to: usize, limit: u32| {
        let text: String = (from..to).map(|i| format!("line {i}\n")).collect();
        let mut data = text.clone().into_bytes();
        data.resize(limit as usize, b'x'); // a partial trailing line is not consumed
        let op = Operation::ReadChunk {
            path: "/files/alpha.txt".into(),
            offset,
            limit,
            identity: "identity-alpha.txt".into(),
        };
        use base64::Engine;
        let value =
            serde_json::json!({"data":base64::engine::general_purpose::STANDARD.encode(&data)});
        (stream_chunk(&op, &value), op, value, text.len() as u64)
    };
    let (prepared, op, value, consumed) = chunk(0, 0, 2000, 20_000);
    assert_eq!(
        prepared.as_ref().unwrap().chunk.as_ref().unwrap().consumed,
        consumed
    );
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: prepared,
        device: 0,
        op,
        generation: a.generation,
        result: Ok(value),
    });
    let b = a.browser.as_ref().unwrap();
    assert!(b.preview.as_deref().unwrap().contains("line 1999\n"));
    assert!(!b.preview.as_deref().unwrap().contains('x'));
    // End follows the stream; the retained layout's row count drives the scroll.
    a.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let next = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::ReadChunk { offset, .. } => Some(offset),
            _ => None,
        })
        .expect("next chunk requested");
    assert_eq!(next, consumed);
    let (prepared, op, value, _) = chunk(consumed, 2000, 2100, 131_072);
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: prepared,
        device: 0,
        op,
        generation: a.generation,
        result: Ok(value),
    });
    terminal.draw(|f| render(f, &a)).unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(
        text.contains("line 2099"),
        "end of the streamed file is reachable"
    );
}

/// Opens `name` (`file` is its content) as a truncated `kind` preview showing `window`.
fn streamed_preview(
    name: &str,
    file: &[u8],
    kind: &str,
    window: &str,
) -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = file_app();
    a.focus = Focus::Workspace;
    let path = format!("/files/{name}");
    let b = a.browser.as_mut().unwrap();
    b.entries[0].name = name.into();
    b.entries[0].path = path.clone();
    b.entries[0].size = file.len() as u64;
    b.preview_path = Some(path.clone());
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Preview { path: path.clone() },
        generation: a.generation,
        result: Ok(serde_json::json!({"path":path,"text":window,"truncated":true,"binary":false,"kind":kind,"title":"x"})),
    });
    (a, rx)
}
/// Answers the requested `ReadChunk` from `file` the way the request worker does;
/// false when the stream asked for nothing.
fn feed_chunk(a: &mut App, rx: &mpsc::Receiver<Task>, file: &[u8]) -> bool {
    use base64::Engine;
    let Some(op) = rx
        .try_iter()
        .map(|t| t.op)
        .find(|op| matches!(op, Operation::ReadChunk { .. }))
    else {
        return false;
    };
    let Operation::ReadChunk { offset, limit, .. } = &op else {
        unreachable!()
    };
    let start = (*offset as usize).min(file.len());
    let data = &file[start..(start + *limit as usize).min(file.len())];
    let value = serde_json::json!({"data":base64::engine::general_purpose::STANDARD.encode(data)});
    let prepared = stream_chunk(&op, &value);
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: prepared,
        device: 0,
        op,
        generation: a.generation,
        result: Ok(value),
    });
    true
}
fn lab_preview_of(a: &App) -> crate::ui::views::state::LabPreview {
    viewmodel::ViewModel::from(a).state.files.previews[0].clone()
}
/// Markdown is laid out whole: its chunks replace the helper's window once, when the
/// stream ends, instead of re-laying out the growing text after every chunk.
#[test]
fn markdown_stream_installs_its_text_once() {
    let file: String = (0..30_000).map(|i| format!("paragraph {i}\n\n")).collect();
    let window = &file[..32 * 1024];
    let (mut a, rx) = streamed_preview("notes.markdown", file.as_bytes(), "markdown", window);
    let revision = a.browser.as_ref().unwrap().preview_revision;
    assert!(feed_chunk(&mut a, &rx, file.as_bytes()));
    let b = a.browser.as_ref().unwrap();
    assert!(
        b.preview.as_deref() == Some(window),
        "the window stays until the end"
    );
    assert_eq!(b.preview_revision, revision);
    while feed_chunk(&mut a, &rx, file.as_bytes()) {}
    let b = a.browser.as_ref().unwrap();
    assert!(b.preview.as_deref() == Some(file.as_str()));
    assert_eq!(b.preview_revision, revision.wrapping_add(1), "one layout");
    let p = lab_preview_of(&a);
    assert_eq!(p.kind, crate::ui::views::state::PreviewKind::Markdown);
    assert_eq!((p.lines, p.note), (60_000, None));
    assert!(
        p.text.lines().count() <= 120,
        "the view gets a screenful, not the file"
    );
}
/// A preview that stops at the stream limit says so in its header, and G (End) reaches
/// the end of what loaded even past 100,000 rows, following the stream there.
#[test]
fn a_preview_cut_at_the_limit_says_so_and_g_reaches_its_end() {
    let file: String = (0..500_000).map(|i| format!("item-{i:07}\n")).collect();
    let (mut a, rx) = streamed_preview("big.log", file.as_bytes(), "text", &file[..32 * 1024]);
    assert_eq!(lab_preview_of(&a).note, None, "streaming, not partial yet");
    capture_app(&a, 120);
    a.key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
    while feed_chunk(&mut a, &rx, file.as_bytes()) {}
    let b = a.browser.as_ref().unwrap();
    assert!(b.preview.as_deref().unwrap().lines().count() > 300_000);
    assert!(
        b.preview_scroll.get() >= doc_max_scroll(b),
        "G followed to the end"
    );
    let last = b
        .preview
        .as_deref()
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_owned();
    let p = lab_preview_of(&a);
    assert_eq!(p.kind, crate::ui::views::state::PreviewKind::Source("text"));
    assert_eq!(p.note.as_deref(), Some("first 4.1 MiB of 6.2 MiB"));
    let screen = Terminal::new(TestBackend::new(160, 30))
        .map(|mut t| {
            t.draw(|f| render(f, &a)).unwrap();
            t.backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        })
        .unwrap();
    assert!(screen.contains("first 4.1 MiB of 6.2 MiB"), "{screen}");
    assert!(
        screen.contains(&last),
        "the last loaded line is on screen: {last}"
    );
    press(&mut a, 'g');
    press(&mut a, 'g');
    assert_eq!(a.browser.as_ref().unwrap().preview_scroll.get(), 0);
    // A counted move that happens to land on the end does not start following.
    a.key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
    press(&mut a, 'k');
    for c in "1000j".chars() {
        press(&mut a, c);
    }
    assert!(!a.browser.as_ref().unwrap().stream.as_ref().unwrap().follow);
}
/// A line longer than a chunk ends the stream there instead of being broken into lines
/// (and its characters into U+FFFD) at the chunk boundary.
#[test]
fn a_line_longer_than_a_chunk_ends_the_stream_unbroken() {
    let mut file = "a".repeat(131_071);
    file.push('é');
    file.push_str(&"b".repeat(200_000));
    let window = &file[..32 * 1024];
    let (mut a, rx) = streamed_preview("one-line.json", file.as_bytes(), "code", window);
    assert!(feed_chunk(&mut a, &rx, file.as_bytes()));
    assert!(
        !feed_chunk(&mut a, &rx, file.as_bytes()),
        "the stream ended"
    );
    let b = a.browser.as_ref().unwrap();
    assert!(b.preview.as_deref() == Some(window));
    let p = lab_preview_of(&a);
    assert_eq!(p.kind, crate::ui::views::state::PreviewKind::Source("code"));
    assert_eq!((p.lines, p.note.as_deref()), (1, Some("partial")));
}
/// A streamed code preview keeps one copy of its highlighted lines: chunks extend the
/// retained layout, not also the preview's `styled` lines.
#[test]
fn streamed_code_keeps_one_copy_of_its_highlighted_lines() {
    let file: String = (0..40_000).map(|i| format!("let x{i} = {i};\n")).collect();
    let (mut a, rx) = streamed_preview("big.rs", file.as_bytes(), "code", &file[..32 * 1024]);
    assert!(feed_chunk(&mut a, &rx, file.as_bytes()));
    capture_app(&a, 120);
    let first = a
        .browser
        .as_ref()
        .unwrap()
        .preview_rich
        .as_ref()
        .unwrap()
        .styled
        .as_ref()
        .unwrap()
        .len();
    while feed_chunk(&mut a, &rx, file.as_bytes()) {}
    let b = a.browser.as_ref().unwrap();
    let text = b.preview.as_deref().unwrap();
    assert!(text == file);
    assert_eq!(
        b.preview_rich
            .as_ref()
            .unwrap()
            .styled
            .as_ref()
            .unwrap()
            .len(),
        first
    );
    assert_eq!(preview_display_lines(b, text).len(), 40_000);
    assert_eq!(lab_preview_of(&a).lines, 40_000);
}
/// With a preview open, h (←) goes back to the list like Esc, not to the parent folder;
/// Space pages down like a pager.
#[test]
fn preview_h_returns_to_the_list_and_space_pages() {
    let file: String = (0..2000).map(|i| format!("line {i}\n")).collect();
    let (mut a, _rx) = streamed_preview("alpha.txt", file.as_bytes(), "text", &file);
    capture_app(&a, 80);
    press(&mut a, ' ');
    let b = a.browser.as_ref().unwrap();
    assert!(b.preview.is_some());
    assert!(b.preview_scroll.get() > 1, "{}", b.preview_scroll.get());
    press(&mut a, 'h');
    let b = a.browser.as_ref().unwrap();
    assert!(b.preview.is_none());
    assert_eq!(b.path, "/files", "still in the file's folder");
    assert_eq!(b.selected, 0, "the file stays selected");
}

/// Regression: an outdated inline-peek reply (file A, still in flight after the
/// selection moved to B) must never open the full-screen preview, and must not
/// replace the peek of B. While B loads, the previous peek frame is shown dimmed.
/// A PDF page read takes seconds: Enter on a file whose peek read is still in
/// flight waits for that reply instead of queueing a second read behind it.
#[test]
fn enter_waits_for_the_inflight_peek_read_instead_of_reading_twice() {
    use std::time::{Duration, Instant};
    let (mut a, rx) = file_app();
    let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
    terminal.draw(|frame| render(frame, &a)).unwrap();
    let now = Instant::now();
    a.files_tick(now);
    a.files_tick(now + Duration::from_millis(200));
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Preview { path } if path == "/files/alpha.txt")
    );
    let generation = a.generation;
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        a.browser.as_ref().unwrap().preview_path.as_deref() == Some("/files/alpha.txt"),
        "Enter did not open the preview"
    );
    assert!(
        rx.try_iter()
            .all(|t| !matches!(t.op, Operation::Preview { .. })),
        "Enter queued a second read of the same file"
    );
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation,
        op: Operation::Preview {
            path: "/files/alpha.txt".into(),
        },
        preview: None,
        result: Ok(serde_json::json!({"kind":"text","text":"AAA"})),
    });
    let b = a.browser.as_ref().unwrap();
    assert!(
        b.preview.as_deref().is_some_and(|p| p.contains("AAA")),
        "{:?}",
        b.preview
    );
    assert!(b.peek.is_none());
}

#[test]
fn stale_peek_reply_never_opens_the_full_preview() {
    use std::time::{Duration, Instant};
    let (mut a, rx) = file_app();
    let draw = |a: &App| {
        let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
        terminal.draw(|frame| render(frame, a)).unwrap();
        terminal.backend().buffer().clone()
    };
    let settle = |a: &mut App| {
        let now = Instant::now();
        a.files_tick(now);
        a.files_tick(now + Duration::from_millis(200));
    };
    let reply = |a: &mut App, path: &str, text: &str| {
        let generation = a.generation;
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 0,
            generation,
            op: Operation::Preview { path: path.into() },
            preview: None,
            result: Ok(serde_json::json!({"kind":"text","text":text})),
        });
    };
    draw(&a);
    assert!(a.browser.as_ref().unwrap().peek_shown.get());
    settle(&mut a);
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Preview { path } if path == "/files/alpha.txt")
    );
    press(&mut a, 'j');
    settle(&mut a);
    assert!(
        matches!(rx.try_recv().unwrap().op, Operation::Preview { path } if path == "/files/beta.txt")
    );
    // The late reply for alpha arrives first.
    reply(&mut a, "/files/alpha.txt", "AAA");
    let b = a.browser.as_ref().unwrap();
    assert_eq!(
        b.preview_path, None,
        "stale peek reply opened the full preview"
    );
    assert_eq!(b.preview, None);
    let peek = b.peek.as_ref().unwrap();
    assert_eq!(peek.preview_path.as_deref(), Some("/files/beta.txt"));
    assert_ne!(peek.preview.as_deref(), Some("AAA"));
    reply(&mut a, "/files/beta.txt", "BBB");
    let b = a.browser.as_ref().unwrap();
    assert_eq!(b.preview, None);
    assert_eq!(b.peek.as_ref().unwrap().preview.as_deref(), Some("BBB"));
    // Moving on to gamma keeps BBB on screen, dimmed, until gamma's reply arrives.
    press(&mut a, 'j');
    settle(&mut a);
    let buffer = draw(&a);
    let width = buffer.area.width as usize;
    // The peek's "BBB" cells (not the "15 B" size column beside them) are dimmed.
    let dimmed = buffer.content.chunks(width).any(|row| {
        row.windows(3).any(|w| {
            w.iter()
                .all(|c| c.symbol() == "B" && c.modifier.contains(ratatui::style::Modifier::DIM))
        })
    });
    assert!(
        dimmed,
        "the previous peek frame must stay visible and dimmed"
    );
    // A stray Preview reply nobody asked for never opens the full preview either.
    reply(&mut a, "/files/.secret", "SSS");
    assert_eq!(a.browser.as_ref().unwrap().preview, None);
}

/// Regression: the runtime answers a queued read it cancelled (superseded by a newer
/// navigation read) with `Ok(Null)` at the old generation. For an inline peek that is
/// a cancellation: neither the peek nor the next Enter may show "Preview unavailable",
/// and the peek is requested again.
#[test]
fn superseded_peek_reply_is_a_cancellation_not_content() {
    use std::time::{Duration, Instant};
    let (mut a, rx) = file_app();
    let draw = |a: &App| {
        let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
        terminal.draw(|frame| render(frame, a)).unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    };
    let settle = |a: &mut App| {
        let now = Instant::now();
        a.files_tick(now);
        a.files_tick(now + Duration::from_millis(200));
    };
    let cancelled = |a: &mut App, generation: u64| {
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 0,
            generation,
            op: Operation::Preview {
                path: "/files/alpha.txt".into(),
            },
            preview: None,
            result: Ok(Value::Null),
        });
    };
    let peek_requests = |rx: &mpsc::Receiver<Task>| {
        rx.try_iter()
            .filter(|t| matches!(&t.op, Operation::Preview { path } if path == "/files/alpha.txt"))
            .map(|t| t.generation)
            .collect::<Vec<_>>()
    };
    draw(&a);
    settle(&mut a);
    let first = peek_requests(&rx);
    assert_eq!(first.len(), 1, "peek requested once");
    // (a) A refresh supersedes the queued peek while the selection stays put.
    a.refresh_browser();
    let _ = rx.try_iter().count();
    cancelled(&mut a, first[0]);
    let b = a.browser.as_ref().unwrap();
    assert!(b.peek.as_ref().is_none_or(|p| !p
        .preview
        .as_deref()
        .unwrap_or("")
        .contains("unavailable")));
    assert!(!draw(&a).contains("Preview unavailable"));
    a.files_tick(Instant::now() + Duration::from_millis(200));
    a.flush_hover(); // hover prefetches leave after the frame
    let again = peek_requests(&rx);
    assert_eq!(again.len(), 1, "cancelled peek is requested again");
    // (b) Enter waits for the in-flight peek read; when that read comes back
    // cancelled, Enter's preview reads the file itself. After Esc, Enter reads again.
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(peek_requests(&rx).is_empty(), "Enter queued a second read");
    cancelled(&mut a, again[0]);
    assert_eq!(
        peek_requests(&rx).len(),
        1,
        "Enter did not read after the peek read was cancelled"
    );
    let b = a.browser.as_ref().unwrap();
    assert!(!b.preview.as_deref().unwrap_or("").contains("unavailable"));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().preview, None, "Esc closes");
    assert!(!draw(&a).contains("Preview unavailable"));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let b = a.browser.as_ref().unwrap();
    assert!(
        !b.preview.as_deref().unwrap_or("").contains("unavailable"),
        "open_preview reused a cancelled peek"
    );
    assert!(!draw(&a).contains("Preview unavailable"));
}

/// Evidence dump (not a check): renders the dimmed loading peek (spec 12.5) and the
/// directory item counts at the review sizes, as lab_png cell grids for
/// `python tests/pty_lib.py png` (pyte drops SGR 2, so PTY captures cannot show dim).
/// Run: CX_FILES_CAPTURE_DIR=dir cargo test loading_peek_capture_dump -- --ignored
#[test]
#[ignore]
fn loading_peek_capture_dump() {
    use std::time::{Duration, Instant};
    let Some(dir) = std::env::var_os("CX_FILES_CAPTURE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = |name: &str, kind: &str, size: u64| Entry {
        name: name.into(),
        path: format!("/home/fixture/projects/cx-demo/{name}"),
        kind: kind.into(),
        size,
        identity: None,
        hidden: name.starts_with('.'),
        rename_name: Some(name.into()),
        modified: Some(transport::now() as i64 - 120),
        mode: None,
        target_kind: None,
    };
    for (cols, rows) in [(40u16, 20u16), (80, 24), (120, 40), (200, 60)] {
        let (mut a, _rx) = queued_app();
        let mut b = Browser::new(0, "/home/fixture/projects/cx-demo".into());
        b.entries = vec![
            entry("docs", "directory", 4096),
            entry("src", "directory", 4096),
            entry(".gitignore", "file", 9),
            entry("Cargo.toml", "file", 312),
            entry("README.md", "file", 1840),
            entry("data.bin", "file", 14_000),
        ]
        .into();
        b.selected = 2;
        a.browser = Some(b);
        a.view = View::Files;
        let settle = |a: &mut App| {
            let now = Instant::now();
            a.files_tick(now);
            a.files_tick(now + Duration::from_millis(200));
        };
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal.draw(|f| render(f, &a)).unwrap();
        settle(&mut a);
        let generation = a.generation;
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            device: 0,
            generation,
            op: Operation::Preview {
                path: "/home/fixture/projects/cx-demo/Cargo.toml".into(),
            },
            preview: None,
            result: Ok(serde_json::json!({"kind":"text","text":
                "[package]\nname = \"cx-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"})),
        });
        press(&mut a, 'j');
        settle(&mut a);
        terminal.draw(|f| render(f, &a)).unwrap();
        let buffer = terminal.backend().buffer();
        // tests/lab_png.py cell format: [symbol, fg, bg, modifier bits]; colors are
        // null (default), a palette index or "#rrggbb".
        let color = |c: Color| match c {
            Color::Reset => serde_json::Value::Null,
            Color::Rgb(r, g, b) => serde_json::json!(format!("#{r:02x}{g:02x}{b:02x}")),
            Color::Indexed(i) => serde_json::json!(i),
            named => serde_json::json!([
                Color::Black,
                Color::Red,
                Color::Green,
                Color::Yellow,
                Color::Blue,
                Color::Magenta,
                Color::Cyan,
                Color::Gray,
                Color::DarkGray,
                Color::LightRed,
                Color::LightGreen,
                Color::LightYellow,
                Color::LightBlue,
                Color::LightMagenta,
                Color::LightCyan,
                Color::White,
            ]
            .iter()
            .position(|c| *c == named)),
        };
        let cells: Vec<Vec<_>> = buffer
            .content
            .chunks(cols as usize)
            .map(|row| {
                row.iter()
                    .map(|c| {
                        serde_json::json!([c.symbol(), color(c.fg), color(c.bg), c.modifier.bits()])
                    })
                    .collect()
            })
            .collect();
        let doc = serde_json::json!({"cols": cols, "rows": rows, "cells": cells});
        std::fs::write(
            dir.join(format!("files-loading-peek-{cols}x{rows}.json")),
            doc.to_string(),
        )
        .unwrap();
        let text: Vec<String> = buffer
            .content
            .chunks(cols as usize)
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
            .collect();
        std::fs::write(
            dir.join(format!("files-loading-peek-{cols}x{rows}.txt")),
            text.join("\n") + "\n",
        )
        .unwrap();
    }
}

/// A file app whose first rows are folders `/files/dir0..dirN`, drawn wide enough for
/// the inline peek.
fn folder_app(count: usize) -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    let mut entries: Vec<Entry> = (0..count)
        .map(|i| Entry {
            name: format!("dir{i}"),
            path: format!("/files/dir{i}"),
            kind: "directory".into(),
            size: 4096,
            identity: None,
            hidden: false,
            rename_name: Some(format!("dir{i}")),
            modified: None,
            mode: None,
            target_kind: None,
        })
        .collect();
    entries.extend(b.entries.iter().cloned());
    b.entries = entries.into();
    (a, rx)
}
fn draw_text(a: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
    terminal.draw(|frame| render(frame, a)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect()
}
fn settle_files(a: &mut App) {
    let now = std::time::Instant::now();
    a.files_tick(now);
    a.files_tick(now + std::time::Duration::from_millis(200));
}
fn listed(rx: &mpsc::Receiver<Task>) -> Vec<(String, u64)> {
    rx.try_iter()
        .filter_map(|t| match t.op {
            Operation::List { path } => Some((path, t.generation)),
            _ => None,
        })
        .collect()
}
fn list_reply(a: &mut App, path: &str, generation: u64, result: Result<Value>) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation,
        op: Operation::List { path: path.into() },
        preview: None,
        result,
    });
}

/// Folder prefetch (review: untested): a settled folder queues one List; outdated,
/// cancelled and failed replies are never cached (and outdated ones ask again); at
/// most 4 prefetches are in flight, and a skipped folder is retried once a slot frees.
#[test]
fn folder_prefetch_caches_valid_replies_and_stays_bounded() {
    let (mut a, rx) = folder_app(6);
    draw_text(&a);
    settle_files(&mut a);
    let (path, generation) = listed(&rx).pop().unwrap();
    assert_eq!(path, "/files/dir0");
    // A refresh outdates it; the stale (or cancelled `Ok(Null)`) reply is dropped and
    // the peek asks again instead of caching nothing as an empty folder.
    a.generation += 1;
    list_reply(&mut a, &path, generation, Ok(Value::Null));
    assert!(a.browser_cache.is_empty());
    a.files_tick(std::time::Instant::now() + std::time::Duration::from_millis(400));
    a.flush_hover(); // hover prefetches leave after the frame
    let again = listed(&rx);
    assert_eq!(again, vec![(path.clone(), a.generation)]);
    // A failure is dropped silently: no cache entry, no notice, no "Empty folder".
    let generation = a.generation;
    list_reply(&mut a, &path, generation, Err(anyhow::anyhow!("denied")));
    assert!(a.browser_cache.is_empty());
    assert!(a.notice.is_empty(), "{}", a.notice);
    assert!(!draw_text(&a).contains("Empty folder"));
    // Bound: dir1..dir4 fill the 4 slots; dir5 waits.
    for _ in 1..6 {
        press(&mut a, 'j');
        settle_files(&mut a);
    }
    let sent: Vec<String> = listed(&rx).into_iter().map(|(p, _)| p).collect();
    assert_eq!(
        sent,
        ["/files/dir1", "/files/dir2", "/files/dir3", "/files/dir4"]
    );
    assert_eq!(a.browser.as_ref().unwrap().prefetch.len(), 4);
    let entries = serde_json::json!({"entries":[]});
    let generation = a.generation;
    list_reply(&mut a, "/files/dir1", generation, Ok(entries));
    assert!(a
        .browser_cache
        .keys()
        .any(|(_, path, _)| path == "/files/dir1"));
    a.files_tick(std::time::Instant::now() + std::time::Duration::from_millis(400));
    a.flush_hover(); // hover prefetches leave after the frame
    assert_eq!(listed(&rx), vec![("/files/dir5".into(), a.generation)]);
}

/// Files bench (100k sibling folder, 43 ms -> 89 ms): Enter on a folder whose settled
/// prefetch is still in flight waits for that reply instead of queueing a second List
/// behind it; a prefetch that comes back empty-handed (dropped, failed) reads again.
#[test]
fn entering_a_folder_being_prefetched_uses_the_prefetch_reply() {
    let (mut a, rx) = folder_app(2);
    draw_text(&a);
    settle_files(&mut a);
    let (path, generation) = listed(&rx).pop().unwrap();
    assert_eq!(path, "/files/dir0");
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().path, path);
    assert!(listed(&rx).is_empty(), "no second read of the folder");
    let entries = serde_json::json!({"entries":[{"name":"inner.txt","path":"/files/dir0/inner.txt","kind":"file","size":1}]});
    list_reply(&mut a, &path, generation, Ok(entries));
    let b = a.browser.as_ref().unwrap();
    assert!(
        !b.loading && b.entries.len() == 1,
        "the prefetch is the listing"
    );
    // Dropped as superseded (`Ok(Null)`): the folder is read again.
    let (mut a, rx) = folder_app(2);
    draw_text(&a);
    settle_files(&mut a);
    let (path, generation) = listed(&rx).pop().unwrap();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    list_reply(&mut a, &path, generation, Ok(Value::Null));
    assert_eq!(listed(&rx), vec![(path, a.generation)]);
}

/// Perf 4: a code preview paints as plain text first; the worker's later `highlight`
/// reply styles it without counting as a request, and never styles other text.
#[test]
fn code_preview_paints_plain_then_highlights() {
    let (mut a, _rx) = file_app();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let path = "/files/alpha.txt";
    let text = "fn main() {}\n";
    let value = serde_json::json!({"kind":"code","text":text,"path":"x.rs"});
    let generation = a.generation;
    let reply = |preview, result| Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation,
        op: Operation::Preview { path: path.into() },
        preview: Some(preview),
        result,
    };
    a.apply(reply(RichPreview::plain(&value), Ok(value.clone())));
    let b = a.browser.as_ref().unwrap();
    assert_eq!(b.preview.as_deref(), Some(text));
    assert!(
        b.preview_rich.as_ref().unwrap().styled.is_none(),
        "plain first"
    );
    let pending = a.pending_requests.get();
    // Highlighting of some other text (an older read of the file) is ignored.
    a.apply(reply(
        highlighted_preview("fn old() {}\n".into(), "x.rs"),
        Ok(Value::Null),
    ));
    assert!(a
        .browser
        .as_ref()
        .unwrap()
        .preview_rich
        .as_ref()
        .unwrap()
        .styled
        .is_none());
    a.apply(reply(
        highlighted_preview(text.into(), "x.rs"),
        Ok(Value::Null),
    ));
    let b = a.browser.as_ref().unwrap();
    let styled = b
        .preview_rich
        .as_ref()
        .unwrap()
        .styled
        .as_ref()
        .expect("highlighted");
    assert!(styled
        .iter()
        .flat_map(|l| &l.spans)
        .any(|s| s.style.fg.is_some()));
    assert_eq!(b.preview.as_deref(), Some(text));
    assert_eq!(
        a.pending_requests.get(),
        pending,
        "a highlight is not a request"
    );
}

/// Perf 4 (worker side): the request worker replies with the plain preview before it
/// highlights, then sends the highlighting as a second reply.
#[test]
fn preview_worker_replies_before_highlighting() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
    let (tx, rx) = mpsc::sync_channel(4);
    let (reply_tx, replies) = mpsc::channel::<Reply>();
    start_task_workers(rx, reply_tx);
    tx.send(Task {
        device: 0,
        execution: app().devices[0].clone(),
        op: Operation::Preview {
            path: crate::files::encode_path(&file),
        },
        generation: 7,
        hover: false,
    })
    .unwrap();
    let wait = std::time::Duration::from_secs(10);
    let first = replies.recv_timeout(wait).unwrap();
    let rich = first.preview.as_ref().unwrap();
    assert_eq!(rich.kind, "code");
    assert!(rich.styled.is_none(), "first reply is plain");
    let second = replies.recv_timeout(wait).unwrap();
    assert_eq!(second.generation, 7);
    let chunk = second.preview.unwrap().chunk.unwrap();
    assert_eq!(
        Some(chunk.text.as_str()),
        first.result.as_ref().unwrap()["text"].as_str()
    );
    assert!(chunk.lines.is_some());
}

#[test]
fn yazi_ctrl_c_closes_a_tab_and_dash_stays_in_files() {
    let (mut a, _rx) = file_app();
    press(&mut a, 't');
    press(&mut a, 't');
    assert_eq!(a.yz.tabs.len(), 2);
    a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(a.yz.tabs.len(), 1);
    assert!(!a.quit && a.view == View::Files);
    // yazi's `_`, Ctrl+- and `+`-free keys never reach cx's globals in Files (`-`
    // does: yazi_unsupported_defaults_give_way_to_cx_globals).
    for k in ['_', 'A', 'L'] {
        press(&mut a, k);
        assert_eq!(a.view, View::Files, "{k}");
    }
    a.key(KeyEvent::new(KeyCode::Char('-'), KeyModifiers::CONTROL));
    // Legacy terminals send Ctrl+- as 0x1f, which crossterm reads as Ctrl+7.
    a.key(KeyEvent::new(KeyCode::Char('7'), KeyModifiers::CONTROL));
    a.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert!(!a.quit && a.view == View::Files);
    // On the last tab Ctrl+C quits, as in yazi.
    a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(a.quit);
    // H is cx's hub key (Shift+H, decision 2026-11-12); yazi's back is Alt+Left.
    let (mut a, _rx) = file_app();
    press(&mut a, 'H');
    assert_eq!(a.view, View::Network);
}

#[test]
fn yazi_esc_clears_first_then_leaves_files_and_ctrl_s_only_cancels_find() {
    let (mut a, _rx) = file_app();
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    // Visual mode: Esc ends it (committing the range), the next clears the selection,
    // and only one with nothing left to clear leaves Files (a user decision over yazi's).
    press(&mut a, 'v');
    press(&mut a, 'j');
    a.key(esc);
    assert!(a.browser.as_ref().unwrap().visual_anchor.is_none());
    a.key(esc);
    assert_eq!(a.view, View::Files);
    assert!(a.browser.as_ref().unwrap().marked.is_empty());
    a.key(esc);
    assert_eq!(a.view, View::Work);
    a.view = View::Files;
    // Ctrl+S cancels a find, and only that: the selection stays, Files stays.
    press(&mut a, ' ');
    a.yz.find = Some(("x".into(), false));
    a.key(ctrl_s);
    assert!(a.yz.find.is_none());
    assert!(!a.browser.as_ref().unwrap().marked.is_empty());
    a.key(ctrl_s);
    assert_eq!(a.view, View::Files);
    assert!(!a.browser.as_ref().unwrap().marked.is_empty());
    // q leaves at once, selection or not (yazi's quit).
    press(&mut a, 'q');
    assert_eq!(a.view, View::Work);
}

#[test]
fn yazi_unsupported_defaults_give_way_to_cx_globals() {
    // `-` (yazi: symlink, not in cx) is cx's re-attach-last everywhere, Files included.
    let (mut a, _rx) = file_app();
    let (mut b, _rx2) = file_app();
    press(&mut a, '-');
    b.run_cmd(keymap::Cmd::View("last"));
    assert_eq!(a.view, b.view);
    assert_eq!(a.notice, b.notice);
    assert!(!a.notice.contains("Symlinks"), "{}", a.notice);
    // T is cx's transfers in Files too (yazi leaves it unbound); `!` starts a session.
    let (mut a, _rx) = file_app();
    press(&mut a, 'T');
    assert!(matches!(a.dialog, Some(Dialog::Jobs)));
}

#[test]
fn yazi_n_and_bang_start_a_session_here_and_n_finds_during_a_find() {
    // (`!` then Enter: `!` alone waits for c / x / n / Enter.)
    for keys in [&['n'][..], &['!', '\r']] {
        let (mut a, _rx) = file_app();
        for &key in keys {
            match key {
                '\r' => a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                c => press(&mut a, c),
            }
        }
        assert!(
            matches!(a.dialog, Some(Dialog::SessionChooser(..))),
            "{keys:?} did not open the session chooser"
        );
    }
    // While a find is active, `n` is yazi's next match, not a new session.
    let (mut a, _rx) = file_app();
    a.yz.find = Some(("x".into(), false));
    press(&mut a, 'n');
    assert!(a.dialog.is_none(), "n during a find opened a dialog");
}

#[test]
fn yazi_semicolon_panel_closes_on_success_and_colon_stays() {
    let (mut a, _rx) = file_app();
    press(&mut a, ';');
    assert!(a.yz.shell_quiet);
    let (mut a, _rx) = file_app();
    press(&mut a, ':');
    assert!(!a.yz.shell_quiet);
}

#[test]
fn yazi_narrow_linemode_keeps_the_size_and_drops_the_bar_first() {
    let (mut a, _rx) = file_app();
    a.browser.as_mut().unwrap().entries[1].size = 4096;
    let row = |out: &str| {
        out.lines()
            .find(|l| l.contains("gamma.txt"))
            .unwrap_or("")
            .to_owned()
    };
    // 120 cols: the bar and the size.
    let wide = row(&capture_app(&a, 120));
    assert!(wide.contains('━') && wide.contains("15B"), "{wide}");
    // 80 cols (a 40-cell current column): the size, no bar, a gap before it.
    let mid = row(&capture_app(&a, 80));
    assert!(
        !mid.contains('━') && mid.contains("gamma.txt ") && mid.contains("15B"),
        "{mid}"
    );
    // 40 cols: yazi's none.
    let narrow = row(&capture_app(&a, 40));
    assert!(!narrow.contains('━') && !narrow.contains("15B"), "{narrow}");
}

#[test]
fn yazi_unlisted_folder_is_quiet_before_loading_shows() {
    let (mut a, _rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.entries.clear();
    b.loading = true;
    // The first frames: header, status line, an empty column (no "Loading..." flash).
    let out = capture_app(&a, 80);
    assert!(!out.contains("Loading"), "{out}");
    assert!(out.contains("NOR"), "{out}");
    assert!(a
        .files_due(Instant::now())
        .is_some_and(|d| d <= yazi::LOADING_QUIET));
    // A stalled link says so after LOADING_QUIET.
    let (d, p, _) = a.yz.loading_since.get().unwrap();
    a.yz.loading_since
        .set(Some((d, p, Instant::now() - yazi::LOADING_QUIET)));
    assert!(capture_app(&a, 80).contains("Loading..."));
}

#[test]
fn yazi_visual_range_is_not_counted_in_the_header() {
    let (mut a, _rx) = file_app();
    press(&mut a, 'v');
    press(&mut a, 'j');
    let out = capture_app(&a, 80);
    let header = out.lines().next().unwrap_or("");
    assert!(!header.trim_end().ends_with('2'), "{header}");
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    press(&mut a, ' ');
    let out = capture_app(&a, 80);
    assert!(out.lines().next().unwrap_or("").trim_end().ends_with('1'));
}

#[test]
fn yazi_hover_markdown_is_source_and_code_is_cropped() {
    let (mut a, _rx) = file_app();
    let text = "# Fixture project\n\n- item one\n\n```sh\ncargo run\n```\n";
    let mut peek = Browser::new(0, "/files".into());
    peek.source = true;
    peek.preview_path = Some("/files/README.md".into());
    peek.preview = Some(text.into());
    peek.preview_rich = Some(RichPreview {
        kind: "markdown".into(),
        title: String::new(),
        raster: None,
        styled: None,
        truncated: false,
        page: 1,
        pages: None,
        chunk: None,
    });
    let lines = preview::preview_display_lines(&peek, text);
    let first: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(first, "# Fixture project");
    a.browser.as_mut().unwrap().peek = Some(Box::new(peek));
}

#[test]
fn restart_into_files_paints_the_folders_last_listing_before_the_reply() {
    let (mut a, rx) = file_app();
    // The listing from before (a persisted navigation cache restores into browser_cache).
    let listed = a.browser.take().unwrap();
    a.browser_cache
        .insert((0, "/files".into(), String::new()), listed);
    let mut handed = Browser::new(0, "/files".into());
    handed.restore_selection = Some("/files/beta.txt".into());
    a.browser = Some(handed);
    a.fill_browser_from_cache();
    a.refresh_browser();
    let b = a.browser.as_ref().unwrap();
    assert_eq!(b.entries.len(), 4, "rows painted from the last listing");
    assert_eq!(browser_entries(b).get(b.selected).unwrap().name, "beta.txt");
    assert!(b.loading, "and refreshed in place");
    assert!(matches!(rx.try_recv().unwrap().op, Operation::List { path } if path == "/files"));
}

#[test]
fn hidden_toggle_keeps_the_cursor_row_as_yazi_does() {
    let (mut a, _rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.entries.insert(
        0,
        Entry {
            name: ".dot".into(),
            path: "/files/.dot".into(),
            kind: "directory".into(),
            size: 0,
            identity: None,
            hidden: true,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        },
    );
    b.selected = 0; // alpha.txt, the first visible row
    a.execute(Action::Hidden);
    let b = a.browser.as_ref().unwrap();
    assert_eq!(browser_entries(b).get(b.selected).unwrap().name, ".dot");
}

#[test]
fn hidden_toggle_onto_a_folder_prefetches_its_listing() {
    let (mut a, rx) = file_app();
    let b = a.browser.as_mut().unwrap();
    b.entries.insert(
        0,
        Entry {
            name: ".dot".into(),
            path: "/files/.dot".into(),
            kind: "directory".into(),
            size: 0,
            identity: None,
            hidden: true,
            rename_name: None,
            modified: None,
            mode: None,
            target_kind: None,
        },
    );
    draw_text(&a);
    a.files_tick(Instant::now());
    while rx.try_recv().is_ok() {}
    press(&mut a, '.');
    draw_text(&a);
    a.files_tick(Instant::now());
    a.flush_hover();
    let task = rx
        .try_iter()
        .find(|t| matches!(&t.op, Operation::List { path } if path == "/files/.dot"))
        .expect("the hovered folder is prefetched");
    // An empty folder: yazi's `No items` in the preview column.
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: task.generation,
        op: task.op,
        preview: None,
        result: Ok(
            serde_json::json!({"path":"/files/.dot","display_path":"/files/.dot",
            "parent":"/files","entries":[],"next_offset":null,"total":0}),
        ),
    });
    assert!(draw_text(&a).contains("No items"), "{}", draw_text(&a));
}
fn external_agent() -> Session {
    serde_json::from_value(serde_json::json!({"id":"ext-0123456789abcdef","name":"claude · api","directory":"/home/bob/api","provider":"claude","host":"laptop","account":"bob","pid":4321,"started":"ext:12345","boot_id":"b","external":true,"socket":null,
        "origin":{"kind":"terminal","tty":"/dev/pts/3","leader":{"pid":4321,"start_ticks":"12345"},"holder":{"pid":4300,"start_ticks":"12300"}}})).unwrap()
}
/// A stopped session back in its list (as when its stop failed), for a test to go on
/// with it.
fn restore_stopped(a: &mut App, d: usize, s: Session) {
    a.finish_leave();
    a.stopping.clear();
    a.work[d].sessions.retain(|x| x.id != s.id);
    a.work[d].sessions.insert(0, s);
}

fn reply(a: &App, device: usize, op: Operation, result: Result<Value>) -> Reply {
    Reply {
        device_id: None,
        execution_target: None,
        device,
        generation: a.generation,
        op,
        preview: None,
        result,
    }
}
fn draw_h(a: &App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| render(f, a)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(w as usize)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A remote device's outside-tmux agent terminals are tiles of their own, listed as soon
/// as its Info says it can adopt them: marked outside cx, with how Enter adopts them (or
/// exactly why it cannot), no screen, and never counted as managed sessions.
#[test]
fn remote_outside_terminals_are_marked_tiles_not_managed_sessions() {
    let (mut a, rx) = queued_app();
    a.providers.remove(&1);
    let _ = rx.try_iter().count();
    let info = |caps: &[&str], why: Option<&str>| serde_json::json!({"capabilities": caps, "adoption_unavailable": why});
    a.apply(reply(
        &a,
        1,
        Operation::Info,
        Ok(info(
            &["claude", "adopt-session-v1"],
            Some("install cx-reptyr (cx device ptrace enable) to move terminals"),
        )),
    ));
    assert!(rx
        .try_iter()
        .any(|t| t.device == 1 && matches!(t.op, Operation::ExternalSessions)));
    a.apply(reply(&a, 1, Operation::Sessions, Ok(serde_json::json!([]))));
    a.apply(reply(
        &a,
        1,
        Operation::ExternalSessions,
        Ok(serde_json::json!([external_agent()])),
    ));
    // Folded into one row until ⏎ shows them (no tile, no key).
    let vm = viewmodel::ViewModel::from(&a);
    assert!(vm.state.sessions_on("1").next().is_none());
    assert_eq!(vm.state.device("1").map(|d| d.outside), Some(1));
    a.open_device(1);
    let screen = draw_h(&a, 120, 30);
    assert!(screen.contains("U 1 outside"), "{screen}");
    assert!(a.view_action("outside:1"));
    let vm = viewmodel::ViewModel::from(&a);
    let row = vm.state.sessions_on("1").next().unwrap();
    assert!(row.external && row.outside_row && row.key.is_none());
    let screen = draw_h(&a, 120, 30);
    assert!(
        screen.contains("outside cx on") && screen.contains("close"),
        "{screen}"
    );
    assert!(screen.contains("installs cx-reptyr"), "{screen}");
    assert!(screen.contains("0 sessions listed"), "{screen}");
    // A relay in place: Enter adopts.
    a.apply(reply(
        &a,
        1,
        Operation::Info,
        Ok(info(
            &["claude", "adopt-session-v1", "adopt-reptyr-v1"],
            None,
        )),
    ));
    let screen = draw_h(&a, 120, 30);
    // (Nothing in the way: the card says no more than its `⏎ move in` key.)
    assert!(
        screen.contains("move in") && !screen.contains("cx-reptyr"),
        "{screen}"
    );
    // No relay can help (ptrace disabled): exactly why.
    a.apply(reply(
        &a,
        1,
        Operation::Info,
        Ok(info(
            &["claude", "adopt-session-v1"],
            Some("ptrace is disabled on this host (Yama scope 3)"),
        )),
    ));
    // No relay can help (ptrace disabled): it cannot be moved or previewed, so it is
    // not shown at all (no OUTSIDE CX rule, no `U`).
    let screen = draw_h(&a, 120, 30);
    assert!(
        !screen.contains("outside cx on") && !screen.contains("cannot adopt"),
        "{screen}"
    );
    assert!(a.outside_rows(1).is_empty());
    // Enter there says why instead of starting a setup that cannot help.
    a.adopt_external_session(1, external_agent());
    assert!(a.pending_ptrace.is_none());
    // A device whose relay needs the one-time install (a remote one with only a sudo
    // relay): Enter sets it up, keeping the terminal to move once it is in place.
    a.apply(reply(
        &a,
        1,
        Operation::Info,
        Ok(info(
            &["claude", "adopt-session-v1"],
            Some("kernel.yama.ptrace_scope=1 needs cx-reptyr with cap_sys_ptrace to move terminals from another device: install it once with one sudo password"),
        )),
    ));
    assert!(draw_h(&a, 120, 30).contains("⏎ installs cx-reptyr"));
    a.adopt_external_session(1, external_agent());
    assert!(matches!(&a.pending_ptrace, Some((1, s)) if s.external));
}

/// Whichever request finds a remote device unreachable (a vitals sample, a screen
/// read), the device and every tile of it say why and when it was last seen; a screen
/// read that only timed out (a slow link) is not that evidence.
#[test]
fn unreachable_devices_say_why_on_every_tile() {
    let (mut a, _rx) = queued_app();
    a.apply(reply(
        &a,
        1,
        Operation::Sessions,
        Ok(serde_json::json!([disposable_shell()])),
    ));
    a.apply(reply(
        &a,
        1,
        Operation::Metrics,
        Err(anyhow::Error::new(transport::ConnectionFailure::Timeout)),
    ));
    assert!(a.work[1].error.is_none());
    a.apply(reply(
        &a,
        1,
        Operation::Metrics,
        Err(anyhow::Error::new(transport::ConnectionFailure::Unresolved)),
    ));
    assert!(a.work[1].error.is_some());
    let vm = viewmodel::ViewModel::from(&a);
    let d = vm.state.device("1").unwrap();
    assert_eq!(d.status, views::DeviceStatus::Down);
    assert_eq!(d.why, "dns");
    assert!(
        d.evidence
            .starts_with("Name does not resolve (DNS) · last seen"),
        "{}",
        d.evidence
    );
    let tile = vm.state.sessions_on("1").next().unwrap();
    assert!(tile
        .note
        .as_deref()
        .unwrap()
        .contains("Name does not resolve"));
    a.open_device(1);
    let screen = draw_h(&a, 120, 30);
    assert!(
        screen.contains("Name does not resolve (DNS) · last seen"),
        "{screen}"
    );
    a.open_picker();
    assert!(draw_h(&a, 120, 40).contains("dns · seen"));
    // Each failure says its own reason.
    for (kind, word) in [
        (transport::ConnectionFailure::Refused, "refused"),
        (transport::ConnectionFailure::Unreachable, "timeout"),
        (transport::ConnectionFailure::HostKey, "host key"),
        (transport::ConnectionFailure::Authentication, "auth"),
    ] {
        a.work[1].error = None;
        a.apply(reply(&a, 1, Operation::Info, Err(anyhow::Error::new(kind))));
        assert_eq!(viewmodel::ViewModel::from(&a).state.devices[1].why, word);
    } // A paired device refusing cx's own key: pairing again is the way.
    a.work[1].error = None;
    let refused = anyhow::Error::new(transport::ConnectionFailure::Authentication)
        .context("box no longer accepts cx's key · re-pair it: cx add tester@box");
    a.apply(reply(&a, 1, Operation::Info, Err(refused)));
    assert_eq!(
        viewmodel::ViewModel::from(&a).state.devices[1].why,
        "re-pair"
    );
}
#[test]
fn starting_or_stopping_a_session_runs_next_on_its_lane() {
    let (a, _rx) = queued_app();
    let task = |device: usize, op: Operation| Task {
        device,
        execution: a.devices[device].clone(),
        op,
        generation: 0,
        hover: false,
    };
    let lane = |t: &Task| format!("{}", t.device);
    let spec = CreateSession {
        key: "k".into(),
        directory: "~".into(),
        provider: "claude".into(),
        name: String::new(),
        resume: false,
        resume_pick: false,
        claude_account: None,
        model: None,
        effort: None,
        resume_id: None,
    };
    let mut tasks: VecDeque<Task> = [
        task(0, Operation::Sessions),
        task(1, Operation::Sessions),
        task(1, Operation::ExternalSessions),
    ]
    .into();
    // Ahead of the remote's queued refreshes, never of the other device's.
    let create = task(1, Operation::Create(spec.clone()));
    let at = runtime::queue_position(&tasks, &create, lane);
    assert_eq!(at, 1);
    tasks.insert(at, create);
    // A second request queues behind the first, still ahead of the refreshes.
    let stop = task(
        1,
        Operation::StopSession {
            id: "s".into(),
            pid: 1,
            started: "1".into(),
            boot_id: "b".into(),
            all_panes: true,
        },
    );
    assert_eq!(runtime::queue_position(&tasks, &stop, lane), 2);
    // Anything else waits its turn at the end.
    assert_eq!(
        runtime::queue_position(&tasks, &task(1, Operation::Sessions), lane),
        tasks.len()
    );
    // With nothing else queued on its lane, it simply goes last.
    let other = task(0, Operation::CreateYolo(spec));
    let tasks: VecDeque<Task> = [task(1, Operation::Sessions)].into();
    assert_eq!(runtime::queue_position(&tasks, &other, lane), 1);
}

/// Slow remote devices (each request waiting out a timeout) once took every worker,
/// and this device's 60 ms listing waited 11 s for one: two always stay for its lanes.
#[test]
fn slow_remote_lanes_never_take_the_workers_this_device_needs() {
    let (a, _rx) = queued_app();
    let task = |device: usize| Task {
        device,
        execution: a.devices[device].clone(),
        op: Operation::Sessions,
        generation: 0,
        hover: false,
    };
    let lane = |t: &Task| {
        if t.device == 0 {
            "<local>".to_string()
        } else {
            format!("remote-{}", t.generation)
        }
    };
    let mut remote = task(1);
    remote.generation = 99;
    let tasks: VecDeque<Task> = [remote, task(0)].into();
    let busy = |n: usize| -> BTreeSet<String> { (0..n).map(|i| format!("remote-{i}")).collect() };
    // Room left: the remote task goes first, in queue order.
    assert_eq!(runtime::next_task(&tasks, &busy(5), lane), Some(0));
    // Six remote lanes busy: only this device's work may start.
    assert_eq!(runtime::next_task(&tasks, &busy(6), lane), Some(1));
    assert_eq!(runtime::next_task(&tasks, &busy(7), lane), Some(1));
}

// ------------------------------------------------- quick launch (`c x n C X`, Files `!`)
// Two-key agent launch and the remembered mode come from revamp/launch030; the Files `!`
// keys from revamp/filesbinds032; `here` (the folder cx was started in) is new.

/// The first session started since the last call: (device, YOLO, its spec).
fn launched(rx: &mpsc::Receiver<Task>) -> (usize, bool, CreateSession) {
    rx.try_iter()
        .find_map(|t| match t.op {
            Operation::Create(c) => Some((t.device, false, c)),
            Operation::CreateYolo(c) => Some((t.device, true, c)),
            _ => None,
        })
        .expect("nothing launched")
}
/// A type's key, then `⏎` on the first row of the folder list it opens (the folder
/// the key started in before v0.6.1; a shell's too since 0.8.16).
fn launch_key(a: &mut App, c: char) {
    press(a, c);
    if a.launch_where.is_some() {
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }
}
fn nothing_launched(rx: &mpsc::Receiver<Task>) -> bool {
    !rx.try_iter()
        .any(|t| matches!(t.op, Operation::Create(_) | Operation::CreateYolo(_)))
}
fn info_reply(a: &mut App, d: usize, caps: serde_json::Value) {
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: d,
        generation: a.generation,
        preview: None,
        op: Operation::Info,
        result: Ok(serde_json::json!({ "capabilities": caps })),
    });
}

#[test]
fn c_x_s_start_where_cx_was_started_on_this_device_in_the_last_mode() {
    let (mut a, rx) = queued_app();
    a.here = Some("/work/proj".into());
    store::set_launch_yolo("local", "claude", true).unwrap();
    // The start view: this device's screen, its bare keys starting where cx started.
    a.go_home();
    let _ = rx.try_iter().count();
    for (key, want) in [
        ('c', (true, "claude", false)),
        ('x', (false, "codex", false)),
        ('s', (false, "shell", false)),
        ('C', (true, "claude", true)),
        ('X', (false, "codex", true)),
    ] {
        launch_key(&mut a, key);
        let (d, yolo, c) = launched(&rx);
        assert_eq!(
            (d, yolo, c.provider.as_str(), c.resume && !c.resume_pick),
            (0, want.0, want.1, want.2),
            "{key}"
        );
        assert_eq!(c.directory, "/work/proj", "{key}");
        assert_eq!(a.view, View::Work, "{key}: no dialog, no screen first");
        assert!(a.dialog.is_none());
        a.creating = false;
    }
    // While one starts, another press says so and starts nothing.
    launch_key(&mut a, 'c');
    let _ = launched(&rx);
    launch_key(&mut a, 'x');
    assert!(nothing_launched(&rx));
    assert!(a.notice.contains("already starting"), "{}", a.notice);
    // Started outside any folder (no `here`): the home.
    a.creating = false;
    a.here = None;
    launch_key(&mut a, 's');
    assert_eq!(launched(&rx).2.directory, "~");
}

#[test]
fn device_keys_start_in_here_locally_and_in_the_last_files_folder_remotely() {
    let (mut a, rx) = queued_app();
    a.here = Some("/work/proj".into());
    // The remote: home until Files has shown a folder there.
    a.open_device(1);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 's');
    assert_eq!(launched(&rx).2.directory, "~");
    a.creating = false;
    a.file_locations.insert(1, "/srv/app".into());
    launch_key(&mut a, 'c');
    let (d, _, c) = launched(&rx);
    assert_eq!((d, c.directory.as_str()), (1, "/srv/app"));
    a.creating = false;
    // This device: where cx was started, whatever Files showed.
    a.file_locations.insert(0, "/files".into());
    a.open_device(0);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 'x');
    let (d, _, c) = launched(&rx);
    assert_eq!((d, c.directory.as_str()), (0, "/work/proj"));
    a.creating = false;
    // Enter with nothing selected: the New card there; the mode step (a type's first
    // launch) preselects the last mode.
    store::set_launch_yolo("local", "codex", true).unwrap();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/work/proj"),
        "{}",
        a.notice
    );
    a.dialog = None;
    a.create_at(0, "/work/proj".into(), "codex".into());
    assert!(matches!(a.dialog, Some(Dialog::Permissions(0, ..))));
    assert_eq!(a.dialog_selected, 1, "YOLO preselected");
    a.dialog = None;
    // Removing a device moved to `D` (`X` resumes codex).
    a.open_device(1);
    press(&mut a, 'D');
    assert!(matches!(a.dialog, Some(Dialog::RemoveDevice(1))));
}

#[test]
fn c_and_x_reuse_each_agents_last_mode_per_device_and_viewers_share_it() {
    let (mut a, rx) = queued_app();
    a.open_device(0);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 'x');
    assert!(!launched(&rx).1, "nothing remembered: default");
    a.creating = false;
    // A YOLO codex through the chooser is remembered for codex on this device only.
    a.create_permission_session(0, "~".into(), "codex".into(), true, false, false);
    let _ = rx.try_iter().count();
    a.creating = false;
    for (key, yolo) in [('x', true), ('X', true), ('c', false), ('C', false)] {
        launch_key(&mut a, key);
        assert_eq!(launched(&rx).1, yolo, "{key}");
        a.creating = false;
    }
    a.open_device(1);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 'x');
    assert!(!launched(&rx).1, "the other device keeps its own mode");
    a.creating = false;
    // Shared state: another viewer sees it, and its own choice erases nothing.
    let (mut b, rx) = queued_app();
    b.open_device(0);
    let _ = rx.try_iter().count();
    launch_key(&mut b, 'x');
    assert!(launched(&rx).1);
    b.creating = false;
    b.create_permission_session(0, "~".into(), "claude".into(), true, false, false);
    assert!(a.last_yolo(0, "claude") && a.last_yolo(0, "codex"));
}

#[test]
fn remembered_yolo_on_an_old_remote_helper_starts_nothing() {
    let (mut a, rx) = queued_app();
    store::set_launch_yolo("remote", "claude", true).unwrap();
    a.open_device(1);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 'c');
    assert!(nothing_launched(&rx));
    assert!(!a.creating && a.pending_launch.is_none());
    assert!(
        a.notice.contains("updated execution helper"),
        "{}",
        a.notice
    );
}

#[test]
fn remembered_yolo_with_stale_capabilities_checks_then_starts() {
    let (mut a, rx) = queued_app();
    store::set_launch_yolo("remote", "codex", true).unwrap();
    let caps = vec!["codex".into(), "session-yolo-v1".into()];
    a.providers.insert(1, (caps, transport::now() - 120));
    a.open_device(1);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 'X');
    // Not a false "old helper" claim: it asks the device and says so.
    assert!(rx.try_iter().any(|t| matches!(t.op, Operation::Info)));
    assert!(
        a.notice.contains("Checking laptop for YOLO"),
        "{}",
        a.notice
    );
    assert!(!a.creating);
    info_reply(&mut a, 1, serde_json::json!(["codex", "session-yolo-v1"]));
    let (d, yolo, c) = launched(&rx);
    assert!(d == 1 && yolo && c.provider == "codex" && c.resume && !c.resume_pick);
    assert!(a.pending_launch.is_none());
    // A helper found old on the check starts nothing and says why; so does no answer.
    a.creating = false;
    a.providers.remove(&1);
    launch_key(&mut a, 'x');
    info_reply(&mut a, 1, serde_json::json!(["codex"]));
    assert!(nothing_launched(&rx));
    assert!(
        a.notice.contains("updated execution helper"),
        "{}",
        a.notice
    );
    a.providers.remove(&1);
    launch_key(&mut a, 'x');
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 1,
        generation: a.generation,
        preview: None,
        op: Operation::Info,
        result: Err(anyhow::anyhow!("helper exited")),
    });
    assert!(nothing_launched(&rx));
    assert!(a.pending_launch.is_none());
    assert!(a.notice.contains("did not answer"), "{}", a.notice);
}

#[test]
fn a_waiting_yolo_launch_is_never_dropped_silently_nor_started_after_moving_on() {
    let (mut a, rx) = queued_app();
    store::set_launch_yolo("remote", "codex", true).unwrap();
    let stale = |a: &mut App| {
        let caps = vec!["codex".into(), "session-yolo-v1".into()];
        a.providers.insert(1, (caps, transport::now() - 120));
        a.provider_loading.clear();
    };
    stale(&mut a);
    a.open_device(1);
    let _ = rx.try_iter().count();
    // A second waiting launch replaces the first and says so.
    launch_key(&mut a, 'x');
    launch_key(&mut a, 'X');
    assert!(
        a.notice.contains("earlier waiting launch is dropped"),
        "{}",
        a.notice
    );
    assert!(a.pending_launch.as_ref().is_some_and(|w| w.0.resume));
    // The answer arrives while another session is starting: nothing starts, it says why.
    a.creating = true;
    info_reply(&mut a, 1, serde_json::json!(["codex", "session-yolo-v1"]));
    assert!(nothing_launched(&rx));
    assert!(a.pending_launch.is_none());
    assert!(a.notice.contains("another session"), "{}", a.notice);
    // The user moved on (the hub, another device) before the answer: nothing attaches
    // them elsewhere; the notice says so.
    a.creating = false;
    stale(&mut a);
    launch_key(&mut a, 'x');
    assert!(a.pending_launch.is_some());
    a.open_device(0);
    info_reply(&mut a, 1, serde_json::json!(["codex", "session-yolo-v1"]));
    assert!(nothing_launched(&rx));
    assert!(a.pending_launch.is_none());
    assert!(a.notice.contains("moved on"), "{}", a.notice);
    // The device list changed while it waited: device numbers mean other devices, so
    // it is dropped with the rest of the device state.
    a.open_device(1);
    stale(&mut a);
    launch_key(&mut a, 'x');
    assert!(a.pending_launch.is_some());
    a.invalidate_device_views();
    assert!(a.pending_launch.is_none());
}

#[test]
fn files_bang_then_c_x_s_starts_in_the_folder_in_the_last_mode() {
    let (mut a, rx) = file_app();
    store::set_launch_yolo("local", "claude", true).unwrap();
    let _ = rx.try_iter().count();
    // `!` waits for the next key and lists them.
    press(&mut a, '!');
    assert!(a.dialog.is_none());
    let text = draw_text(&a);
    // Every `!` row fits the which-key panel, none cut.
    for row in [
        "New claude here",
        "New codex here",
        "New agy here",
        "New opencode here",
        "New shell here",
    ] {
        assert!(text.contains(row), "{row}: {text}");
    }
    press(&mut a, 'c');
    let (d, yolo, c) = launched(&rx);
    assert_eq!(
        (d, yolo, c.provider.as_str(), c.directory.as_str()),
        (0, true, "claude", "/files")
    );
    a.creating = false;
    for (key, provider) in [('x', "codex"), ('s', "shell")] {
        press(&mut a, '!');
        press(&mut a, key);
        let (_, yolo, c) = launched(&rx);
        assert_eq!(
            (yolo, c.provider.as_str(), c.directory.as_str()),
            (false, provider, "/files")
        );
        a.creating = false;
    }
    // `!` Enter, `!` `n` and `n` (no find) open the New card for the folder.
    press(&mut a, '!');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/files"));
    a.dialog = None;
    press(&mut a, '!');
    press(&mut a, 'n');
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/files"));
    a.dialog = None;
    press(&mut a, 'n');
    assert!(matches!(&a.dialog, Some(Dialog::SessionChooser(0, p)) if p == "/files"));
    // Files' folder is where a remote device's keys start next (`file_locations`).
}

/// Files `n c`: Claude in the folder Files shows, in 2 keys, in its remembered mode,
/// with no dialog on the way (before, the card's letter went on to the session picker
/// and the permissions dialog every time). Its capital resumes there; Shift+Enter on a
/// selected card too. A type never started on the device asks its mode once.
#[test]
fn files_n_then_a_letter_starts_there_at_once_and_its_capital_resumes() {
    let (mut a, rx) = file_app();
    store::set_launch_yolo("local", "claude", true).unwrap();
    // (Running sessions and history in the folder no longer add a step.)
    let mut s = disposable_shell();
    s.directory = "/files".into();
    a.work[0].sessions.push(s);
    let _ = rx.try_iter().count();
    press(&mut a, 'n');
    press(&mut a, 'c');
    let (d, yolo, c) = launched(&rx);
    assert_eq!(
        (d, yolo, c.provider.as_str(), c.directory.as_str(), c.resume),
        (0, true, "claude", "/files", false)
    );
    assert!(a.dialog.is_none(), "no dialog after the letter");
    a.creating = false;
    press(&mut a, 'n');
    press(&mut a, 'C');
    let (_, yolo, c) = launched(&rx);
    assert_eq!(
        (yolo, c.provider.as_str(), c.resume, c.resume_pick),
        (true, "claude", true, false)
    );
    assert!(a.dialog.is_none());
    a.creating = false;
    press(&mut a, 'n');
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    let (_, _, c) = launched(&rx);
    assert!(c.resume && c.provider == "claude", "Shift+Enter resumes");
    a.creating = false;
    // Codex, never started here: its mode, once; then its letter starts at once.
    press(&mut a, 'n');
    press(&mut a, 'x');
    assert!(nothing_launched(&rx));
    assert!(
        matches!(&a.dialog, Some(Dialog::Permissions(0, p, x, false, false)) if p == "/files" && x == "codex")
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let (_, yolo, c) = launched(&rx);
    assert_eq!((yolo, c.provider.as_str()), (false, "codex"));
    a.creating = false;
    press(&mut a, 'n');
    press(&mut a, 'x');
    assert_eq!(launched(&rx).2.provider, "codex");
    assert!(a.dialog.is_none(), "asked once");
    a.creating = false;
    // A shell has nothing to resume: `S` says so and starts nothing.
    press(&mut a, 'n');
    press(&mut a, 'S');
    assert!(nothing_launched(&rx));
    assert!(a.notice.contains("nothing to resume"), "{}", a.notice);
}

/// A moved agent runs in its old terminal's shell: the notice says quitting it
/// returns there (`exit` then ends the session).
#[test]
fn a_moved_agent_says_quitting_returns_to_its_shell() {
    let (mut a, _rx) = queued_app();
    let mut s = disposable_shell();
    s.id = "cx-moved".into();
    s.provider = "claude".into();
    let value = serde_json::to_value(&s).unwrap();
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::AdoptSession {
            id: "ext-1".into(),
            origin: crate::model::ExternalOrigin {
                kind: "terminal".into(),
                tty: "/dev/pts/1".into(),
                leader: crate::model::ProcessIdentity {
                    pid: 42,
                    start_ticks: "1".into(),
                    native_id: None,
                },
                holder: None,
            },
            boot_id: "test-boot".into(),
        },
        generation: 0,
        result: Ok(value),
    });
    assert!(
        a.notice.contains("quitting the agent returns to its shell"),
        "{}",
        a.notice
    );
}

#[test]
fn a_move_reports_what_became_of_its_source_window() {
    for (window, note) in [
        (
            Some("replaced"),
            Some("its window was reopened attached to cx"),
        ),
        (Some("closed"), Some("its old window was closed")),
        (Some("kept"), None),
        (None, None),
    ] {
        let (mut a, _rx) = queued_app();
        let mut s = disposable_shell();
        s.id = "cx-moved".into();
        let mut value = serde_json::to_value(&s).unwrap();
        if let Some(window) = window {
            value["window"] = window.into();
        }
        a.notice.clear();
        a.apply(Reply {
            device_id: None,
            execution_target: None,
            preview: None,
            device: 0,
            op: Operation::AdoptSession {
                id: "ext-1".into(),
                origin: crate::model::ExternalOrigin {
                    kind: "terminal".into(),
                    tty: "/dev/pts/1".into(),
                    leader: crate::model::ProcessIdentity {
                        pid: 42,
                        start_ticks: "1".into(),
                        native_id: None,
                    },
                    holder: None,
                },
                boot_id: "test-boot".into(),
            },
            generation: 0,
            result: Ok(value),
        });
        assert!(
            a.work[0].sessions.iter().any(|row| row.id == "cx-moved"),
            "{window:?}"
        );
        match note {
            Some(note) => assert!(a.notice.contains(note), "{window:?}: {}", a.notice),
            None => assert!(
                !a.notice.contains("Moved into cx"),
                "{window:?}: {}",
                a.notice
            ),
        }
    }
}
/// Antigravity and opencode are offered only where the device's Info lists them, as
/// `[a] Antigravity` and `[o] opencode`; a container's chooser never offers them; their
/// chooser has no "pick a past conversation" row (they pick inside the app).
#[test]
fn agy_and_opencode_are_offered_only_where_info_lists_them() {
    let (mut a, _rx) = queued_app();
    a.providers.insert(
        1,
        (
            ["claude", "codex", "agy", "opencode", "containers-v1"]
                .map(String::from)
                .to_vec(),
            transport::now(),
        ),
    );
    a.providers
        .insert(0, (vec!["claude".into(), "codex".into()], transport::now()));
    assert_eq!(
        a.provider_choices(1),
        vec!["shell", "claude", "codex", "agy", "opencode", "container"]
    );
    assert!(!a.provider_choices(0).contains(&"agy"));
    assert!(!a.provider_choices(0).contains(&"opencode"));
    let labels: Vec<&str> = a
        .host_session_choices(1)
        .iter()
        .map(|c| c.label.as_str())
        .collect();
    assert!(labels.contains(&"[a] Antigravity") && labels.contains(&"[o] opencode"));
    assert!(a
        .host_session_choices(0)
        .iter()
        .all(|c| !matches!(c.provider, "agy" | "opencode")));
    assert!(super::menus::CONTAINER
        .iter()
        .all(|c| !matches!(c.provider, "agy" | "opencode")));
    // The New card fits with all six, and its keys are the ones shown.
    a.open_session_chooser(1, "/folder".into());
    for (w, h) in [(120, 40), (80, 24), (40, 20)] {
        let text = draw_h(&a, w, h);
        if std::env::var_os("CX_PRINT_CARD").is_some() {
            eprintln!("{text}");
        }
        if w >= 80 {
            assert!(
                text.contains("Antigravity") && text.contains("opencode"),
                "{text}"
            );
        }
        if w >= 120 {
            assert!(text.contains("c x a o s d start"), "{text}");
        }
    }
    a.dialog = Some(Dialog::SessionChooser(0, "/folder".into()));
    let text = draw_h(&a, 120, 40);
    assert!(
        !text.contains("Antigravity") && text.contains("c x s start"),
        "{text}"
    );
    // No picker row: agy's chooser goes straight to the mode.
    assert!(!container_agents::has_history(None, "agy"));
    assert!(!container_agents::has_history(None, "opencode"));
    assert!(container_agents::has_history(None, "codex"));
    a.dialog = None;
    a.start_at(1, "/folder".into(), "agy".into());
    assert!(matches!(a.dialog, Some(Dialog::Permissions(1, _, ref p, false, false)) if p == "agy"));
}
/// A bare agent key where the device's fresh Info says the agent is missing starts
/// nothing and says so quietly; with stale or unknown caps it still tries (the device
/// answers), as before.
#[test]
fn an_agent_key_for_a_missing_agent_starts_nothing_while_info_is_fresh() {
    let (mut a, rx) = queued_app();
    let name = a.devices[0].name.clone();
    a.providers
        .insert(0, (vec!["claude".into(), "codex".into()], transport::now()));
    let _ = rx.try_iter().count();
    a.go_home();
    launch_key(&mut a, 'a');
    assert!(
        !rx.try_iter()
            .any(|t| matches!(t.op, Operation::Create(_) | Operation::CreateYolo(_))),
        "agy launched though Info lacks it"
    );
    assert_eq!(a.notice, format!("agy isn't installed on {name}"));
    // A device screen's `a` and `O` too.
    a.open_device(0);
    let _ = rx.try_iter().count();
    launch_key(&mut a, 'O');
    assert!(!rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::Create(_) | Operation::CreateYolo(_))));
    assert_eq!(a.notice, format!("opencode isn't installed on {name}"));
    // Listed: it starts.
    a.creating = false;
    a.providers
        .insert(0, (vec!["agy".into()], transport::now()));
    a.go_home();
    launch_key(&mut a, 'a');
    assert!(rx
        .try_iter()
        .any(|t| matches!(&t.op, Operation::Create(c) if c.provider == "agy")));
    // Stale caps (over a minute): it tries, as before.
    a.creating = false;
    a.providers.insert(
        0,
        (vec!["claude".into()], transport::now().saturating_sub(120)),
    );
    launch_key(&mut a, 'o');
    assert!(rx
        .try_iter()
        .any(|t| matches!(&t.op, Operation::Create(c) if c.provider == "opencode")));
}

/// A link previews as what it points to: a link to a file peeks and opens that file
/// (streaming the rest from the target), a link to a folder peeks and enters that folder.
#[test]
fn links_preview_and_open_as_their_target() {
    use std::time::{Duration, Instant};
    let (mut a, rx) = file_app();
    let link = |a: &mut App, target: &str| {
        let e = &mut a.browser.as_mut().unwrap().entries[0];
        e.kind = "symlink".into();
        e.target_kind = Some(target.into());
    };
    let settle = |a: &mut App| {
        let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
        terminal.draw(|frame| render(frame, a)).unwrap();
        let now = Instant::now();
        a.files_tick(now);
        a.files_tick(now + Duration::from_millis(200));
    };
    link(&mut a, "file");
    settle(&mut a);
    let sent: Vec<Operation> = rx.try_iter().map(|t| t.op).collect();
    assert!(
        sent.iter()
            .any(|op| matches!(op, Operation::Preview { path } if path == "/files/alpha.txt")),
        "a link to a file was not previewed: {sent:?}"
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        a.browser.as_ref().unwrap().preview_path.as_deref(),
        Some("/files/alpha.txt")
    );
    let generation = a.generation;
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation,
        op: Operation::Preview {
            path: "/files/alpha.txt".into(),
        },
        preview: None,
        result: Ok(
            serde_json::json!({"kind":"text","text":"line\n","truncated":true,
            "path":"/real/notes.txt","identity":"identity-real","size":200_000}),
        ),
    });
    let chunk = rx.try_iter().find_map(|t| match t.op {
        Operation::ReadChunk { path, identity, .. } => Some((path, identity)),
        _ => None,
    });
    assert_eq!(
        chunk,
        Some(("/real/notes.txt".into(), "identity-real".into())),
        "the rest of a linked file streams from its target"
    );
    // A link to a folder: its peek lists it, and Enter goes in.
    let (mut a, rx) = file_app();
    link(&mut a, "directory");
    settle(&mut a);
    assert!(
        rx.try_iter()
            .any(|t| matches!(t.op, Operation::List { ref path } if path == "/files/alpha.txt")),
        "a link to a folder was not peeked"
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(a.browser.as_ref().unwrap().path, "/files/alpha.txt");
}

/// The folder list offers new or continue for each folder, and Claude's account per
/// folder: a folder with a past conversation (one cx saw end there, or the device's
/// dated history) gets a `↻ continue last` row under it; ⏎ on the folder starts new,
/// on the continue row resumes, Ctrl+R opens the agent's picker. Claude starts with the
/// folder's account (Ctrl+A cycles and remembers it); a device that never reported
/// accounts is never sent one.
#[test]
fn folder_list_offers_new_continue_pick_and_claude_accounts() {
    let (mut a, rx) = queued_app();
    a.here = Some("/work/proj".into());
    let mut ended = disposable_shell();
    ended.provider = "claude".into();
    ended.directory = "/work/proj".into();
    let id = a.devices[0].id.clone();
    a.ended
        .insert(0, (id.clone(), ended, transport::now() - 7200));
    a.go_home();
    let _ = rx.try_iter().count();
    press(&mut a, 'c');
    let rows: Vec<(String, String, crate::ui::actions::PaletteTarget)> = a
        .palette_view()
        .into_iter()
        .map(|i| (i.label, i.detail, i.target))
        .collect();
    assert_eq!(
        rows[0].2,
        crate::ui::actions::PaletteTarget::Launch(0, "/work/proj".into())
    );
    assert_eq!(
        rows[1].2,
        crate::ui::actions::PaletteTarget::LaunchResume(0, "/work/proj".into())
    );
    assert!(
        rows[1].1.contains("continue last · 2h ago"),
        "{:?}",
        rows[1]
    );
    let text = draw_h(&a, 120, 40);
    assert!(
        text.contains("continue last") && text.contains("pick"),
        "{text}"
    );
    assert!(!text.contains("account"), "no accounts reported: {text}");
    // ↓ ⏎ continues, with no account (none reported).
    a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let (_, _, c) = launched(&rx);
    assert!(c.resume && !c.resume_pick && c.claude_account.is_none());
    a.creating = false;
    // Ctrl+R: the picker there.
    press(&mut a, 'c');
    a.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let (_, _, c) = launched(&rx);
    assert!(c.resume && c.resume_pick);
    a.creating = false;
    // `C` resumes from every row already: no continue rows.
    press(&mut a, 'C');
    assert!(a
        .palette_view()
        .iter()
        .all(|i| matches!(i.target, crate::ui::actions::PaletteTarget::Launch(..))));
    a.input = None;
    a.launch_where = None;
    // Ctrl+A with no accounts on the device: says how to get one, remembers nothing.
    press(&mut a, 'c');
    a.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(a.notice.contains("cdesign"), "{}", a.notice);
    assert!(store::launch_accounts().unwrap().is_empty());
    // Accounts reported: Ctrl+A moves this folder to studio; ⏎ starts as studio.
    a.claude_accounts.insert(
        0,
        (vec!["alex".into(), "studio".into()], Some("studio".into())),
    );
    a.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(a.notice.contains("as alex"), "{}", a.notice);
    a.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(a.notice.contains("as studio"), "{}", a.notice);
    let text = draw_h(&a, 120, 40);
    if std::env::var_os("CX_PRINT").is_some() {
        println!("{text}");
    }
    assert!(
        text.contains("as studio") && text.contains("account"),
        "{text}"
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let (_, _, c) = launched(&rx);
    assert_eq!(c.claude_account.as_deref(), Some("studio"));
    assert!(!c.resume);
    a.creating = false;
    // Codex never carries one; Ctrl+A says accounts are Claude's.
    press(&mut a, 'x');
    a.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(a.notice.contains("Claude only"), "{}", a.notice);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(launched(&rx).2.claude_account.is_none());
    a.creating = false;
    // The device stops reporting accounts (an older cx): plain Claude, never an account.
    info_reply(&mut a, 0, serde_json::json!(["claude", "codex"]));
    assert!(!a.claude_accounts.contains_key(&0));
    launch_key(&mut a, 'c');
    assert!(launched(&rx).2.claude_account.is_none());
    a.creating = false;
    // An Info with accounts restores them, and Ctrl+A cycles back to plain.
    a.apply(Reply {
        device_id: None,
        execution_target: None,
        device: 0,
        generation: a.generation,
        preview: None,
        op: Operation::Info,
        result: Ok(serde_json::json!({
            "capabilities": ["claude", "claude-accounts-v1", "agent-history-v1"],
            "claude_accounts": ["studio", "Bad Name"],
            "claude_account_default": "studio",
        })),
    });
    assert_eq!(
        a.claude_accounts[&0],
        (vec!["studio".to_string()], Some("studio".into()))
    );
    press(&mut a, 'c');
    let asked = rx
        .try_iter()
        .find_map(|t| match t.op {
            Operation::AgentHistory { provider, dirs } => Some((provider, dirs)),
            _ => None,
        })
        .expect("history asked");
    assert_eq!(asked.0, "claude");
    assert!(asked.1.contains(&"/work/proj".to_string()));
    a.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(a.notice.contains("default login"), "{}", a.notice);
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(launched(&rx).2.claude_account.is_none());
}
/// Holding Shift (seen only where the terminal reports it) flips the device's launch
/// chips and the New card to the resume look; letting go flips them back. The card's
/// running-here row comes first: up, then Enter attaches that session (no picker).
#[test]
fn held_shift_shows_the_resume_look_and_the_card_attaches_what_runs_here() {
    let (mut a, rx) = file_app();
    let mut s = disposable_shell();
    s.directory = "/files".into();
    s.name = "here-shell".into();
    a.work[0].sessions.push(s);
    press(&mut a, 'n');
    let plain = draw_h(&a, 120, 34);
    if std::env::var_os("CX_PRINT_CARD").is_some() {
        eprintln!("{plain}");
    }
    assert!(
        plain.contains("New ·") && plain.contains("running here"),
        "{plain}"
    );
    assert!(plain.contains("⇧letter resume"), "{plain}");
    a.shift_held = true;
    let held = draw_h(&a, 120, 34);
    if std::env::var_os("CX_PRINT_CARD").is_some() {
        eprintln!("{held}");
    }
    assert!(
        held.contains("Resume ·") && held.contains("let go of ⇧"),
        "{held}"
    );
    assert!(!held.contains("New ·"), "{held}");
    a.shift_held = false;
    let _ = rx.try_iter().count();
    // Up to the running row; Enter attaches it, nothing new starts.
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(nothing_launched(&rx));
    let attached = a
        .pending_attach
        .as_ref()
        .map(|(_, s, _)| s.name.clone())
        .or_else(|| a.attach_check.as_ref().map(|(_, s, _, _)| s.name.clone()));
    assert_eq!(attached.as_deref(), Some("here-shell"));
    // The device's launch chips flip too.
    a.dialog = None;
    a.pending_attach = None;
    a.attach_check = None;
    a.open_device(0);
    let plain = draw_h(&a, 120, 34);
    a.shift_held = true;
    let held = draw_h(&a, 120, 34);
    if std::env::var_os("CX_PRINT_CARD").is_some() {
        eprintln!("{plain}\n{held}");
    }
    assert_ne!(plain, held);
    assert!(held.contains("resume"), "{held}");
}
/// A resume the device answered with a session cx already lists (the conversation was
/// open: `sessions::create` redirects to it) attaches that one and says so; a new
/// session says nothing.
#[test]
fn a_resume_answered_with_an_open_session_attaches_it_with_a_notice() {
    let (mut a, _rx) = queued_app();
    let open = disposable_shell();
    a.work[0].sessions = vec![open.clone()];
    let reply = |a: &App, s: &Session| Reply {
        device_id: None,
        execution_target: None,
        preview: None,
        device: 0,
        op: Operation::Create(CreateSession {
            key: "redirect".into(),
            directory: "/tmp/cx-disposable".into(),
            provider: "claude".into(),
            name: String::new(),
            resume: true,
            resume_pick: false,
            claude_account: None,
            model: None,
            effort: None,
            resume_id: None,
        }),
        generation: a.generation,
        result: Ok(serde_json::to_value(s).unwrap()),
    };
    let r = reply(&a, &open);
    a.apply(r);
    assert!(a.notice.starts_with("Already open → "), "{}", a.notice);
    assert_eq!(a.work[0].sessions.len(), 1, "never a second copy");
    assert_eq!(
        a.pending_attach.as_ref().map(|(_, s, _)| s.id.as_str()),
        Some("cx-disposable")
    );
    a.pending_attach = None;
    a.notice.clear();
    let mut new = open.clone();
    new.id = "cx-new".into();
    new.pid = 4321;
    let r = reply(&a, &new);
    a.apply(r);
    assert!(!a.notice.contains("Already open"), "{}", a.notice);
    assert_eq!(a.work[0].sessions.len(), 2);
}
