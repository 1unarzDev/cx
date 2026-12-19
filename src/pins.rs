//! Pins kept by the device that runs the session (`pins-v1`), so every viewer sees the
//! same ones: its helper stores them in its state directory, keyed by runtime identity
//! (never a label, path or position), and its listing carries `Session::pinned_at`.
use crate::model::Session;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const FILE: &str = "device-pins.json";
const LOCK: &str = "device-pins.lock";
/// The most pins a device keeps; past it the oldest give way (a pin of a runtime that
/// ended is never listed again, so the oldest are the ones least likely to matter).
const LIMIT: usize = 256;
const BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePin {
    /// `runtime_key` of the pinned session.
    pub key: String,
    pub pinned_at: u64,
    /// Made on a session that had already handed off (`--replace`): it stays on that
    /// session and never moves to its successor. Older stores omit it (made before).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_handoff: bool,
}

/// A session's runtime identity, the key pins are stored by: the one succession uses
/// too (`succession::runtime_key`), so a handoff's `replaces`/`successor` name the same
/// keys the pin store holds.
pub use crate::succession::runtime_key;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read() -> Result<Vec<DevicePin>> {
    Ok(crate::store::read_state(FILE, BYTES)?.unwrap_or_default())
}

/// Change the pin store under its lock: `change` edits the list, which is then kept
/// to `LIMIT` (newest first kept) and written back.
fn change<T>(change: impl FnOnce(&mut Vec<DevicePin>) -> T) -> Result<T> {
    let dir = crate::store::ensure()?;
    let _lock = crate::store::private_lock(&dir, LOCK, true)?.context("pins busy; retry")?;
    let mut pins = read()?;
    let out = change(&mut pins);
    pins.sort_by_key(|p| std::cmp::Reverse(p.pinned_at));
    pins.truncate(LIMIT);
    pins.sort_by_key(|p| p.pinned_at);
    crate::store::write_state(FILE, &pins, BYTES as usize)?;
    Ok(out)
}

/// The handoffs in a listing whose pin moves: (predecessor key, successor key) for each
/// successor that names a listed predecessor (`replaces`) which names it back
/// (`successor`), the same two-way check a viewer makes before it follows.
fn handoffs(sessions: &[Session]) -> Vec<(String, String)> {
    sessions
        .iter()
        .filter_map(|old| {
            let (_, next) = crate::succession::parse_successor(old.successor.as_deref()?)?;
            let from = runtime_key(old);
            sessions
                .iter()
                .any(|s| crate::succession::takes_over(s, next, &from))
                .then(|| (from, next.to_string()))
        })
        .collect()
}

/// A successor takes its predecessor's pin, in its place: on each listing, the pin of a
/// handed-off session listed here moves to the successor listed with it, if that pin was
/// made before the handoff. Once moved there is nothing left to move (idempotent).
fn follow_handoffs(sessions: &[Session], pins: &[DevicePin]) -> Result<bool> {
    let moves: Vec<(String, String)> = handoffs(sessions)
        .into_iter()
        .filter(|(from, _)| pins.iter().any(|p| p.key == *from && !p.after_handoff))
        // A successor already pinned keeps its own, and its predecessor keeps its pin.
        .filter(|(_, to)| !pins.iter().any(|p| p.key == *to))
        .collect();
    let mut moved = false;
    for (from, to) in moves {
        moved |= move_pin(&from, &to)?;
    }
    Ok(moved)
}

/// Fill `pinned_at` on a listing from this device's pins, after moving the pins of
/// sessions that handed off to their successors ([`follow_handoffs`]).
pub fn annotate(sessions: &mut [Session]) {
    // An unreadable store lists nothing as pinned (the pin itself is evidence only).
    let mut pins = read().unwrap_or_default();
    if follow_handoffs(sessions, &pins).unwrap_or(false) {
        pins = read().unwrap_or_default();
    }
    for s in sessions {
        let key = runtime_key(s);
        s.pinned_at = pins.iter().find(|p| p.key == key).map(|p| p.pinned_at);
    }
}

/// `Operation::PinSet`: pin (`pinned_at`, or now) or unpin the runtime `session` names.
/// Pinning needs that runtime in this device's listing now; unpinning never does (a
/// pin of an ended session can always go). Returns `{"pinned_at": u64 | null}`.
pub fn set(
    session: &Session,
    pinned: bool,
    pinned_at: Option<u64>,
    listed: impl FnOnce() -> Result<Vec<Session>>,
) -> Result<serde_json::Value> {
    let key = runtime_key(session);
    anyhow::ensure!(!key.is_empty(), "no runtime identity to pin");
    if !pinned {
        change(|pins| pins.retain(|p| p.key != key))?;
        return Ok(serde_json::json!({ "pinned_at": null }));
    }
    let listed = listed()?;
    let Some(running) = listed.iter().find(|s| runtime_key(s) == key) else {
        anyhow::bail!("that session is no longer running here");
    };
    // A pin made once it handed off is the old session's own: it never moves on.
    let after_handoff = running.successor.is_some();
    let at = pinned_at.unwrap_or_else(now);
    // Pinning a pinned runtime again keeps its first time (its place among the pins).
    let at = change(|pins| match pins.iter().find(|p| p.key == key) {
        Some(p) => p.pinned_at,
        None => {
            pins.push(DevicePin {
                key: key.clone(),
                pinned_at: at,
                after_handoff,
            });
            at
        }
    })?;
    Ok(serde_json::json!({ "pinned_at": at }))
}

/// Move a pin from one runtime to another (a handoff's successor takes its place among
/// the pins). Returns whether `from` was pinned; `to` keeps its own pin if it has one.
pub fn move_pin(from: &str, to: &str) -> Result<bool> {
    change(|pins| {
        let Some(i) = pins.iter().position(|p| p.key == from) else {
            return false;
        };
        let pin = pins.remove(i);
        if !pins.iter().any(|p| p.key == to) {
            pins.push(DevicePin {
                key: to.to_string(),
                pinned_at: pin.pinned_at,
                after_handoff: false,
            });
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Session, TerminalIdentity};

    fn session(name: &str, created: &str) -> Session {
        let mut s: Session = serde_json::from_value(serde_json::json!({
            "id": "$1", "name": name, "directory": "/srv", "provider": "claude",
            "host": "h", "account": "a", "pid": 10, "started": "1", "boot_id": "boot",
            "external": false, "socket": null
        }))
        .unwrap();
        s.terminal = Some(TerminalIdentity {
            server_pid: 7,
            server_start: "100".into(),
            session_id: "$1".into(),
            created: created.into(),
        });
        s
    }

    #[test]
    fn pins_follow_runtime_identity_never_names_or_folders() {
        crate::store::isolate_test_state();
        let a = session("orchestrator", "200");
        let listed = vec![a.clone()];
        let out = set(&a, true, Some(5), || Ok(listed.clone())).unwrap();
        assert_eq!(out["pinned_at"], 5);
        // The same runtime under a new name and pane: still pinned.
        let mut renamed = a.clone();
        renamed.name = "renamed".into();
        renamed.pid = 99;
        // A new session with the old name and folder (a recreated `$1`): not pinned.
        let recreated = session("orchestrator", "300");
        let mut list = vec![renamed, recreated];
        annotate(&mut list);
        assert_eq!(list[0].pinned_at, Some(5));
        assert_eq!(list[1].pinned_at, None);
        // Pinning again keeps its first time; unpinning clears it.
        let out = set(&a, true, Some(9), || Ok(listed.clone())).unwrap();
        assert_eq!(out["pinned_at"], 5);
        let out = set(&a, false, None, || unreachable!("unpinning lists nothing")).unwrap();
        assert!(out["pinned_at"].is_null());
        annotate(&mut list);
        assert_eq!(list[0].pinned_at, None);
    }

    #[test]
    fn only_a_running_session_can_be_pinned() {
        crate::store::isolate_test_state();
        let a = session("gone", "200");
        let other = session("other", "201");
        let err = set(&a, true, None, || Ok(vec![other.clone()])).unwrap_err();
        assert!(err.to_string().contains("no longer running"), "{err}");
        let mut list = vec![a];
        annotate(&mut list);
        assert_eq!(list[0].pinned_at, None);
    }

    #[test]
    fn a_pin_moves_to_its_successor_once() {
        crate::store::isolate_test_state();
        let (a, b) = (session("old", "200"), session("new", "201"));
        set(&a, true, Some(3), || Ok(vec![a.clone()])).unwrap();
        assert!(move_pin(&runtime_key(&a), &runtime_key(&b)).unwrap());
        assert!(!move_pin(&runtime_key(&a), &runtime_key(&b)).unwrap());
        let mut list = vec![a, b];
        annotate(&mut list);
        assert_eq!((list[0].pinned_at, list[1].pinned_at), (None, Some(3)));
    }

    /// A handed-off session's pin moves to its successor at listing time, once, only
    /// when both ends name each other, and only a pin made before the handoff.
    #[test]
    fn a_listing_moves_a_handed_off_pin_to_its_named_successor_once() {
        crate::store::isolate_test_state();
        let (mut a, mut b) = (session("orch", "200"), session("orch", "201"));
        set(&a, true, Some(3), || Ok(vec![a.clone()])).unwrap();
        b.replaces = Some(runtime_key(&a));
        // B says it replaces A, but A does not name B: nothing moves.
        let mut list = vec![a.clone(), b.clone()];
        annotate(&mut list);
        assert_eq!((list[0].pinned_at, list[1].pinned_at), (Some(3), None));
        // A names B back: the pin moves, keeping its time.
        a.successor = Some(crate::succession::successor_value("m:a", &runtime_key(&b)));
        let mut list = vec![a.clone(), b.clone()];
        annotate(&mut list);
        assert_eq!((list[0].pinned_at, list[1].pinned_at), (None, Some(3)));
        // Again: nothing more to move.
        annotate(&mut list);
        assert_eq!((list[0].pinned_at, list[1].pinned_at), (None, Some(3)));
        assert_eq!(read().unwrap().len(), 1);
        // A pin made on A after it handed off stays on A.
        set(&a, true, Some(9), || Ok(vec![a.clone(), b.clone()])).unwrap();
        set(&b, false, None, || unreachable!()).unwrap();
        let mut list = vec![a.clone(), b.clone()];
        annotate(&mut list);
        assert_eq!((list[0].pinned_at, list[1].pinned_at), (Some(9), None));
    }

    /// A successor already pinned keeps its own pin; its predecessor keeps its pin too.
    #[test]
    fn a_pinned_successor_keeps_its_own_pin() {
        crate::store::isolate_test_state();
        let (mut a, mut b) = (session("orch", "200"), session("orch", "201"));
        set(&a, true, Some(3), || Ok(vec![a.clone()])).unwrap();
        set(&b, true, Some(5), || Ok(vec![b.clone()])).unwrap();
        b.replaces = Some(runtime_key(&a));
        a.successor = Some(crate::succession::successor_value("m:a", &runtime_key(&b)));
        let mut list = vec![a, b];
        annotate(&mut list);
        assert_eq!((list[0].pinned_at, list[1].pinned_at), (Some(3), Some(5)));
    }

    #[test]
    fn the_store_keeps_the_newest_pins_within_its_limit() {
        crate::store::isolate_test_state();
        let sessions: Vec<Session> = (0..LIMIT + 3)
            .map(|i| session("s", &i.to_string()))
            .collect();
        for (i, s) in sessions.iter().enumerate() {
            let s = s.clone();
            set(&s, true, Some(i as u64), || Ok(vec![s.clone()])).unwrap();
        }
        let pins = read().unwrap();
        assert_eq!(pins.len(), LIMIT);
        assert_eq!(pins[0].pinned_at, 3, "the oldest gave way");
    }
}
