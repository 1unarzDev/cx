//! Files' places rail and volumes: what the helper lists shows where yazi has its
//! parent column, `M` (yazi's `plugin mount`) opens, mounts and unmounts, and `_`
//! links yanked files (capabilities `volumes-v1`, `symlink-v1`).
use super::*;
use crate::ui::hitmap::Hit;

fn vols() -> Value {
    serde_json::json!({"mountable": true, "volumes": [
        {"path": "/", "label": "root", "fs": "ext4", "size": 1_500_000_000_000u64,
         "free": 370_000_000_000u64, "device": "/dev/nvme0n1p5", "removable": false, "mounted": true},
        {"path": "/data", "label": "data", "fs": "ext4", "size": 300_000_000_000u64,
         "free": 110_000_000_000u64, "device": "/dev/nvme0n1p6", "removable": false, "mounted": true},
        {"path": "/run/media/u/STICK", "label": "STICK", "fs": "vfat", "size": 64_000_000_000u64,
         "free": 60_000_000_000u64, "device": "/dev/sdb1", "removable": true, "mounted": true},
        {"path": null, "label": "Windows", "fs": "ntfs", "size": 160_000_000_000u64,
         "free": null, "device": "/dev/nvme0n1p3", "removable": false, "mounted": false}
    ]})
}

/// Files on /data/projects of a device whose helper lists volumes.
fn placed() -> (App, mpsc::Receiver<Task>) {
    let (mut a, rx) = file_app();
    a.providers.insert(
        0,
        (
            vec!["volumes-v1".into(), "symlink-v1".into()],
            transport::now(),
        ),
    );
    if let Some(b) = a.browser.as_mut() {
        b.path = "/data/projects".into();
        b.display_path = "/data/projects".into();
        b.space = Some((300_000_000_000, 110_000_000_000));
    }
    a.files_tick(Instant::now());
    let asked = rx
        .try_iter()
        .filter(|t| matches!(t.op, Operation::Volumes))
        .count();
    assert_eq!(asked, 1, "Files asks its device for its volumes");
    a.apply(reply(&a, 0, Operation::Volumes, Ok(vols())));
    (a, rx)
}

#[test]
fn the_rail_lists_home_and_volumes_and_marks_where_files_is() {
    let (a, _rx) = placed();
    let text = draw_h(&a, 140, 40);
    let rows: Vec<&str> = text.lines().collect();
    assert!(text.contains("PLACES"), "{text}");
    for name in ["home", "root", "data", "STICK", "Windows"] {
        assert!(
            rows.iter().any(|l| l.contains(name)),
            "{name} not on the rail\n{text}"
        );
    }
    let data = rows.iter().find(|l| l.contains(" data ")).unwrap();
    assert!(
        data.trim_start().starts_with('▌'),
        "the folder's volume carries the bar\n{text}"
    );
    let win = rows.iter().find(|l| l.contains("Windows")).unwrap();
    assert!(win.contains("mount"), "{text}");
    // The header: this device as its node, and the filesystem's free space.
    assert!(
        rows[0].contains("free") && rows[0].contains('━'),
        "{}",
        rows[0]
    );
    assert!(rows[0].contains('◉'), "{}", rows[0]);
    // A rail row is a tap that opens its place.
    assert!(hitmap::with(|m| m.all()).iter().any(|(_, h)| matches!(h,
        Hit::View(i) if hitmap::action(*i).as_deref() == Some("place:2"))));
}

#[test]
fn m_opens_mounts_and_unmounts_volumes() {
    let (mut a, rx) = placed();
    // yazi's `plugin mount` binding and cx's default `M` are the same chooser.
    press(&mut a, 'M');
    let text = draw_h(&a, 140, 40);
    assert!(
        text.contains("Volumes") && text.contains("⏎ mounts"),
        "{text}"
    );
    let _ = rx.try_iter().count();
    // Down to Windows (home, root, data, STICK, Windows), Enter: mounted, then opened.
    for _ in 0..4 {
        press(&mut a, 'j');
    }
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let sent: Vec<Operation> = rx.try_iter().map(|t| t.op).collect();
    let mount = sent
        .iter()
        .find(|o| matches!(o, Operation::Mount { .. }))
        .cloned()
        .unwrap_or_else(|| panic!("no mount: {sent:?}"));
    assert!(
        matches!(&mount, Operation::Mount { device, mount: true } if device == "/dev/nvme0n1p3")
    );
    a.apply(reply(
        &a,
        0,
        mount,
        Ok(serde_json::json!({"device": "/dev/nvme0n1p3", "path": "/run/media/u/Windows"})),
    ));
    assert_eq!(a.browser.as_ref().unwrap().path, "/run/media/u/Windows");
    assert!(a.yz.popup.is_none(), "the chooser closes where it lands");
    // `u` on the removable stick unmounts it (a fixed disk is left mounted).
    press(&mut a, 'M');
    for _ in 0..5 {
        press(&mut a, 'k');
    }
    for _ in 0..3 {
        press(&mut a, 'j');
    }
    let _ = rx.try_iter().count();
    press(&mut a, 'u');
    let sent: Vec<Operation> = rx.try_iter().map(|t| t.op).collect();
    assert!(
        sent.iter().any(
            |o| matches!(o, Operation::Mount { device, mount: false } if device == "/dev/sdb1")
        ),
        "{sent:?}"
    );
    a.mounting = None;
    press(&mut a, 'k');
    press(&mut a, 'u');
    assert!(
        !rx.try_iter()
            .any(|t| matches!(t.op, Operation::Mount { .. })),
        "data stays mounted"
    );
}

#[test]
fn dash_links_the_yanked_files_here() {
    let (mut a, rx) = placed();
    if let Some(b) = a.browser.as_mut() {
        b.path = "/files".into();
        b.display_path = "/files".into();
    }
    press(&mut a, 'y');
    if let Some(b) = a.browser.as_mut() {
        b.path = "/home/u/notes".into();
    }
    // `_` links relative (yazi's); `-` stays cx's last session.
    let _ = rx.try_iter().count();
    press(&mut a, '-');
    assert!(!rx
        .try_iter()
        .any(|t| matches!(t.op, Operation::Symlink { .. })));
    let _ = rx.try_iter().count();
    press(&mut a, '_');
    let links: Vec<(String, String)> = rx
        .try_iter()
        .filter_map(|t| match t.op {
            Operation::Symlink { path, target } => Some((path, target)),
            _ => None,
        })
        .collect();
    assert_eq!(
        links,
        [(
            "/home/u/notes/alpha.txt".to_string(),
            "../../../files/alpha.txt".to_string()
        )]
    );
}

#[test]
fn an_older_helper_keeps_yazis_parent_column() {
    let (mut a, rx) = file_app();
    a.files_tick(Instant::now());
    assert!(!rx.try_iter().any(|t| matches!(t.op, Operation::Volumes)));
    let text = draw_h(&a, 140, 40);
    assert!(!text.contains("PLACES"), "{text}");
    press(&mut a, 'M');
    assert!(a.yz.popup.is_none());
}

/// What a device's Info says it can do reaches every check: the capability strings a
/// hand-kept list once dropped (so rename, recent folders, outside stops and volumes
/// never showed) are all kept; anything not shaped like one is not.
#[test]
fn an_info_reply_keeps_every_capability_string() {
    let (mut a, _rx) = queued_app();
    let caps = [
        "claude",
        "volumes-v1",
        "symlink-v1",
        "session-rename-v1",
        "recent-folders-v1",
        "stop-external-v1",
        "devcontainer-rebuild-v1",
        "Not A Cap",
        "x-v",
    ];
    a.apply(reply(
        &a,
        0,
        Operation::Info,
        Ok(serde_json::json!({"capabilities": caps})),
    ));
    let (kept, _) = a.providers.get(&0).cloned().unwrap();
    assert_eq!(kept, &caps[..7]);
}
