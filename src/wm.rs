//! Where a terminal window sits, through the compositor's own IPC: Wayland lets no
//! client place its windows, so a replacement window can only go back where the old
//! one was when the compositor is asked. Hyprland only (its `hyprctl`); everywhere
//! else `locate` is None and the window opens where the compositor puts new ones.
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A window's workspace, its monitor (by name), and its box when it floats (tiled
/// windows follow the layout): its position relative to its monitor, as Hyprland's
/// `move` rule reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    hyprctl: PathBuf,
    env: Vec<(OsString, OsString)>,
    workspace: String,
    monitor: Option<String>,
    floating: Option<Frame>,
}

/// A floating window's position relative to its monitor, and its size (logical px).
type Frame = ((i64, i64), (i64, i64));

/// Where `placement_of` found the window: workspace, monitor name, floating box.
type Found = (String, Option<String>, Option<Frame>);

/// The variables `hyprctl` needs to reach the holder's compositor.
const KEYS: &[&str] = &["HYPRLAND_INSTANCE_SIGNATURE", "XDG_RUNTIME_DIR"];

/// The placement of the window of process `pid` (the old terminal's emulator), from
/// its compositor; `env` is the replacement's environment (the holder's display
/// variables included). None off Hyprland, or when it does not answer in time.
pub fn locate(pid: u32, env: &[(OsString, OsString)], path: Option<&OsStr>) -> Option<Placement> {
    let get = |k: &str| env.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    get("HYPRLAND_INSTANCE_SIGNATURE")?;
    let hyprctl = std::env::split_paths(path?)
        .map(|d| d.join("hyprctl"))
        .find(|p| p.is_absolute() && p.is_file())?;
    let env: Vec<(OsString, OsString)> = KEYS
        .iter()
        .filter_map(|k| Some((OsString::from(k), get(k)?)))
        .collect();
    let ask = |what: &str| -> Option<Value> {
        let out = bounded(Command::new(&hyprctl).args([what, "-j"]).envs(env.clone()))?;
        serde_json::from_slice(&out).ok()
    };
    let (clients, monitors) = (ask("clients")?, ask("monitors")?);
    let (workspace, monitor, floating) = placement_of(&clients, &monitors, pid)?;
    Some(Placement {
        hyprctl,
        env,
        workspace,
        monitor,
        floating,
    })
}

/// A name a window rule can carry verbatim (no `;`, `]`, quote or space).
fn rule_safe(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "-_:.".contains(ch))
}

/// The window of `pid` in `hyprctl clients -j`: its workspace name, its monitor's name
/// (from `hyprctl monitors -j`), and its box when it floats, relative to that monitor
/// and kept inside it. A workspace name a window rule cannot carry verbatim is
/// refused; a monitor that is gone (or unnamed) leaves the workspace alone to place it.
fn placement_of(clients: &Value, monitors: &Value, pid: u32) -> Option<Found> {
    let c = clients
        .as_array()?
        .iter()
        .find(|c| c["pid"].as_u64() == Some(u64::from(pid)))?;
    let workspace = c["workspace"]["name"].as_str()?.to_string();
    if !rule_safe(&workspace) {
        return None;
    }
    let Some(m) = monitors.as_array().and_then(|ms| {
        ms.iter()
            .find(|m| m["id"].as_i64().is_some() && m["id"] == c["monitor"])
    }) else {
        return Some((workspace, None, None));
    };
    let Some(monitor) = m["name"].as_str().filter(|n| rule_safe(n)) else {
        return Some((workspace, None, None));
    };
    let pair = |v: &Value| Some((v[0].as_i64()?, v[1].as_i64()?));
    let floating = if c["floating"].as_bool() == Some(true) {
        (|| {
            let ((x, y), size) = (pair(&c["at"])?, pair(&c["size"])?);
            let origin = (m["x"].as_i64()?, m["y"].as_i64()?);
            fit(((x - origin.0, y - origin.1), size), logical_size(m)?)
        })()
    } else {
        None
    };
    Some((workspace, Some(monitor.to_string()), floating))
}

/// A monitor's area in layout (logical) pixels: `hyprctl` gives its mode's pixels
/// before the transform, so a quarter turn (transforms 1, 3, 5, 7) swaps them, and
/// the scale divides them. (`at`, `size` and the monitor's `x`/`y` are logical.)
fn logical_size(m: &Value) -> Option<(i64, i64)> {
    let (w, h) = (m["width"].as_i64()?, m["height"].as_i64()?);
    let scale = m["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
    let (w, h) = if m["transform"].as_i64().unwrap_or(0) % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    };
    let (w, h) = ((w as f64 / scale) as i64, (h as f64 / scale) as i64);
    (w > 0 && h > 0).then_some((w, h))
}

/// The box moved inside the monitor's `area` (relative to it); None when it is empty
/// or cannot fit at all (the window then floats where Hyprland centres it).
fn fit(((x, y), (w, h)): Frame, (aw, ah): (i64, i64)) -> Option<Frame> {
    if w <= 0 || h <= 0 || w > aw || h > ah {
        return None;
    }
    Some(((x.clamp(0, aw - w), y.clamp(0, ah - h)), (w, h)))
}

/// Start `argv` in `cwd` with exactly `env` (as a window cx starts itself: `env -i`)
/// through the compositor (`hyprctl dispatch exec`), with rules that put it where the
/// old window was: its workspace, without switching to it, and its box when it
/// floated. Every word is single-quoted for the compositor's shell.
pub fn spawn_placed(
    p: &Placement,
    argv: &[OsString],
    env: &[(OsString, OsString)],
    cwd: &Path,
) -> std::io::Result<()> {
    let line = command_line(&with_env(env, argv), cwd)
        .ok_or_else(|| std::io::Error::other("a word cannot be quoted"))?;
    // Hyprland 0.57's Lua dispatch first; an older one's `[rules] command`.
    for args in [
        ["dispatch".to_string(), lua_exec(p, &line)],
        [
            "dispatch".to_string(),
            format!("exec {}", legacy_exec(p, &line)),
        ],
    ] {
        let out = bounded(Command::new(&p.hyprctl).args(args).envs(p.env.clone()));
        if out.is_some_and(|o| String::from_utf8_lossy(&o).trim() == "ok") {
            return Ok(());
        }
    }
    Err(std::io::Error::other("hyprctl refused"))
}

/// `env -i K=V ... argv`: the window's whole environment, nothing of the compositor's.
fn with_env(env: &[(OsString, OsString)], argv: &[OsString]) -> Vec<OsString> {
    let mut v: Vec<OsString> = vec!["env".into(), "-i".into()];
    for (k, val) in env {
        let mut kv = k.clone();
        kv.push("=");
        kv.push(val);
        v.push(kv);
    }
    v.extend(argv.iter().cloned());
    v
}

/// `cd 'cwd' && exec 'word' ...` for the compositor's shell.
fn command_line(argv: &[OsString], cwd: &Path) -> Option<String> {
    let words: Option<Vec<String>> = argv.iter().map(|a| quote(a)).collect();
    Some(format!(
        "cd {} && exec {}",
        quote(cwd.as_os_str())?,
        words?.join(" ")
    ))
}

/// The rules, as (key, Lua value) pairs.
fn rules(p: &Placement) -> Vec<(&'static str, String)> {
    let mut v = vec![("workspace", format!("\"{} silent\"", p.workspace))];
    // (The monitor too: a special workspace opens on whichever monitor has focus.)
    if let Some(m) = &p.monitor {
        v.push(("monitor", format!("\"{m}\"")));
    }
    if let Some(((x, y), (w, h))) = p.floating {
        v.extend([
            ("float", "true".to_string()),
            ("move", format!("\"{x} {y}\"")),
            ("size", format!("\"{w} {h}\"")),
        ]);
    }
    v
}

/// `hl.dsp.exec_cmd([=[line]=], { workspace = "3 silent", ... })`: the line in a Lua
/// long string whose level it cannot close.
fn lua_exec(p: &Placement, line: &str) -> String {
    let level = (0..)
        .map(|n| "=".repeat(n))
        .find(|eq| !line.contains(&format!("]{eq}]")))
        .unwrap_or_default();
    let rules: Vec<String> = rules(p)
        .into_iter()
        .map(|(k, v)| format!("{k} = {v}"))
        .collect();
    format!(
        "hl.dsp.exec_cmd([{level}[{line}]{level}], {{ {} }})",
        rules.join(", ")
    )
}

/// `[workspace 3 silent; float; move x y; size w h] line` (Hyprland before Lua).
fn legacy_exec(p: &Placement, line: &str) -> String {
    let rules: Vec<String> = rules(p)
        .into_iter()
        .map(|(k, v)| match k {
            "float" => k.to_string(),
            _ => format!("{k} {}", v.trim_matches('"')),
        })
        .collect();
    format!("[{}] {line}", rules.join("; "))
}

/// A word single-quoted for `sh`; None for one with a control character or that is
/// not UTF-8 (a window rule line is text).
fn quote(word: &OsStr) -> Option<String> {
    let s = std::str::from_utf8(word.as_bytes()).ok()?;
    if s.chars().any(char::is_control) {
        return None;
    }
    Some(format!("'{}'", s.replace('\'', r"'\''")))
}

/// Run `cmd` for at most 1.5 s with 256 KiB of output; None on failure or timeout.
fn bounded(cmd: &mut Command) -> Option<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(256 * 1024).read_to_end(&mut out);
        out
    });
    let deadline = Instant::now() + Duration::from_millis(1500);
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let out = reader.join().ok()?;
    ok.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(workspace: &str, floating: Option<Frame>) -> Placement {
        Placement {
            hyprctl: "/usr/bin/hyprctl".into(),
            env: Vec::new(),
            workspace: workspace.into(),
            monitor: None,
            floating,
        }
    }

    /// This machine's layout: HDMI-A-1 turned a quarter (transform 3) right of
    /// HDMI-A-2, which sits 420 px lower; both report their 1920x1080 mode.
    fn two_monitors() -> Value {
        serde_json::json!([
            {"id": 0, "name": "HDMI-A-1", "x": 1920, "y": 0, "width": 1920, "height": 1080,
             "scale": 1.0, "transform": 3},
            {"id": 1, "name": "HDMI-A-2", "x": 0, "y": 420, "width": 1920, "height": 1080,
             "scale": 1.0, "transform": 0},
        ])
    }

    #[test]
    fn the_window_of_a_process_is_found_by_its_pid() {
        let clients = serde_json::json!([
            {"pid": 10, "monitor": 0, "workspace": {"id": 1, "name": "1"}, "floating": false,
             "at": [0, 0], "size": [800, 600]},
            {"pid": 20, "monitor": 1, "workspace": {"id": -98, "name": "special:term"},
             "floating": true, "at": [120, 500], "size": [900, 500]},
        ]);
        let monitors = two_monitors();
        assert_eq!(
            placement_of(&clients, &monitors, 10),
            Some(("1".into(), Some("HDMI-A-1".into()), None))
        );
        // (A floating box is relative to its monitor: Hyprland's `move` reads it so.)
        assert_eq!(
            placement_of(&clients, &monitors, 20),
            Some((
                "special:term".into(),
                Some("HDMI-A-2".into()),
                Some(((120, 80), (900, 500)))
            ))
        );
        assert_eq!(placement_of(&clients, &monitors, 30), None);
        // A workspace name that could end the rule list is refused, not escaped.
        let odd = serde_json::json!([{"pid": 1, "workspace": {"name": "a]; exec x"},
                                      "floating": false}]);
        assert_eq!(placement_of(&odd, &monitors, 1), None);
    }

    #[test]
    fn the_exec_line_places_the_window_and_quotes_every_word() {
        let argv: Vec<OsString> = [
            "/usr/bin/foot",
            "/usr/bin/fish",
            "-i",
            "-c",
            "exec $argv",
            "/x/it's cx",
            "attach",
            "cx-1",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let line = command_line(&argv, Path::new("/home/u/proj")).unwrap();
        assert_eq!(
            line,
            r"cd '/home/u/proj' && exec '/usr/bin/foot' '/usr/bin/fish' '-i' '-c' 'exec $argv' '/x/it'\''s cx' 'attach' 'cx-1'"
        );
        let tiled = placement("3", None);
        assert_eq!(
            lua_exec(&tiled, "foot"),
            r#"hl.dsp.exec_cmd([[foot]], { workspace = "3 silent" })"#
        );
        assert_eq!(legacy_exec(&tiled, "foot"), "[workspace 3 silent] foot");
        let floating = placement("special:term", Some(((120, 80), (900, 500))));
        assert_eq!(
            lua_exec(&floating, "foot"),
            r#"hl.dsp.exec_cmd([[foot]], { workspace = "special:term silent", float = true, move = "120 80", size = "900 500" })"#
        );
        assert_eq!(
            legacy_exec(&floating, "foot"),
            "[workspace special:term silent; float; move 120 80; size 900 500] foot"
        );
        // A line that would close the long string gets a deeper level.
        assert_eq!(
            lua_exec(&tiled, "echo ']]'"),
            r#"hl.dsp.exec_cmd([=[echo ']]']=], { workspace = "3 silent" })"#
        );
        // The window's environment is exactly its own (`env -i`).
        let env = vec![(OsString::from("HOME"), OsString::from("/home/u"))];
        assert_eq!(
            with_env(&env, &argv[..1]),
            ["env", "-i", "HOME=/home/u", "/usr/bin/foot"].map(OsString::from)
        );
        // A word with a control character is never put on a command line.
        assert!(command_line(&[OsString::from("a\nb")], Path::new("/")).is_none());
    }

    #[test]
    fn placement_names_the_old_monitor() {
        let clients = serde_json::json!([
            {"pid": 7, "monitor": 1, "workspace": {"id": 12, "name": "12"}, "floating": false,
             "at": [81, 451], "size": [1808, 1018]},
        ]);
        let (_, monitor, _) = placement_of(&clients, &two_monitors(), 7).unwrap();
        assert_eq!(monitor.as_deref(), Some("HDMI-A-2"));
        let mut p = placement("12", None);
        p.monitor = monitor;
        assert_eq!(
            lua_exec(&p, "foot"),
            r#"hl.dsp.exec_cmd([[foot]], { workspace = "12 silent", monitor = "HDMI-A-2" })"#
        );
        assert_eq!(
            legacy_exec(&p, "foot"),
            "[workspace 12 silent; monitor HDMI-A-2] foot"
        );
        // A monitor name a rule could not carry verbatim is left out, not escaped.
        let odd = serde_json::json!([{"id": 1, "name": "a; exec x", "x": 0, "y": 0,
                                      "width": 10, "height": 10}]);
        assert_eq!(
            placement_of(&clients, &odd, 7),
            Some(("12".into(), None, None))
        );
    }

    #[test]
    fn special_workspace_gets_monitor_rule() {
        // A special workspace opens on whichever monitor has focus: the rule names
        // the one the old window was on, with its box relative to it.
        let clients = serde_json::json!([
            {"pid": 9, "monitor": 0, "workspace": {"id": -98, "name": "special:term"},
             "floating": true, "at": [2000, 300], "size": [800, 600]},
        ]);
        let (workspace, monitor, floating) = placement_of(&clients, &two_monitors(), 9).unwrap();
        let p = Placement {
            monitor,
            floating,
            ..placement(&workspace, None)
        };
        assert_eq!(
            lua_exec(&p, "foot"),
            r#"hl.dsp.exec_cmd([[foot]], { workspace = "special:term silent", monitor = "HDMI-A-1", float = true, move = "80 300", size = "800 600" })"#
        );
        assert_eq!(
            legacy_exec(&p, "foot"),
            "[workspace special:term silent; monitor HDMI-A-1; float; move 80 300; size 800 600] foot"
        );
    }

    #[test]
    fn rotated_monitor_box_is_clamped_to_logical_size() {
        // HDMI-A-1 is 1080 wide and 1920 tall once turned: a box hanging off its right
        // edge moves in; one taller than 1080 still fits (it would not unturned).
        let clients = serde_json::json!([
            {"pid": 1, "monitor": 0, "workspace": {"name": "10"}, "floating": true,
             "at": [2700, 100], "size": [600, 1500]},
            {"pid": 2, "monitor": 0, "workspace": {"name": "10"}, "floating": true,
             "at": [1950, 0], "size": [1200, 500]},
        ]);
        let ms = two_monitors();
        assert_eq!(
            placement_of(&clients, &ms, 1).unwrap().2,
            Some(((480, 100), (600, 1500)))
        );
        // Wider than the turned monitor: no box, so Hyprland centres the window.
        assert_eq!(placement_of(&clients, &ms, 2).unwrap().2, None);
    }

    #[test]
    fn scaled_monitor_box_is_clamped() {
        // A 2560x1600 mode at scale 1.6 is 1600x1000 logical.
        let ms = serde_json::json!([{"id": 0, "name": "eDP-1", "x": 0, "y": 0,
            "width": 2560, "height": 1600, "scale": 1.6, "transform": 0}]);
        let clients = serde_json::json!([
            {"pid": 1, "monitor": 0, "workspace": {"name": "1"}, "floating": true,
             "at": [1400, 900], "size": [500, 400]},
            {"pid": 2, "monitor": 0, "workspace": {"name": "1"}, "floating": true,
             "at": [0, 0], "size": [1700, 400]},
        ]);
        assert_eq!(
            placement_of(&clients, &ms, 1).unwrap().2,
            Some(((1100, 600), (500, 400)))
        );
        assert_eq!(placement_of(&clients, &ms, 2).unwrap().2, None);
    }

    #[test]
    fn missing_monitor_keeps_only_workspace() {
        // The window's monitor is not listed (unplugged meanwhile): the workspace alone
        // places it, never a box measured against another monitor.
        let clients = serde_json::json!([
            {"pid": 4, "monitor": 5, "workspace": {"name": "4"}, "floating": true,
             "at": [10, 10], "size": [300, 200]},
        ]);
        assert_eq!(
            placement_of(&clients, &two_monitors(), 4),
            Some(("4".into(), None, None))
        );
        let p = placement("4", None);
        assert_eq!(
            lua_exec(&p, "foot"),
            r#"hl.dsp.exec_cmd([[foot]], { workspace = "4 silent" })"#
        );
    }

    #[test]
    fn off_hyprland_there_is_no_placement() {
        let env = vec![(
            OsString::from("WAYLAND_DISPLAY"),
            OsString::from("wayland-1"),
        )];
        assert_eq!(locate(1, &env, Some(OsStr::new("/usr/bin"))), None);
    }
}
