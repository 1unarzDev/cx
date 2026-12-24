//! What cx itself typed into a session (`cx send`, `cx resume`, `cx answer`, `cx restore
//! --prepare`). Claude logs it like the words of a person at that keyboard, so a reader of
//! the log that names the speaker (`self_clear::after`) asks here first. Kept on the
//! session's own device, whichever device sent it, as fingerprints: never the text.
use crate::store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const STATE: &str = "typed-by-cx.json";
const LIMIT: usize = 1024 * 1024;
const LOCK: &str = "typed-by-cx.lock";
/// Kept per session, and sessions kept (the longest unused go first).
const KEEP: usize = 64;
const SESSIONS: usize = 128;
/// Keys pressed for one dialog count as one entry while they follow each other this closely.
const TOGETHER: u64 = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Typed {
    /// When its last keys were about to go in.
    pub at: u64,
    /// The text's `fingerprint`; None for keys (an answer to a dialog).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}
type All = BTreeMap<String, Vec<Typed>>;

/// What a text is known by, however Claude wraps it in its log: without white space,
/// control characters and the tags it puts around a paste.
pub fn fingerprint(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut plain = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("pasted_content") {
        let tag = rest[..at]
            .strip_suffix("</")
            .or_else(|| rest[..at].strip_suffix('<'))
            .zip(rest[at..].find('>'));
        let end = at + "pasted_content".len();
        match tag {
            Some((before, close)) => {
                plain += before;
                rest = &rest[at + close + 1..];
            }
            None => {
                plain += &rest[..end];
                rest = &rest[end..];
            }
        }
    }
    plain += rest;
    let plain: String = crate::session_log::printable(&plain)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    format!("{:x}", Sha256::digest(plain.as_bytes()))
}

/// The entry for one input of cx's: `sent` as its sender gave it (a `fingerprint`, or empty
/// for keys). A sender from before `sent` marks a prompt's last keys only with `typing`:
/// then these keys (`hex`) are the text, unless it took several inputs (over 4 KiB), which
/// goes unmarked. None for keys that say nothing to the agent.
pub fn entry(sent: Option<&str>, typing: bool, hex: &str) -> Option<Option<String>> {
    match sent {
        Some("") => return Some(None),
        Some(print) => return Some(Some(print.to_owned())),
        None if !typing => return None,
        None => {}
    }
    let bytes: Option<Vec<u8>> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok())
        .collect();
    let text = String::from_utf8(bytes?).ok()?;
    let text = text.replace("\x1b[200~", "").replace("\x1b[201~", "");
    (!text.trim().is_empty() && !crate::session_log::own_command(&text))
        .then(|| Some(fingerprint(&text)))
}

/// Note that cx typed `text` (`entry`) into session `id`, from `at` on (taken before its keys
/// went in, so it is never later than what the agent logs of them).
pub fn record(id: &str, text: Option<String>, at: u64) -> Result<()> {
    let dir = store::ensure()?;
    let _lock = store::private_lock(&dir, LOCK, true)?;
    // (Unreadable: begun anew. It only tells speakers apart for a while.)
    let mut all: All = store::read_state(STATE, LIMIT as u64)
        .unwrap_or_default()
        .unwrap_or_default();
    add(&mut all, id, text, at);
    store::write_state_quick(STATE, &all, LIMIT).context("cannot note what cx typed")
}
fn add(all: &mut All, id: &str, text: Option<String>, at: u64) {
    let list = all.entry(id.to_owned()).or_default();
    match list.last_mut() {
        Some(last) if text.is_none() && last.text.is_none() && at <= last.at + TOGETHER => {
            last.at = at
        }
        _ => list.push(Typed { at, text }),
    }
    let over = list.len().saturating_sub(KEEP);
    list.drain(..over);
    while all.len() > SESSIONS {
        let oldest = all
            .iter()
            .min_by_key(|(_, l)| l.last().map_or(0, |t| t.at))
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => all.remove(&k),
            None => break,
        };
    }
}

/// What cx typed into session `id` since `from`, oldest first.
pub fn since(id: &str, from: u64) -> Vec<Typed> {
    store::read_state::<All>(STATE, LIMIT as u64)
        .ok()
        .flatten()
        .and_then(|mut all| all.remove(id))
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.at >= from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_known_however_it_was_wrapped() {
        let sent = "Fix the parser.\nThen run\tthe tests.";
        let same = fingerprint(sent);
        for logged in [
            "Fix the parser. Then run the tests.",
            "\n\n<pasted_content id=\"158d\">\nFix the parser.\nThen run the tests.\n</pasted_content id=\"158d\">\n",
        ] {
            assert_eq!(fingerprint(logged), same, "{logged}");
        }
        for other in [
            "Fix the parser. Then run the test.",
            "",
            "pasted_content",
            "<pasted_content",
        ] {
            assert_ne!(fingerprint(other), same, "{other}");
        }
        // The word itself is text, not a tag.
        assert_ne!(fingerprint("a pasted_content b"), fingerprint("a b"));
    }

    #[test]
    fn an_older_senders_prompt_is_known_by_its_keys() {
        let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        let known = |s: &str| entry(None, true, &hex(s));
        let print = Some(Some(fingerprint("go on")));
        assert_eq!(known("go on"), print);
        assert_eq!(known("\x1b[200~go on\x1b[201~"), print);
        // Only the end of a long paste, Enter, or cx's own command: nothing to tell apart.
        for nothing in ["\x1b[201~", "\r", "/clear", "/compact keep the api"] {
            assert_eq!(known(nothing), None, "{nothing:?}");
        }
        // A person's keys in cx's own view carry neither mark.
        assert_eq!(entry(None, false, &hex("go on")), None);
        assert_eq!(entry(Some(""), false, "0d"), Some(None));
        assert_eq!(entry(Some("ab"), true, "0d"), Some(Some("ab".into())));
        assert_eq!(entry(None, true, "ff"), None);
    }

    #[test]
    fn entries_are_kept_per_session_and_bounded() {
        store::isolate_test_state();
        record("cx-1", Some("a".into()), crate::transport::now()).unwrap();
        record("cx-2", None, crate::transport::now()).unwrap();
        assert_eq!(since("cx-1", 0).len(), 1);
        assert_eq!(since("cx-1", u64::MAX), []);
        assert_eq!(since("cx-3", 0), []);
        let text = std::fs::read_to_string(store::state_dir().join(STATE)).unwrap();
        assert!(!text.contains("null"), "{text}");
        let mut all = All::new();
        // One dialog's keys are one entry, with the time of the last; a later one is its own.
        for at in [10, 15, 24, 60] {
            add(&mut all, "k", None, at);
        }
        assert_eq!(all["k"].iter().map(|t| t.at).collect::<Vec<_>>(), [24, 60]);
        for i in 0..KEEP as u64 + 5 {
            add(&mut all, "k", Some("x".into()), 100 + i);
        }
        assert_eq!(all["k"].len(), KEEP);
        for i in 0..SESSIONS as u64 {
            add(&mut all, &format!("s{i}"), None, 1000 + i);
        }
        assert_eq!(all.len(), SESSIONS);
        assert!(!all.contains_key("k"));
    }
}
