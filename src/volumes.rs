//! A device's volumes for Files' places rail (capability `volumes-v1`): the
//! filesystems worth browsing that are mounted (from `/proc/self/mountinfo`, sized by
//! statvfs), and the partitions udisks can mount that are not (from `lsblk`). Mounting
//! and unmounting go through `udisksctl` without user interaction: what the session's
//! polkit rules allow (removable drives, usually) works, anything that would ask for a
//! password is refused, never prompted for.
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Filesystems that hold files someone browses (everything else in mountinfo is the
/// kernel's: proc, sysfs, cgroup, tmpfs, overlay...).
const REAL_FS: &[&str] = &[
    "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk",
    "zfs", "hfsplus", "apfs", "iso9660", "udf", "nfs", "nfs4", "cifs", "smb3", "9p", "virtiofs",
];
/// Mount points under these are the system's own (`/boot`, a container's layers).
const SYSTEM: &[&str] = &[
    "/boot",
    "/efi",
    "/proc",
    "/sys",
    "/dev",
    "/snap",
    "/var/lib",
    "/var/snap",
    "/run",
];
/// ...except where removable media and user mounts land.
const USER_RUN: &[&str] = &["/run/media", "/run/user"];
/// Partition formats that are not a filesystem to mount here.
const NOT_FILES: &[&str] = &[
    "swap",
    "LVM2_member",
    "crypto_LUKS",
    "linux_raid_member",
    "zfs_member",
    "BitLocker",
];

/// `{"volumes": [...], "mountable": bool}`, mounted first (root, then by path), then
/// what could be mounted. `mountable`: udisksctl is here, so `Mount` can work.
pub fn list() -> Result<Value> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").context("read mountinfo")?;
    let mut out = mounted(&info);
    let taken: Vec<String> = out
        .iter()
        .filter_map(|v| v["device"].as_str().map(str::to_owned))
        .collect();
    if let Some(json) = lsblk() {
        out.extend(unmounted(&json, &taken));
    }
    Ok(json!({"volumes": out, "mountable": udisksctl().is_some()}))
}

/// The mounted filesystems worth browsing, one per device (a bind mount of a folder of
/// one already listed is left out).
fn mounted(info: &str) -> Vec<Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<(String, Value)> = Vec::new();
    for line in info.lines().take(4096) {
        // id parent major:minor root mount_point options ... - fstype source super
        let (pre, post) = match line.split_once(" - ") {
            Some(x) => x,
            None => continue,
        };
        let f: Vec<&str> = pre.split(' ').collect();
        let g: Vec<&str> = post.split(' ').collect();
        if f.len() < 5 || g.len() < 2 {
            continue;
        }
        let (dev, root, point) = (f[2], unescape(f[3]), unescape(f[4]));
        let (fs, source) = (g[0], unescape(g[1]));
        let real = REAL_FS.contains(&fs) || (fs.starts_with("fuse.") && fs != "fuse.portal");
        if !real || seen.iter().any(|d| d == dev) || root != "/" && point != "/" {
            continue;
        }
        let system = SYSTEM
            .iter()
            .any(|s| point == *s || point.starts_with(&format!("{s}/")))
            && !USER_RUN
                .iter()
                .any(|s| point == *s || point.starts_with(&format!("{s}/")));
        if system || point.contains("/.") {
            continue;
        }
        seen.push(dev.to_owned());
        let (size, free) = crate::files::space(Path::new(&point)).unwrap_or((0, 0));
        let removable = ["/run/media/", "/media/", "/mnt/"]
            .iter()
            .any(|p| point.starts_with(p));
        let block = source.starts_with("/dev/").then_some(source.clone());
        out.push((
            point.clone(),
            json!({
                "path": crate::files::encode_path(Path::new(&point)),
                "label": label_of(&point),
                "fs": fs,
                "size": size,
                "free": free,
                "device": block,
                "removable": removable,
                "mounted": true,
            }),
        ));
    }
    out.sort_by(|a, b| (a.0 != "/", &a.0).cmp(&(b.0 != "/", &b.0)));
    out.into_iter().take(64).map(|(_, v)| v).collect()
}

/// mountinfo's octal escapes (`\040` a space).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let n = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
            out.push(n);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn label_of(point: &str) -> String {
    if point == "/" {
        return "root".into();
    }
    point
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(point)
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect()
}

/// `lsblk`'s JSON (bounded: two seconds, 1 MiB), None when it is missing or slow.
fn lsblk() -> Option<String> {
    let mut child = Command::new("lsblk")
        .args([
            "-J",
            "-b",
            "-o",
            "PATH,LABEL,SIZE,FSTYPE,MOUNTPOINTS,HOTPLUG,RM,TYPE",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = bounded(&mut child, Duration::from_secs(2), 1 << 20)?;
    String::from_utf8(out).ok()
}

/// Partitions (and whole disks) holding a filesystem, mounted nowhere: what udisks
/// can mount. `taken`: block devices already listed as mounted.
fn unmounted(json: &str, taken: &[String]) -> Vec<Value> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack: Vec<&Value> = v["blockdevices"].as_array().into_iter().flatten().collect();
    while let Some(d) = stack.pop() {
        stack.extend(d["children"].as_array().into_iter().flatten());
        let (Some(path), Some(fs)) = (d["path"].as_str(), d["fstype"].as_str()) else {
            continue;
        };
        let kind = d["type"].as_str().unwrap_or("");
        let mounted = d["mountpoints"]
            .as_array()
            .is_some_and(|m| m.iter().any(|p| p.as_str().is_some_and(|p| !p.is_empty())));
        if mounted
            || !matches!(kind, "part" | "disk")
            || NOT_FILES.contains(&fs)
            || taken.iter().any(|t| t == path)
            || !path.starts_with("/dev/")
            || out.len() >= 32
        {
            continue;
        }
        let label = d["label"]
            .as_str()
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path));
        let flag = |k: &str| d[k].as_bool().unwrap_or(false) || d[k].as_str() == Some("1");
        let removable = flag("hotplug") || flag("rm");
        // (A small fixed partition is a firmware or recovery one, not a place.)
        if !removable && d["size"].as_u64().unwrap_or(0) < 2 << 30 {
            continue;
        }
        out.push(json!({
            "path": null,
            "label": label.chars().filter(|c| !c.is_control()).take(48).collect::<String>(),
            "fs": fs,
            "size": d["size"].as_u64().unwrap_or(0),
            "free": null,
            "device": path,
            "removable": removable,
            "mounted": false,
        }));
    }
    out.sort_by(|a, b| a["device"].as_str().cmp(&b["device"].as_str()));
    out
}

fn udisksctl() -> Option<&'static str> {
    [
        "/usr/bin/udisksctl",
        "/bin/udisksctl",
        "/usr/local/bin/udisksctl",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
}

/// Mount (`mount`) or unmount the block device `device` through udisks, never asking
/// for a password. A mount replies with where it landed: `{"path", "display_path"}`.
pub fn mount(device: &str, mount: bool) -> Result<Value> {
    if !device.starts_with("/dev/")
        || device.contains("..")
        || device.chars().any(|c| c.is_control() || c.is_whitespace())
        || device.len() > 256
    {
        bail!("not a block device: {device}");
    }
    let meta = std::fs::metadata(device).context("find the device")?;
    if !meta.file_type().is_block_device() {
        bail!("not a block device: {device}");
    }
    let Some(tool) = udisksctl() else {
        bail!("udisksctl is not installed here (the udisks2 package mounts drives)");
    };
    let mut child = Command::new(tool)
        .args([
            if mount { "mount" } else { "unmount" },
            "--no-user-interaction",
            "-b",
            device,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run udisksctl")?;
    let mut err = child.stderr.take();
    let out = bounded(&mut child, Duration::from_secs(30), 64 << 10);
    let status = child.wait().ok();
    let mut said = String::new();
    if let Some(e) = err.as_mut() {
        let _ = e.take(4096).read_to_string(&mut said);
    }
    let Some(out) = out.filter(|_| status.is_some_and(|s| s.success())) else {
        let why = said
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("udisksctl failed")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>();
        // (A rule that wants a password: say so plainly.)
        if why.contains("NotAuthorized") || why.contains("not authorized") {
            bail!("not allowed without a password here (polkit): {device}");
        }
        bail!("{why}");
    };
    if !mount {
        return Ok(json!({"device": device}));
    }
    // "Mounted /dev/sdb1 at /run/media/u/USB."
    let text = String::from_utf8_lossy(&out);
    let at = text
        .split_once(" at ")
        .map(|(_, p)| p.trim().trim_end_matches('.').to_owned())
        .filter(|p| p.starts_with('/'))
        .context("udisksctl did not say where it mounted")?;
    let p = Path::new(&at);
    Ok(json!({
        "device": device,
        "path": crate::files::encode_path(p),
        "display_path": crate::files::display(&crate::files::home_relative(p)),
    }))
}

/// A child's stdout, read to `cap` bytes within `limit`; None (the child killed) when
/// it overran.
fn bounded(child: &mut std::process::Child, limit: Duration, cap: u64) -> Option<Vec<u8>> {
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(cap).read_to_end(&mut out);
        out
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    reader.join().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_keeps_real_filesystems_once_each() {
        let info = "\
22 1 259:5 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p5 rw
23 22 0:21 / /proc rw - proc proc rw
24 22 259:1 / /boot rw - vfat /dev/nvme0n1p1 rw
25 22 259:6 / /data rw - ext4 /dev/nvme0n1p6 rw
26 22 259:6 /sub /home/u/bind rw - ext4 /dev/nvme0n1p6 rw
27 22 8:17 / /run/media/u/MY\\040USB rw - exfat /dev/sdb1 rw
28 22 0:40 / /run/user/1000/doc rw - fuse.portal portal rw
29 22 0:41 / /tmp rw - tmpfs tmpfs rw
30 22 0:42 / /home/u/remote rw - fuse.sshfs u@host:/ rw
31 22 259:5 / /var/lib/docker/btrfs rw - ext4 /dev/nvme0n1p5 rw
";
        let v = mounted(info);
        let points: Vec<&str> = v.iter().map(|x| x["label"].as_str().unwrap()).collect();
        assert_eq!(points, ["root", "data", "remote", "MY USB"], "{v:?}");
        let usb = &v[3];
        assert_eq!(usb["removable"], true);
        assert_eq!(usb["device"], "/dev/sdb1");
        assert_eq!(
            v[2]["device"],
            Value::Null,
            "an sshfs mount has no block device"
        );
    }

    #[test]
    fn lsblk_offers_only_unmounted_filesystems() {
        let json = r#"{"blockdevices":[
          {"path":"/dev/nvme0n1","label":null,"size":2000,"fstype":null,"mountpoints":[null],"hotplug":false,"rm":false,"type":"disk","children":[
            {"path":"/dev/nvme0n1p5","label":null,"size":1500,"fstype":"ext4","mountpoints":["/"],"hotplug":false,"rm":false,"type":"part"},
            {"path":"/dev/nvme0n1p3","label":"Windows","size":400000000000,"fstype":"ntfs","mountpoints":[null],"hotplug":false,"rm":false,"type":"part"},
            {"path":"/dev/nvme0n1p2","label":null,"size":16,"fstype":"swap","mountpoints":["[SWAP]"],"hotplug":false,"rm":false,"type":"part"},
            {"path":"/dev/nvme0n1p7","label":null,"size":16,"fstype":"crypto_LUKS","mountpoints":[null],"hotplug":false,"rm":false,"type":"part"},
            {"path":"/dev/nvme0n1p4","label":null,"size":900000000,"fstype":"ntfs","mountpoints":[null],"hotplug":false,"rm":false,"type":"part"}]},
          {"path":"/dev/sdb","label":null,"size":64,"fstype":null,"mountpoints":[null],"hotplug":true,"rm":true,"type":"disk","children":[
            {"path":"/dev/sdb1","label":"STICK","size":64,"fstype":"vfat","mountpoints":[null],"hotplug":true,"rm":true,"type":"part"}]}
        ]}"#;
        let v = unmounted(json, &[]);
        let names: Vec<(&str, bool)> = v
            .iter()
            .map(|x| {
                (
                    x["label"].as_str().unwrap(),
                    x["removable"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(names, [("Windows", false), ("STICK", true)]);
        assert!(v
            .iter()
            .all(|x| x["mounted"] == false && x["path"].is_null()));
        assert!(unmounted(json, &["/dev/sdb1".into()]).len() == 1);
    }

    #[test]
    fn mount_refuses_what_is_not_a_block_device() {
        for bad in [
            "/etc/passwd",
            "/dev/../etc/passwd",
            "sdb1",
            "/dev/sdb1 -o x",
            "/dev/null",
        ] {
            assert!(mount(bad, true).is_err(), "{bad}");
        }
    }

    #[test]
    fn this_hosts_volumes_list_without_error() {
        let v = list().unwrap();
        let vols = v["volumes"].as_array().unwrap();
        assert!(vols.iter().any(|x| x["mounted"] == true), "{v}");
    }
}
