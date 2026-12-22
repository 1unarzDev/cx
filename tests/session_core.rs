#[path = "../src/adoption.rs"]
mod adoption;
#[path = "../src/containers.rs"]
mod containers;
#[path = "../src/files.rs"]
mod files;
#[path = "../src/model.rs"]
mod model;
// Borrowed for what sessions.rs calls; the rest (pairing, mesh and edge helpers) is unused here.
#[allow(dead_code)]
#[path = "../src/peer_ssh.rs"]
mod peer_ssh;
#[path = "../src/session_titles.rs"]
mod session_titles;
// The helper's watch (control mode) is not exercised by these tests.
#[allow(dead_code, unused_imports)]
#[path = "../src/sessions.rs"]
mod sessions;
// (Listings carry the device's pins; only `annotate` is used here.)
#[allow(dead_code)]
#[path = "../src/pins.rs"]
mod pins;
#[allow(dead_code)]
#[path = "../src/store.rs"]
mod store;
#[allow(dead_code)]
#[path = "../src/succession.rs"]
mod succession;
#[path = "../src/wm.rs"]
mod wm;
/// These sessions are local, which the edge guard always allows.
mod edges {
    pub fn interactive_ssh(d: &crate::model::Device) -> anyhow::Result<std::process::Command> {
        crate::store::ssh(d.target.as_deref().unwrap_or_default(), true)
    }
}
/// These sessions are stopped by the test, never offered after a restart.
mod restore {
    pub fn ensure_saver() {}
    pub fn forget(_id: &str) {}
}
use model::CreateSession;
/// (main.rs's `self_exe`: this fixture binary is never replaced while it runs.)
fn self_exe() -> anyhow::Result<std::path::PathBuf> {
    Ok(std::env::current_exe()?)
}
use std::process::Command;

#[test]
#[ignore = "disposable live tmux server and user service"]
fn persistent_idempotent_hostile_directory() {
    let protected = Command::new("tmux")
        .args(["list-sessions", "-F", "#{session_name}"])
        .output()
        .unwrap()
        .stdout;
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture
        .path()
        .join("-- quotes ' spaces 日本語 $(touch NEVER)");
    std::fs::create_dir(&dir).unwrap();
    let old_home = std::env::var_os("HOME");
    let old_shell = std::env::var_os("SHELL");
    std::env::set_var("HOME", fixture.path());
    std::env::set_var("SHELL", "/bin/sh");
    let request = CreateSession {
        key: "fixture-one".into(),
        directory: dir.to_string_lossy().into_owned(),
        provider: "shell".into(),
        name: "disposable fixture".into(),
        resume: false,
        resume_pick: false,
        claude_account: None,
        model: None,
        effort: None,
        resume_id: None,
    };
    let result = std::panic::catch_unwind(|| {
        let first = sessions::create(&request).unwrap();
        let retry = sessions::create(&request).unwrap();
        assert_eq!(first.id, retry.id);
        assert_eq!(first.pid, retry.pid);
        assert_eq!(first.started, retry.started);
        assert_eq!(first.boot_id, retry.boot_id);
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", first.pid)).unwrap();
        if std::path::Path::new(&format!("/run/user/{}/bus", unsafe { libc::geteuid() })).exists() {
            assert!(
                cgroup.contains("cx-tmux-") || cgroup.contains("tmux-spawn-"),
                "managed tmux must have independent service cgroup: {cgroup}"
            );
        }
        assert_eq!(first.directory, request.directory);
        assert_eq!(retry.name, request.name);
        assert!(sessions::list().unwrap().iter().any(|s| s.id == first.id));
        assert!(!dir.join("NEVER").exists());
        let socket = first.socket.unwrap();
        let prefix = Command::new("tmux")
            .args(["-S", &socket, "show-options", "-g", "prefix"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&prefix.stdout).trim(),
            "prefix None"
        );
        Command::new("tmux")
            .args(["-S", &socket, "kill-session", "-t", &first.id])
            .status()
            .unwrap();
        assert!(sessions::create(&request)
            .unwrap_err()
            .to_string()
            .contains("ended"));
        println!(
            "PASS id={} pid={} start={} boot={} cwd={:?}",
            first.id, first.pid, first.started, first.boot_id, first.directory
        );
    });
    let sock = fixture.path().join(".local/state/cx/managed.sock");
    let _ = Command::new("tmux")
        .arg("-S")
        .arg(sock)
        .arg("kill-server")
        .status();
    if let Some(v) = old_home {
        std::env::set_var("HOME", v);
    }
    if let Some(v) = old_shell {
        std::env::set_var("SHELL", v);
    }
    let after = Command::new("tmux")
        .args(["list-sessions", "-F", "#{session_name}"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(protected, after, "external tmux sessions must be unchanged");
    if let Err(e) = result {
        std::panic::resume_unwind(e)
    }
}

#[path = "../src/auth.rs"]
mod auth;

/// No exposed secrets in this fixture (tests/secrets_sessions_live.py covers them with the real store).
mod secrets {
    pub struct Secrets;
    impl Secrets {
        pub fn open() -> anyhow::Result<Secrets> {
            Ok(Secrets)
        }
        pub fn session_specs(&self) -> anyhow::Result<Vec<String>> {
            Ok(Vec::new())
        }
    }
}

/// No trust watcher: these sessions run shells (tests/trust_answer_pty.py covers it).
mod trust_answer {
    pub fn spawn(_: &crate::model::Session) {}
}

mod transport {
    /// No shared-master warm-up in the fixture: the store command alone.
    pub fn ssh(target: &str, interactive: bool) -> anyhow::Result<std::process::Command> {
        crate::store::ssh(target, interactive)
    }

    pub fn owned_helper_request(
        _key: &str,
        _command: impl FnOnce() -> anyhow::Result<std::process::Command>,
        _op: crate::model::Operation,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!("container transport unavailable in session fixture")
    }

    pub fn read_frame<T: serde::de::DeserializeOwned>(
        r: &mut impl std::io::BufRead,
    ) -> anyhow::Result<T> {
        let mut line = String::new();
        r.read_line(&mut line)?;
        let size: usize = line
            .trim()
            .strip_prefix("CX1 ")
            .ok_or_else(|| anyhow::anyhow!("frame"))?
            .parse()?;
        anyhow::ensure!(size <= 1024 * 1024, "limit");
        let mut b = vec![0; size];
        std::io::Read::read_exact(r, &mut b)?;
        Ok(serde_json::from_slice(&b)?)
    }
}
