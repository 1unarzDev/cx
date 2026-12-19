//! Replacing handoffs (`cx <agent> --detach --replace`): a new session takes the place
//! of the caller's own. The successor carries `@cx_replaces` (the old runtime key) and
//! its generation; once it is ready the old session gets `@cx_successor` and every
//! client of exactly that session is detached. A cx viewer whose attach returns that way
//! follows to the successor, on whichever device it runs. cx never stops the old
//! session: it may watch on, out of sight, and ends itself (`cx exit`). The values and
//! the follow rule live here; `follow` does the lookups.
use crate::model::Session;

/// Helper capability: `Operation::SessionSucceeds` and the listing's fields.
pub const CAPABILITY: &str = "succession-v1";
pub const SUCCESSOR: &str = "@cx_successor";
pub const REPLACES: &str = "@cx_replaces";
pub const GENERATION: &str = "@cx_generation";
/// How the hand-off moved its viewers: `switch` (in place, [`Session::switched`]).
pub const HANDOFF: &str = "@cx_handoff";
/// The four (the values cx writes hold no tab), then ':' and the session's name, in
/// one read (see [`split_named`]).
pub const NAMED_FORMAT: &str =
    "#{@cx_successor}\t#{@cx_replaces}\t#{@cx_generation}\t#{@cx_handoff}:#{session_name}";
const KEY_MAX: usize = 1024;
const DEVICE_MAX: usize = 256;

/// A session's runtime identity as one string: its terminal generation, boot and
/// container scope (never a label, a folder or a position).
pub fn runtime_key(s: &Session) -> String {
    if let Some(t) = &s.terminal {
        return serde_json::to_string(&(
            t,
            &s.boot_id,
            s.container
                .as_ref()
                .map(|c| (&c.engine, &c.id, &c.started_at, &c.user)),
        ))
        .unwrap_or_default();
    }
    serde_json::to_string(&(
        &s.id,
        &s.socket,
        s.pid,
        &s.started,
        &s.boot_id,
        s.container
            .as_ref()
            .map(|c| (&c.engine, &c.id, &c.started_at, &c.user)),
    ))
    .unwrap_or_default()
}

/// A value as cx writes it: bounded and printable, else nothing.
fn clean(v: &str, max: usize) -> Option<&str> {
    let v = v.trim();
    (!v.is_empty() && v.len() <= max && !v.chars().any(char::is_control)).then_some(v)
}
pub fn valid_key(key: &str) -> bool {
    clean(key, KEY_MAX).is_some()
}

/// `@cx_successor`'s value: the successor's device, as every device enrolls it
/// (`machine id:account`), then its runtime key.
pub fn successor_value(device: &str, key: &str) -> String {
    format!("{device}/{key}")
}
/// `(device, runtime key)` of a successor value; None when malformed.
pub fn parse_successor(v: &str) -> Option<(&str, &str)> {
    let (device, key) = v.split_once('/')?;
    Some((clean(device, DEVICE_MAX)?, clean(key, KEY_MAX)?))
}

/// The three options as read through [`NAMED_FORMAT`]: (successor, replaces, generation).
/// Anything malformed reads as unset.
/// Whether the options read through [`NAMED_FORMAT`] say the viewers were switched in
/// place (the fourth, `@cx_handoff`), for a session that handed off.
pub fn parse_switched(raw: &str) -> bool {
    parse_options(raw).0.is_some() && raw.split('\t').nth(3).is_some_and(|v| v.trim() == "switch")
}
pub fn parse_options(raw: &str) -> (Option<String>, Option<String>, Option<u32>) {
    let mut f = raw.split('\t');
    let successor = f
        .next()
        .filter(|v| parse_successor(v).is_some())
        .map(|v| v.trim().to_owned());
    let replaces = f.next().and_then(|v| clean(v, KEY_MAX)).map(str::to_owned);
    let generation = f
        .next()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|g| (2..=10_000).contains(g));
    (successor, replaces, generation)
}

/// This device as other devices enroll it: `machine id:account`, the id Info's
/// `machine_id` and `account` make.
pub fn this_device_id() -> String {
    let machine = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
    format!(
        "{}:{}",
        machine.trim(),
        crate::store::local_device().account
    )
}

/// The follow rule: a viewer follows only when the session it attached had not handed
/// off yet when it attached, and has now. Attaching a handed-off session on purpose
/// (to watch it) returns as usual, and a chain cannot loop: each step attaches a
/// session that had not handed off.
pub fn follows<'a>(attached: &Session, now: &'a Session) -> Option<&'a str> {
    if attached.successor.is_some() || runtime_key(attached) != runtime_key(now) {
        return None;
    }
    now.successor.as_deref()
}

/// Whether `s` is the successor a handed-off session named: it has the runtime `key`
/// the mark names, and it names that session (`predecessor`, its runtime key) as the
/// one it replaces. Both ends must agree.
pub fn takes_over(s: &Session, key: &str, predecessor: &str) -> bool {
    runtime_key(s) == key && s.replaces.as_deref() == Some(predecessor)
}

/// A [`NAMED_FORMAT`] read: (the options, the session name). tmux session names never
/// hold ':' (an option may), so the name is what follows the last one.
pub fn split_named(read: &str) -> (&str, &str) {
    read.rsplit_once(':').unwrap_or(("", read))
}

/// A successor's mark after its (inherited) name: ` ²`, ` ³`, ... (` #2` in ASCII).
pub fn mark(generation: Option<u32>, ascii: bool) -> String {
    let Some(g) = generation.filter(|g| *g >= 2) else {
        return String::new();
    };
    let g = g.min(99);
    if ascii {
        return format!(" #{g}");
    }
    const SUP: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    let digits: String = g
        .to_string()
        .bytes()
        .map(|b| SUP[usize::from(b - b'0')])
        .collect();
    format!(" {digits}")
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

    #[test]
    fn options_read_back_and_bad_values_read_as_unset() {
        let key = runtime_key(&session("1"));
        let raw = format!("m:a/{key}\t{key}\t3");
        let (successor, replaces, generation) = parse_options(&raw);
        assert_eq!(successor.as_deref(), Some(format!("m:a/{key}").as_str()));
        assert_eq!(
            parse_successor(successor.as_deref().unwrap()),
            Some(("m:a", key.as_str()))
        );
        assert_eq!(replaces.as_deref(), Some(key.as_str()));
        assert_eq!(generation, Some(3));
        // Unset options (tmux expands them empty), no device, control bytes, generation 1.
        assert_eq!(parse_options("\t\t"), (None, None, None));
        assert_eq!(parse_options(""), (None, None, None));
        assert_eq!(parse_options(&format!("{key}\t\t1")).0, None);
        assert_eq!(parse_options("/k\t\t").0, None);
        assert_eq!(parse_options("m:a/k\u{1b}]x\t\u{7}\tx"), (None, None, None));
        assert_eq!(
            parse_options(&format!("m:a/{}\t\t", "k".repeat(2000))).0,
            None
        );
        // A runtime key may hold slashes (a socket path): the device ends at the first.
        assert_eq!(
            parse_successor("m:a/[\"/run/s\"]"),
            Some(("m:a", "[\"/run/s\"]"))
        );
    }

    #[test]
    fn the_name_and_options_come_from_one_read() {
        assert!(NAMED_FORMAT.ends_with(":#{session_name}"));
        let key = runtime_key(&session("1"));
        let read = format!("m:a/{key}\t\t2:cx-ab\tc");
        let (options, name) = split_named(&read);
        assert_eq!(name, "cx-ab\tc");
        assert_eq!(parse_options(options).2, Some(2));
        assert_eq!(parse_options(options).0, Some(format!("m:a/{key}")));
        assert_eq!(split_named("\t\t:orch"), ("\t\t", "orch"));
        // Switched in place: only with a successor.
        assert!(parse_switched(&format!("m:a/{key}\t\t2\tswitch")));
        assert!(!parse_switched(&format!("m:a/{key}\t\t2\t")));
        assert!(!parse_switched("\t\t\tswitch"));
    }

    #[test]
    fn a_viewer_follows_only_a_handoff_made_while_it_was_attached() {
        let attached = session("1");
        let mut now = attached.clone();
        assert_eq!(
            follows(&attached, &now),
            None,
            "no handoff: return as usual"
        );
        now.successor = Some("m:a/k".into());
        assert_eq!(follows(&attached, &now), Some("m:a/k"));
        // Attached after it had handed off (to watch it): no bounce.
        assert_eq!(follows(&now, &now), None);
        // Another terminal under the same id is not the one attached.
        let mut other = session("2");
        other.id = attached.id.clone();
        other.successor = Some("m:a/k".into());
        assert_eq!(follows(&attached, &other), None);
    }

    #[test]
    fn a_successor_is_followed_only_when_it_names_its_predecessor() {
        let a = session("1");
        let mut b = session("2");
        let (ka, kb) = (runtime_key(&a), runtime_key(&b));
        assert!(!takes_over(&b, &kb, &ka), "B does not say it replaces A");
        b.replaces = Some(runtime_key(&session("3")));
        assert!(!takes_over(&b, &kb, &ka), "B replaces another");
        b.replaces = Some(ka.clone());
        assert!(takes_over(&b, &kb, &ka));
        assert!(!takes_over(&a, &kb, &ka), "not the runtime the mark names");
    }

    #[test]
    fn the_generation_mark_is_small_and_capped() {
        assert_eq!(mark(None, false), "");
        assert_eq!(mark(Some(1), false), "");
        assert_eq!(mark(Some(2), false), " ²");
        assert_eq!(mark(Some(13), false), " ¹³");
        assert_eq!(mark(Some(500), false), " ⁹⁹");
        assert_eq!(mark(Some(3), true), " #3");
    }
}
