//! Explicit reciprocal enrollment over existing authenticated SSH routes.
use crate::{
    model::{Device, Operation},
    store, transport,
};
use anyhow::{bail, Context, Result};

fn identity(info: &serde_json::Value) -> Result<String> {
    let machine = info["machine_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("helper did not report machine identity")?;
    let account = info["account"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("helper did not report account")?;
    Ok(format!("{machine}:{account}"))
}

/// This device's own identity, as the others list it.
pub(crate) fn own_identity() -> Result<String> {
    identity(&crate::info()?)
}

fn validate(peer: &Device) -> Result<()> {
    let target = peer
        .target
        .as_deref()
        .context("peer requires an explicit account@host endpoint")?;
    let (account, host) = target
        .split_once('@')
        .context("use a portable account@host endpoint, not a local SSH alias")?;
    anyhow::ensure!(
        transport::valid_target(target)
            && !account.is_empty()
            && !host.is_empty()
            && !host.contains('@')
            && account == peer.account,
        "invalid peer endpoint/account"
    );
    store::plain_identity(peer).context("invalid peer identity")?;
    anyhow::ensure!(
        !peer.name.is_empty() && peer.name.len() <= 256 && !peer.name.chars().any(char::is_control),
        "invalid peer name"
    );
    anyhow::ensure!(peer.id != "local", "remote peer requires stable identity");
    Ok(())
}

pub fn enroll(mut peer: Device, replace_stale: bool) -> Result<serde_json::Value> {
    validate(&peer)?;
    anyhow::ensure!(
        !store::peer_removed(&peer.id)?,
        "peer was removed locally; explicit re-enrollment is required"
    );
    anyhow::ensure!(
        identity(&crate::info()?)? != peer.id,
        "cannot enroll this device as its own peer"
    );
    // This receiver's own edge policy may refuse SSH back to the peer, at
    // its offered endpoint or the one already enrolled for it.
    let enrolled = store::devices()?.into_iter().find(|d| d.id == peer.id);
    for device in std::iter::once(&peer).chain(&enrolled) {
        crate::edges::guard(device)?;
    }
    // Nothing is persisted until reverse authentication and identity are proven.
    let observed = transport::probe_info(peer.target.as_deref().context("missing endpoint")?).context("reverse SSH unavailable; configure the existing SSH route/trust/authentication outside CX and retry pairing")?;
    anyhow::ensure!(
        identity(&observed)? == peer.id,
        "reverse helper identity mismatch"
    );
    let offered = peer.target.clone().unwrap_or_default();
    // Probe preserved aliases outside the inventory lock, then compare the snapshot.
    let snapshot = store::devices()?.into_iter().find(|d| d.id == peer.id);
    let mut adopt_portable = false;
    if let Some(existing) = &snapshot {
        if existing.target != peer.target {
            let target = existing
                .target
                .as_deref()
                .context("existing peer has no SSH endpoint")?;
            match transport::probe_info(target) {
                Ok(observed) => {
                    anyhow::ensure!(identity(&observed)? == peer.id, "existing receiver endpoint identity mismatch");
                    // It answers here and now, but a home-only address that core sync itself
                    // wrote gives way to one that also works away from home.
                    adopt_portable = replace_stale
                        && home_only(host_of(target))
                        && !home_only(host_of(&offered))
                        && crate::peer_ssh::options(target)?.is_some();
                }
                Err(error) if replace_stale => {
                    anyhow::ensure!(
                        home_only(host_of(target)) || !home_only(host_of(&offered)),
                        "keeps {target}, which works on any network but does not answer now ({error:#}); not replaced by {offered}, which works only on this one"
                    );
                    adopt_portable = true
                }
                Err(error) => return Err(error.context("existing receiver endpoint is unavailable; edit it on the receiver before pairing")),
            }
        }
    }
    let _guard = store::device_guard()?;
    anyhow::ensure!(
        !store::peer_removed(&peer.id)?,
        "peer was removed while reverse SSH was being verified"
    );
    let mut devices = store::devices()?;
    anyhow::ensure!(
        !devices
            .iter()
            .any(|d| d.id != peer.id && (d.target == peer.target || d.name == peer.name)),
        "peer endpoint or name is already enrolled for another identity"
    );
    peer.status = "reachable".into();
    peer.observed_at = transport::now();
    if let Some(existing) = devices.iter_mut().find(|d| d.id == peer.id) {
        // Preserve receiver-local aliases/routes and explicit one-way policies.
        let policy = store::policy(existing)?;
        anyhow::ensure!(
            policy.access == store::AccessMode::Core,
            "existing peer is directed; promote it locally before pairing"
        );
        anyhow::ensure!(
            snapshot
                .as_ref()
                .is_some_and(|old| old.target == existing.target),
            "peer endpoint changed during verification; retry"
        );
        if adopt_portable {
            existing.target = peer.target.clone();
        }
        existing.status = peer.status.clone();
        existing.observed_at = peer.observed_at;
    } else {
        anyhow::ensure!(snapshot.is_none(), "peer removed during verification");
        anyhow::ensure!(devices.len() < 128, "device enrollment limit reached");
        devices.push(peer.clone());
        store::set_access(&peer, store::AccessMode::Core)?;
    }
    store::save_devices(&devices)?;
    Ok(
        serde_json::json!({"registered": true, "id": peer.id, "reverse_verified_at": peer.observed_at}),
    )
}

pub fn pair(device: &Device, return_target: &str) -> Result<serde_json::Value> {
    anyhow::ensure!(device.target.is_some(), "select a remote device");
    // Pairing opens SSH viewer -> device, and the remote helper then registers
    // its route back to this viewer: both directions must allow it.
    crate::edges::guard(device)?;
    crate::edges::require_key(&device.id, crate::edges::LOCAL, "pairing")?;
    let local_info = crate::info()?;
    let mut local = store::local_device();
    local.id = identity(&local_info)?;
    local.target = Some(return_target.to_owned());
    validate(&local)?;
    let local_id = local.id.clone();
    let result = transport::verified_request(
        device.target.as_deref().context("missing endpoint")?,
        Operation::PeerEnroll {
            peer: local,
            replace_stale: false,
        },
        |remote| {
            anyhow::ensure!(
                identity(remote)? == device.id,
                "remote helper identity mismatch; re-enroll the correct device"
            );
            if !remote["capabilities"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c == "peer-enroll-v1"))
            {
                bail!("remote helper does not support pairing; update that helper first");
            }
            Ok(())
        },
    )?;
    anyhow::ensure!(
        result["registered"] == true && result["id"].as_str() == Some(local_id.as_str()),
        "remote helper did not confirm enrollment"
    );
    store::set_access(device, store::AccessMode::Core)?;
    Ok(
        serde_json::json!({"device":device.name,"bidirectional":true,"verified_at":transport::now(),"return_target":return_target}),
    )
}

/// Metadata and public keys only; private keys never leave their owning device.
pub fn bootstrap_identity() -> Result<serde_json::Value> {
    let mut value = crate::peer_ssh::identity()?;
    value
        .as_object_mut()
        .context("invalid key metadata")?
        .extend(
            crate::info()?
                .as_object()
                .context("invalid device metadata")?
                .clone(),
        );
    // Null: this device looked and is on no mesh. An older helper leaves it out.
    value["mesh_address"] = crate::metrics::mesh_address().into();
    value["observed_source"] = std::env::var("SSH_CONNECTION")
        .ok()
        .and_then(|s| s.split_whitespace().next().map(str::to_owned))
        .and_then(|s| s.parse::<std::net::IpAddr>().ok())
        .map(|s| s.to_string())
        .into();
    Ok(value)
}

pub fn configure(
    peer: &Device,
    host_key: &str,
    client_key: &str,
    authorize: bool,
) -> Result<serde_json::Value> {
    validate(peer)?;
    let _guard = store::device_guard()?;
    consents(&peer.id)?;
    anyhow::ensure!(
        identity(&crate::info()?)? != peer.id,
        "cannot configure self as peer"
    );
    crate::peer_ssh::configure(peer, host_key, client_key, authorize)
}

/// The receiver's own decisions win: a removed or directed peer is never authorized.
fn consents(peer_id: &str) -> Result<()> {
    anyhow::ensure!(
        !store::peer_removed(peer_id)?,
        "peer was removed locally; explicit re-enrollment is required"
    );
    if let Some(existing) = store::devices()?.iter().find(|d| d.id == peer_id) {
        anyhow::ensure!(
            store::policy(existing)?.access == store::AccessMode::Core,
            "receiver keeps this peer directed"
        );
    }
    Ok(())
}

/// Receiver side of edge enforcement: change the cx-managed line for one
/// pinned peer. Authorizing checks the pin's device id against this receiver's
/// own removed/directed decisions, however the peer was selected.
pub fn authorization(
    peer_id: Option<&str>,
    client_key: Option<&str>,
    authorize: bool,
) -> Result<serde_json::Value> {
    let _guard = store::device_guard()?;
    crate::peer_ssh::authorization(peer_id, client_key, authorize, consents)
}

/// Edge-policy identity of a device: the viewer's own execution device is `local`.
pub fn edge_id(device: &Device) -> &str {
    if device.target.is_none() {
        crate::edges::LOCAL
    } else {
        &device.id
    }
}

pub(crate) fn local_addresses() -> Result<Vec<std::net::IpAddr>> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let mut head = std::ptr::null_mut();
    anyhow::ensure!(
        unsafe { libc::getifaddrs(&mut head) } == 0,
        "cannot observe local addresses"
    );
    let mut cursor = head;
    let mut ips = Vec::new();
    while !cursor.is_null() {
        let entry = unsafe { &*cursor };
        if !entry.ifa_addr.is_null() {
            let address = unsafe { &*entry.ifa_addr };
            let ip = match address.sa_family as i32 {
                libc::AF_INET => {
                    let addr = unsafe { &*(entry.ifa_addr as *const libc::sockaddr_in) };
                    Some(IpAddr::V4(Ipv4Addr::from(
                        addr.sin_addr.s_addr.to_ne_bytes(),
                    )))
                }
                libc::AF_INET6 => {
                    let addr = unsafe { &*(entry.ifa_addr as *const libc::sockaddr_in6) };
                    Some(IpAddr::V6(Ipv6Addr::from(addr.sin6_addr.s6_addr)))
                }
                _ => None,
            };
            if let Some(ip) = ip {
                if !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !match ip {
                        IpAddr::V4(ip) => ip.is_link_local(),
                        IpAddr::V6(ip) => ip.is_unicast_link_local(),
                    }
                {
                    ips.push(ip);
                }
            }
        }
        cursor = entry.ifa_next;
    }
    unsafe { libc::freeifaddrs(head) };
    Ok(ips)
}

/// The host part of an SSH target, without the brackets of an IPv6 address.
fn host_of(target: &str) -> &str {
    let host = target.rsplit_once('@').map_or(target, |(_, host)| host);
    host.trim_start_matches('[').trim_end_matches(']')
}

/// Whether a host is only reachable from its own network: a private or link-local address,
/// an mDNS or home-router name, or a bare name (an alias or search-domain name, which means
/// nothing elsewhere). Mesh addresses and names with a real domain are not.
fn home_only(host: &str) -> bool {
    use std::net::IpAddr;
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match host.parse::<IpAddr>() {
        Ok(ip) if crate::mesh::ranges::overlay_ip(&ip) => false,
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback()
        }
        Err(_) => {
            !host.contains('.')
                || [".local", ".lan", ".home.arpa", ".localdomain"]
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
        }
    }
}

/// An `account@host` the user gave as an address or a full domain name: it means the same
/// everywhere, so it is exported as given, whatever this viewer's SSH config makes of it.
fn explicit(target: &str) -> bool {
    target.contains('@')
        && (host_of(target).parse::<std::net::IpAddr>().is_ok() || !home_only(host_of(target)))
}

fn endpoint(account: &str, host: &str) -> String {
    match host.parse::<std::net::Ipv6Addr>() {
        Ok(ip) => format!("{account}@[{ip}]"),
        Err(_) => format!("{account}@{host}"),
    }
}

/// The address of `device` for other core devices as this viewer resolves it. An alias may
/// resolve to one that works only here and now; [`CoreNode::offered`] then prefers a mesh one.
fn portable_target(device: &Device) -> Result<String> {
    let target = device.target.as_deref().context("missing SSH target")?;
    anyhow::ensure!(transport::valid_target(target), "invalid SSH target");
    anyhow::ensure!(
        store::route(target)?.is_empty(),
        "it is reached through another device (--via), and cx sets up keys only between devices with direct SSH"
    );
    let config = crate::network::bounded_command(
        "ssh",
        &["-G", "-o", "BatchMode=yes", "-o", "ForwardAgent=no", target],
    )?;
    let field = |key: &str| {
        config
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key} ")))
            .map(str::trim)
    };
    anyhow::ensure!(
        field("port") == Some("22"),
        "its SSH server is not on port 22, which key setup needs"
    );
    for key in ["proxyjump", "proxycommand"] {
        anyhow::ensure!(
            field(key).is_none_or(|v| v == "none"),
            "your SSH config reaches it through a jump host or proxy, and cx sets up keys only between devices with direct SSH"
        );
    }
    anyhow::ensure!(
        field("user") == Some(device.account.as_str()),
        "your SSH config logs in to it with another account than the one added"
    );
    let host = if explicit(target) {
        host_of(target)
    } else {
        field("hostname").context("SSH did not resolve a hostname")?
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let result = endpoint(&device.account, host);
    anyhow::ensure!(
        transport::valid_target(&result),
        "invalid resolved SSH endpoint"
    );
    Ok(result)
}

/// Run one operation on a device through the verified helper channel, requiring
/// a helper capability. The local device is dispatched in-process.
pub(crate) fn checked(
    device: &Device,
    operation: Operation,
    capability: &str,
) -> Result<serde_json::Value> {
    match device.target.as_deref() {
        None => crate::dispatch(operation),
        Some(target) => transport::verified_request(target, operation, |info| {
            anyhow::ensure!(
                identity(info)? == device.id,
                "enrolled helper identity mismatch"
            );
            anyhow::ensure!(
                info["capabilities"]
                    .as_array()
                    .is_some_and(|caps| caps.iter().any(|c| c == capability)),
                "its cx is too old for this ({capability}); update it with cx update {}",
                device.name
            );
            Ok(())
        }),
    }
}

#[derive(Clone)]
struct CoreNode {
    connection: Device,
    peer: Device,
    metadata: serde_json::Value,
    /// Its own address on a mesh, as it reports it or as cx last saw it.
    mesh: Option<String>,
}
impl CoreNode {
    fn new(connection: Device, peer: Device, metadata: serde_json::Value) -> Self {
        let mesh = metadata["mesh_address"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| store::addresses(connection.target.as_deref()?).overlay)
            .filter(|ip| {
                ip.parse()
                    .is_ok_and(|ip| crate::mesh::ranges::overlay_ip(&ip))
            });
        Self {
            connection,
            peer,
            metadata,
            mesh,
        }
    }
    /// The address `receiver` is given for this device. One that works only on the present
    /// network gives way to its mesh address, unless the receiver said it is on no mesh or
    /// the user gave that address when adding the device.
    fn offered(&self, receiver: &CoreNode) -> Device {
        let mut peer = self.peer.clone();
        let here = peer.target.as_deref().unwrap_or_default();
        let given = self.connection.target.as_deref().is_some_and(explicit);
        // (An older helper leaves the field out: then the mesh address is tried.)
        let off_mesh = receiver.mesh.is_none() && receiver.metadata.get("mesh_address").is_some();
        if let Some(mesh) = self
            .mesh
            .as_ref()
            .filter(|_| home_only(host_of(here)) && !given && !off_mesh)
        {
            peer.target = Some(endpoint(&peer.account, mesh));
        }
        peer
    }
}

/// What `sync` answers when another process holds its lock.
const BUSY: &str = "another cx process, such as an open cx, is already connecting your core devices; an open cx does that every minute";
/// Core sync's lock, one per viewer host, waited for at most `wait`. None: another process
/// has it.
fn sync_lock(wait: std::time::Duration) -> Result<Option<std::fs::File>> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(store::ensure()?.join("peer-sync.lock"))?;
    anyhow::ensure!(lock.metadata()?.is_file(), "unsafe core sync lock");
    let deadline = std::time::Instant::now() + wait;
    while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        if std::time::Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(Some(lock))
}

/// Take back the keys cx installed for a device that is one-way from now on, here and on the
/// core devices. `before`: its record when it was core until now (perhaps under an older id).
/// A device that never had a key costs nothing. Returns what is left to do, in words.
pub fn withdraw(device: &Device, before: Option<&Device>) -> Result<Vec<String>> {
    let mut ids = vec![(device.id.as_str(), false)];
    if let Some(old) = before {
        ids[0].1 = old.id == device.id;
        if old.id != device.id {
            ids.push((old.id.as_str(), true));
        }
    }
    // A core sync that chose this device before it became one-way checks again before each
    // step; its step under way ends well within this wait.
    let mut lock = None;
    let mut others = std::collections::BTreeSet::new();
    let mut left = Vec::new();
    for (id, was_core) in ids {
        let had_keys = was_core || crate::peer_ssh::pinned(id)?;
        if had_keys && lock.is_none() {
            lock = sync_lock(std::time::Duration::from_secs(45))?;
        }
        for (to, receiver, result) in crate::edges::withdraw(id, had_keys)? {
            if let Err(reason) = result {
                left.push(format!(
                    "Its old key could not be taken back on {receiver}: {}. Add it again with --one-way to retry.",
                    transport::plain_line(&format!("{reason:#}"), 200)
                ));
            }
            if to != crate::edges::LOCAL {
                others.insert(receiver);
            }
        }
    }
    if !others.is_empty() {
        left.push(format!(
            "It was a core device, and any of these that still lists it as one can give it a key again: {}. Run there: cx device demote {}",
            others.into_iter().collect::<Vec<_>>().join(", "),
            device.name
        ));
    }
    Ok(left)
}

/// A core sync's outcome as lines for a person: which connections are not set up, and why.
pub fn describe(setup: &Result<serde_json::Value>) -> Vec<String> {
    const SHOWN: usize = 8;
    const RETRY: &str = "An open cx retries every minute; cx device sync does it now.";
    let report = match setup {
        Ok(report) => report,
        Err(error) => {
            return vec![
                format!(
                    "Keys are not set up yet: {}",
                    transport::plain_line(&format!("{error:#}"), 240)
                ),
                RETRY.into(),
            ]
        }
    };
    if report["state"] == "busy" {
        return vec![
            format!("Keys are not set up yet: {BUSY}."),
            "It takes this device in on its next round; or run cx device sync in a minute.".into(),
        ];
    }
    let text = |v: &serde_json::Value| transport::plain_line(v.as_str().unwrap_or("?"), 80);
    let rows = |key: &str| {
        report[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let who = match (p["from"].as_str(), p["to"].as_str()) {
                    (Some(_), Some(_)) => format!("{} and {}", text(&p["from"]), text(&p["to"])),
                    _ if p["device"] == "local" => "this device".into(),
                    _ => text(&p["device"]),
                };
                let reason =
                    transport::plain_line(p["reason"].as_str().unwrap_or("no reason given"), 240);
                format!("  {who}: {reason}")
            })
            .collect::<Vec<_>>()
    };
    let (pending, refused) = (rows("pending"), rows("refused"));
    let mut lines = Vec::new();
    for (rows, title) in [
        (&pending, "Not connected yet:"),
        (&refused, "Left out, as your edge policy (cx edge) says:"),
    ] {
        if rows.is_empty() {
            continue;
        }
        lines.push(title.to_owned());
        lines.extend(rows.iter().take(SHOWN).cloned());
        if rows.len() > SHOWN {
            lines.push(format!("  and {} more", rows.len() - SHOWN));
        }
    }
    if pending.is_empty() {
        lines.insert(0, "Core device connections verified.".into());
    } else {
        lines.push(RETRY.into());
    }
    lines
}

/// One bounded coordinator per viewer host. UI retries pending/offline edges.
pub fn sync() -> Result<serde_json::Value> {
    use serde_json::json;
    let Some(_lock) = sync_lock(std::time::Duration::ZERO)? else {
        return Ok(json!({"state":"busy","reason":BUSY,"pending":[],"ready":[]}));
    };
    let devices = store::devices()?;
    let candidates = devices
        .iter()
        .filter(|d| d.target.is_some())
        .filter_map(|d| match store::policy(d) {
            Ok(p) if p.access == store::AccessMode::Core => Some(Ok(d.clone())),
            Ok(_) => None,
            Err(e) => Some(Err(e)),
        })
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(
        candidates.len() <= 16,
        "cx sets up keys between at most 16 core devices; make some one-way with cx device demote"
    );
    let mut pending = Vec::new();
    let mut refused = Vec::new();
    let mut nodes = Vec::new();
    let mut source = None;
    let ips = local_addresses()?;
    for device in candidates {
        // A refused viewer direction or route opens no SSH at all.
        if let Err(e) = crate::edges::guard(&device) {
            refused.push(json!({"device":device.name,"reason":format!("{e:#}")}));
            continue;
        }
        let result = (|| -> Result<CoreNode> {
            let target = portable_target(&device)?;
            let metadata = checked(&device, Operation::PeerIdentity, "peer-bootstrap-v1")?;
            anyhow::ensure!(
                identity(&metadata)? == device.id,
                "helper metadata identity mismatch"
            );
            if let Some(ip) = metadata["observed_source"]
                .as_str()
                .and_then(|ip| ip.parse::<std::net::IpAddr>().ok())
            {
                if ips.contains(&ip) {
                    source.get_or_insert(ip);
                }
            }
            let mut peer = device.clone();
            peer.target = Some(target);
            validate(&peer)?;
            Ok(CoreNode::new(device.clone(), peer, metadata))
        })();
        match result {
            Ok(node) => nodes.push(node),
            Err(e) => pending.push(json!({"device":device.name,"reason":format!("{e:#}")})),
        }
    }
    if !nodes.is_empty() {
        if let Some(source) = source {
            let connection = store::local_device();
            let metadata = bootstrap_identity()?;
            let mut peer = connection.clone();
            peer.id = identity(&metadata)?;
            peer.target = Some(endpoint(&peer.account, &source.to_string()));
            nodes.insert(0, CoreNode::new(connection, peer, metadata));
        } else {
            pending.push(json!({"device":"local","reason":"no core device sees one of its own addresses as the source of its SSH connections (a gateway or NAT is in between), so none can log back in to it"}));
        }
    }
    let selected = |node: &CoreNode| -> Result<()> {
        if node.connection.target.is_none() {
            return Ok(());
        }
        let current = store::devices()?
            .into_iter()
            .find(|d| d.id == node.connection.id)
            .context("core device was removed during setup")?;
        anyhow::ensure!(
            current.target == node.connection.target
                && store::policy(&current)?.access == store::AccessMode::Core
                && !store::peer_removed(&current.id)?,
            "core device changed during setup"
        );
        Ok(())
    };
    // One edge-policy snapshot decides every pair of this sync.
    let policy = crate::edges::load()?;
    let mut ready = Vec::new();
    for a in 0..nodes.len() {
        for b in a + 1..nodes.len() {
            let mut first = nodes[a].clone();
            let mut second = nodes[b].clone();
            // Each receiver uses the viewer address observed on its own authenticated
            // connection, so LAN and mesh interfaces can coexist.
            if first.connection.target.is_none() {
                if let Some(ip) = second.metadata["observed_source"]
                    .as_str()
                    .and_then(|s| s.parse::<std::net::IpAddr>().ok())
                    .filter(|ip| ips.contains(ip))
                {
                    first.peer.target = Some(endpoint(&first.peer.account, &ip.to_string()));
                }
            }
            if second.connection.target.is_none() {
                if let Some(ip) = first.metadata["observed_source"]
                    .as_str()
                    .and_then(|s| s.parse::<std::net::IpAddr>().ok())
                    .filter(|ip| ips.contains(ip))
                {
                    second.peer.target = Some(endpoint(&second.peer.account, &ip.to_string()));
                }
            }
            (first.peer, second.peer) = (first.offered(&second), second.offered(&first));
            // Edge policy decides each direction: `x -> y` installs x's key on y
            // and lets x enroll y. A refused direction pins only, never authorizes.
            let key = |from: &CoreNode, to: &CoreNode| {
                policy.key_allowed(edge_id(&from.connection), edge_id(&to.connection))
            };
            let (forward, reverse) = (key(&first, &second), key(&second, &first));
            if !forward && !reverse {
                refused.push(json!({"from":first.peer.name,"to":second.peer.name,"reason":"edge policy refuses cx keys in both directions"}));
                continue;
            }
            let result = (|| -> Result<()> {
                for (receiver, sender) in [(&first, &second), (&second, &first)] {
                    selected(receiver)?;
                    selected(sender)?;
                    let authorize = key(sender, receiver);
                    let operation = Operation::PeerConfigure {
                        peer: sender.peer.clone(),
                        host_key: sender.metadata["host_key"]
                            .as_str()
                            .context("missing verified host key")?
                            .into(),
                        client_key: sender.metadata["client_key"]
                            .as_str()
                            .context("missing public client key")?
                            .into(),
                        authorize,
                    };
                    if authorize {
                        checked(&receiver.connection, operation, "peer-bootstrap-v1")?;
                    } else {
                        checked(&receiver.connection, operation, "peer-authorize-v1")
                            .context("one-way core setup")?;
                    }
                }
                for (receiver, sender) in [(&first, &second), (&second, &first)] {
                    if !key(receiver, sender) {
                        continue;
                    }
                    selected(receiver)?;
                    selected(sender)?;
                    checked(
                        &receiver.connection,
                        Operation::PeerEnroll {
                            peer: sender.peer.clone(),
                            replace_stale: true,
                        },
                        "peer-bootstrap-v1",
                    )?;
                }
                Ok(())
            })();
            match result {
                Ok(()) => ready.push(
                    json!({"from":first.peer.name,"to":second.peer.name,"bidirectional":forward && reverse,"forward":forward,"reverse":reverse}),
                ),
                Err(e) => pending.push(
                    json!({"from":first.peer.name,"to":second.peer.name,"reason":format!("{e:#}")}),
                ),
            }
        }
    }
    Ok(
        json!({"state":if pending.is_empty(){"ready"}else{"pending"},"pending":pending,"ready":ready,"refused":refused}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn home_only_hosts_and_explicit_targets_are_told_apart() {
        for host in [
            "thistledown.local",
            "Thistledown.LOCAL.",
            "router.lan",
            "nas.home.arpa",
            "thistledown",
            "192.168.0.20",
            "10.0.0.4",
            "172.20.1.1",
            "169.254.1.1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(home_only(host), "{host}");
        }
        for host in [
            "100.96.0.2",
            "100.64.3.4",
            "fd7a:115c:a1e0::5",
            "thistledown.mesh.example",
            "203.0.113.4",
            "2001:db8::1",
            "local.example",
        ] {
            assert!(!home_only(host), "{host}");
        }
        for target in ["me@192.168.0.2", "me@[fd00::1]", "me@host.example"] {
            assert!(explicit(target), "{target}");
        }
        for target in ["host", "host.example", "me@host", "me@host.local"] {
            assert!(!explicit(target), "{target}");
        }
        assert_eq!(host_of("me@[fd00::1]"), "fd00::1");
        assert_eq!(endpoint("me", "fd00::1"), "me@[fd00::1]");
    }
    /// The receiver's side of a mesh address: known, reported absent, or not reported.
    #[test]
    fn a_mesh_address_replaces_only_what_works_at_home() {
        store::isolate_test_state();
        let node = |target: &str, base: &str, metadata: serde_json::Value| {
            let connection = Device {
                id: format!("m:{target}"),
                name: "x".into(),
                target: Some(target.into()),
                account: "me".into(),
                host: "x".into(),
                status: "unknown".into(),
                observed_at: 0,
            };
            let mut peer = connection.clone();
            peer.target = Some(base.into());
            CoreNode::new(connection, peer, metadata)
        };
        let on = serde_json::json!({"mesh_address": "100.96.0.2"});
        let off = serde_json::json!({"mesh_address": null});
        let old = serde_json::json!({});
        let offered = |a: &CoreNode, b: &CoreNode| a.offered(b).target.unwrap();
        let sender = node("x", "me@x.local", on.clone());
        for (receiver, expected) in [
            (&on, "me@100.96.0.2"),
            (&old, "me@100.96.0.2"),
            (&off, "me@x.local"),
        ] {
            let receiver = node("y", "me@y.local", receiver.clone());
            assert_eq!(offered(&sender, &receiver), expected);
        }
        let receiver = node("y", "me@y.local", on.clone());
        for (target, base) in [
            ("x", "me@x.example"),
            ("me@192.168.0.4", "me@192.168.0.4"),
            ("me@x.example", "me@x.example"),
        ] {
            assert_eq!(offered(&node(target, base, on.clone()), &receiver), base);
        }
        // Reported nonsense is no mesh address; one seen before is.
        let odd = serde_json::json!({"mesh_address": "192.168.0.9"});
        assert_eq!(
            offered(&node("x", "me@x.local", odd), &receiver),
            "me@x.local"
        );
        store::update_addresses("seen", |a| a.overlay = Some("100.96.0.7".into())).unwrap();
        assert_eq!(
            offered(&node("seen", "me@seen.local", old), &receiver),
            "me@100.96.0.7"
        );
    }
    #[test]
    fn what_is_pending_is_said_with_bounded_plain_reasons() {
        let many: Vec<_> = (0..11)
            .map(|n| serde_json::json!({"from": format!("a{n}"), "to": "b", "reason": "x\u{1b}[31m\ny ".repeat(200)}))
            .collect();
        let lines = describe(&Ok(
            serde_json::json!({"state":"pending","pending":many,"ready":[]}),
        ));
        assert_eq!(lines[0], "Not connected yet:");
        assert!(lines[1].starts_with("  a0 and b: x[31m y"), "{}", lines[1]);
        assert_eq!(lines[9], "  and 3 more");
        assert!(lines
            .iter()
            .all(|l| l.chars().count() < 300 && !l.contains('\u{1b}')));
        let lines = describe(&Ok(serde_json::json!({"state":"ready","pending":[],
            "refused":[{"device":"arm","reason":"none"}]})));
        assert!(
            lines[0].contains("verified") && lines[2] == "  arm: none",
            "{lines:?}"
        );
        let failed = describe(&Err(anyhow::anyhow!("inner").context("outer")));
        assert!(failed[0].contains("outer: inner"), "{failed:?}");
    }
    /// T7: the receiver's own edge policy refuses SSH back to the viewer
    /// before any probe runs. A fake `ssh` (only entry on PATH) records any call.
    #[test]
    fn enroll_honours_the_receivers_refused_edge() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join("state");
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let marker = home.path().join("ssh-ran");
        std::fs::write(
            bin.join("ssh"),
            format!("#!/bin/sh\n: > '{}'\nexit 255\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(bin.join("ssh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if !crate::mesh::in_child(
            "peers::tests::enroll_honours_the_receivers_refused_edge",
            &[
                ("HOME", home.path()),
                ("XDG_STATE_HOME", &state),
                ("PATH", &bin),
            ],
        ) {
            return;
        }
        // The child's own tempdir is unused: the fake ssh marks the parent's HOME.
        let marker = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("ssh-ran");
        let viewer = Device {
            id: "m9:viewer".into(),
            name: "viewer".into(),
            target: Some("viewer@192.0.2.9".into()),
            account: "viewer".into(),
            host: "viewer".into(),
            status: "unknown".into(),
            observed_at: 0,
        };
        // Enrolled at an older endpoint: the offered one does not resolve by target.
        let mut enrolled = viewer.clone();
        enrolled.target = Some("viewer@192.0.2.8".into());
        store::save_devices(&[store::local_device(), enrolled]).unwrap();
        let file = serde_json::json!({"version": 1, "edges": [
            {"from": crate::edges::LOCAL, "to": viewer.id, "policy": "none", "updated_at": 1}]});
        store::write_state("edges.json", &file, 64 * 1024).unwrap();
        let refused = enroll(viewer, false).unwrap_err().to_string();
        assert!(refused.contains("edge policy refuses"), "{refused}");
        assert!(!marker.exists(), "ssh ran");
    }
}
