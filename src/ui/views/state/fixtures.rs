//! The lab fixtures: synthetic devices, sessions, files and secrets.
use super::*;

pub const FIXTURES: [&str; 3] = ["small", "typical", "large"];
/// The empty and sparse states (docs/design/empty-states.md), a crowded and a busy device.
pub const SPARSE: [&str; 7] = [
    "bare", "ended", "quiet", "solo", "nomesh", "crowded", "busy",
];

// ---------------------------------------------------------------- fixture builders

/// Deterministic pseudo-random wave in 0..=1, for history arrays.
fn wave(seed: u32, n: usize, base: f32, amp: f32) -> Vec<f32> {
    let mut x = seed.wrapping_mul(2654435761).wrapping_add(12345);
    (0..n)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let noise = (x % 1000) as f32 / 1000.0 - 0.5;
            let s = ((i as f32 + seed as f32) * 0.45).sin() * 0.5;
            (base + amp * (s + noise * 0.8)).clamp(0.0, 1.0)
        })
        .collect()
}

fn rtt(seed: u32, base: f32, jitter: f32, lost: &[usize]) -> Vec<Option<f32>> {
    wave(seed, 32, 0.5, 0.5)
        .into_iter()
        .enumerate()
        .map(|(i, v)| (!lost.contains(&i)).then_some(base + (v - 0.5) * 2.0 * jitter))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn metrics(
    seed: u32,
    cpu: f32,
    mem: f32,
    gb: f32,
    temp: Option<f32>,
    cores: u16,
    uptime: &'static str,
) -> Metrics {
    let mut cpu_hist = wave(seed, 32, cpu, 0.25);
    if let Some(last) = cpu_hist.last_mut() {
        *last = cpu;
    }
    let l = cpu * f32::from(cores);
    Metrics {
        cpu,
        mem,
        mem_total_gb: gb,
        temp_c: temp,
        load: [l, l * 0.9, l * 0.75],
        cores,
        cpu_hist,
        battery: None,
        gpu: None,
        disk: 0.5,
        uptime: uptime.into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn dev(
    id: &str,
    key: char,
    os: &str,
    status: DeviceStatus,
    evidence: &str,
    observed: u32,
    m: Option<Metrics>,
    meshes: &[&str],
    core: bool,
) -> LabDevice {
    LabDevice {
        id: id.into(),
        name: id.into(),
        hotkey: key,
        hue: 0,
        os: os.into(),
        account: "dana".into(),
        host: format!("{id}.lab.invalid"),
        status,
        evidence: evidence.into(),
        why: String::new(),
        via: None,
        observed_secs: observed,
        metrics: m,
        meshes: meshes.iter().map(|s| s.to_string()).collect(),
        joined_via: None,
        core,
        caps: Vec::new(),
        recent: Vec::new(),
        start: "~".into(),
        outside: 0,
        outside_open: false,
    }
}

/// The letters the real hub gives `names` added after `s`'s devices, which keep theirs
/// (`' '`: none left, past the 14 assignable letters).
fn letters(s: &LabState, names: &[&str]) -> Vec<char> {
    let previous = s.devices.iter().map(|d| (d.id.clone(), d.hotkey)).collect();
    let list: Vec<(&str, &str)> = s
        .devices
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .chain(names.iter().map(|n| (*n, *n)))
        .collect();
    let m = crate::ui::hotkeys::assign(&list, &previous);
    names
        .iter()
        .map(|n| m.get(*n).copied().unwrap_or(' '))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn edge(
    from: &str,
    to: &str,
    kind: EdgeKind,
    forward: Access,
    reverse: Access,
    up: bool,
    rtt_ms: Option<f32>,
    hist: Vec<Option<f32>>,
) -> LabEdge {
    let lost = hist.iter().filter(|v| v.is_none()).count() as f32;
    LabEdge {
        id: format!("{from}-{to}"),
        from: from.into(),
        to: to.into(),
        kind,
        forward,
        reverse,
        up,
        rtt_ms,
        loss: lost / hist.len().max(1) as f32,
        rtt_hist: hist,
    }
}

const E: &str = "\x1b[0m";

fn claude_screen(title: &str, working: bool) -> Vec<String> {
    let mut v = vec![
        format!("\x1b[38;2;224;163;122m✻\x1b[0m \x1b[1mWelcome back!\x1b[0m  \x1b[2m{title}\x1b[0m"),
        String::new(),
        "\x1b[2m> \x1b[0mmove the framed reader into transport::frame and keep the 1 MiB cap".into(),
        String::new(),
        "\x1b[38;2;143;207;157m●\x1b[0m \x1b[1mRead\x1b[0m(src/transport.rs)".into(),
        "  \x1b[2m⎿  Read 412 lines\x1b[0m".into(),
        "\x1b[38;2;143;207;157m●\x1b[0m \x1b[1mUpdate\x1b[0m(src/transport/frame.rs)".into(),
        "  \x1b[2m⎿  Updated with \x1b[0m\x1b[32m38 additions\x1b[0m\x1b[2m and \x1b[0m\x1b[31m12 removals\x1b[0m".into(),
        "     \x1b[48;2;30;60;40m+ pub fn read_frame<R: Read>(r: &mut R) -> Result<Vec<u8>> {\x1b[0m".into(),
        "     \x1b[48;2;30;60;40m+     let len = header(r)?.min(MAX_FRAME);                  \x1b[0m".into(),
        "     \x1b[48;2;70;30;30m-     let len = parse_len(&line)?;                          \x1b[0m".into(),
        "\x1b[38;2;143;207;157m●\x1b[0m \x1b[1mBash\x1b[0m(cargo test --locked transport)".into(),
        "  \x1b[2m⎿  test result: \x1b[0m\x1b[32mok\x1b[0m\x1b[2m. 41 passed; 0 failed\x1b[0m".into(),
        String::new(),
    ];
    if working {
        v.push("\x1b[38;2;224;163;122m✻ Refactoring…\x1b[0m \x1b[2m(42s · ↓ 1.9k tokens · esc to interrupt)\x1b[0m".into());
    } else {
        v.push("\x1b[2m  idle · last reply 2h ago\x1b[0m".into());
    }
    v.push("\x1b[2m╭──────────────────────────────────────────────────────────────╮\x1b[0m".into());
    v.push("\x1b[2m│\x1b[0m > \x1b[7m \x1b[0m                                                          \x1b[2m│\x1b[0m".into());
    v.push("\x1b[2m╰──────────────────────────────────────────────────────────────╯\x1b[0m".into());
    v.push("  \x1b[2m? for shortcuts\x1b[0m                               \x1b[38;2;224;163;122mopus\x1b[0m".into());
    v
}

fn codex_screen() -> Vec<String> {
    vec![
        "\x1b[1m>_ Codex\x1b[0m \x1b[2m(research preview)  ~/cx\x1b[0m".into(),
        String::new(),
        "\x1b[36muser\x1b[0m".into(),
        "fix the flaky transfer_retry test; it fails 1 in 20 under load".into(),
        String::new(),
        "\x1b[35mthinking\x1b[0m".into(),
        "\x1b[2mThe retry loop races the fake server's accept; add a ready pipe.\x1b[0m".into(),
        String::new(),
        "\x1b[35mexec\x1b[0m \x1b[1mcargo test --locked transfer_retry -- --test-threads 8\x1b[0m".into(),
        "\x1b[2m  running 3 tests ... \x1b[0m\x1b[31mFAILED\x1b[0m\x1b[2m (1/3)\x1b[0m".into(),
        String::new(),
        "\x1b[33m▌ Allow Codex to run\x1b[0m \x1b[1mpython tests/transfer_retry_pty.py --repeat 50\x1b[0m\x1b[33m?\x1b[0m".into(),
        "\x1b[33m▌\x1b[0m  \x1b[7m y \x1b[0m Yes   \x1b[1m a \x1b[0m Always   \x1b[1m n \x1b[0m No, tell Codex what to do".into(),
        String::new(),
        "\x1b[2m⏎ send   ⌃J newline   ⌃C quit                     62% context left\x1b[0m".into(),
    ]
}

fn ros_screen() -> Vec<String> {
    let mut v = vec![
        "\x1b[1mdana@bramble-arm-node\x1b[0m:\x1b[1;34m~/ros_ws\x1b[0m$ roslaunch base bringup.launch"
            .into(),
        "... logging to /home/dana/.ros/log/7f3e/roslaunch-bramble-arm-node-2211.log".into(),
        "\x1b[1mstarted roslaunch server\x1b[0m http://bramble-arm-node:41233/".into(),
        String::new(),
        "SUMMARY".into(),
        "========".into(),
        " * /rosdistro: \x1b[32mnoetic\x1b[0m".into(),
        " * /base/wheel_radius: 0.0475".into(),
        String::new(),
        "NODES".into(),
        "  /base".into(),
        "    \x1b[1mmotor_driver\x1b[0m (base/motor_driver_node)".into(),
        "    \x1b[1mimu\x1b[0m (bno055/bno055_node)".into(),
        "    \x1b[1mlidar\x1b[0m (rplidar_ros/rplidarNode)".into(),
        String::new(),
    ];
    let logs = [
        (
            "INFO",
            "\x1b[0m",
            "motor_driver: serial /dev/ttyACM0 open @115200",
        ),
        (
            "INFO",
            "\x1b[0m",
            "imu: calibration sys=3 gyro=3 acc=2 mag=1",
        ),
        (
            "WARN",
            "\x1b[33m",
            "lidar: scan rate 6.8Hz below target 7.0Hz",
        ),
        ("INFO", "\x1b[0m", "motor_driver: odom publishing at 50Hz"),
        ("ERROR", "\x1b[31m", "imu: i2c read timeout (retry 1/3)"),
        ("INFO", "\x1b[0m", "imu: recovered"),
    ];
    for (i, (lvl, c, msg)) in logs.iter().enumerate() {
        v.push(format!(
            "{c}[{lvl}] [1730{:06}.{:03}]: {msg}{E}",
            481200 + i * 7,
            i * 113 % 1000
        ));
    }
    v
}

fn build_screen() -> Vec<String> {
    vec![
        "\x1b[2m[Running 'cargo build --locked']\x1b[0m".into(),
        "\x1b[1;32m   Compiling\x1b[0m cx v0.1.95 (/home/dana/cx)".into(),
        "\x1b[1;33mwarning\x1b[0m\x1b[1m: unused variable: `peer`\x1b[0m".into(),
        "   \x1b[1;34m-->\x1b[0m src/mesh.rs:212:13".into(),
        "    \x1b[1;34m|\x1b[0m".into(),
        "\x1b[1;34m212\x1b[0m \x1b[1;34m|\x1b[0m         let peer = lookup(&id)?;".into(),
        "    \x1b[1;34m|\x1b[0m             \x1b[1;33m^^^^\x1b[0m \x1b[1;33mhelp: prefix it with an underscore: `_peer`\x1b[0m".into(),
        String::new(),
        "\x1b[1;32m    Finished\x1b[0m `dev` profile [unoptimized + debuginfo] target(s) in 7.42s".into(),
        "\x1b[2m[Finished running. Exit status: 0]\x1b[0m".into(),
        "\x1b[2m[Watching for changes in src/, Cargo.toml]\x1b[0m".into(),
    ]
}

fn shell_screen(device: &str, cmd: &str) -> Vec<String> {
    vec![
        format!("\x1b[1mdana@{device}\x1b[0m:\x1b[1;34m~\x1b[0m$ {cmd}"),
        "ok".into(),
        format!("\x1b[1mdana@{device}\x1b[0m:\x1b[1;34m~\x1b[0m$ "),
    ]
}

#[allow(clippy::too_many_arguments)]
fn session(
    id: &str,
    title: &str,
    device: &str,
    provider: Provider,
    state: SessionState,
    cwd: &str,
    command: &str,
    last: u32,
    age: u32,
    seed: u32,
    screen: Vec<String>,
) -> LabSession {
    let busy = match state {
        SessionState::Working | SessionState::Running => 0.6,
        SessionState::AwaitingInput => 0.15,
        _ => 0.02,
    };
    let mut activity = wave(seed, 32, busy, if busy > 0.1 { 0.4 } else { 0.03 });
    if matches!(state, SessionState::Idle | SessionState::AwaitingInput) {
        for v in activity.iter_mut().skip(20) {
            *v = 0.0;
        }
    }
    LabSession {
        id: id.into(),
        title: title.into(),
        device: device.into(),
        provider,
        state,
        cwd: cwd.into(),
        command: command.into(),
        last_activity_secs: last,
        age_secs: age,
        activity,
        clients: 0,
        unread: false,
        screen,
        screen_cols: 80,
        external: false,
        note: None,
        key: None,
        outside_row: false,
        pinned: false,
        pin_order: 0,
        pin_here: false,
        stale: false,
        handed_off: false,
        leaving: 0,
    }
}

/// Give every session without a key the first free one on its device, in list order
/// (what the app does for sessions as they appear).
pub fn assign_keys(s: &mut LabState) {
    for i in 0..s.sessions.len() {
        if s.sessions[i].key.is_some() {
            continue;
        }
        let d = s.sessions[i].device.clone();
        let taken: Vec<char> = s.sessions_on(&d).filter_map(|x| x.key).collect();
        s.sessions[i].key = crate::ui::views::mission::slots(s.devices.iter().map(|d| d.hotkey))
            .into_iter()
            .find(|c| !taken.contains(c));
    }
}

const README: &str = "# cx\n\nOne viewer for every shell and agent on every machine you own.\n\n## Quick start\n\n```sh\ncurl -sL https://cx.invalid/install | sh\ncx            # open the network hub\n```\n\n- **Sessions** live in tmux on each device.\n- **Files** move over the same SSH channel.\n- **Network** shows the mesh and who may reach whom.\n\n| Key | Action |\n|-----|--------|\n| `Enter` | attach |\n| `Ctrl+\\\\` | detach |\n\n> Devices join with a short code: `cx mesh invite`.\n";

const RUST_SRC: &str = "//! Framed request/response transport over SSH stdin.\nuse anyhow::{bail, Context, Result};\nuse std::io::{BufRead, Read, Write};\n\n/// Largest frame either side accepts.\npub const MAX_FRAME: usize = 1 << 20;\n\npub fn write_frame<W: Write>(w: &mut W, body: &[u8]) -> Result<()> {\n    if body.len() > MAX_FRAME {\n        bail!(\"frame of {} bytes exceeds the 1 MiB cap\", body.len());\n    }\n    write!(w, \"CX1 {}\\n\", body.len())?;\n    w.write_all(body).context(\"write frame body\")?;\n    w.flush()?;\n    Ok(())\n}\n\npub fn read_frame<R: BufRead>(r: &mut R) -> Result<Vec<u8>> {\n    let mut line = String::new();\n    r.read_line(&mut line)?;\n    let len: usize = line\n        .strip_prefix(\"CX1 \")\n        .context(\"missing CX1 header\")?\n        .trim()\n        .parse()?;\n    let mut body = vec![0; len.min(MAX_FRAME)];\n    r.read_exact(&mut body)?;\n    Ok(body)\n}\n";

fn files_fixture(device: &str) -> LabFiles {
    let f =
        |name: &str, depth: u8, kind: FileKind, size: u64, m: u32, git: Option<char>| FileNode {
            name: name.into(),
            depth,
            kind,
            size,
            modified_secs: m,
            expanded: false,
            git,
        };
    let mut entries = vec![
        f(".github", 0, FileKind::Dir, 0, 86400 * 9, None),
        f("assets", 0, FileKind::Dir, 0, 86400 * 3, None),
        f("docs", 0, FileKind::Dir, 0, 3600, None),
        f("src", 0, FileKind::Dir, 0, 120, Some('M')),
        f("sessions", 1, FileKind::Dir, 0, 7200, None),
        f("ui", 1, FileKind::Dir, 0, 120, Some('M')),
        f("main.rs", 1, FileKind::File, 18_442, 86400, None),
        f("model.rs", 1, FileKind::File, 9_210, 3600 * 5, None),
        f("transport.rs", 1, FileKind::File, 14_873, 120, Some('M')),
        f("frame.rs", 1, FileKind::File, 1_214, 60, Some('A')),
        f("tests", 0, FileKind::Dir, 0, 3600 * 2, None),
        f(".gitignore", 0, FileKind::File, 58, 86400 * 30, None),
        f("Cargo.lock", 0, FileKind::File, 61_877, 86400 * 2, None),
        f("Cargo.toml", 0, FileKind::File, 912, 86400 * 2, None),
        f("README.md", 0, FileKind::File, 4_301, 3600, Some('M')),
        f("install.sh", 0, FileKind::Symlink, 21, 86400 * 40, None),
        f("notes-unsorted.txt", 0, FileKind::File, 233, 600, Some('?')),
    ];
    entries[3].expanded = true;
    LabFiles {
        device: device.into(),
        cwd: "~/cx".into(),
        selected: 8,
        entries,
        previews: vec![
            LabPreview {
                path: "README.md".into(),
                kind: PreviewKind::Markdown,
                text: README.into(),
                lines: README.lines().count(),
                note: None,
            },
            LabPreview {
                path: "src/transport.rs".into(),
                kind: PreviewKind::Source("rust"),
                text: RUST_SRC.into(),
                lines: RUST_SRC.lines().count(),
                note: None,
            },
        ],
        preview_path: "src/transport.rs".into(),
        offset: 0,
        total: 0,
        folder: None,
    }
}

/// QR-looking 25x25 matrix: real finder/timing patterns, pseudo-random data.
fn qr_matrix(seed: u32) -> Vec<Vec<bool>> {
    let n = 25;
    let mut m = vec![vec![false; n]; n];
    let mut x = seed | 1;
    for (r, row) in m.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *cell = x % 2 == 0;
            if r == 6 || c == 6 {
                *cell = (r + c) % 2 == 0;
            }
        }
    }
    let finder = |m: &mut Vec<Vec<bool>>, r0: usize, c0: usize| {
        for r in 0..9 {
            for c in 0..9 {
                let (rr, cc) = (r0 as i32 + r - 1, c0 as i32 + c - 1);
                if rr < 0 || cc < 0 || rr >= n as i32 || cc >= n as i32 {
                    continue;
                }
                let (dr, dc) = (r - 4, c - 4);
                let d = dr.abs().max(dc.abs());
                m[rr as usize][cc as usize] = d != 4 && d != 2;
            }
        }
    };
    finder(&mut m, 0, 0);
    finder(&mut m, 0, n - 7);
    finder(&mut m, n - 7, 0);
    // alignment pattern
    for (r, row) in m.iter_mut().enumerate().take(21).skip(16) {
        for (c, cell) in row.iter_mut().enumerate().take(21).skip(16) {
            let d = (r as i32 - 18).abs().max((c as i32 - 18).abs());
            *cell = d != 1;
        }
    }
    m
}

fn invite() -> LabInvite {
    LabInvite {
        code: "KX7-4QM".into(),
        oneliner: "curl -sL https://mesh.lab.invalid/j/KX7-4QM | sh".into(),
        mesh: "cloudflare-warp".into(),
        expires_secs: 23 * 60 + 41,
        also: Vec::new(),
        qr: qr_matrix(0x4b58_3734),
    }
}

fn secrets(all: bool) -> Vec<LabSecret> {
    let s = |key: &str,
             label: &str,
             masked: Option<&str>,
             src: &str,
             up: Option<u32>,
             used: &[&str]| {
        LabSecret {
            key: key.into(),
            label: label.into(),
            masked: masked.map(Into::into),
            source: src.into(),
            updated_secs: up,
            used_by: used.iter().map(|s| s.to_string()).collect(),
        }
    };
    let mut v = vec![s(
        "cloudflare.api_token",
        "Cloudflare API token",
        Some("cf_••••••••••••3f9a"),
        "keyring",
        Some(86400 * 12),
        &["mesh cloudflare-warp", "join codes"],
    )];
    if all {
        v.push(s(
            "claude.gateway_key",
            "Claude gateway key",
            Some("sk-gw-••••••••••7c21"),
            "keyring",
            Some(86400 * 3),
            &["cx lend (shared claude access)"],
        ));
        v.push(s(
            "codex.api_key",
            "Codex API key",
            Some("sk-••••••••••••b0d4"),
            "0600 file",
            Some(3600 * 7),
            &["codex sessions on 3 devices"],
        ));
    }
    v.push(s(
        "tailscale.auth_key",
        "Tailscale auth key",
        None,
        "-",
        None,
        &[],
    ));
    if !all {
        v.push(s(
            "claude.gateway_key",
            "Claude gateway key",
            None,
            "-",
            None,
            &[],
        ));
    }
    v
}

pub fn typical() -> LabState {
    use Access::*;
    use DeviceStatus::*;
    let cf = "cloudflare-warp";
    let so = "ssh-overlay";
    let mut robot = metrics(5, 0.71, 0.58, 4.0, Some(68.5), 8, "4d 2h");
    robot.battery = Some(0.64);
    let mut jet = metrics(6, 0.0, 0.0, 8.0, None, 6, "-");
    jet.cpu_hist = vec![0.0; 32];
    let mut guest = metrics(7, 0.22, 0.47, 16.0, Some(51.0), 8, "1h 12m");
    guest.battery = Some(0.83);
    let mut ironbridge = metrics(2, 0.48, 0.62, 64.0, Some(61.0), 16, "11d 4h");
    ironbridge.gpu = Some(0.35);
    let mut devices = vec![
        dev(
            "thistledown",
            't',
            "arch linux",
            Local,
            "this device",
            0,
            Some(metrics(1, 0.18, 0.41, 32.0, Some(47.0), 12, "2d 7h")),
            &[cf],
            true,
        ),
        dev(
            "ironbridge",
            'i',
            "arch linux",
            Online,
            "14ms · 3s ago",
            3,
            Some(ironbridge),
            &[cf],
            true,
        ),
        dev(
            "concerto",
            'd',
            "ubuntu 24.04",
            Online,
            "0.6ms · 2s ago",
            2,
            Some(metrics(3, 0.07, 0.23, 64.0, Some(39.0), 24, "38d")),
            &[cf, so],
            true,
        ),
        dev(
            "bramble-arm-node",
            'b',
            "ubuntu 20.04 arm64",
            Online,
            "via concerto · 3.1ms · 4s",
            4,
            Some(robot),
            &[so],
            false,
        ),
        dev(
            "skimmer-gpu-box",
            'u',
            "jetpack 5.1",
            Down,
            "no route · last seen 3h",
            3 * 3600,
            None,
            &[so],
            false,
        ),
        dev(
            "nas",
            'm',
            "truenas scale",
            Online,
            "1.2ms · 5s ago",
            5,
            Some(metrics(4, 0.04, 0.71, 16.0, Some(42.0), 4, "92d")),
            &[],
            true,
        ),
        dev(
            "laptop-guest",
            'p',
            "macos 15",
            Stale,
            "41ms · 2m ago",
            120,
            Some(guest),
            &[cf],
            false,
        ),
    ];
    devices[3].metrics.as_mut().unwrap().disk = 0.81;
    devices[5].metrics.as_mut().unwrap().disk = 0.67;
    devices[6].account = "guest".into();
    devices[6].joined_via = Some("cloudflare invite 7QW-2PL".into());
    let edges = vec![
        edge(
            "thistledown",
            "ironbridge",
            EdgeKind::Mesh(cf.into()),
            Key,
            Key,
            true,
            Some(14.2),
            rtt(11, 14.0, 4.0, &[]),
        ),
        edge(
            "thistledown",
            "concerto",
            EdgeKind::Lan,
            Key,
            Key,
            true,
            Some(0.6),
            rtt(12, 0.6, 0.2, &[]),
        ),
        edge(
            "thistledown",
            "nas",
            EdgeKind::Lan,
            Password,
            Denied,
            true,
            Some(1.2),
            rtt(13, 1.2, 0.3, &[]),
        ),
        edge(
            "thistledown",
            "laptop-guest",
            EdgeKind::Mesh(cf.into()),
            Key,
            Denied,
            true,
            Some(41.0),
            rtt(14, 40.0, 18.0, &[20, 27]),
        ),
        edge(
            "thistledown",
            "bramble-arm-node",
            EdgeKind::Jump("concerto".into()),
            Key,
            Denied,
            true,
            Some(3.1),
            rtt(15, 3.1, 1.0, &[]),
        ),
        edge(
            "ironbridge",
            "concerto",
            EdgeKind::Mesh(cf.into()),
            Key,
            Key,
            true,
            Some(15.0),
            rtt(16, 15.0, 3.0, &[]),
        ),
        edge(
            "ironbridge",
            "laptop-guest",
            EdgeKind::Mesh(cf.into()),
            Denied,
            Denied,
            true,
            Some(38.0),
            rtt(17, 38.0, 10.0, &[]),
        ),
        edge(
            "concerto",
            "bramble-arm-node",
            EdgeKind::Mesh(so.into()),
            Key,
            Key,
            true,
            Some(2.4),
            rtt(18, 2.4, 0.8, &[9]),
        ),
        edge(
            "concerto",
            "skimmer-gpu-box",
            EdgeKind::Mesh(so.into()),
            Key,
            Key,
            false,
            None,
            {
                let mut h = rtt(19, 2.8, 0.6, &[]);
                for v in h.iter_mut().skip(22) {
                    *v = None;
                }
                h
            },
        ),
        edge(
            "concerto",
            "nas",
            EdgeKind::Lan,
            Key,
            Password,
            true,
            Some(0.4),
            rtt(20, 0.4, 0.1, &[]),
        ),
    ];
    let meshes = vec![
        LabMesh {
            id: cf.into(),
            name: "cloudflare-warp".into(),
            backend: MeshBackend::CloudflareWarp,
            members: ["thistledown", "ironbridge", "concerto", "laptop-guest"]
                .map(String::from)
                .to_vec(),
            healthy: true,
            detail: "account dana-lab · 4 members · tunnel ok".into(),
        },
        LabMesh {
            id: so.into(),
            name: "ssh-overlay".into(),
            backend: MeshBackend::SshOverlay,
            members: ["concerto", "bramble-arm-node", "skimmer-gpu-box"]
                .map(String::from)
                .to_vec(),
            healthy: false,
            detail: "hub concerto · 3 members · 1 unreachable".into(),
        },
    ];
    let neighbors = vec![
        LabNeighbor {
            seen_from: "thistledown".into(),
            name: "pi-hole".into(),
            addr: "10.0.0.x".into(),
            vendor: "Raspberry Pi".into(),
            ssh_open: true,
            seen_secs: 40,
        },
        LabNeighbor {
            seen_from: "thistledown".into(),
            name: "printer-hp".into(),
            addr: "10.0.0.x".into(),
            vendor: "HP".into(),
            ssh_open: false,
            seen_secs: 300,
        },
        LabNeighbor {
            seen_from: "thistledown".into(),
            name: "tv-livingroom".into(),
            addr: "10.0.0.x".into(),
            vendor: "LG".into(),
            ssh_open: false,
            seen_secs: 900,
        },
        LabNeighbor {
            seen_from: "concerto".into(),
            name: "lidar-ouster".into(),
            addr: "192.168.8.x".into(),
            vendor: "Ouster".into(),
            ssh_open: false,
            seen_secs: 60,
        },
    ];
    let mut sessions = vec![
        session(
            "refactor",
            "refactor transport",
            "ironbridge",
            Provider::Claude,
            SessionState::Working,
            "~/cx",
            "claude",
            2,
            3600 + 1200,
            31,
            claude_screen("refactor transport", true),
        ),
        session(
            "flaky",
            "fix flaky test",
            "thistledown",
            Provider::Codex,
            SessionState::AwaitingInput,
            "~/cx",
            "codex",
            95,
            1800,
            32,
            codex_screen(),
        ),
        session(
            "roscore",
            "ros core",
            "bramble-arm-node",
            Provider::Shell,
            SessionState::Running,
            "~/ros_ws",
            "roslaunch base bringup.launch",
            1,
            86400,
            33,
            ros_screen(),
        ),
        session(
            "watch",
            "build watcher",
            "concerto",
            Provider::Shell,
            SessionState::Running,
            "~/cx",
            "cargo watch -x build",
            40,
            7200,
            34,
            build_screen(),
        ),
        session(
            "docs",
            "docs pass",
            "thistledown",
            Provider::Claude,
            SessionState::Idle,
            "~/cx/docs",
            "claude",
            2 * 3600 + 300,
            5 * 3600,
            35,
            claude_screen("docs pass", false),
        ),
    ];
    sessions[0].clients = 1;
    // Pinned (`P`): its tiles wear the pin mark (first on ironbridge already).
    sessions[0].pinned = true;
    sessions[0].pin_order = 1;
    sessions[1].unread = true;
    for (i, d) in devices.iter_mut().enumerate() {
        d.hue = (i % crate::ui::theme::SWATCHES as usize) as u8;
        // What each helper reported it can start (the down one was never asked).
        d.caps = match i {
            0 => vec!["shell", "claude", "codex", "agy", "opencode", "containers"],
            2 => vec!["shell", "claude", "codex", "agy", "containers"],
            1 | 6 => vec!["shell", "claude", "codex"],
            3 | 5 => vec!["shell"],
            _ => vec![],
        }
        .into_iter()
        .map(String::from)
        .collect();
    }
    let mut s = LabState {
        fixture: "typical",
        viewer: "thistledown".into(),
        devices,
        meshes,
        edges,
        neighbors,
        sessions,
        files: files_fixture("ironbridge"),
        secrets: secrets(true),
        invite: Some(invite()),
        secret_entry: None,
        notifications: vec![LabNotice {
            kind: NoticeKind::Warn,
            device: Some("skimmer-gpu-box".into()),
            text: "skimmer-gpu-box unreachable via ssh-overlay for 3h".into(),
            age_secs: 3 * 3600,
            action: Some("retry".into()),
        }],
        transfers: vec![LabTransfer {
            from: "concerto".into(),
            to: "thistledown".into(),
            path: "~/bags/run-0412.bag".into(),
            done: 1_610_612_736,
            total: 2_791_728_742,
            rate_hist: wave(41, 32, 0.6, 0.3)
                .into_iter()
                .map(|v| v * 48e6)
                .collect(),
        }],
        ended: Vec::new(),
        palette: None,
        palette_prompt: None,
        palette_pick: false,
        palette_account: false,
    };
    assign_keys(&mut s);
    s
}

pub fn small() -> LabState {
    let t = typical();
    let keep = ["thistledown", "ironbridge", "nas"];
    let mut s = LabState {
        fixture: "small",
        viewer: t.viewer.clone(),
        devices: t
            .devices
            .iter()
            .filter(|d| keep.contains(&d.id.as_str()))
            .cloned()
            .collect(),
        meshes: vec![LabMesh {
            members: vec!["thistledown".into(), "ironbridge".into()],
            detail: "account dana-lab · 2 members · tunnel ok".into(),
            ..t.meshes[0].clone()
        }],
        edges: t
            .edges
            .iter()
            .filter(|e| keep.contains(&e.from.as_str()) && keep.contains(&e.to.as_str()))
            .cloned()
            .collect(),
        neighbors: t.neighbors[..1].to_vec(),
        sessions: t
            .sessions
            .iter()
            .filter(|x| x.id == "refactor" || x.id == "flaky")
            .cloned()
            .collect(),
        files: t.files.clone(),
        secrets: secrets(false),
        invite: None,
        secret_entry: None,
        notifications: vec![],
        transfers: vec![],
        ended: Vec::new(),
        palette: None,
        palette_prompt: None,
        palette_pick: false,
        palette_account: false,
    };
    for d in &mut s.devices {
        d.meshes.retain(|m| m == "cloudflare-warp");
    }
    s
}

pub fn large() -> LabState {
    use DeviceStatus::*;
    let mut s = typical();
    s.fixture = "large";
    let extra = [
        ("warehouse-picker-robot-07", Online),
        ("warehouse-picker-robot-08", Online),
        ("warehouse-picker-robot-11", Down),
        ("render-farm-a", Online),
        ("render-farm-b", Online),
        ("render-farm-c", Stale),
        ("pixel-9-termux", Online),
        ("ipad-blink", Stale),
        ("homeassistant", Online),
        ("ci-runner-arm64", Online),
        ("ci-runner-x86", Online),
        ("drone-ground-station", Unknown),
        ("lab-bench-scope", Down),
        ("charmander-rpi5", Online),
        ("bulbasaur-orin-nano", Online),
        ("studio-mac-mini", Online),
        ("old-thinkpad-x220", Down),
        ("vps-fra1", Online),
    ];
    // The real app's letters (`hotkeys::assign`): never an action key, `g` last.
    let names: Vec<&str> = extra.iter().map(|(n, _)| *n).collect();
    let keys = letters(&s, &names);
    for (i, (name, status)) in extra.iter().enumerate() {
        let seed = 100 + i as u32;
        let up = matches!(status, Online | Stale);
        let mesh = if i % 3 == 0 {
            "ssh-overlay"
        } else {
            "cloudflare-warp"
        };
        let ms = 2.0 + (i as f32 * 7.3) % 90.0;
        let mut d = dev(
            name,
            keys[i],
            if i % 2 == 0 {
                "debian 12"
            } else {
                "ubuntu 24.04"
            },
            *status,
            &match status {
                Online => format!("{ms:.0}ms · {}s ago", 2 + i % 9),
                Stale => format!("{ms:.0}ms · {}m ago", 2 + i % 7),
                Down => "refused · 1d".into(),
                _ => "not probed yet".into(),
            },
            if up { 3 } else { 86400 },
            up.then(|| {
                metrics(
                    seed,
                    (i as f32 * 0.137) % 1.0,
                    0.3 + (i as f32 * 0.07) % 0.6,
                    8.0,
                    Some(40.0 + i as f32),
                    8,
                    "3d",
                )
            }),
            &[mesh],
            false,
        );
        if name.starts_with("pixel") || name.starts_with("ipad") {
            d.account = "u0_a231".into();
        }
        d.hue = (s.devices.len() % crate::ui::theme::SWATCHES as usize) as u8;
        s.devices.push(d);
        let via = if i % 4 == 1 {
            EdgeKind::Jump("concerto".into())
        } else {
            EdgeKind::Mesh(mesh.into())
        };
        let (from, fwd, rev) = if i % 5 == 4 {
            ("ironbridge", Access::Key, Access::Password)
        } else {
            (
                "thistledown",
                Access::Key,
                if i % 2 == 0 {
                    Access::Key
                } else {
                    Access::Denied
                },
            )
        };
        s.edges.push(edge(
            from,
            name,
            via,
            fwd,
            rev,
            up,
            up.then_some(ms),
            rtt(seed, ms, ms * 0.2, &[]),
        ));
    }
    for m in &mut s.meshes {
        m.members = s
            .devices
            .iter()
            .filter(|d| d.meshes.contains(&m.id))
            .map(|d| d.id.clone())
            .collect();
        m.detail = format!("{} members", m.members.len());
    }
    let titles = [
        "triage nightly failures",
        "bump ratatui",
        "lidar calibration",
        "migrate store to sqlite",
        "write mesh docs",
        "profile preview decode",
        "tail -f syslog",
        "htop",
        "rosbag record",
        "review PR 412 network hub",
        "fix wheel bursts",
        "sweep orphans",
        "ollama serve",
        "jupyter lab",
        "port forward 8080",
        "make -j32",
        "nvim",
        "python train.py --epochs 40",
        "deploy worker",
        "kubectl get pods -w",
        "claude: explain lockfile",
        "codex: add tests",
        "bisect regression",
        "update firmware",
        "watch nvidia-smi",
        "backup rsync",
        "psql",
        "golden screenshots",
        "cargo flamegraph",
        "investigate memory leak",
        "draft release notes",
        "ssh-audit",
        "tmux scratch",
        "ffmpeg encode",
        "ansible run",
    ];
    let ids: Vec<String> = s.devices.iter().map(|d| d.id.clone()).collect();
    for (i, t) in titles.iter().enumerate() {
        let provider = match i % 4 {
            0 => Provider::Claude,
            1 => Provider::Codex,
            _ => Provider::Shell,
        };
        let state = [
            SessionState::Working,
            SessionState::Running,
            SessionState::Idle,
            SessionState::AwaitingInput,
            SessionState::Exited,
        ][i % 5];
        let device = &ids[(i * 7) % ids.len()];
        let screen = match provider {
            Provider::Claude => claude_screen(t, state == SessionState::Working),
            Provider::Codex => codex_screen(),
            Provider::Agy | Provider::Opencode | Provider::Shell => shell_screen(device, t),
        };
        s.sessions.push(session(
            &format!("s{i:02}"),
            t,
            device,
            provider,
            state,
            "~/work/a-rather-long-project-directory-name/sub",
            t,
            (i as u32 * 97) % 7200,
            86400 + i as u32 * 600,
            200 + i as u32,
            screen,
        ));
    }
    s.notifications.push(LabNotice {
        kind: NoticeKind::Err,
        device: Some("warehouse-picker-robot-11".into()),
        text: "warehouse-picker-robot-11: host key changed; refusing to connect".into(),
        age_secs: 30,
        action: Some("inspect".into()),
    });
    assign_keys(&mut s);
    s
}

/// The nebula fixtures: `n` devices in all (`nebula-1` .. `nebula-25`), this one first, over one
/// to three meshes by size, mostly reached directly and some through a relay, a mix of
/// online, stale, down and never-seen devices. Names and letters are stable.
pub fn nebula(n: usize) -> LabState {
    use DeviceStatus::*;
    let mut s = typical();
    // (Test-only fixtures: a name per size, for the lab's file names and messages.)
    s.fixture = Box::leak(format!("nebula-{n}").into_boxed_str());
    let meshes = match n {
        0..=3 => 1,
        4..=10 => 2,
        _ => 3,
    };
    let ids = ["cloudflare-warp", "ssh-overlay", "tailnet"];
    s.meshes = (0..meshes)
        .map(|m| LabMesh {
            id: ids[m].into(),
            name: ids[m].into(),
            backend: if m == 1 {
                MeshBackend::SshOverlay
            } else {
                MeshBackend::CloudflareWarp
            },
            members: Vec::new(),
            healthy: true,
            detail: String::new(),
        })
        .collect();
    const NAMES: [&str; 25] = [
        "ironbridge",
        "concerto",
        "nas",
        "laptop-guest",
        "bramble-arm-node",
        "skimmer-gpu-box",
        "render-farm-a",
        "render-farm-b",
        "pixel-9-termux",
        "homeassistant",
        "ci-runner-arm64",
        "ci-runner-x86",
        "drone-ground",
        "lab-bench-scope",
        "charmander-rpi5",
        "bulbasaur-orin",
        "studio-mac-mini",
        "old-thinkpad",
        "vps-fra1",
        "ipad-blink",
        "picker-robot-07",
        "picker-robot-08",
        "warehouse-cam",
        "garage-door",
        "media-box",
    ];
    let root = s.devices[0].clone();
    s.devices = vec![root];
    // `t` is the viewer's; the rest the real app's (`hotkeys::assign`).
    let keys = letters(&s, &NAMES);
    s.edges.clear();
    for (i, name) in NAMES.iter().take(n.saturating_sub(1)).enumerate() {
        let status = match i % 9 {
            4 => Down,
            7 => Unknown,
            5 => Stale,
            _ => Online,
        };
        let up = matches!(status, Online | Stale);
        let mesh = ids[i % meshes];
        let ms = 1.0 + (i as f32 * 11.7) % 70.0;
        let mut d = dev(
            name,
            keys[i],
            "debian 12",
            status,
            "",
            if status == Unknown {
                crate::ui::views::NEVER_SEEN
            } else {
                3 + 600 * i as u32
            },
            up.then(|| {
                metrics(
                    200 + i as u32,
                    (i as f32 * 0.173) % 1.0,
                    0.4,
                    8.0,
                    None,
                    8,
                    "2d",
                )
            }),
            &[mesh],
            i < 3,
        );
        d.hue = ((i + 1) % crate::ui::theme::SWATCHES as usize) as u8;
        // Every fourth device past the first few is reached through the one before it.
        let relay = (i >= 4 && i % 4 == 3).then(|| NAMES[i - 1]);
        let kind = if i % 5 == 2 {
            EdgeKind::Lan
        } else {
            EdgeKind::Mesh(mesh.into())
        };
        let (from, fwd, rev) = match relay {
            Some(r) => (r, Access::Key, Access::Key),
            None if i % 3 == 1 => ("thistledown", Access::Key, Access::Denied),
            None if i % 7 == 6 => ("thistledown", Access::Password, Access::Password),
            None => ("thistledown", Access::Key, Access::Key),
        };
        s.edges.push(edge(
            from,
            name,
            kind,
            fwd,
            rev,
            up,
            up.then_some(ms),
            rtt(300 + i as u32, ms, ms * 0.2, &[]),
        ));
        s.devices.push(d);
    }
    for m in &mut s.meshes {
        m.members = s
            .devices
            .iter()
            .filter(|d| d.meshes.contains(&m.id))
            .map(|d| d.id.clone())
            .collect();
        m.detail = format!("{} members", m.members.len());
    }
    let has = |id: &String, s: &LabState| s.devices.iter().any(|d| &d.id == id);
    let keep: Vec<LabSession> = s
        .sessions
        .iter()
        .filter(|x| has(&x.device, &s))
        .cloned()
        .collect();
    s.sessions = keep;
    s.notifications.clear();
    s.transfers.clear();
    s
}

/// A network that is its own mirror: two meshes of the same shape and name lengths,
/// the same evidence on both (the hub map must draw it as a mirror image).
pub fn mirror() -> LabState {
    let mut s = nebula(1);
    s.fixture = "mirror";
    s.meshes = ["alpha-net", "bravo-net"]
        .iter()
        .map(|m| LabMesh {
            id: (*m).into(),
            name: (*m).into(),
            backend: MeshBackend::CloudflareWarp,
            members: Vec::new(),
            healthy: true,
            detail: String::new(),
        })
        .collect();
    // (Each letter inside its name, so twins take the same width.)
    let mut keys = "alpbrv".chars();
    for mesh in ["alpha-net", "bravo-net"] {
        let p = &mesh[..5];
        for (j, (name, relay)) in [("one", None), ("two", None), ("six", Some("two"))]
            .into_iter()
            .enumerate()
        {
            let id = format!("{p}-{name}");
            let mut d = dev(
                &id,
                keys.next().unwrap(),
                "debian 12",
                DeviceStatus::Online,
                "",
                3,
                Some(metrics(500 + j as u32, 0.3, 0.4, 8.0, None, 8, "2d")),
                &[mesh],
                false,
            );
            d.hue = j as u8;
            s.devices.push(d);
            let from = relay.map_or("thistledown".to_string(), |r| format!("{p}-{r}"));
            s.edges.push(edge(
                &from,
                &id,
                EdgeKind::Mesh(mesh.into()),
                Access::Key,
                Access::Key,
                true,
                Some(12.0),
                rtt(600 + j as u32, 12.0, 1.0, &[]),
            ));
        }
    }
    for m in &mut s.meshes {
        m.members = s
            .devices
            .iter()
            .filter(|d| d.meshes.contains(&m.id))
            .map(|d| d.id.clone())
            .collect();
    }
    s
}

/// Nothing running anywhere: no sessions, an empty folder in Files, no secrets.
pub fn bare() -> LabState {
    let mut s = typical();
    s.fixture = "bare";
    s.sessions.clear();
    s.files.entries.clear();
    s.files.total = 0;
    s.files.selected = 0;
    s.files.folder = None;
    s.files.cwd = "~/scratch".into();
    s.files.previews.clear();
    // (The app always lists the Cloudflare card, missing until it is set.)
    s.secrets.retain(|x| x.key.starts_with("cloudflare"));
    for x in &mut s.secrets {
        x.masked = None;
        x.updated_secs = None;
        x.source.clear();
    }
    s
}

/// Concerto's work has ended: two finished sessions and the folders they ran in.
pub fn ended() -> LabState {
    let mut s = typical();
    s.fixture = "ended";
    let mut gone: Vec<LabSession> = s
        .sessions
        .iter()
        .filter(|x| x.device == "concerto")
        .cloned()
        .collect();
    s.sessions.retain(|x| x.device != "concerto");
    let mut map = session(
        "mapmerge",
        "merge lidar maps",
        "concerto",
        Provider::Claude,
        SessionState::Exited,
        "~/ros_ws/src/mapping",
        "claude",
        40 * 60,
        3 * 3600,
        36,
        claude_screen("merge lidar maps", false),
    );
    map.state = SessionState::Exited;
    for x in &mut gone {
        x.state = SessionState::Exited;
        x.last_activity_secs = 3 * 3600;
    }
    gone.insert(0, map);
    // skimmer-gpu-box's last recording ended before it dropped off (memory, no keys).
    let mut rec = session(
        "bagrec",
        "record run-0412",
        "skimmer-gpu-box",
        Provider::Shell,
        SessionState::Exited,
        "~/bags",
        "ros2 bag record -a",
        3 * 3600,
        5 * 3600,
        0,
        Vec::new(),
    );
    rec.state = SessionState::Exited;
    gone.push(rec);
    s.ended = gone;
    for (id, recent) in [
        (
            "concerto",
            &["~/ros_ws/src/mapping", "~/cx", "~/datasets/lidar"][..],
        ),
        ("skimmer-gpu-box", &["~/bags", "~/ros_ws"][..]),
    ] {
        if let Some(d) = s.devices.iter_mut().find(|d| d.id == id) {
            d.recent = recent.iter().map(|x| x.to_string()).collect();
        }
    }
    s
}

/// Everything has ended: nothing runs anywhere, but cx remembers what did.
pub fn quiet() -> LabState {
    let mut s = ended();
    s.fixture = "quiet";
    let mut gone = std::mem::take(&mut s.sessions);
    for x in &mut gone {
        x.state = SessionState::Exited;
    }
    gone.sort_by_key(|x| x.last_activity_secs);
    s.ended.splice(0..0, gone);
    s
}

/// Only this device: no links, meshes or sessions.
pub fn solo() -> LabState {
    let mut s = typical();
    s.fixture = "solo";
    s.devices.truncate(1);
    s.devices[0].meshes.clear();
    s.meshes.clear();
    s.edges.clear();
    s.neighbors.clear();
    s.sessions.clear();
    s.notifications.clear();
    s.transfers.clear();
    s
}

/// The typical network with no meshes: every link is plain SSH.
pub fn nomesh() -> LabState {
    let mut s = typical();
    s.fixture = "nomesh";
    s.meshes.clear();
    for d in &mut s.devices {
        d.meshes.clear();
    }
    for e in &mut s.edges {
        if matches!(e.kind, EdgeKind::Mesh(_)) {
            e.kind = EdgeKind::Direct;
        }
    }
    s
}

/// Ironbridge runs 24 sessions, past the 21 keys of the pool (one in the middle ended
/// and gave its key to the first that had none).
/// `typical` with eleven terminals outside cx on this device, folded into one row.
pub fn outside() -> LabState {
    let mut s = typical();
    s.fixture = "outside";
    let viewer = s.viewer.clone();
    if let Some(d) = s.devices.iter_mut().find(|d| d.id == viewer) {
        d.outside = 11;
    }
    s
}

/// `outside` opened: three of its terminals listed as rows under the tiles.
pub fn outside_open() -> LabState {
    let mut s = outside();
    s.fixture = "outside-open";
    let viewer = s.viewer.clone();
    if let Some(d) = s.devices.iter_mut().find(|d| d.id == viewer) {
        d.outside = 3;
        d.outside_open = true;
    }
    let Some(base) = s.sessions.iter().find(|x| x.device == viewer).cloned() else {
        return s;
    };
    for (i, (provider, cwd, age)) in [
        (Provider::Shell, "~/work/robot", 120),
        (
            Provider::Claude,
            "~/work/a-rather-long-project-directory-name/sub",
            3_600,
        ),
        (Provider::Shell, "~", 86_400),
    ]
    .into_iter()
    .enumerate()
    {
        s.sessions.push(LabSession {
            id: format!("ext:{i}"),
            title: String::new(),
            provider,
            state: SessionState::Unknown,
            cwd: cwd.into(),
            last_activity_secs: age,
            screen: Vec::new(),
            external: true,
            outside_row: true,
            key: None,
            pinned: false,
            pin_order: 0,
            pin_here: false,
            stale: false,
            handed_off: false,
            note: Some("outside cx · ⏎ moves it in".into()),
            ..base.clone()
        });
    }
    s
}

pub fn crowded() -> LabState {
    let mut s = typical();
    s.fixture = "crowded";
    let kinds = [
        (Provider::Claude, SessionState::Working),
        (Provider::Codex, SessionState::Idle),
        (Provider::Shell, SessionState::Running),
        (Provider::Claude, SessionState::AwaitingInput),
    ];
    for i in 1..25u32 {
        let (p, st) = kinds[i as usize % kinds.len()];
        let id = format!("job{i:02}");
        let screen = shell_screen("ironbridge", &format!("make job{i:02}"));
        s.sessions.push(session(
            &id,
            &format!("job {i:02}"),
            "ironbridge",
            p,
            st,
            "~/cx",
            "make",
            30 * i,
            3600 + i * 60,
            400 + i,
            screen,
        ));
    }
    assign_keys(&mut s);
    // `job05` ended: its key went back to the pool and the first session without one
    // (in slot order) took it; the rest of the keys did not move.
    let freed = s.sessions.iter().position(|x| x.id == "job05").unwrap();
    let key = s.sessions.remove(freed).key;
    let heir = s.sessions.iter().position(|x| x.key.is_none()).unwrap();
    assign_keys(&mut s);
    assert_eq!(s.sessions[heir].key, key);
    // (Tiles go in key order, as the app lists them.)
    let order = |x: &LabSession| {
        x.key
            .and_then(|k| {
                crate::ui::views::mission::slots(s.devices.iter().map(|d| d.hotkey))
                    .iter()
                    .position(|c| *c == k)
            })
            .unwrap_or(usize::MAX)
    };
    s.sessions.sort_by_key(order);
    s
}

/// A busy viewer: eleven sessions of every kind on this device (what the tiles' height
/// and scrolling are judged by), and terminals outside cx.
pub fn busy() -> LabState {
    let mut s = typical();
    s.fixture = "busy";
    let me = s.viewer.clone();
    let jobs: [(&str, Provider, SessionState, Vec<String>); 9] = [
        (
            "frame reader",
            Provider::Claude,
            SessionState::Working,
            claude_screen("frame reader", true),
        ),
        (
            "ros bringup",
            Provider::Shell,
            SessionState::Running,
            ros_screen(),
        ),
        (
            "release notes",
            Provider::Codex,
            SessionState::AwaitingInput,
            codex_screen(),
        ),
        (
            "cargo watch",
            Provider::Shell,
            SessionState::Running,
            build_screen(),
        ),
        (
            "mesh review",
            Provider::Claude,
            SessionState::Idle,
            claude_screen("mesh review", false),
        ),
        (
            "htop",
            Provider::Shell,
            SessionState::Idle,
            shell_screen(&me, "htop"),
        ),
        (
            "pty fixtures",
            Provider::Claude,
            SessionState::AwaitingInput,
            claude_screen("pty fixtures", false),
        ),
        (
            "bench",
            Provider::Shell,
            SessionState::Running,
            build_screen(),
        ),
        (
            "yazi pass",
            Provider::Codex,
            SessionState::Working,
            codex_screen(),
        ),
    ];
    for (i, (title, p, st, screen)) in jobs.into_iter().enumerate() {
        let i = i as u32;
        s.sessions.push(session(
            &format!("busy{i}"),
            title,
            &me,
            p,
            st,
            "~/cx",
            p.id(),
            20 + 90 * i,
            3600 + 600 * i,
            500 + i,
            screen,
        ));
    }
    if let Some(d) = s.devices.iter_mut().find(|d| d.id == me) {
        d.outside = 3;
    }
    assign_keys(&mut s);
    s
}
