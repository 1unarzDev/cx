//! Files' places: the browsed device's home and volumes (helper capability
//! `volumes-v1`), drawn as the rail where yazi has its parent column, and as the `M`
//! chooser (yazi's `plugin mount` binding runs it too). A mounted volume opens; one
//! udisks can mount is mounted, then opened; `u` in the chooser unmounts a removable
//! one. Symlinks (`_` relative, as yazi; `-` stays cx's last session, a keymap's
//! `link` binds absolute ones) are here too (`symlink-v1`).
use super::*;

/// One volume as the helper lists it (`volumes::list`).
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub(in crate::ui) struct Volume {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub fs: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub free: Option<u64>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub removable: bool,
    #[serde(default)]
    pub mounted: bool,
}

/// A row of the rail: home, then the volumes.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) struct Place {
    pub label: String,
    /// Where it opens (the helper's encoded path; `~` for home); None until mounted.
    pub path: Option<String>,
    pub volume: Option<Volume>,
}

/// How often the rail asks again while Files is open (a drive plugged in shows up).
const VOLUMES_EVERY: u64 = 15;

impl App {
    fn supports(&self, d: usize, cap: &str) -> bool {
        self.providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == cap))
    }

    /// Ask the browsed device for its volumes, at most every `VOLUMES_EVERY` seconds.
    pub(in crate::ui) fn request_volumes(&mut self, force: bool) {
        let Some(b) = self.browser.as_ref().filter(|b| b.container.is_none()) else {
            return;
        };
        let d = b.device;
        let asked = self.volumes.get(&d).map_or(0, |(_, at)| *at);
        let now = transport::now();
        if self.supports(d, "volumes-v1")
            && (force || now.saturating_sub(asked) >= VOLUMES_EVERY)
            && self.send(d, Operation::Volumes)
        {
            let v = self.volumes.remove(&d).map(|(v, _)| v).unwrap_or_default();
            self.volumes.insert(d, (v, now));
        }
    }

    /// The browsed device's places (none in a container: its own filesystem).
    pub(in crate::ui) fn places(&self) -> Vec<Place> {
        let Some(b) = self.browser.as_ref().filter(|b| b.container.is_none()) else {
            return Vec::new();
        };
        let Some((vols, _)) = self.volumes.get(&b.device) else {
            return Vec::new();
        };
        let mut out = vec![Place {
            label: "home".into(),
            path: Some("~".into()),
            volume: None,
        }];
        out.extend(vols.iter().map(|v| Place {
            label: safe_label(&v.label),
            path: v.path.clone(),
            volume: Some(v.clone()),
        }));
        out
    }

    /// The place the browsed folder is in: the volume with the longest path holding
    /// it, except that under home (the listing says `~`) home wins over `/` and a
    /// top-level volume such as `/home`.
    pub(in crate::ui) fn place_here(&self, places: &[Place]) -> Option<usize> {
        let b = self.browser.as_ref()?;
        let here = crate::files::decode_path(&b.path).ok()?;
        let best = places
            .iter()
            .enumerate()
            .filter(|(_, p)| p.path.as_deref() != Some("~"))
            .filter_map(|(i, p)| {
                let at = crate::files::decode_path(p.path.as_deref()?).ok()?;
                here.starts_with(&at).then(|| (i, at.components().count()))
            })
            .max_by_key(|&(_, n)| n);
        let home = places.iter().position(|p| p.path.as_deref() == Some("~"));
        match best {
            Some((_, n)) if n <= 2 && b.display_path.starts_with('~') => home,
            Some((i, _)) => Some(i),
            None if b.display_path.starts_with('~') => home,
            None => None,
        }
    }

    /// Open place `i`: go there, or mount it first.
    pub(in crate::ui) fn open_place(&mut self, i: usize) {
        let Some(d) = self.browser.as_ref().map(|b| b.device) else {
            return;
        };
        let Some(p) = self.places().into_iter().nth(i) else {
            return;
        };
        if let Some(path) = p.path {
            self.yz.popup = None;
            self.yazi_cd(d, path);
            return;
        }
        let Some(dev) = p.volume.and_then(|v| v.device) else {
            return;
        };
        if self.mounting.is_some() {
            return;
        }
        if self.send(
            d,
            Operation::Mount {
                device: dev.clone(),
                mount: true,
            },
        ) {
            self.mounting = Some((d, dev));
            self.set_notice(format!("Mounting {}…", p.label));
        }
    }

    /// Unmount place `i` (a mounted removable volume); Files leaves it first.
    pub(in crate::ui) fn unmount_place(&mut self, i: usize) {
        let Some(d) = self.browser.as_ref().map(|b| b.device) else {
            return;
        };
        let Some(p) = self.places().into_iter().nth(i) else {
            return;
        };
        let Some(v) = p.volume.filter(|v| v.mounted) else {
            return;
        };
        let Some(dev) = v.device.filter(|_| v.removable) else {
            self.set_notice(format!(
                "{} is not a removable drive · cx leaves it mounted",
                p.label
            ));
            return;
        };
        if self.mounting.is_some() {
            return;
        }
        // (Out of it first: a folder open on it would keep it busy.)
        if self.place_here(&self.places()) == Some(i) {
            self.yazi_cd(d, "~".into());
        }
        if self.send(
            d,
            Operation::Mount {
                device: dev.clone(),
                mount: false,
            },
        ) {
            self.mounting = Some((d, dev));
            self.set_notice(format!("Unmounting {}…", p.label));
        }
    }

    /// A `Volumes`, `Mount` or `Symlink` reply.
    pub(in crate::ui) fn apply_places_reply(&mut self, d: usize, op: &Operation, value: Value) {
        match op {
            Operation::Volumes => {
                let vols: Vec<Volume> = value["volumes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(96)
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect();
                let asked = self
                    .volumes
                    .get(&d)
                    .map_or_else(transport::now, |(_, at)| *at);
                self.volumes.insert(d, (vols, asked));
            }
            Operation::Mount { device, mount } => {
                self.mounting = None;
                let label = self
                    .volumes
                    .get(&d)
                    .and_then(|(v, _)| v.iter().find(|v| v.device.as_ref() == Some(device)))
                    .map_or_else(|| device.clone(), |v| safe_label(&v.label));
                if *mount {
                    if let Some(path) = value["path"].as_str() {
                        self.set_notice(format!("Mounted {label}"));
                        if matches!(self.yz.popup, Some(YPop::Volumes { .. })) {
                            self.yz.popup = None;
                        }
                        self.yazi_cd(d, path.to_owned());
                    }
                } else {
                    self.set_notice(format!("Unmounted {label} · safe to remove"));
                }
                self.request_volumes(true);
            }
            Operation::Symlink { .. } => {
                self.browser_cache.retain(|(dd, _, _), _| *dd != d);
                if self.browser.as_ref().is_some_and(|b| b.device == d) {
                    self.refresh_browser();
                }
            }
            _ => {}
        }
    }

    /// A failed `Mount`: the chooser may try again.
    pub(in crate::ui) fn mount_failed(&mut self) {
        self.mounting = None;
    }

    /// `M` (and yazi's `plugin mount`): the volumes chooser.
    pub(super) fn volumes_popup(&mut self) {
        let Some(b) = self.browser.as_ref() else {
            return;
        };
        if b.container.is_some() {
            self.set_notice("A container's volumes are its own · open the device's Files".into());
            return;
        }
        let d = b.device;
        if !self.supports(d, "volumes-v1") {
            self.set_notice(format!(
                "{}'s cx is older · update it to list its volumes",
                safe_label(&self.devices[d].name)
            ));
            return;
        }
        self.request_volumes(true);
        let here = self.place_here(&self.places());
        self.yz.popup = Some(YPop::Volumes {
            selected: here.unwrap_or(0),
        });
    }

    /// The chooser's rows: (label, detail, can unmount).
    pub(super) fn volume_rows(&self) -> Vec<String> {
        self.places()
            .iter()
            .map(|p| {
                let detail = match &p.volume {
                    None => "~".to_string(),
                    Some(v) if v.mounted => {
                        let size = render::readable_size(v.size);
                        let free = v.free.map(render::readable_size).unwrap_or_default();
                        let eject = if v.removable && v.device.is_some() {
                            "  · u unmounts"
                        } else {
                            ""
                        };
                        format!("{free} free of {size}{eject}")
                    }
                    Some(v) => format!("{} {} · ⏎ mounts", v.fs, render::readable_size(v.size)),
                };
                format!("{:<14} {detail}", p.label)
            })
            .collect()
    }

    /// `_` (or a keymap's `link`): a symlink here to each yanked entry (relative to this
    /// folder, or absolute), on the same device.
    pub(super) fn link_yanked(&mut self, relative: bool) {
        let Some(b) = self.browser.as_ref() else {
            return;
        };
        let (d, dir) = (b.device, b.path.clone());
        let Some(c) = self.clipboard.as_ref() else {
            self.set_notice("Yank files first (y), then _ links them here".into());
            return;
        };
        if c.device != d || b.container.is_some() || c.container.is_some() {
            self.set_notice("Links point within one device · yank on this one".into());
            return;
        }
        if !self.supports(d, "symlink-v1") {
            self.set_notice(format!(
                "{}'s cx is older · update it to make links",
                safe_label(&self.devices[d].name)
            ));
            return;
        }
        let Ok(here) = crate::files::decode_path(&dir) else {
            return;
        };
        let mut ops = Vec::new();
        for e in &c.entries {
            let Ok(src) = crate::files::decode_path(&e.path) else {
                continue;
            };
            let Some(name) = src.file_name() else {
                continue;
            };
            let target = if relative {
                relative_to(&src, &here)
            } else {
                src.clone()
            };
            ops.push((
                d,
                Operation::Symlink {
                    path: crate::files::encode_path(&here.join(name)),
                    target: crate::files::encode_path(&target),
                },
            ));
        }
        let n = ops.len();
        self.queue_file_actions(ops);
        self.set_notice(format!(
            "Linking {n} {} here{}",
            if n == 1 { "entry" } else { "entries" },
            if relative { " (relative)" } else { "" }
        ));
    }
}

/// `to` as a path relative to the folder `from` (both absolute).
fn relative_to(to: &std::path::Path, from: &std::path::Path) -> std::path::PathBuf {
    let a: Vec<_> = to.components().collect();
    let b: Vec<_> = from.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut out = std::path::PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &a[common..] {
        out.push(c);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::relative_to;
    use std::path::Path;

    #[test]
    fn relative_links_climb_to_the_common_folder() {
        let r = |a: &str, b: &str| relative_to(Path::new(a), Path::new(b));
        assert_eq!(
            r("/home/u/cx/src/a.rs", "/home/u/notes"),
            Path::new("../cx/src/a.rs")
        );
        assert_eq!(r("/home/u/a", "/home/u"), Path::new("a"));
        assert_eq!(r("/data/x", "/home/u"), Path::new("../../data/x"));
    }
}
