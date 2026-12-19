//! Render lab: the production view layer (`ui::views`) captured from fixtures and
//! dumped (cells + styles) for `tests/lab_png.py`. Test-only; see docs/design/lab.md.
#![allow(dead_code)]

mod capture;
pub mod dump;

pub use super::views::*;

use ratatui::{buffer::Buffer, layout::Rect};

/// Render one frame exactly as the app does, with its tap targets (tests and capture).
pub fn render_frame(
    view: &LabView,
    state: &LabState,
    caps: &LabCaps,
    w: u16,
    h: u16,
) -> (Buffer, Vec<LabTarget>) {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    let drawn = mission::render(view, state, caps, area, &mut buf);
    (buf, drawn.targets)
}

impl LabView {
    /// The default capture set for a fixture.
    pub fn defaults(state: &LabState) -> Vec<LabView> {
        let device = state
            .devices
            .iter()
            .find(|d| d.id == "ironbridge")
            .or(state.devices.get(1))
            .map(|d| d.id.clone())
            .unwrap_or_default();
        let session = state
            .sessions
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_default();
        let edge = state
            .edges
            .first()
            .map(|e| e.id.clone())
            .unwrap_or_default();
        vec![
            LabView::Hub,
            LabView::DeviceFocus(device),
            LabView::SessionPeek(session),
            LabView::Files,
            LabView::FilePreview,
            LabView::Palette("iron".into()),
            LabView::Secrets,
            LabView::Onboarding,
            LabView::JoinCode,
            LabView::EdgeEditor(edge),
            LabView::Help,
        ]
    }

    /// Parse `hub`, `device:<id>`, `session:<id>`, `files`, `file-preview`,
    /// `palette:<query>`, `secrets`, `onboarding`, `join`, `edge:<from-to>`, `help`.
    /// `device`, `session` and `edge` without an id take the fixture's default.
    pub fn parse(spec: &str, state: &LabState) -> Option<LabView> {
        let (head, arg) = match spec.split_once(':') {
            Some((h, a)) => (h, Some(a.to_string())),
            None => (spec, None),
        };
        let defaults = Self::defaults(state);
        let pick = |f: fn(&LabView) -> bool| defaults.iter().find(|v| f(v)).cloned();
        Some(match head {
            "hub" => LabView::Hub,
            "device" => match arg {
                Some(a) => LabView::DeviceFocus(a),
                None => pick(|v| matches!(v, LabView::DeviceFocus(_)))?,
            },
            "session" => match arg {
                Some(a) => LabView::SessionPeek(a),
                None => pick(|v| matches!(v, LabView::SessionPeek(_)))?,
            },
            "files" => LabView::Files,
            "file-preview" | "preview" => LabView::FilePreview,
            "palette" => LabView::Palette(arg.unwrap_or_default()),
            "secrets" => LabView::Secrets,
            "onboarding" => LabView::Onboarding,
            "join" | "join-code" => LabView::JoinCode,
            "edge" => match arg {
                Some(a) => LabView::EdgeEditor(a),
                None => pick(|v| matches!(v, LabView::EdgeEditor(_)))?,
            },
            "help" => LabView::Help,
            _ => return None,
        })
    }

    /// File-name slug.
    pub fn slug(&self) -> String {
        let clean = |s: &str| {
            s.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
        };
        match self {
            LabView::Hub => "hub".into(),
            LabView::DeviceFocus(d) => format!("device-{}", clean(d)),
            LabView::SessionPeek(s) => format!("session-{}", clean(s)),
            LabView::Files => "files".into(),
            LabView::FilePreview => "file-preview".into(),
            LabView::Palette(q) if q.is_empty() => "palette".into(),
            LabView::Palette(q) => format!("palette-{}", clean(q)),
            LabView::Secrets => "secrets".into(),
            LabView::Onboarding => "onboarding".into(),
            LabView::JoinCode => "join".into(),
            LabView::EdgeEditor(e) => format!("edge-{}", clean(e)),
            LabView::Help => "help".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_specs_round_trip() {
        let s = state::typical();
        for v in LabView::defaults(&s) {
            let slug = v.slug();
            assert!(!slug.is_empty());
        }
        assert_eq!(
            LabView::parse("device:nas", &s),
            Some(LabView::DeviceFocus("nas".into()))
        );
        assert_eq!(
            LabView::parse("edge", &s),
            Some(LabView::EdgeEditor("thistledown-ironbridge".into()))
        );
        assert!(LabView::parse("nope", &s).is_none());
    }

    /// The design renders every default view, size, variant and fixture
    /// without panicking (sizes include degenerate ones).
    #[test]
    fn all_concepts_render_everywhere() {
        let sizes = [(1, 1), (10, 4), (40, 20), (200, 60)];
        for fx in FIXTURES.iter().chain(&SPARSE) {
            let s = LabState::fixture(fx).unwrap();
            for v in LabView::defaults(&s) {
                for variant in ["light-256", "ascii"] {
                    let caps = LabCaps::from_variant(variant).unwrap();
                    for (w, h) in sizes {
                        let (buf, _) = render_frame(&v, &s, &caps, w, h);
                        if w == 40 {
                            let _ = dump::dump(&buf, &caps);
                        }
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod map_tests {
    use super::*;
    /// A network whose drawing is one row (the viewer and its direct peers) still
    /// draws: the map's band was one row, under the three it needs.
    #[test]
    fn a_one_row_network_still_draws_its_map() {
        let mut s = state::small();
        s.edges
            .retain(|e| e.from == "thistledown" && e.to == "ironbridge");
        let (buf, _) = render_frame(&LabView::Hub, &s, &LabCaps::default(), 120, 40);
        let row = (2..20)
            .map(|y| {
                (0..120)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .find(|r| r.contains("thistledown"));
        let row = row.expect("map row");
        assert!(row.contains("ironbridge") && row.contains("nas"), "{row}");
    }
}
#[cfg(test)]
mod review_tests {
    //! v0.2.1 review: what the design's frames say and which targets they register.
    use super::*;
    fn text(buf: &Buffer) -> String {
        let a = buf.area;
        (0..a.height)
            .map(|y| {
                (0..a.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn draw(v: LabView, s: &LabState, w: u16, h: u16) -> (String, Vec<LabTarget>) {
        let (buf, targets) = render_frame(&v, s, &LabCaps::default(), w, h);
        (text(&buf), targets)
    }

    /// A waiting fifth session has its own key (`z`, after `g q w y`) and the ticker
    /// attaches it by it; one past the key pool has no address: the ticker says `/ find`
    /// and never prints another session's key for it.
    #[test]
    fn the_ticker_never_prints_another_sessions_slot() {
        let mut s = state::typical();
        let on: Vec<LabSession> = s.sessions_on("ironbridge").cloned().collect();
        for i in on.len()..5 {
            let mut x = on[0].clone();
            x.id = format!("extra{i}");
            x.title = format!("extra {i}");
            x.state = SessionState::Idle;
            x.key = None;
            s.sessions.push(x);
        }
        state::assign_keys(&mut s);
        let fifth = s
            .sessions
            .iter_mut()
            .rfind(|x| x.device == "ironbridge")
            .unwrap();
        fifth.title = "FIFTH".into();
        fifth.state = SessionState::AwaitingInput;
        // (Ranked after the other waiting session, so the ticker names it.)
        fifth.last_activity_secs = 99_999;
        assert_eq!(fifth.key, Some('z'));
        let (t, _) = draw(LabView::Hub, &s, 200, 60);
        let row = t.lines().find(|l| l.contains("FIFTH needs you"));
        let row = row.expect("ticker row");
        assert!(row.contains(" z ") && row.contains("attach"), "{row}");
        // Past the pool.
        s.sessions
            .iter_mut()
            .rfind(|x| x.device == "ironbridge")
            .unwrap()
            .key = None;
        let (t, targets) = draw(LabView::Hub, &s, 200, 60);
        let row = t
            .lines()
            .find(|l| l.contains("FIFTH needs you"))
            .expect("ticker row");
        // (The first-ranked session's own alert, before it, keeps its `attach`.)
        let tail = row.split("FIFTH").nth(1).unwrap_or_default();
        let tail = tail.split('▲').next().unwrap_or_default();
        assert!(tail.contains("find") && !tail.contains("attach"), "{row}");
        assert!(targets
            .iter()
            .any(|t| t.action.starts_with("session:ironbridge:extra")));
    }

    /// Transparent terminals: cx's own chrome paints no cell background in any tier
    /// (session screens keep their programs' own; here they are empty, and the
    /// invite's QR code keeps its modules).
    #[test]
    fn chrome_paints_no_background() {
        let mut s = state::typical();
        for x in &mut s.sessions {
            x.screen.clear();
        }
        for variant in ["dark-truecolor", "light-truecolor", "dark-16", "ascii"] {
            let base = LabCaps::from_variant(variant).unwrap();
            for v in LabView::defaults(&s)
                .into_iter()
                .filter(|v| *v != LabView::JoinCode)
            {
                for focus in [None, Some(Pane::Sessions)] {
                    let caps = LabCaps { focus, ..base };
                    for (w, h) in [(40, 20), (120, 40), (190, 50)] {
                        let (buf, _) = render_frame(&v, &s, &caps, w, h);
                        let painted = buf.content.iter().position(|c| {
                            c.bg != ratatui::style::Color::Reset
                                || c.modifier.contains(ratatui::style::Modifier::REVERSED)
                        });
                        assert!(
                            painted.is_none(),
                            "{} {variant} {w}x{h}: cell {painted:?} has a background",
                            v.slug()
                        );
                    }
                }
            }
        }
    }

    /// With rounded caps (kitty, ghostty, wezterm, `CX_NERD_FONT=1`) key chips are pills:
    /// the only cells with a background, and each between its two caps. Phones, 16
    /// colours and ASCII still paint nothing.
    #[test]
    fn pills_are_the_only_background_and_always_capped() {
        use crate::ui::views::mission::{PILL_L, PILL_R};
        let mut s = state::typical();
        // (A session's own screen may paint backgrounds: not chrome.)
        for x in &mut s.sessions {
            x.screen.clear();
        }
        for variant in [
            "dark-truecolor",
            "light-truecolor",
            "dark-256",
            "dark-16",
            "ascii",
        ] {
            let base = LabCaps {
                pills: true,
                ..LabCaps::from_variant(variant).unwrap()
            };
            let mut pills = 0;
            for v in LabView::defaults(&s)
                .into_iter()
                .filter(|v| *v != LabView::JoinCode)
            {
                for (w, h) in [(40, 20), (120, 40), (190, 50)] {
                    let (buf, _) = render_frame(&v, &s, &base, w, h);
                    for y in 0..h {
                        let mut open = false;
                        for x in 0..w {
                            let c = &buf[(x, y)];
                            match c.symbol() {
                                PILL_L => {
                                    open = true;
                                    pills += 1;
                                }
                                PILL_R => open = false,
                                _ => assert!(
                                    open || c.bg == ratatui::style::Color::Reset,
                                    "{} {variant} {w}x{h}: ({x},{y}) painted outside a pill",
                                    v.slug()
                                ),
                            }
                            assert!(
                                !open || (w >= 70 && base.unicode && variant != "dark-16"),
                                "{} {variant} {w}x{h}: a pill at ({x},{y})",
                                v.slug()
                            );
                        }
                        assert!(!open, "{} {variant} {w}x{h}: row {y} unclosed", v.slug());
                    }
                }
            }
            let want = matches!(variant, "dark-truecolor" | "light-truecolor" | "dark-256");
            assert_eq!(pills > 0, want, "{variant}: {pills} pills");
        }
    }

    /// A device that was never seen says so, not an age counted from the epoch
    /// (`✕ 20770d`).
    #[test]
    fn a_never_seen_device_shows_no_age() {
        let mut s = state::typical();
        let d = s.devices.iter_mut().find(|d| d.id == "nas").unwrap();
        d.status = DeviceStatus::Down;
        d.observed_secs = NEVER_SEEN;
        let (t, _) = draw(LabView::Hub, &s, 40, 20);
        let row = t.lines().find(|l| l.contains("nas")).expect("nas row");
        // (No age: no digits; its letter is `d`.)
        assert!(
            row.contains("never seen") && !row.chars().any(|c| c.is_ascii_digit()),
            "{row}"
        );
        assert_eq!(fmt::age(NEVER_SEEN), "never");
    }

    /// The ticker acts on the device its notice is about, not on a device whose name
    /// starts the text (`lab` and `lab-arm`).
    #[test]
    fn a_notice_retries_its_own_device() {
        let mut s = state::typical();
        s.devices[1].name = "lab".into();
        s.devices[2].name = "lab-arm".into();
        let (near, far) = (s.devices[1].id.clone(), s.devices[2].id.clone());
        s.notifications = vec![LabNotice {
            kind: NoticeKind::Warn,
            device: Some(far.clone()),
            text: "lab-arm: timeout".into(),
            age_secs: 0,
            action: Some("retry".into()),
        }];
        let (_, targets) = draw(LabView::Hub, &s, 200, 60);
        let acts: Vec<&str> = targets.iter().map(|t| t.action.as_str()).collect();
        assert!(acts.contains(&format!("retry:{far}").as_str()), "{acts:?}");
        assert!(
            !acts.contains(&format!("retry:{near}").as_str()),
            "{acts:?}"
        );
    }

    /// The link editor draws the link it was opened on (either order), never the first
    /// stored one; the crumb names the opener first, as the sheet does.
    #[test]
    fn the_link_editor_never_draws_another_link() {
        let s = state::typical();
        let (t, _) = draw(
            LabView::EdgeEditor("concerto-ironbridge".into()),
            &s,
            200,
            60,
        );
        let crumb = t.lines().next().unwrap();
        assert!(crumb.contains(" d  ⇄  i "), "{crumb}");
        let (t, _) = draw(LabView::EdgeEditor("ironbridge-nas".into()), &s, 200, 60);
        assert!(!t.contains("thistledown"), "{t}");
    }

    /// A device's session tile is a large screen (v0.2.2: fewer, bigger previews): it
    /// takes the rows the links leave, shows its whole text, and the `start` row follows.
    #[test]
    fn a_device_session_tile_is_a_large_screen() {
        let s = state::typical();
        let (t, _) = draw(LabView::DeviceFocus("ironbridge".into()), &s, 200, 60);
        let rows: Vec<&str> = t.lines().collect();
        let title = rows
            .iter()
            .position(|r| r.contains("refactor transport"))
            .unwrap();
        let text_end = rows.iter().position(|r| r.contains("Refactoring")).unwrap();
        let ghost = rows.iter().position(|r| r.contains(" start ")).unwrap();
        assert!(
            title < text_end && text_end < ghost && ghost - title >= 16,
            "{t}"
        );
    }

    /// Many sessions stay readable (2026-12): a tile never drops below seven lines of
    /// its screen, tiles scroll by whole rows instead of shrinking, the selected one is
    /// always whole and on screen, and the LINKS map stays (smaller) under them.
    #[test]
    fn many_sessions_keep_readable_tiles_and_scroll_to_the_selection() {
        for (fx, dev) in [("busy", "thistledown"), ("crowded", "ironbridge")] {
            let s = LabState::fixture(fx).unwrap();
            let n = s.sessions_on(dev).filter(|x| !x.outside_row).count();
            assert!(n >= 11, "{fx}: {n} sessions");
            for (w, h) in [(100, 30), (120, 40), (160, 50), (200, 60)] {
                for sel in 0..n {
                    let caps = LabCaps {
                        focus: Some(Pane::Sessions),
                        selected: sel,
                        ..LabCaps::default()
                    };
                    let v = LabView::DeviceFocus(dev.into());
                    let (buf, targets) = render_frame(&v, &s, &caps, w, h);
                    let t = text(&buf);
                    let tiles: Vec<Rect> = targets
                        .iter()
                        .filter(|t| t.action.starts_with(&format!("tile:{dev}:")))
                        .map(|t| t.area)
                        .collect();
                    let id = &s.sessions_on(dev).nth(sel).unwrap().id;
                    let picked = targets
                        .iter()
                        .find(|t| t.action == format!("tile:{dev}:{id}"))
                        .unwrap_or_else(|| panic!("{fx} {w}x{h} sel {sel}: not drawn\n{t}"));
                    // Header and caption around at least seven screen lines; every
                    // tile drawn whole (one height) and inside the screen.
                    assert!(picked.area.height >= 9, "{fx} {w}x{h} sel {sel}\n{t}");
                    assert!(
                        tiles
                            .iter()
                            .all(|r| r.height == picked.area.height && r.bottom() < h),
                        "{fx} {w}x{h} sel {sel}\n{t}"
                    );
                    assert!(t.contains("LINKS"), "{fx} {w}x{h} sel {sel}\n{t}");
                }
            }
        }
    }

    /// First run: the viewer alone in the middle of its quiet dotted orbits (round-67,
    /// asked back 2026-11-12), and no dot within two cells of its name on its row.
    #[test]
    fn onboarding_draws_quiet_orbits_clear_of_the_name() {
        let s = state::typical();
        for (w, h) in [(40, 20), (80, 24), (120, 40), (200, 60)] {
            let (t, _) = draw(LabView::Onboarding, &s, w, h);
            let dots = t
                .chars()
                .filter(|c| ('\u{2801}'..='\u{28ff}').contains(c))
                .count();
            assert!(dots > 8, "{w}x{h}: no orbit\n{t}");
            let row = t.lines().find(|l| l.contains("◉ thistledown")).unwrap();
            let chars: Vec<char> = row.chars().collect();
            let at = row.chars().position(|c| c == '◉').unwrap();
            let end = at + "◉ thistledown".chars().count();
            let near = &chars[at.saturating_sub(2)..(end + 2).min(chars.len())];
            assert!(
                !near.iter().any(|c| ('\u{2800}'..='\u{28ff}').contains(c)),
                "{w}x{h}: a dot touches the name: {row}"
            );
        }
    }
}
#[cfg(test)]
mod size_fuzz {
    //! Every production view, for realistic fixtures, at every terminal size from 20x5
    //! to 250x80 (half terminals, phones, tall and narrow): drawing never panics.
    use super::*;

    /// The fixture with only its first `n` devices (and what still refers to them).
    fn first(n: usize) -> LabState {
        let mut s = state::typical();
        s.devices.truncate(n);
        let ids: Vec<String> = s.devices.iter().map(|d| d.id.clone()).collect();
        let has = |id: &String| ids.contains(id);
        s.edges.retain(|e| has(&e.from) && has(&e.to));
        s.sessions.retain(|x| has(&x.device));
        for m in &mut s.meshes {
            m.members.retain(|id| has(id));
        }
        s.notifications
            .retain(|n| n.device.as_ref().is_none_or(has));
        s
    }

    pub(crate) fn fixtures() -> Vec<(String, LabState)> {
        let mut v: Vec<(String, LabState)> = (0..=7)
            .map(|n| (format!("{n}-devices"), first(n)))
            .collect();
        let mut down = state::typical();
        for (i, d) in down.devices.iter_mut().enumerate().skip(1) {
            d.status = if i % 2 == 0 {
                DeviceStatus::Down
            } else {
                DeviceStatus::Unknown
            };
            d.metrics = None;
            // (Never seen: no sighting at all.)
            d.observed_secs = u32::MAX;
        }
        for e in &mut down.edges {
            e.up = false;
            e.rtt_ms = None;
        }
        v.push(("unreachable".into(), down));
        let mut flat = state::typical();
        flat.meshes.clear();
        for d in &mut flat.devices {
            d.meshes.clear();
        }
        for e in &mut flat.edges {
            if matches!(e.kind, EdgeKind::Mesh(_)) {
                e.kind = EdgeKind::Direct;
            }
        }
        v.push(("no-meshes".into(), flat));
        let mut long = state::typical();
        for d in &mut long.devices {
            d.name = format!(
                "{}-with-a-very-long-descriptive-hostname-0123456789",
                d.name
            );
            d.account = "a-very-long-account-name-for-this-machine".into();
        }
        for x in &mut long.sessions {
            x.title = format!("{} and a title that goes on and on past any tile", x.title);
            x.cwd = format!("~/{}", "deeply/nested/folder/".repeat(8));
        }
        v.push(("long-names".into(), long));
        v.push(("many-sessions".into(), state::large()));
        let mut blank = state::typical();
        for x in &mut blank.sessions {
            x.screen.clear();
        }
        v.push(("empty-previews".into(), blank));
        // The hub's nebula: a mid-size and a full network (both fold clusters).
        for n in [10, 25] {
            v.push((format!("nebula-{n}"), state::nebula(n)));
        }
        // The empty and sparse states, and a device past the key pool.
        v.extend(
            SPARSE
                .iter()
                .map(|f| (f.to_string(), LabState::fixture(f).unwrap())),
        );
        v
    }

    fn views(s: &LabState) -> Vec<(LabView, Option<Pane>)> {
        let mut v: Vec<(LabView, Option<Pane>)> = LabView::defaults(s)
            .into_iter()
            .map(|v| (v, None))
            .collect();
        let session = s.sessions.first().map(|x| x.id.clone()).unwrap_or_default();
        let device = s.devices.last().map(|d| d.id.clone()).unwrap_or_default();
        v.extend([
            (LabView::Hub, Some(Pane::Sessions)),
            (LabView::Hub, Some(Pane::Graph)),
            (LabView::DeviceFocus(device.clone()), Some(Pane::Sessions)),
            (LabView::DeviceFocus(device), Some(Pane::Custom("stop"))),
            (LabView::SessionPeek(session), Some(Pane::Custom("peek"))),
            (LabView::Files, Some(Pane::Dialog)),
        ]);
        v
    }

    fn sizes() -> Vec<(u16, u16)> {
        let ws = (20..=140).chain((150..=250).step_by(10));
        ws.flat_map(|w| (5..=60).chain([70, 80]).map(move |h| (w, h)))
            .collect()
    }

    thread_local! {
        static WHERE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }

    /// Every view, fixture and tier over `sizes`; each panic site with its first case
    /// and count.
    fn sweep(sizes: &[(u16, u16)]) -> Vec<String> {
        let caps = [LabCaps::default(), LabCaps::from_variant("ascii").unwrap()];
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(|info| {
            let at = info.location().map(|l| l.to_string()).unwrap_or_default();
            let what = info
                .payload()
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| info.payload().downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            WHERE.with(|w| *w.borrow_mut() = format!("{at} {what}"));
        }));
        let cases = fixtures();
        let fails =
            std::sync::Mutex::new(std::collections::BTreeMap::<String, (usize, String)>::new());
        std::thread::scope(|sc| {
            for chunk in cases.chunks(cases.len().div_ceil(4)) {
                let (fails, caps) = (&fails, &caps);
                sc.spawn(move || {
                    for (name, s) in chunk {
                        for (v, focus) in views(s) {
                            for (ci, c) in caps.iter().enumerate() {
                                for &(w, h) in sizes {
                                    let c = LabCaps {
                                        focus,
                                        selected: usize::from(w) % 5,
                                        ..*c
                                    };
                                    let drew = std::panic::catch_unwind(
                                        std::panic::AssertUnwindSafe(|| {
                                            let area = Rect::new(0, 0, w, h);
                                            let mut buf = Buffer::empty(area);
                                            mission::render(&v, s, &c, area, &mut buf);
                                            mission::render_palette(s, &c, area, &mut buf, "in", 2);
                                        }),
                                    );
                                    if drew.is_err() {
                                        let at = WHERE.with(|w| w.borrow().clone());
                                        let mut f = fails.lock().unwrap();
                                        let e = f.entry(at).or_insert((0, String::new()));
                                        e.0 += 1;
                                        if e.1.is_empty() {
                                            e.1 = format!(
                                                "{name} {} {focus:?} {w}x{h} ascii={}",
                                                v.slug(),
                                                ci == 1
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
        std::panic::set_hook(prev);
        fails
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|(at, (n, first))| format!("{at}: {n}x, first {first}"))
            .collect()
    }

    fn check(fails: Vec<String>) {
        assert!(
            fails.is_empty(),
            "{} panic sites: {:#?}",
            fails.len(),
            fails
        );
    }

    /// The suite's share: every view and fixture at the widths and heights where the
    /// layouts change (phone, touch, size classes, half terminals).
    #[test]
    fn every_view_renders_across_sizes() {
        let ws = [
            20, 21, 40, 59, 60, 69, 70, 80, 95, 99, 100, 120, 159, 160, 190, 250,
        ];
        let hs = [5, 6, 7, 15, 16, 20, 28, 36, 48, 50];
        let sizes: Vec<(u16, u16)> = ws.iter().flat_map(|&w| hs.map(|h| (w, h))).collect();
        check(sweep(&sizes));
    }

    /// The whole matrix: 20x5 to 250x80, every width to 140 and every height to 60.
    /// Run it with its overlay twin (every overlay from 1x1) with overflow checks in an
    /// optimised build:
    /// `CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true cargo test --release -- --ignored
    /// ui::lab::size_fuzz::every_view_renders_at_every_size
    /// ui::tests::nav_tests::every_overlay_renders_at_every_size`.
    #[test]
    #[ignore]
    fn every_view_renders_at_every_size() {
        check(sweep(&sizes()));
    }
}
#[cfg(test)]
mod map_moves {
    //! The map's arrows over the 1-25 device layouts: every node reachable and no move
    //! more than ±63° off the pressed direction. (The opposite arrow undoes a move by
    //! the app's own memory of it: a radial layout has no stateless undo; see
    //! `the_opposite_arrow_undoes_each_map_move`.)
    use super::*;
    use crate::ui::screens::toward;

    #[test]
    fn map_arrows_reach_every_node_within_the_cone() {
        let full = state::large();
        for n in [1, 3, 5, 7, 10, 15, 20, 25] {
            let mut s = full.clone();
            s.devices.truncate(n);
            let ids: Vec<String> = s.devices.iter().map(|d| d.id.clone()).collect();
            s.edges
                .retain(|e| ids.contains(&e.from) && ids.contains(&e.to));
            s.sessions.retain(|x| ids.contains(&x.device));
            for (w, h) in [(80, 48), (120, 40), (190, 50)] {
                let caps = LabCaps {
                    focus: Some(Pane::Graph),
                    ..LabCaps::default()
                };
                let area = Rect::new(0, 0, w, h);
                let mut buf = Buffer::empty(area);
                let drawn = mission::render(&LabView::Hub, &s, &caps, area, &mut buf);
                let items: Vec<(Rect, &str)> = drawn
                    .nav
                    .iter()
                    .filter(|t| t.action.starts_with("device:"))
                    .map(|t| (t.area, t.action.as_str()))
                    .collect();
                let case = format!("{n} devices {w}x{h}");
                let centre = |a: &str| {
                    let r = items.iter().find(|(_, x)| *x == a).unwrap().0;
                    (
                        2 * i32::from(r.x) + i32::from(r.width),
                        2 * (2 * i32::from(r.y) + i32::from(r.height)),
                    )
                };
                let Some(&(_, start)) = items.first() else {
                    continue;
                };
                let mut seen = vec![start];
                let mut queue = vec![start];
                while let Some(a) = queue.pop() {
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let Some(b) = toward(&items, a, dx, dy) else {
                            continue;
                        };
                        let ((ax, ay), (bx, by)) = (centre(a), centre(b));
                        let along = (bx - ax) * dx + (by - ay) * dy;
                        let side = ((bx - ax) * dy - (by - ay) * dx).abs();
                        assert!(
                            along > 0 && side <= 2 * along,
                            "{case}: {a} {dx},{dy} -> {b} is off the cone"
                        );
                        if !seen.contains(&b) {
                            seen.push(b);
                            queue.push(b);
                        }
                    }
                }
                assert_eq!(seen.len(), items.len(), "{case}: unreachable nodes");
            }
        }
    }
}
#[cfg(test)]
mod curves {
    //! Links are curves with rounded joins at every fleet size: no square corner or
    //! tee of an orthogonal tree anywhere on the hub, a device or the link editor.
    use super::*;

    #[test]
    fn links_never_draw_square_corners() {
        for s in [state::typical(), state::large()] {
            let device = s.devices[1].id.clone();
            let edge = s.edges[0].id.clone();
            for view in [
                LabView::Hub,
                LabView::DeviceFocus(device.clone()),
                LabView::EdgeEditor(edge.clone()),
            ] {
                for variant in ["dark-truecolor", "dark-16"] {
                    for (w, h) in [(80, 48), (120, 40), (190, 50)] {
                        let caps = LabCaps::from_variant(variant).unwrap();
                        let (buf, _) = render_frame(&view, &s, &caps, w, h);
                        let bad: String = buf
                            .content
                            .iter()
                            .map(|c| c.symbol())
                            .filter(|c| ["┌", "┐", "└", "┘", "├", "┤", "┬", "┴"].contains(c))
                            .collect();
                        let text: String = buf
                            .content
                            .chunks(usize::from(w))
                            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>() + "\n")
                            .collect();
                        assert!(
                            bad.is_empty(),
                            "{} {} {variant} {w}x{h}: {bad}\n{text}",
                            s.fixture,
                            view.slug()
                        );
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod nebula_tests {
    //! The hub's nebula: mirror-drawn halves, folding clusters, and arrow moves that
    //! reverse, reach every device and never go against their key.
    use super::*;
    use ratatui::style::{Color, Modifier};
    use std::collections::{BTreeSet, VecDeque};

    const SIZES: [(u16, u16); 4] = [(80, 24), (95, 50), (120, 40), (190, 50)];

    fn fixtures() -> Vec<LabState> {
        let mut v: Vec<LabState> = [1, 3, 5, 7, 10, 15, 25]
            .iter()
            .map(|n| LabState::fixture(&format!("nebula-{n}")).unwrap())
            .collect();
        v.extend(FIXTURES.iter().map(|f| LabState::fixture(f).unwrap()));
        v
    }

    fn map_caps(selected: usize) -> LabCaps {
        LabCaps {
            focus: Some(Pane::Graph),
            selected,
            ..LabCaps::default()
        }
    }

    fn drawn(s: &LabState, sel: usize, w: u16, h: u16) -> (Buffer, mission::Drawn) {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let d = mission::render(&LabView::Hub, s, &map_caps(sel), area, &mut buf);
        (buf, d)
    }

    /// Every link in the nebula style, selected or not, meshed or direct: evenly
    /// spaced dots about a cell apart, each with a clear gap: no three braille dots
    /// touch in a chain (v0.2.2's smooth curves drew unbroken runs; two links meeting
    /// may put two dots side by side). Up to ten devices: past that a folded cluster's
    /// bundle crowds its dots together. Hub maps and every device's LINKS.
    #[test]
    fn links_are_evenly_dotted_never_solid_runs() {
        /// Rows `ys` of `buf` (up to the strip under the map) as sub-cell dots; fails on
        /// a chain of three 8-connected dots.
        fn runs(buf: &Buffer, w: u16, ys: std::ops::Range<u16>, what: &str) {
            let mut on = std::collections::HashSet::new();
            for y in ys {
                let row: String = (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect();
                if row.contains("this device") || row.contains("SESSIONS") {
                    break;
                }
                for (x, c) in row.chars().enumerate() {
                    if !('\u{2801}'..='\u{28ff}').contains(&c) {
                        continue;
                    }
                    let b = c as u32 - 0x2800;
                    const B: [[u32; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
                    for (dx, col) in B.iter().enumerate() {
                        for (dy, bit) in col.iter().enumerate() {
                            if b & bit != 0 {
                                on.insert((x as i32 * 2 + dx as i32, i32::from(y) * 4 + dy as i32));
                            }
                        }
                    }
                }
            }
            let near = |&(x, y): &(i32, i32)| {
                (-1..=1)
                    .flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
                    .filter(|&q| q != (x, y) && on.contains(&q))
                    .collect::<Vec<_>>()
            };
            for p in &on {
                let n = near(p);
                // A chain of three: a dot with two neighbours, or a neighbour with its own.
                let chain = n.len() >= 2 || n.iter().any(|q| near(q).iter().any(|r| r != p));
                assert!(!chain, "{what}: dots touch in a run at sub-cell {p:?}");
            }
        }
        for s in fixtures().into_iter().filter(|s| s.devices.len() <= 10) {
            for &(w, h) in &SIZES {
                for sel in 0..s.devices.len() {
                    let (buf, _) = drawn(&s, sel, w, h);
                    runs(&buf, w, 0..h, &format!("{} {w}x{h} sel {sel}", s.fixture));
                }
                // A device's LINKS (the rows under its zone label), unfocused and with
                // each of its links selected. (A lone device's LINKS is the welcome
                // page's orbits, no link.)
                for d in s.devices.iter().filter(|_| s.devices.len() > 1) {
                    for sel in [None, Some(0), Some(1)] {
                        let area = Rect::new(0, 0, w, h);
                        let mut buf = Buffer::empty(area);
                        let caps = LabCaps {
                            focus: sel.map(|_| Pane::Graph),
                            selected: sel.unwrap_or(0),
                            ..LabCaps::default()
                        };
                        let view = LabView::DeviceFocus(d.id.clone());
                        mission::render(&view, &s, &caps, area, &mut buf);
                        let Some(y0) = (0..h).find(|&y| {
                            (0..w)
                                .map(|x| buf[(x, y)].symbol().to_string())
                                .collect::<String>()
                                .contains("LINKS")
                        }) else {
                            continue;
                        };
                        let what = format!("{} {w}x{h} device {} LINKS {sel:?}", s.fixture, d.id);
                        runs(&buf, w, y0..h, &what);
                    }
                }
            }
        }
    }

    /// The device view's LINKS is the hub's map seen from that device: drawn by the
    /// same renderer, so its dots, letters and markers match the hub's.
    #[test]
    fn device_links_draw_the_hubs_map() {
        let s = LabState::fixture("nebula-5").unwrap();
        let d = &s.devices[0];
        let area = Rect::new(0, 0, 120, 40);
        let mut buf = Buffer::empty(area);
        let view = LabView::DeviceFocus(d.id.clone());
        // (Its `LINKS` rule shows while the map has the keys.)
        let caps = LabCaps {
            focus: Some(crate::ui::views::caps::Pane::Graph),
            ..LabCaps::default()
        };
        mission::render(&view, &s, &caps, area, &mut buf);
        let text: Vec<String> = (0..40)
            .map(|y| (0..120).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        let y0 = text
            .iter()
            .position(|r| r.contains("LINKS"))
            .expect("LINKS");
        let below = text[y0 + 1..].join("\n");
        assert!(
            below
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)),
            "{below}"
        );
        assert!(below.contains(&d.name), "{below}");
        // Not the old orbit star's box-drawn trunks.
        assert!(!below.contains('─') && !below.contains('│'), "{below}");
    }

    fn centre(r: Rect) -> (f32, f32) {
        (
            f32::from(r.x) + f32::from(r.width) / 2.0,
            f32::from(r.y) + f32::from(r.height) / 2.0,
        )
    }

    /// Braille dots mirrored left to right.
    fn flip(c: char) -> char {
        let b = c as u32 - 0x2800;
        let pairs = [(0x01, 0x08), (0x02, 0x10), (0x04, 0x20), (0x40, 0x80)];
        let mut o = 0;
        for (l, r) in pairs {
            if b & l != 0 {
                o |= r;
            }
            if b & r != 0 {
                o |= l;
            }
        }
        char::from_u32(0x2800 + o).unwrap()
    }

    /// A network that is its own mirror draws as one: every braille dot of its links,
    /// rings and halo has its mirror twin, and every node sits where its twin's
    /// mirror is.
    /// Live devices with no vitals and no measured link yet (the app's first seconds, or
    /// an older helper) draw at every size: an empty evidence row has no width.
    #[test]
    fn live_devices_without_evidence_draw() {
        let mut s = LabState::fixture("nebula-10").unwrap();
        for d in &mut s.devices {
            d.metrics = None;
        }
        for e in &mut s.edges {
            e.rtt_ms = None;
        }
        for (w, h) in [(40, 20), (60, 30), (80, 24), (95, 50), (120, 40), (190, 50)] {
            drawn(&s, 0, w, h);
        }
    }

    #[test]
    fn a_symmetric_network_draws_as_a_mirror_image() {
        let s = LabState::fixture("mirror").unwrap();
        for (w, h) in [(120, 40), (190, 50), (95, 50), (160, 44)] {
            let (buf, d) = drawn(&s, 0, w, h);
            let rects: Vec<(Rect, String)> = d
                .nav
                .iter()
                .filter(|t| t.action.starts_with("device:"))
                .map(|t| (t.area, t.action.clone()))
                .collect();
            let root = rects
                .iter()
                .find(|(_, a)| *a == format!("device:{}", s.viewer))
                .unwrap()
                .0;
            let a = 2 * i32::from(root.x) + i32::from(root.width);
            let rows = rects
                .iter()
                .map(|(r, _)| r.y)
                .min()
                .unwrap()
                .saturating_sub(2)
                ..rects.iter().map(|(r, _)| r.bottom()).max().unwrap() + 2;
            let mut dots = 0;
            for y in rows.clone() {
                for x in 0..w {
                    let c = buf[(x, y)].symbol().chars().next().unwrap_or(' ');
                    if !('\u{2801}'..='\u{28ff}').contains(&c) {
                        continue;
                    }
                    dots += 1;
                    let mx = a - 1 - i32::from(x);
                    assert!(
                        mx >= 0 && mx < i32::from(w),
                        "{w}x{h}: ({x},{y}) has no twin"
                    );
                    let twin = buf[(mx as u16, y)].symbol().chars().next().unwrap_or(' ');
                    assert_eq!(
                        twin,
                        flip(c),
                        "{w}x{h}: ({x},{y}) {c} against ({mx},{y}) {twin}"
                    );
                }
            }
            assert!(dots > 20, "{w}x{h}: {dots} dots");
            for (r, act) in &rects {
                let m = Rect::new(
                    (a - i32::from(r.x) - i32::from(r.width)) as u16,
                    r.y,
                    r.width,
                    r.height,
                );
                assert!(
                    rects.iter().any(|(q, _)| *q == m),
                    "{w}x{h}: {act} at {r:?} has no mirror twin at {m:?}"
                );
            }
        }
    }

    /// A folded cluster's letter row: its cells left to right, the title line's text
    /// above it, and whether it hangs off a right-half mark (outer end on the right).
    struct LetterRow {
        cells: Vec<(u16, u16)>,
        title: String,
        right: bool,
    }

    /// The folded clusters' letter rows of a frame, found under every cluster mark
    /// (`◍`, `*` in ASCII). Anything not a letter, or a run of spaces, ends it.
    fn letter_rows(buf: &Buffer) -> Vec<LetterRow> {
        let (w, h) = (buf.area.width, buf.area.height);
        let mut rows = Vec::new();
        for y in 0..h - 1 {
            for x in 0..w {
                // (A mark with its `+N` count beside it: not a `*` in session text.)
                let line: String = (x.saturating_sub(30)..(x + 30).min(w))
                    .map(|i| buf[(i, y)].symbol())
                    .collect();
                let counted = line
                    .split('+')
                    .skip(1)
                    .any(|t| t.starts_with(|c: char| c.is_ascii_digit()));
                if !["◍", "*"].contains(&buf[(x, y)].symbol()) || !counted {
                    continue;
                }
                let right = x + 2 < w
                    && buf[(x + 2, y)]
                        .symbol()
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-');
                let (mut cx, mut gap, mut row) = (i32::from(x), 0, Vec::new());
                let step = if right { 1 } else { -1 };
                while cx >= 0 && cx < i32::from(w) {
                    let sym = buf[(cx as u16, y + 1)].symbol();
                    if sym == " " {
                        gap += 1;
                        if (!row.is_empty() && gap > 2) || (row.is_empty() && gap > 3) {
                            break;
                        }
                    } else if sym.chars().count() == 1
                        && sym
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || "·…:~".contains(c))
                    {
                        gap = 0;
                        row.push((cx as u16, y + 1));
                    } else {
                        break;
                    }
                    cx += step;
                }
                if row.len() >= 3 {
                    row.sort();
                    // The title: from the mark outward to the first double space.
                    let mut title = Vec::new();
                    let (mut tx, mut sp) = (i32::from(x), 0);
                    while tx >= 0 && tx < i32::from(w) && sp < 2 {
                        let sym = buf[(tx as u16, y)].symbol();
                        sp = if sym == " " { sp + 1 } else { 0 };
                        title.push(sym.to_string());
                        tx += step;
                    }
                    if !right {
                        title.reverse();
                    }
                    let title = title.concat().trim().to_string();
                    rows.push(LetterRow {
                        cells: row,
                        title,
                        right,
                    });
                }
            }
        }
        rows
    }

    /// A folded cluster's member letters read cleanly in every tier: only letters (no
    /// `·`, `…` or ✕ marker), one apart with no gap. The up members wear the cluster's
    /// one tone (a drift of a few percent at most in truecolor, one colour otherwise);
    /// the down and never-seen ones sit outermost on both halves in one neutral dim ink
    /// shared by every cluster (the theme's muted grey, no hue). Every part reads
    /// alphabetically left to right on both halves (the left half mirrors the block,
    /// not the order).
    #[test]
    fn folded_member_letters_share_one_tone() {
        let tiers = [
            (ColorLevel::Truecolor, Theme::Dark, true),
            (ColorLevel::Truecolor, Theme::Light, true),
            (ColorLevel::C16, Theme::Dark, true),
            (ColorLevel::None, Theme::Dark, false),
        ];
        let mut seen = 0;
        let mut split_seen = [false; 2];
        for f in ["large", "nebula-25", "nebula-15"] {
            let s = LabState::fixture(f).unwrap();
            let up_of = |k: &str| {
                let d = s
                    .devices
                    .iter()
                    .find(|d| d.hotkey.to_string() == k)
                    .unwrap();
                matches!(
                    d.status,
                    DeviceStatus::Local | DeviceStatus::Online | DeviceStatus::Stale
                )
            };
            for (w, h) in [(120, 40), (190, 50), (95, 50)] {
                for (color, theme, unicode) in tiers {
                    let caps = LabCaps {
                        color,
                        theme,
                        unicode,
                        ..map_caps(0)
                    };
                    let area = Rect::new(0, 0, w, h);
                    let mut buf = Buffer::empty(area);
                    mission::render(&LabView::Hub, &s, &caps, area, &mut buf);
                    let ink = |c: (u16, u16)| (buf[c].fg, buf[c].modifier);
                    let mut down_inks = BTreeSet::new();
                    let mut up_inks = BTreeSet::new();
                    for row in letter_rows(&buf) {
                        let cells = &row.cells;
                        let at = format!("{f} {w}x{h} {color:?} {theme:?}: row at {:?}", cells[0]);
                        let syms: Vec<&str> = cells.iter().map(|&c| buf[c].symbol()).collect();
                        assert!(
                            syms.iter()
                                .all(|t| t.chars().all(|c| c.is_ascii_lowercase())),
                            "{at}: not only letters {syms:?}"
                        );
                        let steps: Vec<u16> = cells.windows(2).map(|p| p[1].0 - p[0].0).collect();
                        assert!(steps.iter().all(|&d| d == 2), "{at}: pitch {steps:?}");
                        // The up part inside, the down part outermost.
                        let ups = syms.iter().filter(|k| up_of(k)).count();
                        let (up, down) = if row.right {
                            (&cells[..ups], &cells[ups..])
                        } else {
                            (&cells[cells.len() - ups..], &cells[..cells.len() - ups])
                        };
                        assert!(up.iter().all(|&c| up_of(buf[c].symbol())), "{at}: {syms:?}");
                        for part in [up, down] {
                            let ks: Vec<&str> = part.iter().map(|&c| buf[c].symbol()).collect();
                            assert!(ks.windows(2).all(|p| p[0] < p[1]), "{at}: order {ks:?}");
                        }
                        down_inks.extend(down.iter().map(|&c| format!("{:?}", ink(c))));
                        up_inks.extend(up.iter().map(|&c| format!("{:?}", ink(c))));
                        if !down.is_empty() && !up.is_empty() {
                            split_seen[usize::from(row.right)] = true;
                        }
                        // (16 colours: the muted grey is the default ink, dimmed.)
                        if color == ColorLevel::C16 {
                            for &c in down {
                                assert_eq!(ink(c), (Color::Reset, Modifier::DIM), "{at}");
                            }
                        }
                        let (f0, m0) = ink(up[0]);
                        seen += 1;
                        for &c in up {
                            match (f0, buf[c].fg) {
                                (Color::Rgb(r0, g0, b0), Color::Rgb(r, g, b)) => {
                                    let d = [(r0, r), (g0, g), (b0, b)]
                                        .iter()
                                        .map(|&(a, b)| (i32::from(a) - i32::from(b)).abs())
                                        .max()
                                        .unwrap();
                                    assert!(d <= 24, "{at}: letters drift {d} apart");
                                }
                                _ => assert_eq!((f0, m0), ink(c), "{at}: letters in two inks"),
                            }
                        }
                    }
                    let at = format!("{f} {w}x{h} {color:?} {theme:?}");
                    assert!(down_inks.len() <= 1, "{at}: down letters in {down_inks:?}");
                    if color != ColorLevel::None {
                        assert!(
                            down_inks.is_disjoint(&up_inks),
                            "{at}: a down letter reads as up"
                        );
                    }
                }
            }
        }
        assert!(seen > 20, "only {seen} folded rows seen");
        assert!(
            split_seen == [true, true],
            "no row with down members on a half"
        );
    }

    /// Clusters of different meshes and lan wear different hues, in truecolor and in
    /// 16 colours alike: their marks never share a colour.
    #[test]
    fn cluster_hues_stay_apart() {
        for color in [ColorLevel::Truecolor, ColorLevel::C16] {
            for f in ["large", "nebula-25", "nebula-15"] {
                let s = LabState::fixture(f).unwrap();
                let caps = LabCaps {
                    color,
                    ..map_caps(0)
                };
                let area = Rect::new(0, 0, 120, 40);
                let mut buf = Buffer::empty(area);
                mission::render(&LabView::Hub, &s, &caps, area, &mut buf);
                let rows = letter_rows(&buf);
                let mut by_name: Vec<(String, String)> = rows
                    .iter()
                    .map(|r| {
                        let my = r.cells[0].1 - 1;
                        let mx = if r.right {
                            r.cells[0].0 - 2
                        } else {
                            r.cells[r.cells.len() - 1].0 + 2
                        };
                        let mark = &buf[(mx, my)];
                        assert_eq!(mark.symbol(), "◍", "{f}: no mark above {:?}", r.cells);
                        let fg = format!("{:?}", mark.fg);
                        let name = r
                            .title
                            .split_whitespace()
                            .find(|t| t.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
                            .unwrap_or("")
                            .to_string();
                        (name, fg)
                    })
                    .collect();
                by_name.sort();
                by_name.dedup_by(|a, b| a.0 == b.0);
                let fgs: BTreeSet<&String> = by_name.iter().map(|x| &x.1).collect();
                assert_eq!(fgs.len(), by_name.len(), "{f} {color:?}: {by_name:?}");
            }
        }
    }

    /// Pointing at a member letter names that device beside the cluster's title, which
    /// stays where it was; the letter turns the accent, bold and underlined.
    #[test]
    fn a_pointed_at_letter_names_its_device() {
        let s = LabState::fixture("nebula-25").unwrap();
        let (buf, _) = drawn(&s, 0, 120, 40);
        let rows = letter_rows(&buf);
        assert!(!rows.is_empty());
        for row in rows {
            let (x, y) = row.cells[row.cells.len() / 2];
            let k = buf[(x, y)].symbol().chars().next().unwrap();
            let d = s.devices.iter().find(|d| d.hotkey == k).unwrap();
            let caps = LabCaps {
                hover: Some((x, y)),
                ..map_caps(0)
            };
            let area = Rect::new(0, 0, 120, 40);
            let mut hb = Buffer::empty(area);
            mission::render(&LabView::Hub, &s, &caps, area, &mut hb);
            let title: String = (0..120).map(|i| hb[(i, y - 1)].symbol()).collect();
            let stem: String = d.name.chars().take(6).collect();
            assert!(title.contains(&stem), "hover {k}: {title:?} lacks {stem}");
            let kept = row.title.trim();
            assert!(title.contains(kept), "hover {k}: {title:?} lost {kept:?}");
            assert!(hb[(x, y)]
                .modifier
                .contains(Modifier::UNDERLINED | Modifier::BOLD));
            assert_eq!(hb[(x, y)].fg, caps.color(Tok::Accent).unwrap(), "hover {k}");
            assert_ne!(
                hb[(x, y)].fg,
                buf[(x, y)].fg,
                "hover {k}: the letter keeps its ink"
            );
        }
    }

    /// In every frame: a move never goes against its key; going back and forth settles
    /// (back from where a move lands leads to a node that moves there again, the very
    /// node it came from when the two are paired); every node drawn is reached from
    /// the root.
    #[test]
    fn moves_reverse_reach_everything_and_never_invert() {
        for s in fixtures() {
            for (w, h) in SIZES {
                let n = s.devices.len();
                for sel in 0..n {
                    let (_, d) = drawn(&s, sel, w, h);
                    if d.moves.is_empty() {
                        continue;
                    }
                    let at = |id: &str| {
                        d.nav
                            .iter()
                            .find(|t| t.action == id)
                            .map(|t| centre(t.area))
                            .unwrap()
                    };
                    let mv = |id: &str, k: usize| {
                        d.moves
                            .iter()
                            .find(|(x, _)| x == id)
                            .and_then(|(_, m)| m[k].clone())
                    };
                    let dirs = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)];
                    for (id, m) in &d.moves {
                        for (k, to) in m.iter().enumerate() {
                            let Some(to) = to else { continue };
                            let (p, q) = (at(id), at(to));
                            let along = (q.0 - p.0) * dirs[k].0 + (q.1 - p.1) * dirs[k].1;
                            assert!(
                                along > 0.0,
                                "{} {w}x{h} sel {sel}: {id} key {k} goes back to {to}",
                                s.fixture
                            );
                            let back = mv(to, k ^ 1).unwrap_or_else(|| {
                                panic!("{} {w}x{h}: no way back from {to}", s.fixture)
                            });
                            assert_eq!(
                                mv(&back, k).as_deref(),
                                Some(to.as_str()),
                                "{} {w}x{h} sel {sel}: {id} -{k}-> {to} -back-> {back}",
                                s.fixture
                            );
                        }
                    }
                    let root = format!("device:{}", s.viewer);
                    let mut seen = BTreeSet::from([root.clone()]);
                    let mut q = VecDeque::from([root]);
                    while let Some(x) = q.pop_front() {
                        for k in 0..4 {
                            if let Some(y) = mv(&x, k) {
                                if seen.insert(y.clone()) {
                                    q.push_back(y);
                                }
                            }
                        }
                    }
                    for (id, _) in &d.moves {
                        assert!(
                            seen.contains(id),
                            "{} {w}x{h} sel {sel}: {id} unreachable",
                            s.fixture
                        );
                    }
                }
            }
        }
    }

    /// Walking the arrows from this device reaches every device, folded ones too (a
    /// folded cluster's node opens it on a member, whose cluster then blooms): nothing
    /// is skipped silently.
    #[test]
    fn the_arrows_reach_every_device() {
        for s in fixtures() {
            for (w, h) in SIZES {
                let (_, d0) = drawn(&s, 0, w, h);
                if d0.moves.is_empty() {
                    continue;
                }
                let order = d0.order.clone();
                let idx = |id: &str| order.iter().position(|x| x == id).unwrap();
                let mut seen = BTreeSet::from([s.viewer.clone()]);
                let mut q = VecDeque::from([s.viewer.clone()]);
                while let Some(x) = q.pop_front() {
                    let (_, d) = drawn(&s, idx(&x), w, h);
                    let me = format!("device:{x}");
                    let m = d.moves.iter().find(|(id, _)| *id == me);
                    let m = m.unwrap_or_else(|| panic!("{} {w}x{h}: {x} not drawn", s.fixture));
                    for y in m.1.iter().flatten() {
                        let y = y.trim_start_matches("device:").to_string();
                        if seen.insert(y.clone()) {
                            q.push_back(y);
                        }
                    }
                }
                let all: BTreeSet<String> = s.devices.iter().map(|d| d.id.clone()).collect();
                let missed: Vec<&String> = all.difference(&seen).collect();
                assert!(
                    missed.is_empty(),
                    "{} {w}x{h}: never reached {missed:?} from {:?}",
                    s.fixture,
                    d0.moves
                );
            }
        }
    }

    /// A big network folds every cluster but the selection's into one node with its
    /// count; selecting into a cluster blooms it (its devices drawn by name).
    #[test]
    fn clusters_fold_with_a_count_and_bloom_on_focus() {
        let s = LabState::fixture("nebula-25").unwrap();
        let (buf, d) = drawn(&s, 0, 120, 40);
        let t = dump::text(&buf);
        assert!(
            t.lines()
                .any(|l| l.contains("+") && l.contains("cloudflare-warp")),
            "{t}"
        );
        let order = d.order.clone();
        let ironbridge_at = order.iter().position(|x| x == "ironbridge").unwrap();
        let (buf, _) = drawn(&s, ironbridge_at, 120, 40);
        let t = dump::text(&buf);
        assert!(t.contains("ironbridge"), "{t}");
        // Every letter stays a key: a folded cluster lists its members' letters.
        let (buf, _) = drawn(&s, 0, 190, 50);
        let t = dump::text(&buf);
        for d in s.devices.iter().skip(1) {
            assert!(
                t.contains(&d.name)
                    || t.contains(&format!(" {} ", d.hotkey))
                    || t.contains(&format!("{} ", d.hotkey)),
                "{} hidden:\n{t}",
                d.name
            );
        }
    }

    /// Mid-glide frames draw (and never panic) at every fixture and size, and a settled
    /// frame draws the same as no motion at all.
    #[test]
    fn transitions_draw_and_settle() {
        for s in fixtures() {
            for (w, h) in SIZES {
                let n = s.devices.len().min(6);
                for sel in 0..n {
                    for from in 0..n {
                        for t in [0, 300, 700] {
                            let caps = LabCaps {
                                motion: crate::ui::views::Motion {
                                    from: Some(from as u16),
                                    t,
                                    ..Default::default()
                                },
                                ..map_caps(sel)
                            };
                            let _ = render_frame(&LabView::Hub, &s, &caps, w, h);
                        }
                    }
                    let settled = LabCaps {
                        motion: crate::ui::views::Motion {
                            from: Some(0),
                            t: 1000,
                            ..Default::default()
                        },
                        ..map_caps(sel)
                    };
                    let (a, _) = render_frame(&LabView::Hub, &s, &settled, w, h);
                    let (b, _) = render_frame(&LabView::Hub, &s, &map_caps(sel), w, h);
                    assert_eq!(a, b, "{} {w}x{h} sel {sel}", s.fixture);
                }
            }
        }
    }
}
#[cfg(test)]
mod key_tests {
    //! Every session tile, launch row and `+N` chip on a device screen and on the hub
    //! shows its own key.
    use super::*;
    use std::collections::BTreeSet;

    /// In every fixture (a device past the 21-key pool included), at phone to wide
    /// sizes, each drawn tile has a key, unique on its device, printed on its first row.
    #[test]
    fn every_visible_tile_has_a_unique_key() {
        let mut all: Vec<LabState> = FIXTURES
            .iter()
            .chain(&SPARSE)
            .map(|f| LabState::fixture(f).unwrap())
            .collect();
        all.extend([3, 10, 25].map(state::nebula));
        for s in &all {
            let mut views = vec![LabView::Hub];
            views.extend(s.devices.iter().map(|d| LabView::DeviceFocus(d.id.clone())));
            for v in &views {
                for (w, h) in [(40, 20), (80, 24), (120, 40), (190, 50)] {
                    let (buf, targets) = render_frame(v, s, &LabCaps::default(), w, h);
                    let mut seen = BTreeSet::new();
                    let at = format!("{} {v:?} {w}x{h}", s.fixture);
                    let row = |a: Rect| -> String {
                        (a.x..a.right())
                            .map(|x| buf[(x, a.y)].symbol().to_string())
                            .collect()
                    };
                    for t in &targets {
                        // The launch panel and the `+N` chip: the key their action
                        // answers to, printed in the target, once per device.
                        let key = match t.action.split(':').collect::<Vec<_>>()[..] {
                            ["new", d, p] => {
                                let k = match p {
                                    "card" => 'n',
                                    "shell" => 's',
                                    _ => crate::model::agent(p).map_or('?', |a| a.key),
                                };
                                Some((d, &k.to_string()))
                            }
                            ["launch", d, k] => Some((d, &k.to_string())),
                            ["palette", "sessions"] => Some(("", &"/".to_string())),
                            ["invite"] => Some(("", &"+".to_string())),
                            _ => None,
                        };
                        if let Some((d, k)) = key {
                            let r = row(t.area);
                            assert!(r.contains(&format!(" {k} ")), "{at} {}: {r}", t.action);
                            let k = k.chars().next().unwrap();
                            assert!(seen.insert((d.to_string(), k)), "key {k} twice: {at}");
                        }
                    }
                    // A launch row keeps every agent the device has (phones too).
                    for d in &s.devices {
                        let n = targets
                            .iter()
                            .filter(|t| t.action.starts_with(&format!("new:{}:", d.id)))
                            .count();
                        // (Its offered agents, a shell and the card; compact keys where the
                        // words do not fit, never a dropped agent.)
                        // (And the New card's `n`.)
                        let want = crate::ui::views::mission::offered(d).count() + 2;
                        // (One alone is the vitals strip's `c claude` hint.)
                        assert!(
                            n <= 1 || n == want,
                            "{at}: {n} of {want} agents on {}",
                            d.id
                        );
                    }
                    // A device screen's map nodes open the device they show (their
                    // letters work there too; a device past the letters is a tap away).
                    if let LabView::DeviceFocus(_) = v {
                        for t in &targets {
                            if let Some(o) = t.action.strip_prefix("device:") {
                                assert!(s.device(o).is_some(), "{at}");
                            }
                        }
                    }
                    // `/` is labelled once: the chip, or the footer's `find`.
                    let has = |a: &str| targets.iter().any(|t| t.action == a);
                    assert!(!(has("palette:sessions") && has("palette")), "{at}");
                    for t in &targets {
                        let Some((d, id)) = t
                            .action
                            .strip_prefix("tile:")
                            .and_then(|r| r.split_once(':'))
                        else {
                            continue;
                        };
                        let at = format!("{at} {id}");
                        // (Past the key pool a tile has none: `/ +N more` finds it.)
                        let pool =
                            crate::ui::views::mission::slots(s.devices.iter().map(|d| d.hotkey));
                        let Some(k) = s.session(id).and_then(|x| x.key) else {
                            let keyed = s.sessions_on(d).filter(|x| x.key.is_some()).count();
                            assert_eq!(keyed, pool.len(), "no key: {at}");
                            continue;
                        };
                        assert!(seen.insert((d.to_string(), k)), "key {k} twice: {at}");
                        let r = row(t.area);
                        assert!(r.contains(&format!(" {k} ")), "{at}: {r}");
                    }
                }
            }
        }
    }
}
