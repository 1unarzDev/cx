//! Following a replacing handoff (`succession`): where a viewer goes when the session it
//! attached handed off, and the `--replace` launch's own steps.
use crate::model::{Device, NameFrom, Operation, Session};
use crate::session_titles::NamedBy;
use crate::succession::{
    follows, parse_successor, runtime_key, successor_value, takes_over, this_device_id, CAPABILITY,
};
use crate::{store, transport};
use anyhow::{Context, Result};

/// Successors followed in one go (A handed to B, B already on to C, ...).
const CHAIN_MAX: usize = 8;

#[derive(Debug)]
pub enum Follow {
    /// No handoff: return as usual.
    Stay,
    /// Attach this instead.
    To(Device, Box<Session>),
    /// It handed off, but its successor was not found: why, the end of a sentence
    /// that starts "X handed off, but" ([`missing_notice`]).
    Missing(String),
}

/// What a viewer that stays is told: `label` handed off, but `why` (a [`Follow::Missing`]).
pub fn missing_notice(label: &str, why: &str) -> String {
    format!("{label} handed off, but {why}; staying here")
}
/// Why a successor on `device` is not followed: it is not one of this viewer's.
pub fn not_a_viewer_device(device: &str) -> String {
    format!(
        "its successor runs on {}, not a device here",
        crate::ui::safe_label(device)
    )
}
pub const LOOP: &str = "its successors lead back to it";

/// Where a viewer is once its attach of a session ended, from that device's listing.
#[derive(Debug)]
pub enum Return {
    /// No hand-off while attached: return as usual (whether it still runs, if known).
    Usual(Option<bool>),
    /// It handed off and moved this viewer in place onto this session (or on along a
    /// chain), which the viewer has now left on purpose: land there, attach nothing.
    Landed(Box<Session>),
    /// Moved in place onto a successor that has since ended: return as usual.
    Ended,
    /// Detached by the hand-off of `from` (the attached session, or the one it was
    /// moved onto) to a successor on another server: follow `value` from there.
    Follow { from: Box<Session>, value: String },
}

/// After an attach of `attached` ended, by `listing` (its device's sessions now): where
/// its viewer is. In-place hand-offs (`switched`) carried the viewer's tmux client along;
/// the first that did not (or none at all) tells whether it detached on its own.
pub fn after_return(listing: &[Session], attached: &Session) -> Return {
    let key = runtime_key(attached);
    let Some(now) = listing.iter().find(|s| runtime_key(s) == key) else {
        return Return::Usual(Some(false));
    };
    let Some(value) = follows(attached, now) else {
        return Return::Usual(Some(true));
    };
    let (mut cur, mut value) = (now, value.to_owned());
    let mut seen = vec![key];
    for _ in 0..CHAIN_MAX {
        if !cur.switched {
            return Return::Follow {
                from: Box::new(cur.clone()),
                value,
            };
        }
        let Some((_, next)) = parse_successor(&value) else {
            break;
        };
        if seen.iter().any(|k| k == next) {
            break;
        }
        let from = runtime_key(cur);
        let Some(found) = listing.iter().find(|s| takes_over(s, next, &from)) else {
            return Return::Ended;
        };
        seen.push(next.to_owned());
        match &found.successor {
            Some(v) => (cur, value) = (found, v.clone()),
            None => return Return::Landed(Box::new(found.clone())),
        }
    }
    Return::Ended
}

/// Device `d`'s sessions now, for [`after_return`] (None: not known).
pub fn listed(d: &Device) -> Option<Vec<Session>> {
    serde_json::from_value(transport::request(d, Operation::Sessions).ok()?).ok()
}

/// After an attach of `attached` on `d` returned: where its viewer goes now.
pub fn follow(d: &Device, attached: &Session) -> Follow {
    match listed(d).map(|l| after_return(&l, attached)) {
        Some(Return::Follow { from, value }) => resolve(d, &value, vec![runtime_key(&from)]),
        _ => Follow::Stay,
    }
}

/// The devices a successor's device id can name, from `from` (where the old session
/// runs): an enrolled device with that id first, then this one when the id is its own,
/// then `from` itself (a device enrolled under an older id, such as its name, where a
/// successor most often runs; the runtime key, not the id, picks the session).
fn candidates(from: &Device, id: &str, here: &str, devices: Vec<Device>) -> Vec<Device> {
    let names = |x: &Device| x.id == id || (x.target.is_none() && id == here);
    let mut out: Vec<Device> = std::iter::once(from.clone())
        .chain(devices)
        .filter(names)
        .chain(std::iter::once(from.clone()))
        .collect();
    out.sort_by_key(|x| x.id != id);
    let mut seen = std::collections::HashSet::new();
    out.retain(|x| seen.insert(x.id.clone()));
    out
}

/// Find the successor `value` names (its device listed now, matched by runtime key),
/// and past it any successor that one already handed to. `seen` holds the keys
/// already visited: a key seen again ends the walk.
pub fn resolve(from: &Device, value: &str, mut seen: Vec<String>) -> Follow {
    let here = this_device_id();
    let mut devices: Option<Vec<Device>> = None;
    let mut value = value.to_owned();
    let mut from = from.clone();
    let mut found: Option<(Device, Session)> = None;
    let mut missing = "its successor mark is unreadable".to_string();
    for _ in 0..CHAIN_MAX {
        let Some((id, key)) = parse_successor(&value) else {
            break;
        };
        if seen.iter().any(|k| k == key) {
            missing = LOOP.into();
            break;
        }
        // The session that named this successor (a successor must name it back).
        let predecessor = seen.last().cloned().unwrap_or_default();
        let devices = devices.get_or_insert_with(|| {
            store::devices().unwrap_or_else(|_| vec![store::local_device()])
        });
        let next = candidates(&from, id, &here, devices.clone())
            .into_iter()
            .find_map(|dev| {
                let list: Vec<Session> =
                    serde_json::from_value(transport::request(&dev, Operation::Sessions).ok()?)
                        .ok()?;
                let s = list
                    .into_iter()
                    .find(|s| takes_over(s, key, &predecessor))?;
                Some((dev, s))
            });
        let Some((dev, s)) = next else {
            missing = devices
                .iter()
                .find(|d| d.id == id)
                .map_or(id, |d| d.name.as_str())
                .to_string();
            missing = format!("its successor on {missing} was not found");
            break;
        };
        seen.push(key.to_owned());
        let onward = s.successor.clone();
        from = dev.clone();
        found = Some((dev, s));
        match onward {
            Some(v) => value = v,
            None => break,
        }
    }
    match found {
        Some((d, s)) => Follow::To(d, Box::new(s)),
        None => Follow::Missing(crate::ui::safe_label(&missing)),
    }
}

/// The name a successor takes from a Claude named `name`, set `by`, and whether a hook
/// gave it. `from`: the name that Claude was itself started with, as a successor. It
/// records that one as the user's, and with two words added while its predecessor ran.
fn carried(from: Option<&NameFrom>, name: String, by: NamedBy) -> Option<(String, bool)> {
    match by {
        NamedBy::Hook => Some((name, true)),
        NamedBy::User => {
            let hook = from.is_some_and(|f| f.hook && f.name == name);
            Some((name, hook))
        }
        NamedBy::Suffixed => from
            .filter(|f| f.suffixed(&name))
            .map(|f| (f.name.clone(), f.hook)),
    }
}

/// A `--replace` launch, checked before anything starts: the caller's own cx session
/// and the successor's device id as every device knows it.
pub struct Replacing {
    pub old: Session,
    device_id: String,
    name_from: Option<NameFrom>,
}
impl Replacing {
    pub fn begin(to: &Device) -> Result<Self> {
        let old = crate::agent_control::own_session()?;
        anyhow::ensure!(
            old.successor.is_none(),
            "this session has handed off already; its viewers are on its successor"
        );
        // Refused before anything starts; checked again before the viewers move.
        crate::agent_control::replace_safe(&old)?;
        let device_id = if to.target.is_none() {
            this_device_id()
        } else {
            let info = transport::request(to, Operation::Info)?;
            anyhow::ensure!(
                info["capabilities"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|c| c == CAPABILITY)),
                "{} needs a newer cx for --replace (`cx update --device {}`); nothing started",
                to.name,
                to.name
            );
            format!(
                "{}:{}",
                info["machine_id"].as_str().unwrap_or_default(),
                info["account"].as_str().unwrap_or_default()
            )
        };
        Ok(Self {
            old,
            device_id,
            name_from: None,
        })
    }
    /// The successor's name when none was given: the name set for the old session, by a
    /// person in cx or by a person or a hook in Claude itself (`claude --name`, `/rename`,
    /// `sessionTitle`; `nameSource` "user" or "hook" in Claude's record), so peers'
    /// messages to that name reach the successor. A name cx or the agent derived (its AI
    /// title) is the successor's own to derive. One set in Claude is marked as such on the
    /// successor (`name_from`), so it can still change there.
    pub fn name(&mut self) -> Option<String> {
        let valid = |name: &str| {
            let name = name.trim();
            crate::sessions::valid_session_name(name).then(|| name.to_owned())
        };
        if let Some(name) = crate::sessions::chosen_name(&self.old.id) {
            return valid(&name);
        }
        if self.old.provider != crate::model::CLAUDE.id {
            return None;
        }
        let (name, by) = crate::session_titles::claude_chosen_name(self.old.process.as_ref()?.pid)?;
        let (name, hook) = carried(self.old.name_from.as_ref(), name, by)?;
        let name = valid(&name)?;
        self.name_from = Some(NameFrom {
            session: self.old.id.clone(),
            name: name.clone(),
            hook,
        });
        Some(name)
    }
    /// Whether the old session is a named worker (started with `-n`, or a successor of
    /// one), as this device's record of it says: its successor is one too. Nothing else
    /// about the old session (its name) makes the successor named.
    pub fn named(&self) -> bool {
        crate::agent_control::named_worker(&crate::store::local_device().id, &self.old.id)
    }
    /// The new session `s` on `d` takes this one's place, in this order: it is made
    /// ready (its startup questions answered), this one is checked again at a safe point
    /// to be replaced (`agent_control::replace_safe`), it is marked as the successor, this
    /// session is marked and its viewers move, and only then is `first` typed into it.
    /// A successor that could not be marked is stopped (by the id just created), so
    /// nothing runs on beside this session; one that is not ready is left unprompted.
    /// Background work of this session's runs on in it: the outcome names it, and so does
    /// `first` when it is cx's own handoff prompt (`handoff`), never a caller's text.
    /// The outcome goes into the launch's JSON `out`.
    pub fn take_over(
        &self,
        d: &Device,
        s: &Session,
        first: Option<&str>,
        handoff: bool,
        yolo: bool,
        out: &mut serde_json::Value,
    ) {
        out["replaces"] = serde_json::json!(self.old.id);
        out["moved"] = serde_json::json!(false);
        out["prompted"] = serde_json::json!(false);
        match crate::agent_control::first_prompt(d, s, None, yolo) {
            Ok(answered) => out["answered"] = serde_json::json!(answered),
            Err(e) => {
                // Not ready: it must not run on beside this session, unmarked under its name.
                let why = match e.downcast_ref::<crate::agent_control::NotReady>() {
                    Some(n) => format!("{} did not report itself ready within {} s", n.id, n.secs),
                    None => format!("{e:#}"),
                };
                not_handed_off(out, &why, &s.id, stop(d, &s.id));
                return;
            }
        }
        let moved = crate::agent_control::replace_safe(&self.old).and_then(|running| {
            self.mark(d, s)?;
            self.hand_off(d, &s.id)?;
            Ok(running)
        });
        let running = match moved {
            Ok(running) => running,
            Err(e) => {
                not_handed_off(out, &format!("{e:#}"), &s.id, stop(d, &s.id));
                return;
            }
        };
        if let Some(what) = &running {
            out["background"] = serde_json::json!(what);
            eprintln!(
                "this session still runs {what}: start nothing new, wait for it, then `cx exit`"
            );
        }
        out["moved"] = serde_json::json!(true);
        eprintln!(
            "{}: viewers moved; this session keeps running until it exits (`cx exit`)",
            s.id
        );
        // Its workers go with it; a successor on another device starts its own.
        if d.target.is_none() {
            match crate::agent_control::pass_workers(&self.old, s) {
                Ok(n) => out["workers"] = serde_json::json!(n),
                Err(e) => eprintln!("your workers stay with this session: {e:#}"),
            }
        }
        if let Some(text) = first {
            let text = match &running {
                Some(what) if handoff => format!(
                    "{text} The session you replaced ({} on {}) still runs background work ({what}) \
                     and exits once it is done: do not redo it or edit its files meanwhile. It \
                     sends you each result, or where it is.",
                    self.old.id,
                    store::local_device().name
                ),
                _ => text.to_owned(),
            };
            // (Its log is on this device; a successor elsewhere cannot open it.)
            let transcript = (handoff && d.target.is_none())
                .then_some(self.old.conversation.as_deref())
                .flatten()
                .and_then(|c| crate::session_log::locate(&self.old.provider, c).ok())
                .map(|t| t.display().to_string());
            let text = crate::agent_control::with_transcript(&text, transcript.as_deref());
            match crate::agent_control::first_prompt(d, s, Some(&text), yolo) {
                Ok(_) => out["prompted"] = serde_json::json!(true),
                // Handed off already (`moved`): the viewers are on it; only the prompt is due.
                Err(e) => {
                    out["error"] = serde_json::json!(format!(
                        "handed off, but the first prompt was not submitted ({e:#}); send it with \
                         `cx send {}`",
                        s.id
                    ))
                }
            }
        }
    }
    /// Mark the new session as this one's successor (its generation, what it replaces).
    fn mark(&self, d: &Device, s: &Session) -> Result<()> {
        transport::request(
            d,
            Operation::SessionSucceeds {
                id: s.id.clone(),
                pid: s.pid,
                started: s.started.clone(),
                boot_id: s.boot_id.clone(),
                replaces: runtime_key(&self.old),
                generation: self.old.generation.unwrap_or(1).saturating_add(1),
                name_from: self.name_from.clone(),
            },
        )
        .map(|_| ())
    }
    /// Once the successor is ready: point the old session at it and move its viewers.
    fn hand_off(&self, d: &Device, id: &str) -> Result<()> {
        // Debug builds only: a failed hand-off, for tests/succession_pty.py.
        #[cfg(debug_assertions)]
        if std::env::var_os("CX_TEST_HANDOFF_FAIL").is_some() {
            anyhow::bail!("hand-off failed (CX_TEST_HANDOFF_FAIL)");
        }
        let s = crate::agent_control::find(d, id)?.context("the new session ended")?;
        let banner = format!(
            "↻ handed off → {}{}",
            s.name,
            crate::succession::mark(s.generation, false)
        );
        let to = s.terminal.as_ref().map(|t| t.session_id.clone());
        let switch = match (same_server(&self.old, &s), &to) {
            (true, Some(to)) => Some(crate::sessions::Switch {
                to,
                banner: &banner,
            }),
            _ => None,
        };
        crate::sessions::hand_off(
            &self.old,
            &successor_value(&self.device_id, &runtime_key(&s)),
            switch,
        )
    }
}

/// Whether `b` runs on the very tmux server `a` does (one machine, one boot, one server
/// instance): then a hand-off moves `a`'s viewers onto `b` in place.
fn same_server(a: &Session, b: &Session) -> bool {
    // Debug builds only: the cross-server path (viewers detach and follow), for
    // tests/succession_pty.py, whose devices all share one server.
    #[cfg(debug_assertions)]
    if std::env::var_os("CX_TEST_HANDOFF_DETACH").is_some() {
        return false;
    }
    match (&a.terminal, &b.terminal) {
        (Some(x), Some(y)) => {
            a.boot_id == b.boot_id
                && !a.external
                && !b.external
                && x.server_pid == y.server_pid
                && x.server_start == y.server_start
        }
        _ => false,
    }
}

/// The launch's JSON `out` when the successor `id` could not take over (`why`) and
/// was then stopped (`stop`'s outcome): `"moved": false`, `"stopped"` for machines,
/// and the `"error"` saying both.
fn not_handed_off(out: &mut serde_json::Value, why: &str, id: &str, stop: Result<()>) {
    let stopped = match &stop {
        Ok(()) => format!("{id} was stopped"),
        Err(e) => format!("{id} could not be stopped ({e:#})"),
    };
    out["moved"] = serde_json::json!(false);
    out["stopped"] = serde_json::json!(stop.is_ok());
    out["error"] = serde_json::json!(format!(
        "nothing handed off: {why}; {stopped}; the viewers stay here"
    ));
}

/// Stop the session `id` this launch just created on `d`, by that exact id.
fn stop(d: &Device, id: &str) -> Result<()> {
    let s = crate::agent_control::find(d, id)?.context("it ended")?;
    let (op, _) = crate::sessions::stop_operation(&s)?;
    transport::request(d, op)?;
    crate::agent_control::forget(&d.id, id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TerminalIdentity;

    fn session(n: &str) -> Session {
        serde_json::from_value(serde_json::json!({
            "id": format!("cx-{n}"), "name": n, "directory": "/", "provider": "shell",
            "host": "h", "account": "a", "pid": 1, "started": "1:2", "boot_id": "b",
            "external": false, "socket": "/s",
            "terminal": TerminalIdentity { server_pid: 7, server_start: "9".into(),
                session_id: format!("${n}"), created: "1".into() },
        }))
        .unwrap()
    }
    fn device(id: &str, target: Option<&str>) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            target: target.map(Into::into),
            account: "a".into(),
            host: "h".into(),
            status: "unknown".into(),
            observed_at: 0,
        }
    }

    #[test]
    fn a_successor_device_is_its_enrolled_id_first_then_this_device() {
        let local = device("local", None);
        let x = device("mx:a", Some("x"));
        let y = device("my:a", Some("y"));
        let all = vec![local.clone(), x.clone(), y.clone()];
        let ids = |v: Vec<Device>| v.into_iter().map(|d| d.id).collect::<Vec<_>>();
        // From a remote device to its own id: that device.
        assert_eq!(ids(candidates(&x, "mx:a", "mh:a", all.clone())), ["mx:a"]);
        // To another enrolled device (then, past it, the old session's own).
        assert_eq!(
            ids(candidates(&x, "my:a", "mh:a", all.clone())),
            ["my:a", "mx:a"]
        );
        // To this device's own id: the local one.
        assert_eq!(
            ids(candidates(&x, "mh:a", "mh:a", all.clone())),
            ["local", "mx:a"]
        );
        // Enrolled under this device's own id too (a loopback): that one, then local.
        let me = device("mh:a", Some("me"));
        assert_eq!(
            ids(candidates(&local, "mh:a", "mh:a", vec![local.clone(), me])),
            ["mh:a", "local"]
        );
        // An id no device is enrolled under (one enrolled by its name, say): the old
        // session's own device, where the runtime key still has to match.
        let legacy = device("laptop", Some("laptop"));
        assert_eq!(ids(candidates(&legacy, "mz:a", "mh:a", all)), ["laptop"]);
    }

    #[test]
    fn a_successor_that_could_not_take_over_reports_whether_it_was_stopped() {
        let mut out = serde_json::json!({"id": "cx-b", "moved": false});
        not_handed_off(&mut out, "not ready", "cx-b", Ok(()));
        assert_eq!(out["stopped"], true);
        assert_eq!(out["moved"], false);
        assert_eq!(out["id"], "cx-b");
        assert!(out["error"].as_str().unwrap().contains("cx-b was stopped"));
        not_handed_off(&mut out, "not ready", "cx-b", Err(anyhow::anyhow!("gone")));
        assert_eq!(out["stopped"], false);
        assert!(out["error"]
            .as_str()
            .unwrap()
            .contains("could not be stopped (gone)"));
    }

    /// A viewer moved in place along switched hand-offs is on the last of them: leaving
    /// it lands there. A hand-off that detached it is followed; an ended one returns.
    #[test]
    fn a_return_after_in_place_hand_offs_lands_where_the_viewer_was() {
        let a = session("1");
        let mut b = session("2");
        let mut c = session("3");
        let mut a2 = a.clone();
        let link = |from: &mut Session, to: &mut Session, switched: bool| {
            from.successor = Some(successor_value("m:a", &runtime_key(to)));
            from.switched = switched;
            to.replaces = Some(runtime_key(from));
        };
        link(&mut a2, &mut b, true);
        // No hand-off: as usual; gone: ended.
        assert!(matches!(
            after_return(std::slice::from_ref(&a), &a),
            Return::Usual(Some(true))
        ));
        assert!(matches!(after_return(&[], &a), Return::Usual(Some(false))));
        // Switched to B, then left B: land on B, never re-attach it.
        let got = after_return(&[a2.clone(), b.clone()], &a);
        assert!(matches!(&got, Return::Landed(s) if s.id == b.id), "{got:?}");
        // B ended since: return as usual.
        assert!(matches!(after_return(&[a2.clone()], &a), Return::Ended));
        // Detached (another server): follow from A.
        let mut a3 = a2.clone();
        a3.switched = false;
        let got = after_return(&[a3, b.clone()], &a);
        assert!(
            matches!(&got, Return::Follow { from, .. } if from.id == a.id),
            "{got:?}"
        );
        // On along a chain: A switched to B, B detached to C on another server.
        let mut b2 = b.clone();
        link(&mut b2, &mut c, false);
        let got = after_return(&[a2.clone(), b2.clone(), c.clone()], &a);
        assert!(
            matches!(&got, Return::Follow { from, .. } if from.id == b.id),
            "{got:?}"
        );
        // ... or switched to C as well: land on C.
        b2.switched = true;
        let got = after_return(&[a2.clone(), b2, c.clone()], &a);
        assert!(matches!(&got, Return::Landed(s) if s.id == c.id), "{got:?}");
        // Attached after the hand-off (to watch it): as usual.
        assert!(matches!(
            after_return(&[a2.clone(), b], &a2),
            Return::Usual(Some(true))
        ));
    }

    #[test]
    fn a_hooks_name_stays_the_hooks_down_a_chain_until_someone_changes_it() {
        let from = |hook| NameFrom {
            session: "cx-1".into(),
            name: "drone-wiring".into(),
            hook,
        };
        let got =
            |from: Option<NameFrom>, name: &str, by| carried(from.as_ref(), name.to_owned(), by);
        let is = |name: &str, hook| Some((name.to_owned(), hook));
        use NamedBy::*;
        assert_eq!(got(None, "drone-wiring", Hook), is("drone-wiring", true));
        assert_eq!(got(None, "drone-wiring", User), is("drone-wiring", false));
        for hook in [true, false] {
            let f = || Some(from(hook));
            assert_eq!(got(f(), "drone-wiring", User), is("drone-wiring", hook));
            assert_eq!(got(f(), "typed-by-hand", User), is("typed-by-hand", false));
            assert_eq!(
                got(f(), "drone-wiring-soft-gem", Suffixed),
                is("drone-wiring", hook)
            );
            assert_eq!(got(f(), "boat-tests-soft-gem", Suffixed), None);
        }
        assert_eq!(got(None, "drone-wiring-soft-gem", Suffixed), None);
    }

    #[test]
    fn a_successor_never_resolves_to_a_key_already_visited() {
        let a = session("1");
        let value = successor_value("nowhere:a", &runtime_key(&a));
        match resolve(&device("local", None), &value, vec![runtime_key(&a)]) {
            Follow::Missing(what) => assert_eq!(
                missing_notice("orch", &what),
                "orch handed off, but its successors lead back to it; staying here"
            ),
            other => panic!("{other:?}"),
        }
    }
}
