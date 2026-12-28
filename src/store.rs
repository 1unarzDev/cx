use crate::model::Device;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs,
    path::{Path, PathBuf},
};

// (The path is spelled out for the test crates that include this file by path.)
#[path = "store/preferences.rs"]
mod preferences;
pub use preferences::save_in_background;

/// A bookmark retains a runtime reference; it never authorizes restarting it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionPin {
    pub device: Device,
    pub session: crate::model::Session,
    pub pinned_at: u64,
    /// The session's device keeps this pin too (`pins-v1`): its listings decide it.
    /// False: this viewer's own (an older device, or not moved to it yet).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

/// Open `path` for reading with O_NOFOLLOW and return its bytes, or None when it does not exist. The file must be a
/// regular file owned by this user with no group/other bits and at most `limit` bytes; anything else is refused.
pub(crate) fn read_private(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    // O_NOATIME: a read that updates the access time waits on the filesystem journal,
    // which under heavy disk load took seconds on the viewer's input thread (12-21).
    // Only the file's owner may ask for it (EPERM otherwise, then a plain open, and
    // `ensure_private` refuses a file that isn't ours anyway).
    let open = |flags| {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | flags)
            .open(path)
    };
    let opened = match open(libc::O_NOATIME) {
        Err(e) if e.raw_os_error() == Some(libc::EPERM) => open(0),
        other => other,
    };
    let file = match opened {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    ensure_private(&file, path)?;
    let m = file.metadata()?;
    anyhow::ensure!(
        m.len() <= limit,
        "{} exceeds its size limit",
        path.display()
    );
    // Sized up front so a value read here is not left behind in a reallocated buffer.
    let mut bytes = Vec::with_capacity(m.len() as usize + 1);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= limit,
        "{} exceeds its size limit",
        path.display()
    );
    Ok(Some(bytes))
}

/// Refuse a state file that is not a regular file owned by this user without group/other bits. `file` was opened
/// with O_NOFOLLOW, so a symlink never gets here.
fn ensure_private(file: &fs::File, path: &Path) -> Result<()> {
    let m = file.metadata()?;
    anyhow::ensure!(
        m.is_file() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "{} is not a private file owned by this user; refusing to use it",
        path.display()
    );
    Ok(())
}

/// Write `name` in `dir`: a 0600 create_new temporary, fsync, rename over the old file, then fsync the directory.
pub(crate) fn atomic_write(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    atomic_write_with(dir, name, bytes, true)
}
/// `atomic_write` that does not wait for the disk: a reader still sees the old file or
/// the new one, never part of one, but a power cut may lose the last write. For records
/// written while something waits on them (a busy disk held one for 100 s, seen live).
pub(crate) fn atomic_write_quick(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    atomic_write_with(dir, name, bytes, false)
}
fn atomic_write_with(dir: &Path, name: &str, bytes: &[u8], durable: bool) -> Result<()> {
    use std::io::Write;
    let temporary = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temporary)?;
        file.write_all(bytes)?;
        if durable {
            file.sync_all()?;
        }
        fs::rename(&temporary, dir.join(name))?;
        if let (true, Ok(d)) = (durable, fs::File::open(dir)) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.with_context(|| format!("write {}", dir.join(name).display()))
}

/// An exclusive flock on a private lock file in `dir`, held until dropped. `wait` false fails at once when busy.
pub(crate) struct PrivateLock(#[allow(dead_code)] fs::File);
pub(crate) fn private_lock(dir: &Path, name: &str, wait: bool) -> Result<Option<PrivateLock>> {
    use std::os::fd::AsRawFd;
    let path = dir.join(name);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    ensure_private(&file, &path)?;
    let op = if wait {
        libc::LOCK_EX
    } else {
        libc::LOCK_EX | libc::LOCK_NB
    };
    if unsafe { libc::flock(file.as_raw_fd(), op) } == 0 {
        return Ok(Some(PrivateLock(file)));
    }
    let error = std::io::Error::last_os_error();
    anyhow::ensure!(
        !wait && error.kind() == std::io::ErrorKind::WouldBlock,
        "lock {}: {error}",
        path.display()
    );
    Ok(None)
}

fn private_state_name(name: &str) -> Result<()> {
    anyhow::ensure!(
        matches!(
            name,
            "session-pins.json"
                | "device-pins.json"
                | "ui-navigation.json"
                | "edges.json"
                | "addresses.json"
                | "providers.json"
                | "launch-modes.json"
                | "launch-modes-known.json"
                | "agent-sessions.json"
                | "launch-accounts.json"
                | "helper-capabilities.json"
                | "exit-failed.json"
                | "self-clear.json"
                | "clear-chain.json"
                | "typed-by-cx.json"
        ),
        "invalid private state name"
    );
    Ok(())
}
/// Read what a viewer reads before its first frame, all at once and off its thread: one
/// after another, each waits its turn on a busy disk (about 25 reads, 12-21).
pub fn warm() {
    for name in [
        "devices.json",
        "device-policies.json",
        "ui-sessions.json",
        "ui-navigation.json",
        "session-pins.json",
        "edges.json",
        "routes.json",
        "addresses.json",
    ] {
        std::thread::spawn(move || {
            let _ = read_private(&state_dir().join(name), 16 * 1024 * 1024);
        });
    }
}
pub fn read_state<T: serde::de::DeserializeOwned>(name: &str, limit: u64) -> Result<Option<T>> {
    read_state_at(&state_dir(), name, limit)
}
fn read_state_at<T: serde::de::DeserializeOwned>(
    dir: &Path,
    name: &str,
    limit: u64,
) -> Result<Option<T>> {
    private_state_name(name)?;
    read_private(&dir.join(name), limit)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
        .transpose()
}
pub fn write_state<T: Serialize>(name: &str, value: &T, limit: usize) -> Result<()> {
    write_state_at(&ensure()?, name, value, limit)
}
/// `write_state` without waiting for the disk (`atomic_write_quick`).
pub fn write_state_quick<T: Serialize>(name: &str, value: &T, limit: usize) -> Result<()> {
    private_state_name(name)?;
    let bytes = serde_json::to_vec(value)?;
    anyhow::ensure!(bytes.len() <= limit, "private state exceeds limit");
    atomic_write_quick(&ensure()?, name, &bytes)
}
fn write_state_at<T: Serialize>(dir: &Path, name: &str, value: &T, limit: usize) -> Result<()> {
    private_state_name(name)?;
    let bytes = serde_json::to_vec(value)?;
    anyhow::ensure!(bytes.len() <= limit, "private state exceeds limit");
    atomic_write(dir, name, &bytes)
}

/// Where a device has been seen answering, by SSH target: its last overlay (WARP,
/// Tailscale) and LAN addresses from its own interfaces, and the fallback address that
/// last worked when the target's own name did not, with the host name its key is
/// pinned under (`HostKeyAlias`). Never networking or DNS configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Addresses {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// When cx last searched for the fastest way to reach it (seconds since the epoch):
    /// kept here so short-lived commands don't each search again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub searched_at: Option<u64>,
    /// Its own IPv4 addresses with their link kind, as its helper last reported them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links_at: Option<u64>,
}

/// One of a device's addresses: `wired`, `wireless`, `virtual` or `unknown`, and the
/// prefix length of its subnet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub addr: String,
    pub kind: String,
    #[serde(default)]
    pub prefix: u8,
}
/// At most this many links are kept per device.
pub const LINKS_MAX: usize = 8;
type AddressBook = std::collections::BTreeMap<String, Addresses>;
/// The book as last read, with the state file's modification time then: other cx
/// processes (a route search, another command) change it, so a changed file is read
/// again.
type Cached = (PathBuf, Option<std::time::SystemTime>, AddressBook);
static ADDRESSES: std::sync::Mutex<Option<Cached>> = std::sync::Mutex::new(None);
const ADDRESS_FILE: &str = "addresses.json";
/// A plain account name. A device reports its own, and it ends up in SSH endpoints and in
/// files ssh reads: anything else is refused where it comes in.
pub fn valid_account(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
/// What a device says of itself, before any of it is kept: a plain account, host name and id.
pub fn plain_identity(d: &Device) -> Result<()> {
    let plain = |s: &str, more: &[u8]| {
        s.len() <= 253
            && s.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
    };
    let shown = |s: &str| {
        s.chars()
            .take(80)
            .flat_map(char::escape_default)
            .collect::<String>()
    };
    anyhow::ensure!(
        valid_account(&d.account),
        "its account name is not a plain one: {}",
        shown(&d.account)
    );
    anyhow::ensure!(
        plain(&d.host, b"._-"),
        "its host name is not a plain one: {}",
        shown(&d.host)
    );
    anyhow::ensure!(
        plain(&d.id, b"._-:"),
        "its machine id is not a plain one: {}",
        shown(&d.id)
    );
    Ok(())
}
/// A host name or IP literal (or a `[host]:port` key alias) fit for an `-o` value: no
/// spaces, quotes, `%` or `@`.
pub fn valid_address(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 254
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:_[]".contains(&b))
}
fn with_addresses<T>(f: impl FnOnce(&mut AddressBook) -> T) -> T {
    let dir = state_dir();
    let modified = fs::metadata(dir.join(ADDRESS_FILE))
        .and_then(|m| m.modified())
        .ok();
    let mut cache = ADDRESSES.lock().unwrap_or_else(|e| e.into_inner());
    if cache
        .as_ref()
        .is_none_or(|(d, at, _)| *d != dir || *at != modified)
    {
        let book = read_state::<AddressBook>(ADDRESS_FILE, 64 * 1024)
            .ok()
            .flatten()
            .unwrap_or_default();
        *cache = Some((dir, modified, book));
    }
    f(&mut cache.as_mut().expect("loaded").2)
}
/// What cx has seen of `target`'s addresses (empty when nothing).
pub fn addresses(target: &str) -> Addresses {
    with_addresses(|book| book.get(target).cloned().unwrap_or_default())
}
/// Change `target`'s address record; written only when it changed. Invalid addresses
/// are dropped, and at most 256 targets are kept.
pub fn update_addresses(target: &str, f: impl FnOnce(&mut Addresses)) -> Result<()> {
    // One writer at a time across processes, each on the file as it is now.
    let dir = ensure()?;
    let _lock = private_lock(&dir, "addresses.lock", true)?;
    // The book to write is taken out of the cache's mutex and written after it is let
    // go: the write fsyncs, and the viewer's input thread reads addresses through the
    // same mutex (it waited 22 s behind one under heavy disk load, 12-21). The file
    // lock above still keeps writers in order.
    let changed = with_addresses(|book| {
        let before = book.get(target).cloned().unwrap_or_default();
        let mut next = before.clone();
        f(&mut next);
        for a in [
            &mut next.overlay,
            &mut next.lan,
            &mut next.via,
            &mut next.alias,
        ] {
            if a.as_deref().is_some_and(|a| !valid_address(a)) {
                *a = None;
            }
        }
        next.links.retain(|l| {
            l.addr.parse::<std::net::Ipv4Addr>().is_ok()
                && l.prefix <= 32
                && matches!(
                    l.kind.as_str(),
                    "wired" | "wireless" | "virtual" | "unknown"
                )
        });
        next.links.truncate(LINKS_MAX);
        if next.via.is_none() || next.alias.is_none() {
            next.via = None;
            next.alias = None;
        }
        if next == before || (!book.contains_key(target) && book.len() >= 256) {
            return None;
        }
        if next == Addresses::default() {
            book.remove(target);
        } else {
            book.insert(target.to_owned(), next);
        }
        Some(book.clone())
    });
    let Some(book) = changed else {
        return Ok(());
    };
    write_state(ADDRESS_FILE, &book, 64 * 1024)?;
    // This process's own write is the file now.
    if let Some((_, at, _)) = ADDRESSES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        *at = fs::metadata(dir.join(ADDRESS_FILE))
            .and_then(|m| m.modified())
            .ok();
    }
    Ok(())
}
/// The fallback address `target` is reached on now, when its own name failed.
pub fn via(target: &str) -> Option<String> {
    addresses(target).via
}

static PINS: preferences::File = preferences::File {
    name: "session-pins.json",
    lock: "session-pins.lock",
    limit: 512 * 1024,
};
static LAUNCH_MODES: preferences::File = preferences::File {
    name: "launch-modes.json",
    lock: "launch-modes.lock",
    limit: 64 * 1024,
};
static LAUNCH_MODES_KNOWN: preferences::File = preferences::File {
    name: "launch-modes-known.json",
    lock: "launch-modes.lock",
    limit: 64 * 1024,
};
static LAUNCH_ACCOUNTS: preferences::File = preferences::File {
    name: "launch-accounts.json",
    lock: "launch-accounts.lock",
    limit: 128 * 1024,
};

pub fn session_pins() -> Result<Vec<SessionPin>> {
    let pins: Vec<SessionPin> = preferences::read(&PINS)?;
    anyhow::ensure!(pins.len() <= 128, "too many pinned sessions");
    Ok(pins)
}

/// Pin one session, or remove its pin.
pub fn change_session_pin(
    pin: &SessionPin,
    remove: bool,
    matches: impl Fn(&SessionPin) -> bool,
) -> Result<Vec<SessionPin>> {
    change_session_pins(|pins| {
        pins.retain(|p| !matches(p));
        if !remove {
            anyhow::ensure!(pins.len() < 128, "pin limit reached");
            pins.push(pin.clone());
        }
        Ok(())
    })
}

/// Edit the pins (several changes in one write). Only the pins `change` touched are
/// saved, so simultaneous viewers do not lose each other's.
pub fn change_session_pins(
    change: impl FnOnce(&mut Vec<SessionPin>) -> Result<()>,
) -> Result<Vec<SessionPin>> {
    // A pin keeps who the session is, not how it is doing: what changes from one
    // listing to the next is not stored, so a listing that changes nothing writes nothing.
    // The file as read is normalized too, so one an older cx wrote (with idle times)
    // is not rewritten on every listing either.
    let normalize = |pins: &mut Vec<SessionPin>| {
        for pin in pins {
            pin.session.activity = None;
            pin.session.agent_tasks.clear();
            pin.session.idle_seconds = None;
        }
    };
    let keyed = |pins: &[SessionPin]| -> Result<Vec<(String, Vec<u8>)>> {
        pins.iter()
            .map(|p| Ok((pin_key(p), serde_json::to_vec(p)?)))
            .collect()
    };
    let mut before = session_pins()?;
    normalize(&mut before);
    let mut pins = before.clone();
    change(&mut pins)?;
    anyhow::ensure!(pins.len() <= 128, "pin limit reached");
    normalize(&mut pins);
    let (old, new) = (keyed(&before)?, keyed(&pins)?);
    let gone: Vec<String> = old
        .iter()
        .map(|(key, _)| key)
        .filter(|key| !new.iter().any(|(k, _)| k == *key))
        .cloned()
        .collect();
    let set: Vec<(String, SessionPin)> = new
        .into_iter()
        .zip(&pins)
        .filter(|(entry, _)| !old.contains(entry))
        .map(|((key, _), pin)| (key, pin.clone()))
        .collect();
    if gone.is_empty() && set.is_empty() {
        return Ok(pins);
    }
    preferences::edit(&PINS, move |saved: &mut Vec<SessionPin>| {
        saved.retain(|p| !gone.contains(&pin_key(p)));
        for (key, pin) in &set {
            match saved.iter_mut().find(|p| pin_key(p) == *key) {
                Some(p) => *p = pin.clone(),
                None => saved.push(pin.clone()),
            }
        }
        anyhow::ensure!(saved.len() <= 128, "pin limit reached");
        normalize(saved);
        Ok(())
    })
}
/// Which session on which device a pin is for.
fn pin_key(p: &SessionPin) -> String {
    let d = &p.device;
    format!(
        "{:?}",
        (
            &d.id,
            &d.target,
            &d.account,
            &d.host,
            crate::succession::runtime_key(&p.session)
        )
    )
}

/// (device id, agent) pairs whose last launch was YOLO: new sessions (hub and device
/// keys, Files `!`, the CLI) reuse that mode, and the chooser preselects it.
pub fn launch_yolo() -> Result<std::collections::BTreeSet<(String, String)>> {
    preferences::read(&LAUNCH_MODES)
}

/// (device id, agent) pairs launched at least once since cx kept this list: with
/// `launch_yolo` (older YOLO launches), the pairs whose mode is remembered.
pub fn launch_modes_known() -> Result<std::collections::BTreeSet<(String, String)>> {
    preferences::read(&LAUNCH_MODES_KNOWN)
}

/// Record one launch's mode, keeping what simultaneous viewers record.
pub fn set_launch_yolo(device: &str, provider: &str, yolo: bool) -> Result<()> {
    type Modes = std::collections::BTreeSet<(String, String)>;
    let key = (device.to_string(), provider.to_string());
    let known = key.clone();
    // (Every launch also marks the mode as known: the New card asks only before the first.)
    preferences::edit(&LAUNCH_MODES_KNOWN, move |modes: &mut Modes| {
        if modes.len() < 512 {
            modes.insert(known.clone());
        }
        Ok(())
    })?;
    preferences::edit(&LAUNCH_MODES, move |modes: &mut Modes| {
        if !yolo {
            modes.remove(&key);
        } else if !modes.contains(&key) {
            anyhow::ensure!(modes.len() < 512, "too many remembered launch modes");
            modes.insert(key.clone());
        }
        Ok(())
    })?;
    Ok(())
}

/// Claude's account per (device id, folder): `Some(name)` starts through `cdesign @name`,
/// `None` (an explicit choice of the device's plain `claude`) is kept as "". Shared by
/// every viewer and the CLI, like the launch modes. Folders are keyed by
/// `account_folder_key`.
pub fn launch_accounts() -> Result<std::collections::BTreeMap<String, String>> {
    preferences::read(&LAUNCH_ACCOUNTS)
}
/// The key for a launch folder: `~` for the home however it was spelled, else the
/// folder as sent (`~/…`, or an encoded absolute path).
pub fn account_folder_key(device: &str, folder: &str) -> String {
    let home = std::env::var("HOME").ok();
    let plain = crate::files::decode_path(folder)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let folder = match (plain.as_deref(), home.as_deref()) {
        (Some(p), Some(h)) if p.trim_end_matches('/') == h.trim_end_matches('/') => "~",
        _ => folder,
    };
    format!("{device}\n{folder}")
}
/// Record Claude's account for a folder (`None`: plain Claude).
pub fn set_launch_account(device: &str, folder: &str, account: Option<&str>) -> Result<()> {
    type Accounts = std::collections::BTreeMap<String, String>;
    let key = account_folder_key(device, folder);
    let value = account.unwrap_or_default().to_string();
    preferences::edit(&LAUNCH_ACCOUNTS, move |accounts: &mut Accounts| {
        if !accounts.contains_key(&key) && accounts.len() >= 512 {
            // The oldest choices are not tracked; forget an arbitrary one rather than refuse.
            accounts.pop_first();
        }
        accounts.insert(key.clone(), value.clone());
        Ok(())
    })?;
    Ok(())
}
/// Which account Claude starts with in `folder` on `device`: the remembered choice when
/// that account is still logged in there; otherwise, on this device, the default design
/// account for a folder with `design/artifacts.json` (a site set up for Claude Design);
/// otherwise plain Claude (`None`).
pub fn resolve_launch_account(
    device: &str,
    folder: &str,
    local: bool,
    accounts: &[String],
    default: Option<&str>,
) -> Option<String> {
    let remembered = launch_accounts()
        .unwrap_or_default()
        .remove(&account_folder_key(device, folder));
    match remembered {
        Some(name) if name.is_empty() => None,
        Some(name) => accounts.contains(&name).then_some(name),
        None if local => {
            let path = if folder == "~" {
                std::env::var_os("HOME").map(std::path::PathBuf::from)
            } else {
                crate::files::decode_path(folder).ok()
            }?;
            let design = std::fs::symlink_metadata(path.join("design/artifacts.json"))
                .is_ok_and(|m| m.is_file());
            design.then(|| default.map(str::to_owned)).flatten()
        }
        None => None,
    }
}

#[cfg(test)]
mod ui_state_tests {
    use super::*;
    /// The viewer folds every listing into the pins on its input thread; a listing
    /// that changes no pin (only how the session is doing) must not rewrite the file,
    /// because each write fsyncs and froze keys for seconds under disk load (12-21).
    #[test]
    fn a_listing_that_changes_no_pin_writes_nothing() {
        use std::os::unix::fs::MetadataExt;
        isolate_test_state();
        let session: crate::model::Session = serde_json::from_value(serde_json::json!({
            "id": "cx-a", "name": "a", "directory": "/w", "provider": "claude",
            "host": "h", "account": "u", "pid": 1, "started": "1", "boot_id": "b",
            "external": false, "socket": "cx", "idle_seconds": 3,
            "activity": "busy", "agent_tasks": [{"id": "t", "name": "n", "status": "running"}]
        }))
        .unwrap();
        let pin = SessionPin {
            device: local_device(),
            session: session.clone(),
            pinned_at: 7,
            shared: true,
        };
        let pins = change_session_pins(|p| {
            p.push(pin.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            pins[0].session.idle_seconds, None,
            "how it is doing is not kept"
        );
        let file = state_dir().join("session-pins.json");
        let inode = || fs::metadata(&file).unwrap().ino();
        let written = inode();
        // The next listing: the same session, idle longer, busy with other tasks.
        let mut later = session.clone();
        later.idle_seconds = Some(40);
        later.activity = Some("idle".into());
        later.agent_tasks.clear();
        change_session_pins(|p| {
            p[0].session = later.clone();
            Ok(())
        })
        .unwrap();
        assert_eq!(inode(), written, "nothing changed, nothing written");
        // A file an older cx wrote, with an idle time, is not rewritten by a listing.
        let mut old = session_pins().unwrap();
        old[0].session.idle_seconds = Some(9);
        write_state_at(&state_dir(), "session-pins.json", &old, 512 * 1024).unwrap();
        let written = inode();
        change_session_pins(|p| {
            p[0].session.idle_seconds = Some(12);
            Ok(())
        })
        .unwrap();
        assert_eq!(inode(), written, "an older file is not rewritten either");
        // A real change (a new name) is still written.
        later.name = "renamed".into();
        let pins = change_session_pins(|p| {
            p[0].session = later.clone();
            Ok(())
        })
        .unwrap();
        assert_ne!(inode(), written);
        assert_eq!(session_pins().unwrap()[0].session.name, "renamed");
        assert_eq!(pins.len(), 1);
    }
    /// Two viewers with changes waiting: each saves only its own, on top of the other's.
    #[test]
    fn a_waiting_pin_change_keeps_the_pins_another_viewer_changed() {
        isolate_test_state();
        let pin = |id: &str, at: u64| -> SessionPin {
            let session = serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "directory": "/w", "provider": "claude",
                "host": "h", "account": "u", "pid": 1, "started": "1", "boot_id": "b",
                "external": false, "socket": "cx"
            }))
            .unwrap();
            SessionPin {
                device: local_device(),
                session,
                pinned_at: at,
                shared: false,
            }
        };
        let all = |_: &SessionPin| false;
        for (id, at) in [("cx-a", 1), ("cx-b", 2)] {
            change_session_pin(&pin(id, at), false, all).unwrap();
        }
        let dir = state_dir();
        let saver = save_in_background();
        let busy = private_lock(&dir, "session-pins.lock", true).unwrap();
        // Here: unpin a, pin c. The other viewer meanwhile: unpin b, pin d.
        let mine = change_session_pins(|p| {
            p.retain(|p| p.session.id != "cx-a");
            p.push(pin("cx-c", 3));
            Ok(())
        })
        .unwrap();
        let ids = |pins: &[SessionPin]| -> Vec<String> {
            let mut ids: Vec<String> = pins.iter().map(|p| p.session.id.clone()).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&mine), ["cx-b", "cx-c"]);
        let theirs = vec![pin("cx-a", 1), pin("cx-d", 4)];
        write_state_at(&dir, "session-pins.json", &theirs, 512 * 1024).unwrap();
        drop(busy);
        drop(saver);
        assert_eq!(ids(&session_pins().unwrap()), ["cx-c", "cx-d"]);
    }
    #[test]
    fn ui_state_survives_reopen_and_refuses_links_permissions_and_oversize() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let value = serde_json::json!({"runtime":"ended","folder":"/project"});
        write_state_at(dir.path(), "session-pins.json", &value, 1024).unwrap();
        assert_eq!(
            read_state_at::<serde_json::Value>(dir.path(), "session-pins.json", 1024).unwrap(),
            Some(value.clone())
        );
        assert!(read_state_at::<serde_json::Value>(dir.path(), "session-pins.json", 2).is_err());
        assert!(write_state_at(dir.path(), "session-pins.json", &value, 2).is_err());
        let path = dir.path().join("session-pins.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_state_at::<serde_json::Value>(dir.path(), "session-pins.json", 1024).is_err());
        fs::remove_file(&path).unwrap();
        symlink("outside", &path).unwrap();
        assert!(read_state_at::<serde_json::Value>(dir.path(), "session-pins.json", 1024).is_err());
        assert!(write_state_at(dir.path(), "../elsewhere", &value, 1024).is_err());
        // Edge policy shares the same hardened private-state path.
        write_state_at(dir.path(), "edges.json", &value, 1024).unwrap();
        assert_eq!(
            fs::metadata(dir.path().join("edges.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            read_state_at::<serde_json::Value>(dir.path(), "edges.json", 1024).unwrap(),
            Some(value)
        );
    }

    #[test]
    fn launch_accounts_are_per_device_and_folder_and_fall_back_safely() {
        isolate_test_state();
        let site = tempfile::tempdir().unwrap();
        let folder = crate::files::encode_path(site.path());
        let accounts = vec!["studio".to_string()];
        let resolve = |device: &str, local| {
            resolve_launch_account(device, &folder, local, &accounts, Some("studio"))
        };
        assert_eq!(resolve("t", true), None);
        std::fs::create_dir_all(site.path().join("design")).unwrap();
        std::fs::write(site.path().join("design/artifacts.json"), "{}").unwrap();
        // A design site defaults to the design account, but only on this device.
        assert_eq!(resolve("t", true).as_deref(), Some("studio"));
        assert_eq!(resolve("r", false), None);
        set_launch_account("t", &folder, None).unwrap();
        assert_eq!(resolve("t", true), None);
        set_launch_account("r", &folder, Some("studio")).unwrap();
        assert_eq!(resolve("r", false).as_deref(), Some("studio"));
        // An account no longer logged in there starts plain Claude.
        assert_eq!(resolve_launch_account("r", &folder, false, &[], None), None);
        set_launch_account("t", "~", Some("studio")).unwrap();
        let home = crate::files::encode_path(std::path::Path::new(&std::env::var("HOME").unwrap()));
        assert_eq!(account_folder_key("t", &home), account_folder_key("t", "~"));
        assert_eq!(launch_accounts().unwrap().len(), 3);
    }

    #[test]
    fn launch_modes_are_per_device_and_agent_and_merge() {
        isolate_test_state();
        assert!(launch_yolo().unwrap().is_empty());
        set_launch_yolo("t", "claude", true).unwrap();
        set_launch_yolo("i", "codex", true).unwrap();
        set_launch_yolo("i", "codex", true).unwrap();
        set_launch_yolo("t", "codex", false).unwrap();
        let m = launch_yolo().unwrap();
        assert_eq!(m.len(), 2);
        assert!(m.contains(&("t".into(), "claude".into())));
        set_launch_yolo("t", "claude", false).unwrap();
        assert_eq!(
            launch_yolo().unwrap().into_iter().collect::<Vec<_>>(),
            [("i".to_string(), "codex".to_string())]
        );
        // Every pair launched is known, whichever mode it last took; others are not.
        let known = launch_modes_known().unwrap();
        for pair in [("t", "claude"), ("i", "codex"), ("t", "codex")] {
            assert!(known.contains(&(pair.0.into(), pair.1.into())), "{pair:?}");
        }
        assert!(!known.contains(&("i".into(), "claude".into())));
    }

    #[test]
    fn private_lock_refuses_links_and_shared_files_and_reports_busy() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let held = private_lock(dir.path(), "x.lock", true).unwrap().unwrap();
        assert_eq!(
            fs::metadata(dir.path().join("x.lock"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        // flock is per open file description: a second open in this process is refused while held.
        assert!(private_lock(dir.path(), "x.lock", false).unwrap().is_none());
        drop(held);
        // (Another test thread's fork may hold a copy of the descriptor until its exec closes it.)
        let free = (0..200).any(|_| {
            let got = private_lock(dir.path(), "x.lock", false).unwrap().is_some();
            if !got {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            got
        });
        assert!(free, "the lock is free once dropped");
        fs::set_permissions(dir.path().join("x.lock"), fs::Permissions::from_mode(0o660)).unwrap();
        assert!(private_lock(dir.path(), "x.lock", true).is_err());
        symlink(dir.path().join("target"), dir.path().join("y.lock")).unwrap();
        assert!(private_lock(dir.path(), "y.lock", true).is_err());
        assert!(
            !dir.path().join("target").exists(),
            "a lock never creates a link's target"
        );
        // atomic_write leaves only the named 0600 file behind.
        atomic_write(dir.path(), "z.json", b"{}").unwrap();
        assert_eq!(
            read_private(&dir.path().join("z.json"), 2)
                .unwrap()
                .unwrap(),
            b"{}"
        );
        assert!(read_private(&dir.path().join("z.json"), 1).is_err());
        assert!(read_private(&dir.path().join("missing"), 1)
            .unwrap()
            .is_none());
        assert!(fs::read_dir(dir.path()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
    }
}

/// A device's access posture is a local enrollment decision. It is kept out of
/// `Device` so the wire and persisted device schema remains compatible with
/// older helpers. Core records local intent, not proof of reverse access; directed
/// devices retain the default viewer-to-device posture.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    #[default]
    Directed,
    Core,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    #[default]
    UsuallyUp,
    UsuallyDown,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DevicePolicy {
    #[serde(default)]
    pub access: AccessMode,
    #[serde(default)]
    pub availability: Availability,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PolicyFile {
    #[serde(default)]
    devices: std::collections::BTreeMap<String, DevicePolicy>,
    #[serde(default)]
    removed: std::collections::BTreeSet<String>,
}

const POLICY_LIMIT: usize = 128;
const POLICY_BYTES: u64 = 64 * 1024;
#[cfg(test)]
thread_local! {
    /// A test's own state directory (`isolate_test_state`), removed with its thread.
    static TEST_STATE: std::cell::RefCell<Option<tempfile::TempDir>> =
        const { std::cell::RefCell::new(None) };
}
/// Tests that drive the UI write pins, policies and secrets through the store: this
/// thread's state goes to a temporary directory, never the developer's.
#[cfg(test)]
pub(crate) fn isolate_test_state() {
    TEST_STATE.with(|t| {
        t.borrow_mut()
            .get_or_insert_with(|| tempfile::tempdir().expect("test state dir"));
    });
}
pub fn state_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_STATE.with(|t| t.borrow().as_ref().map(|d| d.path().join("cx"))) {
        return dir;
    }
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("cx")
}
pub fn ensure() -> Result<PathBuf> {
    ensure_at(state_dir())
}
fn ensure_at(p: PathBuf) -> Result<PathBuf> {
    fs::create_dir_all(&p)?;
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(&p)?;
    anyhow::ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() },
        "unsafe cx state directory"
    );
    // (Even an unchanged chmod waits on the filesystem journal when the disk is busy.)
    if m.mode() & 0o7777 != 0o700 {
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    }
    Ok(p)
}
pub fn local_device() -> Device {
    Device {
        id: "local".into(),
        name: std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_else(|_| "local".into())
            .trim()
            .into(),
        target: None,
        account: std::env::var("USER").unwrap_or_else(|_| "unknown".into()),
        host: std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_else(|_| "local".into())
            .trim()
            .into(),
        status: "local".into(),
        observed_at: 0,
    }
}
pub fn devices() -> Result<Vec<Device>> {
    let p = state_dir().join("devices.json");
    if !p.exists() {
        return Ok(vec![local_device()]);
    }
    let mut d: Vec<Device> = serde_json::from_slice(&fs::read(p)?)?;
    if !d.iter().any(|d| d.target.is_none()) {
        d.insert(0, local_device())
    }
    Ok(d)
}
// One cross-process lock protects inventory and policy read-modify-write operations.
thread_local! { static DEVICE_LOCK_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
pub struct DeviceGuard {
    _file: Option<fs::File>,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Drop for DeviceGuard {
    fn drop(&mut self) {
        DEVICE_LOCK_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}
pub fn device_guard() -> Result<DeviceGuard> {
    use std::os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let file = if DEVICE_LOCK_DEPTH.with(|depth| depth.get() == 0) {
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(ensure()?.join("peer-enrollment.lock"))?;
        let metadata = file.metadata()?;
        anyhow::ensure!(
            metadata.is_file()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.nlink() == 1,
            "unsafe device lock"
        );
        anyhow::ensure!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0,
            "device lock unavailable"
        );
        Some(file)
    } else {
        None
    };
    DEVICE_LOCK_DEPTH.with(|depth| depth.set(depth.get() + 1));
    Ok(DeviceGuard {
        _file: file,
        _thread: std::marker::PhantomData,
    })
}
pub fn save_devices(d: &[Device]) -> Result<()> {
    let _guard = device_guard()?;
    let p = ensure()?.join("devices.json");
    let tmp = p.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(d)?)?;
    file.sync_all()?;
    fs::rename(tmp, p).context("save enrolled devices")
}

/// The device a command means by its name, id or SSH target. A name of two devices (0.8.41
/// gave a second one of the same host name the same) is refused: it would be the wrong one's.
pub fn find_device<'a>(
    devices: impl Iterator<Item = &'a Device>,
    name: &str,
) -> Result<Option<Device>> {
    let mut found = Vec::new();
    for d in devices {
        if d.id == name {
            return Ok(Some(d.clone()));
        }
        if d.name == name || d.target.as_deref() == Some(name) {
            found.push(d);
        }
    }
    if let [_, _, ..] = found[..] {
        let all = found.iter().map(|d| match &d.target {
            Some(target) => format!("{target} (id {})", d.id),
            None => "this device (local)".into(),
        });
        let all = all.collect::<Vec<_>>().join(", ");
        anyhow::bail!(
            "ambiguous device name: {name} is each of {all}. Give the address or the id instead"
        );
    }
    Ok(found.first().map(|d| (*d).clone()))
}

/// Remove an enrolled remote device and its local policy/route records.
/// The local execution device is never removable.
pub fn remove_device(name: &str) -> Result<Device> {
    let removed = remove_device_record(name)?;
    // Outside the inventory lock: the device's shared SSH masters end now
    // instead of lingering for ControlPersist.
    if let Some(target) = &removed.target {
        close_masters(target);
    }
    Ok(removed)
}
fn remove_device_record(name: &str) -> Result<Device> {
    let _guard = device_guard()?;
    let mut devices = devices()?;
    let remote = devices.iter().filter(|d| d.target.is_some());
    let id = find_device(remote, name)?
        .context("device not enrolled")?
        .id;
    let index = devices.iter().position(|d| d.id == id);
    let index = index.context("device not enrolled")?;
    let removed = devices.remove(index);
    save_devices(&devices)?;

    let mut policies = read_policies()?;
    policies.devices.remove(&removed.id);
    policies.removed.insert(removed.id.clone());
    write_policies(&policies)?;
    let _ = remove_route(removed.target.as_deref().unwrap_or_default());
    Ok(removed)
}

/// Change only the SSH target for an enrolled device. Its stable machine id,
/// posture and remote configuration remain unchanged.
pub fn update_target(device: &Device, target: &str) -> Result<Device> {
    let (updated, previous) = update_target_record(device, target)?;
    if let Some(previous) = previous.filter(|previous| previous != target) {
        close_masters(&previous);
    }
    Ok(updated)
}
fn update_target_record(device: &Device, target: &str) -> Result<(Device, Option<String>)> {
    let _guard = device_guard()?;
    anyhow::ensure!(device.target.is_some(), "the local device cannot be edited");
    anyhow::ensure!(valid_target(target), "invalid SSH target");
    let mut devices = devices()?;
    anyhow::ensure!(
        !devices
            .iter()
            .any(|d| d.id != device.id && d.target.as_deref() == Some(target)),
        "SSH target is already enrolled for another device"
    );
    let entry = devices
        .iter_mut()
        .find(|d| d.id == device.id)
        .context("device not enrolled")?;
    let previous = entry.target.clone();
    entry.target = Some(target.to_owned());
    entry.status = "unknown".into();
    entry.observed_at = 0;
    let updated = entry.clone();
    save_devices(&devices)?;
    if previous.as_deref() != Some(target) {
        if let Some(previous) = &previous {
            let _ = remove_route(previous);
        }
    }
    Ok((updated, previous))
}

fn policy_path() -> PathBuf {
    state_dir().join("device-policies.json")
}

fn read_policies() -> Result<PolicyFile> {
    let path = policy_path();
    let metadata = match fs::symlink_metadata(&path) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PolicyFile::default())
        }
        Err(error) => return Err(error.into()),
    };
    use std::os::unix::fs::MetadataExt;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0
            && metadata.len() <= POLICY_BYTES,
        "unsafe device policy store"
    );
    let policies: PolicyFile = serde_json::from_slice(&fs::read(path)?)?;
    anyhow::ensure!(
        policies.devices.len() <= POLICY_LIMIT && policies.removed.len() <= POLICY_LIMIT,
        "too many device policies"
    );
    Ok(policies)
}

fn write_policies(policies: &PolicyFile) -> Result<()> {
    anyhow::ensure!(
        policies.devices.len() <= POLICY_LIMIT && policies.removed.len() <= POLICY_LIMIT,
        "too many device policies"
    );
    let dir = ensure()?;
    let path = policy_path();
    let temporary = dir.join(format!(
        "device-policies.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        let bytes = serde_json::to_vec_pretty(policies)?;
        anyhow::ensure!(
            bytes.len() <= POLICY_BYTES as usize,
            "device policy store is too large"
        );
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

/// Return the effective policy. The local execution device is always core;
/// remote devices default to one-way/direct access for safe migration.
/// Every remote device's recorded policy by id, from one read (devices without a record use the default).
pub fn policies() -> Result<std::collections::BTreeMap<String, DevicePolicy>> {
    Ok(read_policies()?.devices)
}
pub fn policy(device: &Device) -> Result<DevicePolicy> {
    if device.target.is_none() {
        return Ok(DevicePolicy {
            access: AccessMode::Core,
            availability: Availability::UsuallyUp,
        });
    }
    Ok(read_policies()?
        .devices
        .get(&device.id)
        .copied()
        .unwrap_or_default())
}

pub fn peer_removed(id: &str) -> Result<bool> {
    Ok(read_policies()?.removed.contains(id))
}
pub fn allow_explicit_enrollment(id: &str) -> Result<()> {
    let _guard = device_guard()?;
    let mut policies = read_policies()?;
    policies.removed.remove(id);
    write_policies(&policies)
}

pub fn set_access(device: &Device, access: AccessMode) -> Result<DevicePolicy> {
    let _guard = device_guard()?;
    anyhow::ensure!(device.target.is_some(), "the local device is always core");
    let mut policies = read_policies()?;
    let entry = policies.devices.entry(device.id.clone()).or_default();
    entry.access = access;
    let updated = *entry;
    write_policies(&policies)?;
    Ok(updated)
}

pub fn set_availability(device: &Device, availability: Availability) -> Result<DevicePolicy> {
    let _guard = device_guard()?;
    anyhow::ensure!(
        device.target.is_some(),
        "the local device is always available"
    );
    let mut policies = read_policies()?;
    let entry = policies.devices.entry(device.id.clone()).or_default();
    entry.availability = availability;
    let updated = *entry;
    write_policies(&policies)?;
    Ok(updated)
}

// Transport routes are local enrollment decisions, separate from peer observations.
// No discovered hostname is allowed to install a key or change this map.
const ROUTE_LIMIT: usize = 128;
fn validate_route(target: &str, hops: &[String]) -> Result<()> {
    anyhow::ensure!(valid_target(target), "invalid route target");
    anyhow::ensure!(hops.len() <= 4, "at most four SSH jumps are supported");
    let mut unique = std::collections::HashSet::new();
    for hop in hops {
        anyhow::ensure!(
            valid_target(hop) && hop != target && unique.insert(hop),
            "invalid or cyclic SSH jump route"
        );
    }
    Ok(())
}
pub(crate) fn routes() -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    let path = state_dir().join("routes.json");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e.into()),
    };
    use std::os::unix::fs::MetadataExt;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0
            && metadata.len() <= 65536,
        "unsafe SSH route store"
    );
    let result: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_slice(&fs::read(path)?)?;
    anyhow::ensure!(result.len() <= ROUTE_LIMIT, "too many SSH routes");
    for (target, hops) in &result {
        validate_route(target, hops)?;
    }
    Ok(result)
}
pub fn route(target: &str) -> Result<Vec<String>> {
    Ok(routes()?.remove(target).unwrap_or_default())
}
pub fn set_route(target: &str, hops: &[String]) -> Result<()> {
    validate_route(target, hops)?;
    let mut routes = routes()?;
    if hops.is_empty() {
        routes.remove(target);
    } else {
        routes.insert(target.into(), hops.to_vec());
    }
    anyhow::ensure!(routes.len() <= ROUTE_LIMIT, "too many SSH routes");
    use std::os::unix::fs::OpenOptionsExt;
    let dir = ensure()?;
    let path = dir.join("routes.json");
    let temporary = dir.join(format!(
        "routes.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    use std::io::Write;
    let result = (|| -> Result<()> {
        file.write_all(&serde_json::to_vec(&routes)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn remove_route(target: &str) -> Result<()> {
    if target.is_empty() || !valid_target(target) {
        return Ok(());
    }
    set_route(target, &[])
}
pub fn route_via(target: &str, via: &Device) -> Result<Vec<String>> {
    let Some(gateway) = &via.target else {
        return Ok(Vec::new());
    };
    let mut hops = route(gateway)?;
    hops.push(gateway.clone());
    validate_route(target, &hops)?;
    Ok(hops)
}
#[cfg(test)]
mod route_tests {
    use super::*;
    #[test]
    fn jump_routes_are_bounded_validated_and_acyclic() {
        assert!(validate_route("robot@192.168.0.2", &["thistledown".into()]).is_ok());
        for hops in [
            vec!["robot".into()],
            vec!["gateway".into(), "gateway".into()],
            vec!["-oProxyCommand=evil".into()],
            vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into()],
        ] {
            assert!(validate_route("robot", &hops).is_err());
        }
    }
}

pub fn valid_target(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 256
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._-:[]".contains(&b))
}
// ProxyJump inherits -F, but not the outer process's -o options. Put the
// noninteractive policy before the normal configs so every hop fails closed.
fn background_ssh_config() -> Result<PathBuf> {
    const CONFIG: &[u8] = b"Host *\n  BatchMode yes\n  ForwardAgent no\n  PreferredAuthentications publickey,gssapi-keyex,gssapi-with-mic,hostbased,keyboard-interactive,password\n  ConnectTimeout 6\n  ServerAliveInterval 5\n  ServerAliveCountMax 2\nInclude ~/.ssh/config\nInclude /etc/ssh/ssh_config\n";
    let dir = ensure()?;
    let path = dir.join("ssh-background-v2.conf");
    match fs::symlink_metadata(&path) {
        Ok(m) => {
            use std::os::unix::fs::MetadataExt;
            anyhow::ensure!(
                m.is_file()
                    && m.uid() == unsafe { libc::geteuid() }
                    && m.mode() & 0o077 == 0
                    && m.len() <= 4096,
                "unsafe background SSH configuration"
            );
            anyhow::ensure!(
                fs::read(&path)? == CONFIG,
                "background SSH configuration changed"
            );
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let temporary = dir.join(format!(
                "ssh-background-v2.{}.{}.tmp",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            let result = (|| -> Result<()> {
                file.write_all(CONFIG)?;
                file.sync_all()?;
                fs::rename(&temporary, &path)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            result?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(path)
}
/// How a cx SSH command participates in its private connection multiplexer.
///
/// Every cx connection to a route shares one OpenSSH master socket under the
/// private state directory. Only the dedicated detached `-N` process started
/// by `transport` ever becomes that master. Helper channels and terminals only
/// join it (`ControlMaster=no`), so closing a pane, a terminal hangup or a cx
/// process-group kill can never end the master or the sessions sharing it.
/// The one exception is askpass enrollment, whose private master carries the
/// single password authentication across the enrollment steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SshMode {
    /// Noninteractive helper channel: BatchMode, joins a live master, never becomes one.
    Background,
    /// Terminal-owning attach/login: may prompt, joins a live master, never becomes one.
    Interactive,
    /// Dedicated noninteractive `-N` master that detaches right after authentication.
    Master,
    /// Local `-O <op>` control request (check, stop) to this route's master;
    /// never contacts the host.
    Control(&'static str),
    /// `-G`: print the resolved configuration (the expanded master socket path)
    /// without contacting the host.
    Resolve,
    /// Noninteractive connection of its own: never joins or becomes a master. A route
    /// probe (it must measure its own address, not the master's) and bulk copies on a
    /// faster link than the master's.
    Direct,
}

/// Idle masters exit this long after their last multiplexed session closes.
pub(crate) const CONTROL_PERSIST_SECONDS: u64 = 600;
// Target and route tags plus OpenSSH's 40-hex %C hash of the resolved endpoint.
const CONTROL_NAME_LEN: usize = 10 + 40;
// OpenSSH binds `<ControlPath>.<16 random>` before renaming it into place.
const CONTROL_TEMP_SUFFIX: usize = 17;

fn sun_path_len() -> usize {
    // SAFETY: sockaddr_un is plain old data; only its field length is read.
    unsafe { std::mem::zeroed::<libc::sockaddr_un>() }
        .sun_path
        .len()
}

/// Multiplexing is on by default; `CX_SSH_MULTIPLEX=0|off|no|false` opts out
/// for every cx connection except askpass enrollment, which needs it.
pub fn multiplex_enabled() -> bool {
    multiplex_setting(&std::env::var("CX_SSH_MULTIPLEX").unwrap_or_default())
}
fn multiplex_setting(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "no" | "false"
    )
}

fn short_hash(domain: &str, parts: &[&[u8]]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    format!("{:x}", hasher.finalize())[..5].to_owned()
}

/// First five hex digits of every master socket for this enrolled target.
fn control_target_tag(target: &str) -> String {
    short_hash("cx-control-target-v1", &[target.as_bytes()])
}

/// A route change, or a managed endpoint's trust change, selects a new master.
fn control_route_tag(hops: &[String], managed: Option<&str>) -> String {
    let route = hops.join(",");
    let mode = managed.unwrap_or("system");
    short_hash("cx-control-route-v1", &[route.as_bytes(), mode.as_bytes()])
}

/// The ControlPath template, or None when its expansion cannot fit a Unix socket.
fn control_socket(
    dir: &std::path::Path,
    target: &str,
    hops: &[String],
    managed: Option<&str>,
) -> Option<PathBuf> {
    let path = dir.join(format!(
        "{}{}%C",
        control_target_tag(target),
        control_route_tag(hops, managed)
    ));
    let expanded = path.as_os_str().len() - 2 + 40;
    (expanded + CONTROL_TEMP_SUFFIX < sun_path_len()).then_some(path)
}

/// True for a file name cx would create as an expanded master socket.
pub(crate) fn control_socket_name(name: &str) -> bool {
    name.len() == CONTROL_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Quote a path as one OpenSSH option value. `%` is literal unless `token` is
/// the trailing `%C`, which OpenSSH expands to the resolved endpoint hash.
fn control_path_option(path: &std::path::Path, token: bool) -> Result<String> {
    let raw = path.to_str().context("invalid SSH connection path")?;
    let (literal, suffix) = if token {
        (
            raw.strip_suffix("%C")
                .context("invalid SSH connection path")?,
            "%C",
        )
    } else {
        (raw, "")
    };
    let escaped = literal
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    Ok(format!("ControlPath=\"{escaped}{suffix}\""))
}

/// The private 0700 directory that holds only cx-owned master sockets.
pub(crate) fn control_dir() -> Result<PathBuf> {
    let sockets = ensure()?.join("ssh");
    private_dir(&sockets)?;
    Ok(sockets)
}

/// Fallback for a state directory too deep for a socket path: the per-user
/// runtime directory, accepted only when it is absolute, owned and private.
fn runtime_control_root() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let root = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let metadata = fs::symlink_metadata(&root).ok()?;
    (root.is_absolute()
        && metadata.is_dir()
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o077 == 0)
        .then(|| root.join("cx-ssh"))
}

fn private_dir(path: &std::path::Path) -> Result<()> {
    match std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(path)?;
    anyhow::ensure!(
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0,
        "unsafe SSH connection directory"
    );
    Ok(())
}

/// Every directory that may hold cx-owned master sockets (not created here).
pub(crate) fn control_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![state_dir().join("ssh")];
    dirs.extend(runtime_control_root());
    dirs
}

/// The deterministic socket template for a route: the private state directory
/// when the expanded path fits, else the private runtime directory.
fn control_socket_for(
    target: &str,
    hops: &[String],
    managed: Option<&str>,
) -> Result<Option<PathBuf>> {
    if let Some(socket) = control_socket(&control_dir()?, target, hops, managed) {
        return Ok(Some(socket));
    }
    let Some(root) = runtime_control_root() else {
        return Ok(None);
    };
    let Some(socket) = control_socket(&root, target, hops, managed) else {
        return Ok(None);
    };
    private_dir(&root)?;
    Ok(Some(socket))
}

/// An SSH command for `target`. Interactive commands never become a shared
/// master; `transport::ssh` additionally starts the route's dedicated master
/// first so a terminal can join it.
pub fn ssh(target: &str, interactive: bool) -> Result<std::process::Command> {
    ssh_mode(
        target,
        if interactive {
            SshMode::Interactive
        } else {
            SshMode::Background
        },
    )
}

pub(crate) fn ssh_mode(target: &str, mode: SshMode) -> Result<std::process::Command> {
    let a = addresses(target);
    ssh_mode_via(target, mode, a.via.as_deref().zip(a.alias.as_deref()))
}

/// `ssh_mode`, reaching the device at `via = (address, alias)` instead of its target's
/// own host name: the host key must be the one pinned for `alias` (the original host
/// name, so the same known_hosts entry matches), strictly, never learned anew.
pub(crate) fn ssh_mode_via(
    target: &str,
    mode: SshMode,
    via: Option<(&str, &str)>,
) -> Result<std::process::Command> {
    if !valid_target(target) {
        anyhow::bail!("invalid SSH target")
    };
    let interactive = mode == SshMode::Interactive;
    let mut c = std::process::Command::new("ssh");
    if let Some((address, alias)) = via {
        anyhow::ensure!(
            valid_address(address) && valid_address(alias),
            "invalid fallback address"
        );
        // First on the command line: these win over ~/.ssh/config and the managed
        // endpoint options below.
        c.arg("-o").arg(format!("HostName={address}"));
        c.arg("-o").arg(format!("HostKeyAlias={alias}"));
        c.args(["-o", "StrictHostKeyChecking=yes", "-o", "CheckHostIP=no"]);
    }
    let mut managed = None;
    if let Some((identity, known_hosts)) = crate::peer_ssh::options(target)? {
        let (account, hostname) = target.split_once('@').context("invalid managed endpoint")?;
        let hostname = hostname.trim_start_matches('[').trim_end_matches(']');
        let trust_path = known_hosts
            .to_str()
            .context("invalid managed trust path")?
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        // A master authenticated under one pin must not outlive a re-pin.
        // A missing or unreadable trust file selects its own socket and is
        // left for ssh to report as a host-key failure, as before sharing.
        let trust = read_trust(&known_hosts);
        managed = Some(short_hash(
            "cx-control-managed-v1",
            &[identity.as_os_str().as_encoded_bytes(), &trust],
        ));
        c.arg("-i").arg(identity);
        c.arg("-o")
            .arg(format!("UserKnownHostsFile=\"{trust_path}\""));
        for option in [
            "IdentitiesOnly=yes",
            "StrictHostKeyChecking=yes",
            "GlobalKnownHostsFile=/dev/null",
            "HostKeyAlgorithms=ssh-ed25519",
            "CheckHostIP=no",
            "ProxyJump=none",
            "ProxyCommand=none",
            "Port=22",
        ] {
            c.args(["-o", option]);
        }
        for option in [
            format!("HostName={hostname}"),
            format!("HostKeyAlias={hostname}"),
            format!("User={account}"),
        ] {
            c.arg("-o").arg(option);
        }
    }
    // A terminal survives about a minute of silence (a Wi-Fi blip, a suspended
    // laptop's first seconds): ssh's own keepalive decides, not TCP's. The master
    // carries the terminals that join it, so it gets the same; a helper channel that
    // waits on a silently dead master is recovered by `transport` (probe, -O stop).
    if matches!(mode, SshMode::Interactive | SshMode::Master) {
        c.args([
            "-o",
            "ServerAliveInterval=10",
            "-o",
            "ServerAliveCountMax=6",
            "-o",
            "TCPKeepAlive=no",
        ]);
    } else {
        c.args(["-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=2"]);
    }
    c.args([
        "-o",
        "ConnectTimeout=6",
        "-o",
        "ForwardAgent=no",
        "-o",
        "PreferredAuthentications=publickey,gssapi-keyex,gssapi-with-mic,hostbased,keyboard-interactive,password",
    ]);
    if !interactive {
        c.args(["-o", "BatchMode=yes"]);
    }
    let hops = route(target)?;
    if !interactive {
        // Covers both cx routes and ProxyJump from the user's SSH configuration.
        c.arg("-F").arg(background_ssh_config()?);
    }
    if !hops.is_empty() {
        c.args(["-J", &hops.join(",")]);
    }
    if interactive && crate::auth::configure(&mut c)? {
        c.stderr(std::process::Stdio::null());
    }
    // cx's options come first, so they win over ~/.ssh/config for these keys
    // only: a private, cleanable socket and a bounded idle lifetime. Everything
    // else (HostName, User, Port, ProxyJump, identities) stays the user's.
    // A master carries authenticated access, never a saved password.
    let enrollment = crate::auth::active();
    let socket = if (multiplex_enabled() || enrollment) && mode != SshMode::Direct {
        control_socket_for(target, &hops, managed.as_deref())?
    } else {
        None
    };
    match socket {
        Some(socket) => {
            c.arg("-o").arg(control_path_option(&socket, true)?);
            let master = match mode {
                SshMode::Master | SshMode::Resolve => true,
                SshMode::Interactive => enrollment,
                SshMode::Background | SshMode::Control(_) | SshMode::Direct => false,
            };
            if master {
                c.args(["-o", "ControlMaster=auto"]);
                c.arg("-o")
                    .arg(format!("ControlPersist={CONTROL_PERSIST_SECONDS}"));
            } else {
                c.args(["-o", "ControlMaster=no"]);
            }
        }
        None => {
            anyhow::ensure!(
                !enrollment || mode == SshMode::Direct,
                "SSH connection path too long"
            );
            anyhow::ensure!(
                matches!(
                    mode,
                    SshMode::Background | SshMode::Interactive | SshMode::Direct
                ),
                "SSH connection sharing unavailable"
            );
            c.args(["-o", "ControlPath=none", "-o", "ControlMaster=no"]);
        }
    }
    match mode {
        SshMode::Master => {
            c.args(["-N", "-n"]);
        }
        SshMode::Control(op) => {
            c.args(["-O", op]);
        }
        SshMode::Resolve => {
            c.arg("-G");
        }
        SshMode::Background | SshMode::Interactive | SshMode::Direct => {}
    }
    c.arg(target);
    Ok(c)
}

/// Bounded read of a managed endpoint's trust file; missing reads as empty.
fn read_trust(path: &std::path::Path) -> Vec<u8> {
    use std::io::Read;
    let mut trust = Vec::new();
    if let Ok(file) = fs::File::open(path) {
        let _ = file.take(256 * 1024).read_to_end(&mut trust);
    }
    trust
}

/// Run a bounded local mux control command against one expanded socket.
fn control_exit(socket: &std::path::Path) -> bool {
    use std::process::Stdio;
    let Ok(option) = control_path_option(socket, false) else {
        return false;
    };
    let mut command = std::process::Command::new("ssh");
    command
        .args(["-F", "/dev/null", "-o", "BatchMode=yes", "-o"])
        .arg(option)
        .args(["-O", "exit", "cx-master"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    wait_bounded(&mut child, std::time::Duration::from_secs(3)) == Some(true)
}

/// Wait at most `limit` for a local control command; a late one is killed
/// and reaped (None).
pub(crate) fn wait_bounded(
    child: &mut std::process::Child,
    limit: std::time::Duration,
) -> Option<bool> {
    let deadline = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Suffix of the private sidecar that records which target a master serves.
const OWNER_SUFFIX: &str = ".owner";
const OWNER_LIMIT: u64 = 4096;

fn owner_path(socket: &std::path::Path) -> Option<PathBuf> {
    let name = socket.file_name()?.to_str()?;
    control_socket_name(name).then(|| socket.with_file_name(format!("{name}{OWNER_SUFFIX}")))
}

/// True when `socket` names a cx master socket inside a private socket directory.
fn in_control_dir(socket: &std::path::Path) -> bool {
    let Some(parent) = socket.parent() else {
        return false;
    };
    owner_path(socket).is_some() && control_dirs().iter().any(|dir| dir == parent)
}

/// Record (0600, atomically) the exact target a master socket serves, so
/// cleanup never relies on the short tag in the socket name.
pub(crate) fn record_master_owner(socket: &std::path::Path, target: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    anyhow::ensure!(valid_target(target), "invalid SSH target");
    anyhow::ensure!(in_control_dir(socket), "not a cx connection socket");
    let sidecar = owner_path(socket).context("not a cx connection socket")?;
    if master_owner(socket).as_deref() == Some(target) {
        return Ok(());
    }
    let temporary = sidecar.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)?;
    let written = file
        .write_all(&serde_json::to_vec(
            &serde_json::json!({ "target": target }),
        )?)
        .and_then(|()| file.sync_all());
    if let Err(error) = written.and_then(|()| fs::rename(&temporary, &sidecar)) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    Ok(())
}

/// The recorded target of a master socket, if a valid private record exists.
pub(crate) fn master_owner(socket: &std::path::Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(owner_path(socket)?)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return None;
    }
    let mut raw = Vec::new();
    file.take(OWNER_LIMIT).read_to_end(&mut raw).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let target = value.get("target")?.as_str()?;
    valid_target(target).then(|| target.to_owned())
}

/// Close every cx-owned master recorded for exactly `target`, across past
/// routes and pins. Active multiplexed sessions through those masters end.
/// Returns the number of masters asked to exit; their socket files and
/// owner records are removed either way. A master with no owner record (for
/// example from an older cx) is left to its ControlPersist idle timer.
pub fn close_masters(target: &str) -> usize {
    if !valid_target(target) {
        return 0;
    }
    control_dirs()
        .iter()
        .map(|dir| close_masters_in(dir, target))
        .sum()
}

fn close_masters_in(dir: &std::path::Path, target: &str) -> usize {
    use std::os::unix::fs::FileTypeExt;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut closed = 0;
    for entry in entries.flatten().take(1024) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(socket_name) = name.strip_suffix(OWNER_SUFFIX) else {
            continue;
        };
        if !control_socket_name(socket_name) {
            continue;
        }
        let socket = dir.join(socket_name);
        if master_owner(&socket).as_deref() != Some(target) {
            continue;
        }
        if fs::symlink_metadata(&socket).is_ok_and(|m| m.file_type().is_socket())
            && control_exit(&socket)
        {
            closed += 1;
        }
        // A refused or hung master is unreachable once its name is gone;
        // its ControlPersist idle timer bounds its life.
        let _ = fs::remove_file(&socket);
        let _ = fs::remove_file(entry.path());
    }
    closed
}

#[cfg(test)]
mod control_tests {
    use super::*;
    /// A remembered fallback address is used first on every ssh command for its target,
    /// with the host key pinned under the original name, strictly; invalid addresses
    /// are never stored and a fallback without its alias is no fallback.
    #[test]
    fn fallback_addresses_pin_the_original_host_key() {
        isolate_test_state();
        let t = "me@ironbridge.mesh.example.invalid";
        update_addresses(t, |a| {
            a.overlay = Some("100.96.0.12".into());
            a.lan = Some("bad host;rm".into());
        })
        .unwrap();
        assert_eq!(addresses(t).overlay.as_deref(), Some("100.96.0.12"));
        assert_eq!(addresses(t).lan, None);
        update_addresses(t, |a| a.via = Some("100.96.0.12".into())).unwrap();
        assert_eq!(
            via(t),
            None,
            "a fallback needs the name its key is pinned under"
        );
        let plain: Vec<String> = ssh_mode(t, SshMode::Background)
            .unwrap()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!plain.iter().any(|a| a.starts_with("HostName=")));
        update_addresses(t, |a| {
            a.via = Some("100.96.0.12".into());
            a.alias = Some("ironbridge.mesh.example.invalid".into());
        })
        .unwrap();
        // Remembered across a reload of the state file.
        *ADDRESSES.lock().unwrap() = None;
        assert_eq!(via(t).as_deref(), Some("100.96.0.12"));
        let args: Vec<String> = ssh_mode(t, SshMode::Background)
            .unwrap()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args[..8],
            [
                "-o",
                "HostName=100.96.0.12",
                "-o",
                "HostKeyAlias=ironbridge.mesh.example.invalid",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "CheckHostIP=no"
            ]
        );
        assert_eq!(args.last().map(String::as_str), Some(t));
        assert!(ssh_mode_via(t, SshMode::Background, Some(("a b", "x"))).is_err());
    }
    /// A route probe or bulk copy measures and uses its own address: it never rides
    /// (or becomes) the device's shared master.
    #[test]
    fn a_direct_connection_never_joins_the_master() {
        isolate_test_state();
        let args: Vec<String> = ssh_mode_via(
            "me@direct.example.invalid",
            SshMode::Direct,
            Some(("10.42.0.7", "direct.example.invalid")),
        )
        .unwrap()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        assert!(args.iter().any(|a| a == "ControlPath=none"));
        assert!(!args.iter().any(|a| a == "ControlMaster=auto"));
        assert!(args.iter().any(|a| a == "BatchMode=yes"));
        assert!(args.iter().any(|a| a == "HostName=10.42.0.7"));
    }
    /// Another process's change to the address book (a route search) is seen.
    #[test]
    fn the_address_book_follows_changes_by_other_processes() {
        isolate_test_state();
        let t = "me@book.example.invalid";
        update_addresses(t, |a| a.overlay = Some("100.96.0.1".into())).unwrap();
        assert_eq!(addresses(t).overlay.as_deref(), Some("100.96.0.1"));
        // Written behind this process's cache, as another cx would.
        let mut book: AddressBook = read_state(ADDRESS_FILE, 64 * 1024).unwrap().unwrap();
        book.get_mut(t).unwrap().via = Some("10.0.0.9".into());
        book.get_mut(t).unwrap().alias = Some("book.example.invalid".into());
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_state(ADDRESS_FILE, &book, 64 * 1024).unwrap();
        assert_eq!(via(t).as_deref(), Some("10.0.0.9"));
        // And an update keeps it rather than writing an old copy back.
        update_addresses(t, |a| a.searched_at = Some(5)).unwrap();
        *ADDRESSES.lock().unwrap() = None;
        let a = addresses(t);
        assert_eq!(
            (a.via.as_deref(), a.searched_at),
            (Some("10.0.0.9"), Some(5))
        );
    }
    /// Terminals and the master they join tolerate about a minute of silence with
    /// ssh's own keepalive; helper channels keep detecting a dead link in seconds.
    #[test]
    fn terminals_and_their_master_ride_out_blips() {
        isolate_test_state();
        let args = |mode| -> Vec<String> {
            ssh_mode("me@blip.example.invalid", mode)
                .unwrap()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        for mode in [SshMode::Interactive, SshMode::Master] {
            let a = args(mode);
            for want in [
                "ServerAliveInterval=10",
                "ServerAliveCountMax=6",
                "TCPKeepAlive=no",
            ] {
                assert!(a.iter().any(|x| x == want), "{mode:?} lacks {want}");
            }
            assert!(!a.iter().any(|x| x == "ServerAliveInterval=5"));
        }
        let a = args(SshMode::Background);
        assert!(a.iter().any(|x| x == "ServerAliveInterval=5"));
        assert!(a.iter().any(|x| x == "ServerAliveCountMax=2"));
        assert!(!a.iter().any(|x| x == "TCPKeepAlive=no"));
    }
    #[test]
    fn control_paths_are_private_short_and_route_and_trust_specific() {
        let dir = std::path::Path::new("/home/someone/.local/state/cx/ssh");
        let direct = control_socket(dir, "robot", &[], None).unwrap();
        let name = direct.file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("%C") && name.len() == CONTROL_NAME_LEN - 40 + 2);
        assert!(name.starts_with(&control_target_tag("robot")));
        assert!(control_socket_name(&name.replace("%C", &"a".repeat(40))));
        let routed = control_socket(dir, "robot", &["gateway".into()], None).unwrap();
        let managed = control_socket(dir, "robot", &[], Some("pin-a")).unwrap();
        let repinned = control_socket(dir, "robot", &[], Some("pin-b")).unwrap();
        let other = control_socket(dir, "other", &[], None).unwrap();
        for path in [&routed, &managed, &repinned, &other] {
            assert_ne!(path, &direct);
        }
        assert_ne!(managed, repinned);
        // Expanded path plus OpenSSH's temporary bind suffix fits sun_path.
        let expanded = direct.as_os_str().len() - 2 + 40;
        assert!(expanded + CONTROL_TEMP_SUFFIX < sun_path_len());
        let long = std::path::PathBuf::from(format!("/{}", "x".repeat(60)));
        assert!(control_socket(&long, "robot", &[], None).is_none());
        assert!(!control_socket_name("../../etc/passwd"));
        assert!(!control_socket_name(&"A".repeat(CONTROL_NAME_LEN)));
    }
    #[test]
    fn control_path_options_quote_and_keep_only_the_endpoint_token() {
        let path = std::path::Path::new("/tmp/a b\"%/abcdeabcde%C");
        assert_eq!(
            control_path_option(path, true).unwrap(),
            "ControlPath=\"/tmp/a b\\\"%%/abcdeabcde%C\""
        );
        let expanded = std::path::Path::new("/tmp/%x");
        assert_eq!(
            control_path_option(expanded, false).unwrap(),
            "ControlPath=\"/tmp/%%x\""
        );
        assert!(control_path_option(std::path::Path::new("/tmp/x"), true).is_err());
    }
    #[test]
    fn closing_masters_matches_the_recorded_target_exactly() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        // Same short tag on purpose: only the owner record decides.
        let tag = control_target_tag("robot");
        let mine = dir.path().join(format!("{tag}{}", "0".repeat(45)));
        let collided = dir.path().join(format!("{tag}{}", "1".repeat(45)));
        let unowned = dir.path().join(format!("{tag}{}", "2".repeat(45)));
        for socket in [&mine, &collided, &unowned] {
            drop(UnixListener::bind(socket).unwrap());
        }
        let write = |socket: &std::path::Path, target: &str| {
            let sidecar = owner_path(socket).unwrap();
            fs::write(
                &sidecar,
                serde_json::json!({ "target": target }).to_string(),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600)).unwrap();
        };
        write(&mine, "robot");
        write(&collided, "robot2");
        assert_eq!(master_owner(&mine).as_deref(), Some("robot"));
        assert_eq!(master_owner(&unowned), None);
        // A stale socket refuses the exit request, but its name is retired.
        close_masters_in(dir.path(), "robot");
        assert!(!mine.exists() && !owner_path(&mine).unwrap().exists());
        assert!(collided.exists() && unowned.exists());
        assert_eq!(master_owner(&collided).as_deref(), Some("robot2"));
        // A group- or world-readable record is not trusted.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            owner_path(&collided).unwrap(),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(master_owner(&collided), None);
    }
    #[test]
    fn managed_trust_reads_missing_files_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_trust(&dir.path().join("absent")).is_empty());
        fs::write(dir.path().join("known"), b"pin").unwrap();
        assert_eq!(read_trust(&dir.path().join("known")), b"pin");
    }
    #[test]
    fn multiplex_opt_out_values() {
        for value in ["0", "off", "NO", " false "] {
            assert!(!multiplex_setting(value));
        }
        for value in ["", "1", "on", "auto"] {
            assert!(multiplex_setting(value));
        }
    }
}
