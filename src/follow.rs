//! Following a replacing handoff (`succession`): where a viewer goes when the session it
//! attached handed off, and the `--replace` launch's own steps.
use crate::model::{Device, Operation, Session};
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

/// After an attach of `attached` on `d` returned: where its viewer goes now.
pub fn follow(d: &Device, attached: &Session) -> Follow {
    match successor_of(d, attached).0 {
        Some(value) => resolve(d, &value, vec![runtime_key(attached)]),
        None => Follow::Stay,
    }
}

/// After an attach of `attached` on `d` returned, from one lookup on `d`: the successor
/// it handed off to meanwhile (its `@cx_successor`, for [`resolve`]), and whether it
/// still runs (None: not known, the lookup failed).
pub fn successor_of(d: &Device, attached: &Session) -> (Option<String>, Option<bool>) {
    if attached.external {
        return (None, None);
    }
    let Ok(now) = crate::agent_control::find(d, &attached.id) else {
        return (None, None);
    };
    let Some(now) = now.filter(|n| runtime_key(n) == runtime_key(attached)) else {
        return (None, Some(false));
    };
    (follows(attached, &now).map(str::to_owned), Some(true))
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

/// A `--replace` launch, checked before anything starts: the caller's own cx session
/// and the successor's device id as every device knows it.
pub struct Replacing {
    pub old: Session,
    device_id: String,
}
impl Replacing {
    pub fn begin(to: &Device) -> Result<Self> {
        let old = crate::agent_control::own_session()?;
        anyhow::ensure!(
            old.successor.is_none(),
            "this session has handed off already; its viewers are on its successor"
        );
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
        Ok(Self { old, device_id })
    }
    /// The successor's name when none was given: the name the user gave the old
    /// session, if any (a name cx or the agent derived is the successor's own to derive).
    pub fn name(&self) -> Option<String> {
        let name = crate::sessions::chosen_name(&self.old.id)?;
        let name = name.trim();
        crate::sessions::valid_session_name(name).then(|| name.to_owned())
    }
    /// The new session `s` on `d` takes this one's place, in this order: it is made
    /// ready (its startup questions answered), it is marked as the successor, this
    /// session is marked and its viewers move, and only then is `first` typed into it.
    /// A successor that could not be marked is stopped (by the id just created), so
    /// nothing runs on beside this session; one that is not ready is left unprompted.
    /// The outcome goes into the launch's JSON `out`.
    pub fn take_over(
        &self,
        d: &Device,
        s: &Session,
        first: Option<&str>,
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
                out["error"] = serde_json::json!(format!(
                    "nothing handed off: {why}; {}; the viewers stay here",
                    stopped(d, &s.id)
                ));
                return;
            }
        }
        if let Err(e) = self.mark(d, s).and_then(|()| self.hand_off(d, &s.id)) {
            out["error"] = serde_json::json!(format!(
                "nothing handed off: {e:#}; {}; the viewers stay here",
                stopped(d, &s.id)
            ));
            return;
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
            match crate::agent_control::first_prompt(d, s, Some(text), yolo) {
                Ok(_) => out["prompted"] = serde_json::json!(true),
                // Handed off already (`moved`): the viewers are on it; only the prompt is due.
                Err(e) => {
                    out["error"] = serde_json::json!(format!(
                        "handed off, but the first prompt was not typed ({e:#}); send it with \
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
        crate::sessions::hand_off(
            &self.old,
            &successor_value(&self.device_id, &runtime_key(&s)),
        )
    }
}

/// Stop the successor `id` that could not take over, and say how that went.
fn stopped(d: &Device, id: &str) -> String {
    match stop(d, id) {
        Ok(()) => format!("{id} was stopped"),
        Err(why) => format!("{id} could not be stopped ({why:#})"),
    }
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
