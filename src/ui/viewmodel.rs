//! `ViewModel::from(&App)`: the App's real state mapped into the view layer's state
//! (`views::LabState`), plus the screen, focus and selection to draw. Pure: it reads the
//! App and never dispatches a request. Device ids in the view-model are device indexes
//! (`"0"`, `"1"`, ...), so tap actions resolve without parsing user-controlled ids.
use super::actions::PaletteTarget;
use super::views::{
    Access, ColorLevel, DeviceStatus, EdgeKind, FileKind, FileNode, LabCaps, LabDevice, LabEdge,
    LabFiles, LabInvite, LabMesh, LabNotice, LabPreview, LabSecret, LabSecretEntry, LabSession,
    LabState, LabTransfer, LabView, NoticeKind, PaletteRow, Pane, PreviewKind, Provider,
    SessionState, Theme, NEVER_SEEN,
};
use super::*;

pub(super) struct ViewModel {
    pub view: LabView,
    pub state: LabState,
    pub caps: LabCaps,
    /// Draw the palette over `view` (the palette is an overlay on every screen).
    pub palette: Option<String>,
}

/// The view-model id of device `i`.
pub(super) fn dev_id(i: usize) -> String {
    i.to_string()
}
/// The device index behind a view-model id.
pub(super) fn dev_index(id: &str) -> Option<usize> {
    id.parse().ok()
}

impl From<&App> for ViewModel {
    fn from(app: &App) -> Self {
        let mut caps = terminal_caps();
        caps.frame = app.transfer_frame as u32;
        let devices = devices(app);
        let state = LabState {
            fixture: "app",
            viewer: dev_id(app.local_index()),
            meshes: meshes(app, &devices),
            edges: edges(app, &devices),
            // No view draws lan neighbours yet: none built each frame.
            neighbors: Vec::new(),
            devices,
            sessions: sessions(app),
            files: files(app),
            secrets: secrets(app),
            invite: invite(app),
            secret_entry: app.secret_entry.as_ref().map(|e| LabSecretEntry {
                name: safe_label(&e.name),
                naming: e.naming,
                typed: e.value.chars().count(),
                var: e.var.as_deref().map(safe_label),
            }),
            notifications: notices(app),
            transfers: transfers(app),
            ended: ended(app),
            palette: (app.input == Some(Input::Palette)).then(|| palette(app)),
            palette_prompt: app
                .launch_where
                .filter(|_| app.input == Some(Input::Palette))
                .map(|(d, agent, resume)| {
                    // (The New card's folder: no agent chosen yet.)
                    let (agent, resume) = match app.card_where {
                        Some(_) => ("new session", false),
                        None => (agent, resume),
                    };
                    let verb = if resume { "resume " } else { "" };
                    // (The agent as people call it: `antigravity`, not `agy`.)
                    let agent = crate::model::agent(agent)
                        .map_or_else(|| agent.to_owned(), |a| a.label.to_lowercase());
                    if d == app.local_index() {
                        format!("{verb}{agent} in")
                    } else {
                        format!("{verb}{agent} on {} in", safe_label(&app.devices[d].name))
                    }
                }),
            palette_pick: app.card_where.is_none()
                && app.launch_where.is_some_and(|(_, agent, _)| {
                    crate::model::agent(agent).is_some_and(|a| a.resume_pick.is_some())
                }),
            palette_account: app.launch_where.is_some_and(|(d, agent, _)| {
                agent == crate::model::CLAUDE.id
                    && app
                        .claude_accounts
                        .get(&d)
                        .is_some_and(|(a, _)| !a.is_empty())
            }),
        };
        let view = screen(app, &state, &mut caps);
        let motion = app.motion.motion(std::time::Instant::now(), |id| {
            state.devices.iter().position(|d| d.id == id)
        });
        // The highlight's glide is every map's with the keys (the picker's, a device's
        // LINKS); the root's (between devices) is every map's.
        caps.motion = if matches!(view, LabView::Hub | LabView::DeviceFocus(_))
            && caps.focus == Some(Pane::Graph)
        {
            motion
        } else {
            views::Motion {
                from: None,
                t: 0,
                ..motion
            }
        };
        caps.scroll = views::TileScroll {
            glide: !app.motion.reduced(),
            ..app.tile_scroll.get()
        };
        ViewModel {
            view,
            palette: (app.input == Some(Input::Palette)).then(|| app.text.clone()),
            state,
            caps,
        }
    }
}

/// The terminal's tier, theme and glyph set as the view layer names them.
pub(super) fn terminal_caps() -> LabCaps {
    let c = caps::caps();
    LabCaps {
        color: match c.color {
            caps::ColorDepth::TrueColor => ColorLevel::Truecolor,
            caps::ColorDepth::Ansi256 => ColorLevel::C256,
            caps::ColorDepth::Ansi16 => ColorLevel::C16,
            caps::ColorDepth::None => ColorLevel::None,
        },
        unicode: c.unicode,
        pills: c.pills,
        theme: match c.background {
            caps::Background::Dark => Theme::Dark,
            caps::Background::Light => Theme::Light,
        },
        ..LabCaps::default()
    }
}

/// Which screen to draw, with its focus and selection set on `caps`.
fn screen(app: &App, state: &LabState, caps: &mut LabCaps) -> LabView {
    caps.stop = app.stop_armed.is_some();
    caps.shift = app.shift_held;
    if app.help {
        // The table for the screen it was opened over.
        caps.focus = match app.view {
            _ if app.edge.is_some() => Some(Pane::Custom("edge")),
            View::Work if app.device > 0 => Some(Pane::Custom("device")),
            View::Files => Some(Pane::Files),
            _ => None,
        };
        return LabView::Help;
    }
    if app.invite.is_some() {
        return LabView::JoinCode;
    }
    if let Some(e) = &app.edge {
        caps.selected = e.lane;
        return LabView::EdgeEditor(e.id.clone());
    }
    let session_id = app
        .selected_session()
        .map(|(_, s)| workspaces::runtime_key(&s));
    if app.peek {
        if let Some(id) = &session_id {
            caps.focus = Some(Pane::Custom("peek"));
            return LabView::SessionPeek(id.clone());
        }
    }
    match app.view {
        _ if app.onboarding() => LabView::Onboarding,
        View::Work if app.device > 0 => {
            let d = app.device - 1;
            let id = dev_id(d);
            let list: Vec<&LabSession> = state.sessions_on(&id).collect();
            caps.selected = session_id
                .and_then(|id| list.iter().position(|x| x.id == id))
                .unwrap_or(list.len());
            if app.stop_armed.is_some() {
                caps.focus = Some(Pane::Custom("stop"));
            } else if app.outside_focused() {
                caps.focus = Some(Pane::Custom("outside"));
            }
            // Its LINKS focused: `selected` is the selected device (`link_index`).
            if let Some(n) = &app.device_link {
                caps.focus = Some(Pane::Graph);
                caps.selected = state.link_index(&id, n);
            }
            LabView::DeviceFocus(id)
        }
        View::Files => {
            let preview = app.browser.as_ref().is_some_and(|b| b.preview.is_some());
            if app.send_pick {
                caps.focus = Some(Pane::Dialog);
            }
            if preview {
                LabView::FilePreview
            } else {
                LabView::Files
            }
        }
        View::Secrets => {
            caps.selected = app.secret_selected;
            LabView::Secrets
        }
        _ => {
            caps.focus = Some(Pane::Graph);
            let order = app.hub_order.borrow();
            let want = app
                .hub_device
                .clone()
                .unwrap_or_else(|| dev_id(app.local_index()));
            caps.selected = order.iter().position(|id| *id == want).unwrap_or(0);
            LabView::Hub
        }
    }
}

fn status(app: &App, d: usize) -> (DeviceStatus, String, u32) {
    let w = &app.work[d];
    let age = transport::now().saturating_sub(w.fetched);
    // The last sighting: this run's listing, else one from an earlier run.
    let last = w
        .fetched
        .max(app.seen.get(&app.devices[d].id).copied().unwrap_or(0));
    // Never seen: no sighting to age (an age from the epoch read as `20770d`).
    let secs = if last == 0 {
        NEVER_SEEN
    } else {
        u32::try_from(transport::now().saturating_sub(last)).unwrap_or(u32::MAX - 1)
    };
    let listed = || {
        // Outside terminals are offered for adoption, not managed sessions.
        let n = w.sessions.iter().filter(|s| !outside_tmux(s)).count();
        // Within the refresh's own minute it says "just now": a seconds counter would
        // redraw an idle screen every second.
        let when = if age < 60 {
            "just now".to_string()
        } else {
            format!(
                "{} ago",
                super::views::fmt::age(u32::try_from(age).unwrap_or(u32::MAX - 1))
            )
        };
        format!("{n} session{} listed {when}", if n == 1 { "" } else { "s" })
    };
    if let Some(e) = &w.error {
        let seen = if last == 0 {
            "never seen".to_string()
        } else {
            format!("last seen {} ago", super::views::fmt::age(secs))
        };
        return (
            DeviceStatus::Down,
            format!("{} · {seen}", safe_label(reason(e))),
            secs,
        );
    }
    if w.fetched == 0 {
        let word = if w.loading {
            "checking"
        } else {
            "not checked yet"
        };
        let status = if app.devices[d].target.is_none() {
            DeviceStatus::Local
        } else {
            DeviceStatus::Unknown
        };
        return (status, word.into(), secs);
    }
    if app.devices[d].target.is_none() {
        return (DeviceStatus::Local, listed(), secs);
    }
    if age > 60 {
        return (DeviceStatus::Stale, listed(), secs);
    }
    (DeviceStatus::Online, listed(), secs)
}

fn devices(app: &App) -> Vec<LabDevice> {
    let letters = app.hotkeys();
    // Identity hues by a stable hash of the device id (spec 4.1); while there are hues
    // to spare, a collision takes the next free one in listing order.
    let mut taken = [false; super::theme::SWATCHES as usize];
    let spare = app.devices.len() <= taken.len();
    let mut hue = |id: &str| {
        let mut h = usize::from(super::theme::swatch_index(id));
        while spare && taken[h] {
            h = (h + 1) % taken.len();
        }
        taken[h] = true;
        h as u8
    };
    app.devices
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (status, mut evidence, observed_secs) = status(app, i);
            // A remote device's access posture is part of how it is reached.
            if d.target.is_some() && app.device_policy(i).access == store::AccessMode::Directed {
                evidence.push_str(" · single-direction");
            }
            // Reached on a remembered address because its own name failed: said quietly.
            let via = d
                .target
                .as_deref()
                .and_then(store::via)
                .map(|v| safe_label(&v));
            if let Some(v) = &via {
                evidence.push_str(&format!(" · via {v}"));
            }
            let vitals = app.vitals.get(&d.id);
            // The link as measured: last round trip, its jitter and any loss.
            if let Some((Some(ms), _, loss, jitter)) = vitals.map(|v| v.link()) {
                evidence.push_str(&format!(" · {ms:.0}ms"));
                if let Some(j) = jitter {
                    evidence.push_str(&format!(" ±{j:.0}"));
                }
                if loss > 0.0 {
                    evidence.push_str(&format!(" · {:.0}% lost", loss * 100.0));
                }
            }
            LabDevice {
                id: dev_id(i),
                name: safe_label(&d.name),
                hotkey: letters.get(&d.id).copied().unwrap_or(' '),
                hue: hue(&d.id),
                os: vitals.map(|v| v.os()).unwrap_or_default(),
                account: safe_label(&d.account),
                host: safe_label(&d.host),
                status,
                evidence,
                why: app.work[i]
                    .error
                    .as_deref()
                    .map(short_reason)
                    .unwrap_or_default()
                    .into(),
                via,
                observed_secs,
                // Live figures only while the device answers.
                metrics: vitals
                    .filter(|_| status != DeviceStatus::Down)
                    .and_then(|v| v.metrics()),
                meshes: app
                    .meshes
                    .iter()
                    .filter(|m| {
                        m.members
                            .iter()
                            .any(|x| vitals::member_device(&app.devices, x) == Some(i))
                    })
                    .map(|m| m.id.clone())
                    .collect(),
                joined_via: None,
                core: app.device_policy(i).access == store::AccessMode::Core,
                caps: app.providers.get(&i).map_or_else(Vec::new, |(caps, _)| {
                    let has = |c: &str| caps.iter().any(|x| x == c);
                    let mut v = vec!["shell".to_string()];
                    v.extend(
                        crate::model::AGENTS
                            .iter()
                            .map(|a| (a.id, a.id))
                            .chain([("containers-v1", "containers")])
                            .filter(|(c, _)| has(c))
                            .map(|(_, w)| w.to_string()),
                    );
                    v
                }),
                recent: app
                    .launch_items(i)
                    .1
                    .iter()
                    .map(|p| safe_label(&tilde(p, &d.account, d.target.is_none())))
                    .collect(),
                start: match app.launch_dir(i) {
                    home if home == "~" => home,
                    dir => {
                        let dir = crate::files::decode_path(&dir)
                            .map_or(dir, |p| p.to_string_lossy().into_owned());
                        safe_label(&tilde(&dir, &d.account, d.target.is_none()))
                    }
                },
                outside: app.outside_count(i),
                outside_open: app.outside_open == Some(i),
            }
        })
        .collect()
}

/// The meshes with a device of ours in them, members as view-model ids.
fn meshes(app: &App, devices: &[LabDevice]) -> Vec<LabMesh> {
    app.meshes
        .iter()
        .filter_map(|m| {
            let members: Vec<String> = devices
                .iter()
                .filter(|d| d.meshes.contains(&m.id))
                .map(|d| d.id.clone())
                .collect();
            (!members.is_empty()).then(|| LabMesh {
                id: m.id.clone(),
                name: safe_label(&m.name),
                backend: m.backend,
                healthy: true,
                detail: format!("{} of {} members here", members.len(), m.members.len()),
                members,
            })
        })
        .collect()
}

fn access(a: crate::edges::Access) -> Access {
    match a {
        crate::edges::Access::Key => Access::Key,
        crate::edges::Access::Password | crate::edges::Access::Unmanaged => Access::Password,
        crate::edges::Access::Refused => Access::Denied,
    }
}

/// The stored edge graph (`edges::graph`, loaded by the controller), by device index. A
/// link this device reaches through an enrolled relay (its route's last hop) is a jump
/// through that relay; the others ride a mesh or the lan when there is evidence of it.
fn edges(app: &App, devices: &[LabDevice]) -> Vec<LabEdge> {
    let local = app.local_index();
    let member_of: Vec<&Vec<String>> = devices.iter().map(|d| &d.meshes).collect();
    let index = |id: &str| {
        if id == crate::edges::LOCAL {
            Some(local)
        } else {
            app.devices.iter().position(|d| d.id == id)
        }
    };
    let up = |a: usize, b: usize| {
        [a, b]
            .iter()
            .all(|&d| app.devices[d].target.is_none() || status(app, d).0 == DeviceStatus::Online)
    };
    let mut out: Vec<LabEdge> = app
        .edge_views
        .iter()
        .filter_map(|e| {
            let (a, b) = (index(&e.from)?, index(&e.to)?);
            let far = if a == local { b } else { a };
            let relay = [a, b]
                .contains(&local)
                .then(|| app.network_jump_routes.get(&far)?.as_ref()?.last())
                .flatten()
                .and_then(|hop| {
                    app.devices
                        .iter()
                        .position(|d| d.target.as_deref() == Some(hop.as_str()))
                });
            let mine = [a, b].contains(&local);
            // The network the link rides, by evidence: a jump through a relay; an SSH
            // address that is a mesh's overlay address; the lan; mesh membership.
            let kind = match relay {
                Some(j) => EdgeKind::Jump(dev_id(j)),
                None if !mine => EdgeKind::Direct,
                None => match vitals::mesh_route(&app.meshes, &app.devices[far]) {
                    Some(m) => EdgeKind::Mesh(app.meshes[m].id.clone()),
                    None if vitals::on_lan(app.network.get(&local), &app.devices[far]) => {
                        EdgeKind::Lan
                    }
                    None => member_of
                        .get(far)
                        .and_then(|m| m.first())
                        .map_or(EdgeKind::Direct, |m| EdgeKind::Mesh(m.clone())),
                },
            };
            // Round trips are measured from here: the viewer's own links carry them,
            // a jump's last leg the part beyond its relay.
            let link = |d: usize| app.vitals.get(&app.devices[d].id).map(|v| v.link());
            let (mut rtt_ms, rtt_hist, loss) = match link(far).filter(|_| mine) {
                Some((ms, hist, loss, _)) => (ms, hist, loss),
                None => (None, Vec::new(), 0.0),
            };
            if let (Some(j), Some(ms)) = (relay, rtt_ms) {
                if let Some((Some(first), ..)) = link(j) {
                    rtt_ms = Some((ms - first).max(0.1));
                }
            }
            Some(LabEdge {
                id: format!("{a}-{b}"),
                from: dev_id(a),
                to: dev_id(b),
                kind,
                forward: access(e.forward.access),
                reverse: access(e.reverse.access),
                up: up(a, b),
                rtt_ms,
                rtt_hist,
                loss,
            })
        })
        .collect();
    // The link the editor has open, when nothing is recorded for it yet: unmanaged both
    // ways (a password), as its first change is planned from. The sheet always shows
    // the link its keys change.
    let open = app.edge.as_ref().and_then(|e| {
        let (a, b) = e.id.split_once('-')?;
        let (a, b): (usize, usize) = (a.parse().ok()?, b.parse().ok()?);
        (a.max(b) < app.devices.len()).then_some((a, b))
    });
    if let Some((a, b)) = open {
        let (f, t) = (dev_id(a), dev_id(b));
        if !out
            .iter()
            .any(|e| (e.from == f && e.to == t) || (e.from == t && e.to == f))
        {
            out.push(LabEdge {
                id: format!("{a}-{b}"),
                from: f,
                to: t,
                kind: EdgeKind::Direct,
                forward: Access::Password,
                reverse: Access::Password,
                up: up(a, b),
                rtt_ms: None,
                rtt_hist: Vec::new(),
                loss: 0.0,
            });
        }
    }
    out
}

/// Idle this long (no output on its device's own clock) a managed session counts as
/// stale: two days.
pub(super) const STALE_SECS: u64 = 2 * 24 * 3600;
/// A managed session idle for `STALE_SECS` or more, not pinned and not working or
/// waiting on you: shown as stale, and `⌫ *` stops every one on its device.
pub(super) fn is_stale(app: &App, d: usize, s: &Session) -> bool {
    !s.external
        && !app.pinned(d, s)
        && s.idle_seconds.is_some_and(|i| i >= STALE_SECS)
        && session_state(app, d, s) == SessionState::Idle
}
/// How long ago a managed session started: its tmux `session_created` (the head of
/// `started`, the device's epoch seconds; a skew of minutes is nothing at this scale).
fn managed_age(s: &Session) -> Option<u32> {
    let created: u64 = s.started.split_once(':')?.0.parse().ok()?;
    let now = transport::now();
    (created <= now + 300).then(|| now.saturating_sub(created).min(u64::from(u32::MAX)) as u32)
}
/// Each device's pulse for the map's pings (keyed like the view model's devices):
/// whether it answers, and its cx sessions waiting on you or working.
pub(super) fn pulses(app: &App) -> Vec<(String, super::motion::Pulse)> {
    (0..app.work.len().min(app.devices.len()))
        .map(|d| {
            let up = match status(app, d).0 {
                DeviceStatus::Local | DeviceStatus::Online => Some(true),
                DeviceStatus::Down => Some(false),
                DeviceStatus::Stale | DeviceStatus::Unknown => None,
            };
            let mut p = super::motion::Pulse {
                up,
                ..Default::default()
            };
            for s in app.work[d]
                .sessions
                .iter()
                .filter(|s| !super::is_discovered_external(s))
            {
                p.sessions += 1;
                match session_state(app, d, s) {
                    SessionState::AwaitingInput => p.waiting += 1,
                    SessionState::Working => p.working += 1,
                    _ => {}
                }
            }
            (dev_id(d), p)
        })
        .collect()
}

fn session_state(app: &App, d: usize, s: &Session) -> SessionState {
    match app.session_status(d, s) {
        // A fresh listing without it: ended.
        "not seen" => return SessionState::Exited,
        // An unreachable device or an old listing: no evidence either way.
        status if !status.starts_with('+') => return SessionState::Unknown,
        _ => {}
    }
    if pane_ended(s) {
        return SessionState::Exited;
    }
    // Activity from an old listing says nothing about now.
    if s.activity.is_some() && !session_activity_current(app, d) {
        return SessionState::Unknown;
    }
    match s.activity.as_deref() {
        Some("waiting") => SessionState::AwaitingInput,
        _ if session_busy(s) && s.provider != "shell" => SessionState::Working,
        _ if session_busy(s) => SessionState::Running,
        _ => SessionState::Idle,
    }
}

/// A listed cx session whose shown pane has ended: what it ran is gone (its process
/// start reads `unknown`), so it can only be stopped, never attached or previewed.
pub(super) fn pane_ended(s: &Session) -> bool {
    !s.external && s.started.ends_with(":unknown")
}

/// Every live session, in each device's listing order (its slots), with its last frame
/// from memory (the live preview's for the selected one).
fn sessions(app: &App) -> Vec<LabSession> {
    let live = app
        .selected_session()
        .map(|(d, s)| (d, workspaces::runtime_key(&s)));
    let mut out = Vec::new();
    for d in 0..app.work.len().min(app.devices.len()) {
        // Its tiles, then (while OUTSIDE CX is open) its outside terminals' rows.
        let outside = if app.outside_open == Some(d) {
            app.outside_rows(d)
        } else {
            Vec::new()
        };
        let rows = app
            .slot_keys(d)
            .into_iter()
            .map(|(s, k)| (s, k, false))
            .chain(outside.into_iter().map(|s| (s, None, true)));
        // (Pinned tiles come first, so their places count up from 1.)
        let mut pins = 0u8;
        for (s, slot, outside_row) in rows {
            let pinned = app.pinned(d, s);
            if pinned {
                pins = pins.saturating_add(1);
            }
            let key = workspaces::runtime_key(s);
            let (screen, cols) = if pane_ended(s) {
                (Vec::new(), 0)
            } else if live.as_ref() == Some(&(d, key.clone()))
                && !app.session_preview_lines().is_empty()
            {
                (
                    app.session_preview_lines().to_vec(),
                    app.session_preview_cols(),
                )
            } else {
                app.remembered_frame(d, s)
                    .map(|(lines, cols)| (lines.to_vec(), cols))
                    .unwrap_or_default()
            };
            // A session in a container says which (devcontainer, Docker, ...).
            let mut title = session_preview::label(s);
            if s.container.is_some() && s.provider == "shell" {
                title = format!("{title} · {}", menus::session_label(app, d, s));
            }
            // A replacing handoff: the old one says where it went, the new one its place.
            if let Some(next) = &s.successor {
                title = match successor_label(app, next) {
                    Some(name) => format!("handed off → {name}"),
                    None => "handed off".into(),
                };
            } else {
                title.push_str(&crate::succession::mark(s.generation, ascii()));
            }
            let external = outside_tmux(s);
            let note = if app.work[d].error.is_some() {
                Some(status(app, d).1)
            } else if external {
                Some(external_note(app, d))
            } else if pane_ended(s) {
                Some("ended · ⌫ ⌫ removes it".to_string())
            } else {
                None
            };
            // An outside terminal's age (it has no tmux activity clock): its start on the
            // device's own uptime clock.
            let age = external
                .then(|| {
                    let ticks: u64 = s.started.strip_prefix("ext:")?.parse().ok()?;
                    let up = app.vitals.get(&app.devices[d].id)?.uptime_now()?;
                    Some(up.saturating_sub(ticks / 100).min(u64::from(u32::MAX)) as u32)
                })
                .flatten();
            out.push(LabSession {
                external,
                note,
                title,
                device: dev_id(d),
                provider: Provider::of(&s.provider),
                state: session_state(app, d, s),
                // An unknown folder is evidence, never a path.
                cwd: if s.directory.is_empty() {
                    "? folder".into()
                } else {
                    safe_label(&tilde(
                        &s.directory,
                        &s.account,
                        app.devices[d].target.is_none(),
                    ))
                },
                command: safe_label(&s.provider),
                last_activity_secs: age
                    .unwrap_or(s.idle_seconds.unwrap_or(0).min(u64::from(u32::MAX)) as u32),
                age_secs: age.or_else(|| managed_age(s)).unwrap_or(0),
                activity: app
                    .session_list
                    .levels(&app.devices[d], s, transport::now()),
                clients: 0,
                unread: false,
                screen,
                screen_cols: cols,
                id: key,
                key: slot,
                outside_row,
                pinned,
                pin_order: if pinned { pins } else { 0 },
                pin_here: pinned && app.pinned_here_only(d),
                stale: is_stale(app, d, s),
                handed_off: s.successor.is_some(),
                leaving: app
                    .leaving
                    .as_ref()
                    .filter(|l| l.d == d && l.key == workspaces::runtime_key(s))
                    .and_then(|l| l.progress(std::time::Instant::now()))
                    .map_or(0, |t| (t * 1000.0).max(1.0) as u16),
            });
        }
    }
    out
}

/// The name of the successor a handoff value names, among the sessions listed.
fn successor_label(app: &App, value: &str) -> Option<String> {
    let (_, key) = crate::succession::parse_successor(value)?;
    let s = app
        .work
        .iter()
        .flat_map(|w| &w.sessions)
        .find(|s| workspaces::runtime_key(s) == key)?;
    Some(session_preview::label(s) + &crate::succession::mark(s.generation, ascii()))
}

/// What an outside terminal's tile says: how Enter adopts it into cx (or exactly why it
/// cannot yet), and why there is no screen.
fn external_note(app: &App, d: usize) -> String {
    let caps = app
        .providers
        .get(&d)
        .map(|(caps, _)| caps.as_slice())
        .unwrap_or(&[]);
    let has = |c: &str| caps.iter().any(|x| x == c);
    let action = if has("adopt-reptyr-v1") {
        "outside cx · ⏎ adopt".to_string()
    } else if has("adopt-session-v1") {
        match app.adoption_unavailable.get(&d) {
            // (Yama scope 3: no relay can help; say so instead of offering one.)
            Some(why) if !why.contains("install") => format!("outside cx · cannot adopt: {why}"),
            _ => "outside cx · ⏎ installs cx-reptyr (release asset) to adopt".to_string(),
        }
    } else if caps.is_empty() {
        "outside cx · checking whether it can be adopted".to_string()
    } else {
        "outside cx · update cx on this device to adopt".to_string()
    };
    format!("{action}\nno preview: cx cannot read a plain terminal's screen")
}

/// A failure in a word, for the map's quiet row under a device.
fn short_reason(e: &str) -> &'static str {
    let e = e.to_ascii_lowercase();
    if e.contains("re-pair") {
        "re-pair"
    } else if e.contains("does not resolve") {
        "dns"
    } else if e.contains("refused") {
        "refused"
    } else if e.contains("timed out") {
        "timeout"
    } else if e.contains("host identity") || e.contains("host key") {
        "host key"
    } else if e.contains("authentication") {
        "auth"
    } else if e.contains("helper unavailable") {
        "no helper"
    } else {
        "down"
    }
}

/// The newest session that ended on each device with nothing running (its launch
/// panel's resume row).
fn ended(app: &App) -> Vec<LabSession> {
    let now = transport::now();
    (0..app.devices.len().min(app.work.len()))
        .filter_map(|d| {
            let (s, at) = app.launch_items(d).0?;
            Some(LabSession {
                id: workspaces::runtime_key(s),
                title: session_preview::label(s),
                device: dev_id(d),
                provider: Provider::of(&s.provider),
                state: SessionState::Exited,
                cwd: if s.directory.is_empty() {
                    "? folder".into()
                } else {
                    safe_label(&tilde(
                        &s.directory,
                        &s.account,
                        app.devices[d].target.is_none(),
                    ))
                },
                command: safe_label(&s.provider),
                last_activity_secs: now.saturating_sub(at).min(u64::from(u32::MAX)) as u32,
                age_secs: 0,
                activity: Vec::new(),
                clients: 0,
                unread: false,
                screen: Vec::new(),
                screen_cols: 0,
                external: false,
                note: None,
                key: None,
                outside_row: false,
                pinned: app.pinned(d, s),
                pin_order: 0,
                pin_here: false,
                stale: false,
                handed_off: false,
                leaving: 0,
            })
        })
        .collect()
}

/// A session's folder with its home as `~`: this host's $HOME, or the account's usual
/// home on any host (`/home/<account>`, `/Users/<account>`, `/root`).
pub(super) fn tilde(dir: &str, account: &str, local: bool) -> String {
    let home = std::env::var("HOME").ok().filter(|_| local);
    let homes = [
        home,
        Some(format!("/home/{account}")),
        Some(format!("/Users/{account}")),
        (account == "root").then(|| "/root".to_string()),
    ];
    for h in homes.into_iter().flatten().filter(|h| h.len() > 1) {
        if let Some(rest) = dir.strip_prefix(h.trim_end_matches('/')) {
            if rest.is_empty() || rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    dir.to_string()
}

/// Rows on either side of the selection the Files view is given.
const WINDOW: usize = 256;

fn files(app: &App) -> LabFiles {
    let Some(b) = app.browser.as_ref() else {
        return LabFiles {
            device: dev_id(app.local_index()),
            cwd: String::new(),
            entries: Vec::new(),
            selected: 0,
            previews: Vec::new(),
            preview_path: String::new(),
            offset: 0,
            total: 0,
            folder: None,
        };
    };
    let now = transport::now() as i64;
    let rows = super::browser_entries(b);
    // Only a window around the selection (more than any screen holds), so a
    // 20,000-entry folder costs the same per frame as a small one.
    let offset = b.selected.saturating_sub(WINDOW);
    let end = (b.selected + WINDOW).min(rows.len());
    let node = |e: &Entry| FileNode {
        name: safe_label(&e.name),
        depth: 0,
        kind: match e.kind.as_str() {
            "directory" => FileKind::Dir,
            "symlink" => FileKind::Symlink,
            _ => FileKind::File,
        },
        size: e.size,
        modified_secs: e
            .modified
            .map_or(0, |m| (now - m).clamp(0, i64::from(u32::MAX)) as u32),
        expanded: false,
        git: None,
    };
    let entries = (offset..end)
        .filter_map(|i| rows.get(i))
        .map(&node)
        .collect();
    // The preview the screen shows: the open one, else the inline peek. Only its path, kind,
    // line count and first screenful are given; the real preview renderer draws its body.
    let shown = match (&b.preview, b.peek.as_deref()) {
        (Some(_), _) => Some(b),
        (None, Some(p)) if p.preview.is_some() => Some(p),
        _ => None,
    };
    // The selected entry's name (the design's facts and send line say it).
    let selected = rows
        .get(b.selected)
        .map(|e| safe_label(&e.name))
        .unwrap_or_default();
    LabFiles {
        device: dev_id(b.device),
        cwd: safe_label(&b.display_path),
        entries,
        selected: b.selected - offset,
        offset,
        total: rows.len(),
        previews: shown.map(lab_preview).into_iter().collect(),
        // A highlighted folder's listing, once it has one (the peek of a directory) and
        // the highlight has rested (`files_tick`): a folder's first rows paint alone, the
        // column follows.
        folder: b
            .peek
            .as_deref()
            .filter(|p| b.preview.is_none() && p.preview.is_none() && !p.loading)
            .filter(|p| matches!(&b.settle, Some((path, _, true)) if *path == p.path))
            // (Its first rows straight from the listing, which arrives in display order:
            // no index of a 100k-entry folder just to show a column of it.)
            .map(|p| {
                p.entries
                    .iter()
                    .filter(|e| p.show_hidden || !(e.hidden || e.name.starts_with('.')))
                    .take(200)
                    .map(&node)
                    .collect()
            }),
        preview_path: if b.preview.is_some() {
            let path = b.preview_path.as_deref().unwrap_or("");
            safe_label(path.rsplit('/').next().unwrap_or(""))
        } else {
            selected
        },
    }
}

/// The view layer needs a preview's kind, line count and first screenful (the app draws
/// the real body over it), not a copy of a multi-megabyte text each frame.
fn lab_preview(b: &Browser) -> LabPreview {
    let text = b.preview.as_deref().unwrap_or("");
    let path = b.preview_path.as_deref().unwrap_or("");
    let kind = match b.preview_rich.as_ref().map(|p| p.kind.as_str()) {
        Some("markdown") => PreviewKind::Markdown,
        Some("code") => PreviewKind::Source("code"),
        Some("binary") => PreviewKind::Source("binary"),
        Some("image") => PreviewKind::Source("image"),
        Some("pdf") => PreviewKind::Source("pdf"),
        Some("archive") => PreviewKind::Source("archive"),
        Some("media") => PreviewKind::Source("media"),
        _ => PreviewKind::Source("text"),
    };
    LabPreview {
        path: safe_label(path.rsplit('/').next().unwrap_or("")),
        kind,
        text: text.lines().take(120).collect::<Vec<_>>().join("\n"),
        lines: source_lines(b),
        note: partial_cue(b),
    }
}
/// The hub's invite once its listener is up: code, one-liner and a QR code of the one-liner.
fn invite(app: &App) -> Option<LabInvite> {
    let (inv, _) = app.invite.as_ref()?.shown.as_ref()?;
    let qr = qrcode::QrCode::new(inv.one_liner_sh.as_bytes())
        .map(|q| {
            let w = q.width();
            let colors = q.to_colors();
            colors
                .chunks(w)
                .map(|row| row.iter().map(|c| *c == qrcode::Color::Dark).collect())
                .collect()
        })
        .unwrap_or_default();
    Some(LabInvite {
        code: safe_label(&inv.code),
        oneliner: safe_label(&inv.one_liner_sh),
        mesh: inv.backend.clone(),
        expires_secs: app.invite_secs_left().min(u64::from(u32::MAX)) as u32,
        also: inv.hosts.iter().skip(1).map(|h| safe_label(h)).collect(),
        qr,
    })
}

/// Secret names and metadata only (never values), as `cx secrets list` shows them.
fn secrets(app: &App) -> Vec<LabSecret> {
    let now = transport::now();
    let mut out: Vec<LabSecret> = app
        .secret_list
        .iter()
        .map(|m| LabSecret {
            key: safe_label(&m.name),
            label: safe_label(&m.name),
            masked: Some(format!(
                "{} ({})",
                if ascii() { "****" } else { "••••" },
                m.length
            )),
            source: m.backend.as_str().into(),
            updated_secs: Some(now.saturating_sub(m.updated).min(u64::from(u32::MAX)) as u32),
            used_by: if m.expose {
                vec![format!("new sessions as ${}", safe_label(&m.env_var()))]
            } else {
                Vec::new()
            },
        })
        .collect();
    let token = crate::secrets::CLOUDFLARE_TOKEN;
    if !out.iter().any(|s| s.key == token) {
        out.push(LabSecret {
            key: token.into(),
            label: "Cloudflare API token".into(),
            masked: None,
            source: String::new(),
            updated_secs: None,
            used_by: vec!["cx mesh".into()],
        });
    }
    out
}

/// The ticker: devices whose listing failed, each with its retry (transient notices are
/// toasts).
fn notices(app: &App) -> Vec<LabNotice> {
    let mut out = Vec::new();
    for (i, w) in app.work.iter().enumerate() {
        if let Some(e) = &w.error {
            out.push(LabNotice {
                kind: NoticeKind::Warn,
                device: Some(dev_id(i)),
                text: format!(
                    "{}: {}",
                    safe_label(&app.devices[i].name),
                    safe_label(reason(e))
                ),
                age_secs: 0,
                action: Some("retry".into()),
            });
        }
    }
    out
}

/// A failure's reason for the ticker: without the `account@host: ` prefixes (the
/// ticker names the device) or the advice after ` · ` (its key chip is the advice).
pub(super) fn reason(e: &str) -> &str {
    let mut r = e.split(" · ").next().unwrap_or(e);
    while let Some((head, rest)) = r.split_once(": ") {
        if !head.contains('@') || head.contains(' ') {
            break;
        }
        r = rest;
    }
    r
}

fn transfers(app: &App) -> Vec<LabTransfer> {
    let by_name = |name: &str| {
        app.devices
            .iter()
            .position(|d| d.name == name || d.host == name)
    };
    app.job_rows()
        .iter()
        .filter(|(_, j)| {
            matches!(
                j["status"].as_str(),
                Some("running" | "queued" | "submitting")
            )
        })
        .filter_map(|(_, j)| {
            Some(LabTransfer {
                from: dev_id(by_name(j["source_host"].as_str()?)?),
                to: dev_id(by_name(j["destination_host"].as_str()?)?),
                path: transfer_name(j),
                done: j["bytes"].as_u64().unwrap_or(0),
                total: j["total"].as_u64().unwrap_or(0),
                rate_hist: Vec::new(),
            })
        })
        .collect()
}

/// The real palette (`palette_view`: ranked sessions, actions, views, devices, folders),
/// each row with the keys that reach it from the hub. A row's action is its index.
fn palette(app: &App) -> Vec<PaletteRow> {
    let letters = app.hotkeys();
    let letter = |d: usize| letters.get(&app.devices[d].id).copied();
    app.palette_view()
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            let (keys, device) = match &item.target {
                PaletteTarget::Session(d, key) => {
                    let slot = app
                        .slot_keys(*d)
                        .into_iter()
                        .find(|(s, _)| workspaces::runtime_key(s) == *key)
                        .and_then(|(_, k)| k);
                    let keys = match (letter(*d), slot) {
                        (Some(l), Some(s)) => format!("{l} {s}"),
                        _ => String::new(),
                    };
                    (keys, Some(dev_id(*d)))
                }
                PaletteTarget::Device(v) if *v > 0 => (
                    letter(v - 1).map(String::from).unwrap_or_default(),
                    Some(dev_id(v - 1)),
                ),
                // Only one- or two-key bindings read as keycaps.
                _ if item.key.chars().count() <= 2 => (item.key.clone(), None),
                _ => (String::new(), None),
            };
            PaletteRow {
                group: item.section.to_lowercase(),
                label: item.label,
                detail: item.detail,
                keys,
                action: format!("palette:{i}"),
                device,
            }
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn device(id: &str, name: &str, remote: bool) -> Device {
        Device {
            id: id.into(),
            name: name.into(),
            target: remote.then(|| name.to_string()),
            account: "tester".into(),
            host: name.into(),
            status: "unknown".into(),
            observed_at: 0,
        }
    }
    pub(in crate::ui) fn hub_app() -> App {
        crate::store::isolate_test_state();
        let (tx, _) = mpsc::sync_channel(64);
        let mut a = App::new(
            vec![
                device("local", "thistledown", false),
                device("ironbridge", "ironbridge", true),
                device("nas", "nas", true),
            ],
            tx,
        );
        for w in &mut a.work {
            w.fetched = transport::now();
        }
        a
    }
    pub(in crate::ui) fn text(a: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| rendering::render(f, a)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn session_folders_show_home_as_a_tilde() {
        assert_eq!(tilde("/home/ana/cx", "ana", false), "~/cx");
        assert_eq!(tilde("/home/ana", "ana", false), "~");
        assert_eq!(tilde("/home/anabel/cx", "ana", false), "/home/anabel/cx");
        assert_eq!(tilde("/Users/ana/x", "ana", false), "~/x");
        assert_eq!(tilde("/root/x", "root", false), "~/x");
        assert_eq!(tilde("/srv/x", "ana", false), "/srv/x");
    }

    #[test]
    fn the_hub_is_the_start_view_with_every_device_on_the_map() {
        let a = hub_app();
        assert_eq!(a.view, View::Network);
        let t = text(&a, 120, 40);
        for name in ["thistledown", "ironbridge", "nas"] {
            assert!(t.contains(name), "{name} missing:\n{t}");
        }
        // (No `NETWORK lan` header strip over the map.)
        assert!(!t.contains("NETWORK"), "{t}");
    }
}
