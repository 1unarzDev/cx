//! Evidence dump (not a check): the screens whose colours have to read as one
//! palette (device tiles with pins, the New card and its resume look, Files, the
//! send-to sheet, the session chooser, Ctrl+P), as tests/lab_png.py cell grids.
//! Run: CX_PALETTE_CAPTURE_DIR=dir cargo test palette_capture_dump -- --ignored
use super::*;

fn session(id: &str, name: &str, provider: &str, dir: &str) -> Session {
    serde_json::from_value(serde_json::json!({"id":id, "name":name, "directory":dir,
        "provider":provider, "host":"workstation", "account":"tester", "pid":1234,
        "started":"100", "boot_id":"test-boot", "external":false, "socket":"cx"}))
    .unwrap()
}

pub(super) fn dump(dir: &std::path::Path, stem: &str, a: &App, cols: u16, rows: u16) {
    let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
    terminal.draw(|f| render(f, a)).unwrap();
    let buffer = terminal.backend().buffer();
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
    std::fs::write(dir.join(format!("{stem}.json")), doc.to_string()).unwrap();
}

#[test]
#[ignore]
fn palette_capture_dump() {
    let Some(dir) = std::env::var_os("CX_PALETTE_CAPTURE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (cols, rows) = (120u16, 34u16);
    let (mut a, _rx) = file_app();
    a.work[0].sessions = vec![
        session("s1", "orchestrator", "claude", "/work/orchestrator"),
        session("s2", "research", "codex", "/work/research"),
        session("s3", "build", "shell", "/work/build"),
        session("s4", "docs", "claude", "/work/docs"),
    ];
    a.work[0].fetched = transport::now();
    a.open_device(0);
    a.toggle_pin();
    a.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    dump(&dir, "device", &a, cols, rows);
    press(&mut a, 'n');
    dump(&dir, "device-card", &a, cols, rows);
    a.shift_held = true;
    dump(&dir, "device-card-shift", &a, cols, rows);
    a.shift_held = false;
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    dump(&dir, "palette", &a, cols, rows);
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

    let (mut f, _rx) = file_app();
    f.work[0].sessions = vec![session("s1", "files-claude", "claude", "/files")];
    dump(&dir, "files", &f, cols, rows);
    press(&mut f, ' ');
    press(&mut f, 'e');
    dump(&dir, "files-send", &f, cols, rows);
    f.send_pick = false;
    press(&mut f, 'n');
    dump(&dir, "files-card", &f, cols, rows);
    f.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    f.execute(Action::TransferTo);
    dump(&dir, "files-transfer-device", &f, cols, rows);
}

/// The New card and its held-Shift resume look draw ink only (no painted key chips) and
/// never in violet, which is the pin's; the selected card's edge is the accent.
#[test]
fn the_new_card_is_ink_only_and_never_violet() {
    use crate::ui::views::{caps::LabCaps, Tok as V};
    let (mut a, _rx) = file_app();
    press(&mut a, 'n');
    let lab = LabCaps::default();
    let violet = [lab.color(V::Pin), lab.color(V::Mesh)];
    let accent = lab.color(V::Accent);
    for held in [false, true] {
        a.shift_held = held;
        let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();
        // A fixed truecolor, Unicode profile (other tests may set NO_COLOR or ASCII).
        let fixed = crate::ui::caps::Caps {
            color: crate::ui::caps::ColorDepth::TrueColor,
            unicode: true,
            ..Default::default()
        };
        crate::ui::caps::with_caps(fixed, || terminal.draw(|f| render(f, &a)).map(|_| ())).unwrap();
        let buf = terminal.backend().buffer();
        assert!(
            !buf.content
                .iter()
                .any(|c| c.modifier.contains(Modifier::REVERSED)),
            "held {held}: a painted chip"
        );
        assert!(
            !buf.content.iter().any(|c| violet.contains(&Some(c.fg))),
            "held {held}: violet in the card"
        );
        let heavy = buf
            .content
            .iter()
            .filter(|c| c.symbol() == "┏")
            .collect::<Vec<_>>();
        assert_eq!(heavy.len(), 1, "held {held}: one selected card");
        assert_eq!(Some(heavy[0].fg), accent, "held {held}");
    }
}

/// The hub's start chips (`new-claude`, `new-shell`, as tapped there) ask where like a
/// device's screen (this device, the default on top); nothing starts until a folder is
/// chosen.
#[test]
fn hub_start_chips_ask_where() {
    let (mut a, rx) = queued_app();
    a.open_picker();
    let _ = rx.try_iter().count();
    let local = a.local_index();
    assert!(a.view_action("new-claude"));
    assert_eq!(a.launch_where, Some((local, "claude", false)));
    assert!(nothing_launched(&rx));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    a.launch_where = None;
    assert!(a.view_action("new-shell"));
    assert_eq!(a.launch_where, Some((local, "shell", false)));
    assert!(nothing_launched(&rx));
}
