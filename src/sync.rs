//! `cx sync SRC DST`: an incremental copy of a folder (or file) between this device and an
//! enrolled one, with rsync over the SSH connection cx already uses for that device (its
//! options, pinned host key and shared master). Large trees that change a little between
//! runs: a Unity Library or editor, build outputs, datasets. `cx copy` stays the one-shot
//! copy that needs no rsync.
use crate::model::Device;
use anyhow::{bail, Context, Result};

/// One side of a sync: a local path, or a path on an enrolled device.
#[derive(Debug, PartialEq, Eq)]
pub enum Side {
    Local(String),
    Remote(String, String),
}

/// `DEVICE:PATH` when DEVICE is an enrolled device's name or id (`is_device`), else a
/// local path.
pub fn side(arg: &str, is_device: impl Fn(&str) -> bool) -> Side {
    if let Some((dev, path)) = arg.split_once(':') {
        if !dev.is_empty() && !dev.contains('/') && is_device(dev) {
            return Side::Remote(dev.to_string(), path.to_string());
        }
    }
    Side::Local(arg.to_string())
}

/// A remote path as rsync takes it with --protect-args: absolute, or relative to the
/// remote home (`~/x` becomes `x`, `~` becomes `.`).
pub fn remote_path(path: &str) -> Result<String> {
    let p = if path == "~" || path.is_empty() {
        ".".to_string()
    } else if let Some(rest) = path.strip_prefix("~/") {
        rest.to_string()
    } else if path.starts_with('/') {
        path.to_string()
    } else {
        bail!("on another device give an absolute path, ~ or ~/…");
    };
    anyhow::ensure!(
        !p.chars().any(char::is_control),
        "the path holds control characters"
    );
    Ok(p)
}

/// The ssh command line rsync should run (`-e`): cx's own for the device, without the
/// target, each word quoted for rsync's own splitting.
fn ssh_command(d: &Device) -> Result<(String, String, Option<String>)> {
    let target = d.target.clone().context("that is this device")?;
    let local = crate::transport::links_of(&serde_json::Value::Array(crate::metrics::addresses()));
    let (c, via) = crate::transport::bulk_ssh(d, &local)?;
    let mut args: Vec<String> = c
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    anyhow::ensure!(
        args.last() == Some(&target),
        "unexpected ssh command for {}",
        d.name
    );
    args.pop();
    let mut words = vec!["ssh".to_string()];
    words.extend(args.iter().map(|a| crate::sessions::quote(a)));
    Ok((words.join(" "), target, via))
}

pub struct Options {
    pub delete: bool,
    pub exclude: Vec<String>,
    pub dry_run: bool,
}

/// rsync's arguments for one sync: DST becomes a copy of SRC. A folder SRC syncs its
/// contents into DST (rsync's trailing-slash rule is not exposed); a single file is
/// copied as it is.
pub fn rsync_args(src: &str, dst: &str, src_is_dir: bool, o: &Options) -> Vec<String> {
    let mut a = vec![
        "-a".to_string(),
        "--partial".into(),
        "--protect-args".into(),
        "--info=progress2,stats1".into(),
    ];
    if o.delete {
        a.push("--delete".into());
    }
    if o.dry_run {
        a.push("--dry-run".into());
    }
    for e in &o.exclude {
        a.push(format!("--exclude={e}"));
    }
    let src = if src_is_dir && !src.ends_with('/') {
        format!("{src}/")
    } else {
        src.to_string()
    };
    a.push(src);
    a.push(dst.to_string());
    a
}

/// `cx sync SRC DST [--delete] [--exclude PAT]… [--dry-run]`: exactly one side remote.
pub fn run(src: &str, dst: &str, o: Options) -> Result<()> {
    let enrolled = crate::store::devices().unwrap_or_default();
    let is_device = |n: &str| enrolled.iter().any(|d| d.name == n || d.id == n);
    let (src, dst) = (side(src, is_device), side(dst, is_device));
    let which = |s: &Side| match s {
        Side::Remote(dev, _) => Some(dev.clone()),
        Side::Local(_) => None,
    };
    let dev = match (which(&src), which(&dst)) {
        (Some(_), Some(_)) => bail!("sync between two other devices: run it on one of them"),
        (None, None) => bail!("one side is DEVICE:PATH (an enrolled device), e.g. odyssey:~/repo"),
        (Some(d), None) | (None, Some(d)) => d,
    };
    let d = crate::device(Some(dev))?;
    anyhow::ensure!(
        which_rsync().is_some(),
        "cx sync needs rsync on this device"
    );
    let (ssh, target, via) = ssh_command(&d)?;
    if let Some(address) = &via {
        eprintln!("cx: syncing over {address} (a direct link to {})", d.name);
    }
    // The device must answer and have rsync itself; a fixed probe, nothing interpolated.
    let probe = crate::store::ssh_mode(&target, crate::store::SshMode::Background)?
        .arg("command -v rsync >/dev/null")
        .stdin(std::process::Stdio::null())
        .output()
        .context("ssh")?;
    anyhow::ensure!(
        probe.status.success(),
        "{} has no rsync (or did not answer): install rsync there, or use `cx copy`",
        d.name
    );
    let local = |p: &str| -> Result<(String, bool)> {
        let path = crate::files::decode_path(&crate::files::encode_path(&absolute(p)?))?;
        Ok((path.display().to_string(), path.is_dir()))
    };
    let (src_arg, dst_arg, src_is_dir) = match (&src, &dst) {
        (Side::Local(s), Side::Remote(_, r)) => {
            let (s, dir) = local(s)?;
            anyhow::ensure!(std::path::Path::new(&s).exists(), "{s} does not exist");
            (s, format!("{target}:{}", remote_path(r)?), dir)
        }
        // From another device SRC is a folder (a single file comes with `cx copy`).
        (Side::Remote(_, r), Side::Local(l)) => {
            (format!("{target}:{}", remote_path(r)?), local(l)?.0, true)
        }
        _ => unreachable!(),
    };
    let args = rsync_args(&src_arg, &dst_arg, src_is_dir, &o);
    let status = std::process::Command::new("rsync")
        .arg("-e")
        .arg(&ssh)
        .args(&args)
        .status()
        .context("rsync")?;
    anyhow::ensure!(status.success(), "rsync failed ({status})");
    Ok(())
}

fn absolute(p: &str) -> Result<std::path::PathBuf> {
    let p = if p == "~" || p.starts_with("~/") {
        let home = std::env::var_os("HOME").context("HOME unavailable")?;
        std::path::PathBuf::from(home).join(p.trim_start_matches('~').trim_start_matches('/'))
    } else {
        std::path::PathBuf::from(p)
    };
    Ok(if p.is_absolute() {
        p
    } else {
        std::env::current_dir()?.join(p)
    })
}

fn which_rsync() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|d| d.join("rsync"))
            .find(|p| p.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sides_are_devices_only_when_enrolled() {
        let is = |n: &str| n == "odyssey";
        assert_eq!(
            side("odyssey:~/repo", is),
            Side::Remote("odyssey".into(), "~/repo".into())
        );
        assert_eq!(side("other:~/repo", is), Side::Local("other:~/repo".into()));
        assert_eq!(side("./a:b", is), Side::Local("./a:b".into()));
        assert_eq!(side("/abs/path", is), Side::Local("/abs/path".into()));
    }

    #[test]
    fn remote_paths_are_absolute_or_home_relative() {
        assert_eq!(remote_path("~").unwrap(), ".");
        assert_eq!(remote_path("~/crane/Library").unwrap(), "crane/Library");
        assert_eq!(remote_path("/data/x").unwrap(), "/data/x");
        assert!(remote_path("relative").is_err());
        assert!(remote_path("/a\nb").is_err());
    }

    #[test]
    fn a_folder_syncs_its_contents() {
        let o = Options {
            delete: true,
            exclude: vec!["Temp/".into()],
            dry_run: false,
        };
        let a = rsync_args("/p/Library", "h:Library", true, &o);
        assert_eq!(
            a,
            [
                "-a",
                "--partial",
                "--protect-args",
                "--info=progress2,stats1",
                "--delete",
                "--exclude=Temp/",
                "/p/Library/",
                "h:Library"
            ]
        );
        let a = rsync_args("/p/file.txt", "h:x", false, &o);
        assert_eq!(a[a.len() - 2], "/p/file.txt");
    }
}
