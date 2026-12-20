//! One- or two-line summaries of past sessions, written by a cheap model from a digest
//! of the index's own signals (never the transcript). Off until the user turns them on
//! (`cx history --summaries on`); `cx history --summarize` runs one pass by hand. The
//! ranking never needs them. It runs the device's own `claude` CLI, so no key or
//! provider setting is added.
use super::{clean, Record};
use anyhow::{bail, Context, Result};
use std::io::Write;
use std::time::{Duration, Instant};

/// Sessions idle this long are summarized (a live one would be out of date at once).
const IDLE: i64 = 30 * 60;
/// Auto passes start at most this often.
const AUTO_EVERY: i64 = 15 * 60;
const SETTINGS: &str = "settings.json";

/// `claude -p` with a small model, no tools, skills or slash commands, no saved session,
/// from a folder of its own (so even a saved one could never show up in the history).
pub struct ClaudeCli {
    pub model: String,
}
impl Default for ClaudeCli {
    fn default() -> Self {
        Self {
            model: "claude-haiku-5-5".into(),
        }
    }
}
const PROMPT: &str = "Summarize this coding-agent session for a searchable history list, in at most two short lines (under 220 characters total). Say what it was for and what it produced or decided; name concrete things (project, page, host, feature). No preamble, no quotes, no markdown.\n\n";

impl ClaudeCli {
    /// A 1–2 line summary of the digest.
    fn summarize(&self, digest: &str) -> Result<String> {
        let dir = workdir()?;
        let mut child = std::process::Command::new("claude")
            .args([
                "-p",
                "--model",
                &self.model,
                "--no-session-persistence",
                "--disable-slash-commands",
                "--tools",
                "",
            ])
            .current_dir(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("start claude")?;
        child
            .stdin
            .take()
            .context("claude stdin")?
            .write_all(format!("{PROMPT}{digest}").as_bytes())?;
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(status) = child.try_wait()? {
                let mut out = String::new();
                use std::io::Read;
                child
                    .stdout
                    .take()
                    .context("claude stdout")?
                    .take(8192)
                    .read_to_string(&mut out)?;
                if !status.success() {
                    bail!("claude exited with {status}");
                }
                let s = clean(out.trim(), 300);
                anyhow::ensure!(!s.is_empty(), "empty summary");
                return Ok(s);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("claude took too long");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}
fn workdir() -> Result<std::path::PathBuf> {
    let d = super::ensure_dir()?.join("summarizer");
    std::fs::create_dir_all(&d)?;
    Ok(d)
}
/// The summarizer folder's Claude project name (its sessions are never indexed).
pub(super) fn workdir_project() -> Option<String> {
    let d = super::dir().join("summarizer");
    Some(
        d.to_str()?
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect(),
    )
}

/// The compact input a model sees: the signals, each capped (never transcript text).
pub fn digest(r: &Record) -> String {
    let mut s = String::new();
    let mut line = |k: &str, v: &str| {
        if !v.is_empty() {
            s.push_str(&format!("{k}: {}\n", clean(v, 400)));
        }
    };
    line("agent", &r.provider);
    line("folder", &r.folder);
    line("title", &r.title());
    if let Some(a) = &r.ai_title {
        line("auto title", a);
    }
    line("first ask", &r.first_ask);
    for a in r.asks.iter().take(4) {
        line("later ask", a);
    }
    for q in r.questions.iter().take(8) {
        line(
            "asked the user",
            &format!("{} — {} → {}", q.header, q.text, q.answer),
        );
    }
    for a in r.artifacts.iter().take(6) {
        line("published page", &format!("{} ({})", a.title, a.file));
    }
    line("hosts", &r.domains.join(", "));
    for a in r.actions.iter().take(6) {
        line("action", a);
    }
    line("files written", &r.files.join(", "));
    s
}

/// Sessions due a summary: someone took part, idle a while, and none yet for how far
/// it went.
pub fn due(records: &[Record], now: i64) -> Vec<&Record> {
    let mut v: Vec<&Record> = records
        .iter()
        .filter(|r| !r.automated && !r.subagent && r.human_turns > 0)
        .filter(|r| r.end > 0 && now - r.end > IDLE)
        .filter(|r| r.summary.is_none() || r.summary_at < r.end)
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.end));
    v
}

/// One pass: up to `limit` summaries, a second apart. Returns how many were written.
pub fn run(backend: &ClaudeCli, limit: usize, quiet: bool) -> Result<usize> {
    let now = crate::transport::now() as i64;
    let records = super::records();
    let mut done = 0;
    for r in due(&records, now).into_iter().take(limit) {
        match backend.summarize(&digest(r)) {
            Ok(text) => {
                super::store_summary((&r.provider, &r.id), &text, r.end)?;
                done += 1;
                if !quiet {
                    eprintln!("summarized {}", clean(&r.title(), 80));
                }
            }
            Err(e) => {
                if !quiet {
                    eprintln!("not summarized {}: {e:#}", clean(&r.title(), 80));
                }
                break;
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(done)
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Settings {
    #[serde(default)]
    auto_summaries: bool,
    #[serde(default)]
    last_auto: i64,
}
fn settings() -> Settings {
    std::fs::read(super::dir().join(SETTINGS))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn save_settings(s: &Settings) -> Result<()> {
    let d = super::ensure_dir()?;
    crate::store::atomic_write(&d, SETTINGS, &serde_json::to_vec(s)?)
}
pub fn set_auto(on: bool) -> Result<()> {
    let mut s = settings();
    s.auto_summaries = on;
    save_settings(&s)
}
/// With summaries on, start a background pass now and then (a detached `cx history
/// --summarize --quiet`, at low priority); off, nothing.
pub(super) fn maybe_start_auto() {
    if cfg!(test) {
        return;
    }
    let mut s = settings();
    let now = crate::transport::now() as i64;
    if !s.auto_summaries || now - s.last_auto < AUTO_EVERY {
        return;
    }
    s.last_auto = now;
    if save_settings(&s).is_err() {
        return;
    }
    use std::os::unix::process::CommandExt;
    let Ok(exe) = crate::self_exe() else {
        return;
    };
    let mut c = std::process::Command::new(exe);
    c.args(["history", "--summarize", "--quiet", "--limit", "10"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            libc::setpriority(libc::PRIO_PROCESS, 0, 15);
            Ok(())
        });
    }
    if let Ok(mut child) = c.spawn() {
        // Reaped when it ends, so a long-lived helper keeps no zombie.
        std::thread::spawn(move || child.wait());
    }
}
