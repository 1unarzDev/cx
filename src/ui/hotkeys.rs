//! Device letters (docs/design/concept-mission.md section 6).
//!
//! One namespace per device screen, by priority: its action keys (`c x a o s` start
//! agents and a shell, `n` the New card, `f` files, `e` links, `r` renames, `h j k l`
//! move) are never device letters;
//! each device then takes the first free letter of its name, letter by letter (else
//! the first free letter of the alphabet; `g` last, so `gg` stays the picker's first
//! row); sessions get the letters left (`mission::slots`). The same letters open a
//! device from the picker and from every device's screen. A device keeps its letter
//! for as long as it stays in the list, so refreshes and new devices never move an
//! existing letter.
use std::collections::BTreeMap;

/// A device screen's action keys: never device letters.
pub(super) fn never(c: char) -> bool {
    matches!(c, 'e' | 'n' | 's' | 'f' | 'r' | 'h' | 'j' | 'k' | 'l')
        || crate::model::is_agent_key(c)
}
/// Given out last: `gg` is the picker's first row while no device holds it.
const LATE: char = 'g';

/// Assign letters to `devices` (id, name), keeping every letter in `previous` whose device
/// is still listed. Devices past the 13 assignable letters get none.
pub(super) fn assign(
    devices: &[(&str, &str)],
    previous: &BTreeMap<String, char>,
) -> BTreeMap<String, char> {
    let mut out = BTreeMap::new();
    let mut taken: Vec<char> = Vec::new();
    for (id, _) in devices {
        if let Some(&c) = previous.get(*id) {
            if !taken.contains(&c) && !never(c) {
                out.insert(id.to_string(), c);
                taken.push(c);
            }
        }
    }
    let early = |c: char| c.is_ascii_lowercase() && !never(c) && c != LATE;
    for (id, name) in devices {
        if out.contains_key(*id) {
            continue;
        }
        let free = |c: &char, taken: &[char]| !taken.contains(c);
        // The name, letter by letter; then any early letter; then `g`.
        let pick = name
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .find(|c| early(*c) && free(c, &taken))
            .or_else(|| ('a'..='z').find(|c| early(*c) && free(c, &taken)))
            .or_else(|| Some(LATE).filter(|c| free(c, &taken)));
        if let Some(c) = pick {
            out.insert(id.to_string(), c);
            taken.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(names: &[&str]) -> BTreeMap<String, char> {
        let list: Vec<(&str, &str)> = names.iter().map(|n| (*n, *n)).collect();
        assign(&list, &BTreeMap::new())
    }

    #[test]
    fn each_device_takes_the_first_free_letter_of_its_name() {
        // A typical fleet: `c` is claude and `r` renames, so concerto takes the
        // alphabet's first free letter.
        let m = run(&[
            "ironbridge",
            "thistledown",
            "bramble-arm-node",
            "concerto",
            "bramble-gpu-node",
        ]);
        assert_eq!(
            (m["ironbridge"], m["thistledown"], m["bramble-arm-node"]),
            ('i', 't', 'b')
        );
        assert_eq!((m["concerto"], m["bramble-gpu-node"]), ('d', 'm'));
        // `l` moves, `a` is Antigravity's: laptop-guest is `p`.
        assert_eq!(run(&["laptop-guest"])["laptop-guest"], 'p');
        // A name of action keys only: the first free letter of the alphabet.
        assert_eq!(run(&["eco"])["eco"], 'b');
    }

    /// Two devices never share a letter, so an address reads without colour.
    #[test]
    fn device_letters_stay_unique_without_color() {
        let m = run(&["laptop", "lab-arm", "lab-arm-2", "field-rover"]);
        let mut letters: Vec<char> = m.values().copied().collect();
        letters.sort();
        letters.dedup();
        assert_eq!(letters.len(), 4, "{m:?}");
    }

    #[test]
    fn letters_stay_stable_when_devices_come_and_go() {
        // (`s` starts a shell: isaac's letters are all taken, so the alphabet's first.)
        let first = run(&["ironbridge", "isaac"]);
        assert_eq!((first["ironbridge"], first["isaac"]), ('i', 'b'));
        // A new device listed first never takes an existing letter.
        let list = [
            ("ivy", "ivy"),
            ("ironbridge", "ironbridge"),
            ("isaac", "isaac"),
        ];
        let next = assign(&list, &first);
        assert_eq!((next["ironbridge"], next["isaac"]), ('i', 'b'));
        assert_eq!(next["ivy"], 'v');
        // A removed device frees its letter; the rest keep theirs.
        let gone = assign(&[("isaac", "isaac")], &next);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone["isaac"], 'b');
        // A letter now reserved is never kept from before (`f` and `h` were device
        // letters before they became files and motion on every device screen).
        let old = BTreeMap::from([("forge".to_string(), 'f'), ("hal".to_string(), 'h')]);
        let now = assign(&[("forge", "forge"), ("hal", "hal")], &old);
        assert_eq!((now["forge"], now["hal"]), ('b', 'd'));
    }

    /// `s` became the shell key (it was a session slot, and a device letter): a device
    /// that held it takes a new letter once, then keeps that one; the others keep theirs.
    #[test]
    fn a_device_that_held_s_takes_one_new_letter_and_keeps_it() {
        let list = [("sam", "sam"), ("tern", "tern")];
        let old = BTreeMap::from([("sam".to_string(), 's'), ("tern".to_string(), 't')]);
        let now = assign(&list, &old);
        assert_eq!((now["sam"], now["tern"]), ('m', 't'));
        assert!(now.values().all(|c| !never(*c)), "{now:?}");
        let later = assign(&list, &now);
        assert_eq!(later, now, "the new letter is stable");
        // A new device listed first never takes it.
        let more = assign(&[("mo", "mo"), ("sam", "sam"), ("tern", "tern")], &now);
        assert_eq!((more["sam"], more["tern"]), ('m', 't'));
        assert_ne!(more["mo"], 'm');
    }

    #[test]
    fn g_only_last_and_never_an_action_key() {
        let names: Vec<String> = (0..26)
            .map(|i| format!("{}x", (b'a' + i) as char))
            .collect();
        let list: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), n.as_str())).collect();
        let m = assign(&list[..12], &BTreeMap::new());
        assert!(m.values().all(|c| !"ecxaonsfrhjklg".contains(*c)), "{m:?}");
        assert_eq!(assign(&list[..13], &BTreeMap::new())["mx"], 'g', "g last");
        for n in 1..=25 {
            let m = assign(&list[..n], &BTreeMap::new());
            assert!(m.values().all(|c| !never(*c)), "{n}: {m:?}");
            assert_eq!(m.len(), n.min(13), "13 assignable letters");
            let mut seen: Vec<char> = m.values().copied().collect();
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), m.len(), "letters are unique");
        }
    }
}
