//! Whether two addresses are one device, by the SSH host keys kept for them.
//!
//! What a device says of itself proves nothing. A second login that asks for another device's
//! key proves nothing either: a device can pass that one login on to the other. What counts is
//! the key ssh keeps for the address cx logged in to, because every login there had to show it.
use crate::{network::bounded_output, store, transport};
use anyhow::{Context, Result};
use std::{path::Path, time::Duration};

/// (The disk or the user's own `Match exec` can be slow.)
const LIMIT: Duration = Duration::from_secs(10);

/// The host keys ssh keeps for an address, as `type base64`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    pub keys: Vec<String>,
    /// ssh lets nothing pass there that shows another key, unless the user says yes to it or
    /// has it kept too (`StrictHostKeyChecking accept-new`).
    pub checked: bool,
}

/// The keys kept for a target the way cx logs in to it: cx's own pin where it has one, else
/// the user's known_hosts, under the name their ssh config gives it.
pub(crate) fn kept(target: &str) -> Result<Kept> {
    let login = store::ssh_mode(target, store::SshMode::Direct)?;
    let args = login
        .get_args()
        .map(|a| a.to_str().context("an SSH option is not plain text"))
        .collect::<Result<Vec<_>>>()?;
    look_up(&args)
}

/// Whether the device cx just logged in to at `new` is the one it has at `old`: each key kept
/// for the new address is one kept for the old.
pub(crate) fn same_device(new: &str, old: &str) -> Result<bool> {
    let shown = kept(new)?;
    Ok(shown.checked && covers(&of_record(old)?, &shown.keys))
}

/// The keys known to be a listed device's. cx's own pin is one key; the others the user's
/// known_hosts has beside that very key are the device's too.
fn of_record(target: &str) -> Result<Vec<String>> {
    let kept = kept(target)?.keys;
    if crate::peer_ssh::options(target)?.is_some() && transport::valid_target(target) {
        let yours = look_up(&[target])?.keys;
        if kept.iter().all(|k| yours.contains(k)) {
            return Ok(yours);
        }
    }
    Ok(kept)
}

/// All of `shown` are among `known`, which has one key of a type: with two, one of them is
/// what another device showed at that address once.
fn covers(known: &[String], shown: &[String]) -> bool {
    let kind = |k: &String| k.split(' ').next().map(str::to_owned);
    let mut kinds: Vec<_> = known.iter().map(kind).collect();
    kinds.sort();
    let one_each = kinds.windows(2).all(|w| w[0] != w[1]);
    one_each && !shown.is_empty() && shown.iter().all(|k| known.contains(k))
}

/// The keys ssh would check a login with these arguments against. Contacts nothing.
fn look_up(login: &[&str]) -> Result<Kept> {
    let mut args = vec!["-G"];
    args.extend(login);
    let (ok, settings) = bounded_output("ssh", &args, LIMIT).context("your SSH settings")?;
    anyhow::ensure!(ok, "ssh does not read your SSH settings");
    let field = |name: &str| {
        let mut lines = settings.lines();
        lines.find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
    };
    let host = field("hostname").context("SSH did not resolve a hostname")?;
    let name = match (field("hostkeyalias"), field("port").unwrap_or("22")) {
        (Some(alias), _) => alias.to_owned(),
        (None, "22") => host.to_owned(),
        (None, port) => format!("[{host}]:{port}"),
    };
    let off = |name: &str| matches!(field(name), None | Some("no" | "false" | "none" | "ask"));
    let mut kept = Kept {
        checked: !matches!(
            field("stricthostkeychecking"),
            None | Some("no" | "false" | "off")
        ) && off("knownhostscommand")
            && off("verifyhostkeydns")
            && off("nohostauthenticationforlocalhost"),
        ..Kept::default()
    };
    let files = ["userknownhostsfile", "globalknownhostsfile"];
    for file in files.iter().filter_map(|f| field(f)) {
        for file in file.split(' ').filter(|f| !f.is_empty() && *f != "none") {
            // (Part of a name with a space in it: that file can't be read from here.)
            kept.checked &= file.starts_with('/');
            if !Path::new(file).is_file() {
                continue;
            }
            // (It fails when it has no key for the name.)
            let (_, lines) = bounded_output("ssh-keygen", &["-F", &name, "-f", file], LIMIT)
                .with_context(|| format!("the host keys in {file}"))?;
            kept.add(&lines);
        }
    }
    Ok(kept)
}

impl Kept {
    /// Take in what `ssh-keygen -F` printed.
    fn add(&mut self, lines: &str) {
        for line in lines.lines().filter(|l| !l.starts_with('#')) {
            let words: Vec<_> = line.split_whitespace().collect();
            match words[..] {
                // An authority vouches for any number of devices: its key is none of theirs.
                ["@cert-authority", ..] => self.checked = false,
                [marker, ..] if marker.starts_with('@') => {}
                [_, kind, key, ..] => {
                    let key = format!("{kind} {key}");
                    if !self.keys.contains(&key) {
                        self.keys.push(key);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|k| k.to_string()).collect()
    }
    #[test]
    fn a_device_is_the_listed_one_only_when_all_its_keys_are() {
        let hub = keys(&["ssh-ed25519 H", "ssh-rsa H"]);
        for same in [&["ssh-ed25519 H"][..], &["ssh-rsa H", "ssh-ed25519 H"]] {
            assert!(covers(&hub, &keys(same)), "{same:?}");
        }
        for other in [
            &[][..],
            &["ssh-ed25519 R"],
            &["ecdsa-sha2-nistp256 R"],
            // It passed one login on to the hub, and answered another by itself.
            &["ssh-ed25519 H", "ecdsa-sha2-nistp256 R"],
            &["ssh-ed25519 H", "ssh-ed25519 R"],
        ] {
            assert!(!covers(&hub, &keys(other)), "{other:?}");
        }
        assert!(!covers(&[], &keys(&["ssh-ed25519 H"])));
        // The hub's address was another device's before, and known_hosts has both.
        let mixed = keys(&["ssh-ed25519 R", "ssh-ed25519 H"]);
        assert!(!covers(&mixed, &keys(&["ssh-ed25519 R"])));
    }
    #[test]
    fn an_authority_or_a_revoked_key_is_no_devices_key() {
        let mut kept = Kept {
            checked: true,
            ..Kept::default()
        };
        kept.add("# Host hub found: line 3\nhub ssh-ed25519 H comment\n|1|a=|b= ssh-rsa H\n@revoked hub ssh-ed25519 X\n");
        assert_eq!(kept.keys, keys(&["ssh-ed25519 H", "ssh-rsa H"]));
        assert!(kept.checked);
        kept.add("@cert-authority *.example ssh-ed25519 C\n");
        assert_eq!(kept.keys.len(), 2);
        assert!(!kept.checked);
    }
}
