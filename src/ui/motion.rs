//! The map's animation clock. The event loop calls `track` once per pass with the
//! selection the next frame draws, and `track_root` with the device whose map is on
//! screen; a change starts one short transition (the highlight glides, clusters bloom
//! and fold, nodes fade; or, between devices, the old map's centre slides out as the
//! new device's node slides in) that the view draws part-way from `motion`. The state itself changes at once: a key never waits for an
//! animation, and a key during one simply starts the next from where the eye is.
//! Nothing ticks when nothing moves: `animating` is false once settled, so an idle hub
//! draws no frame at all. No thread: the loop's own frame pacing (at most ~60 fps)
//! drives it.
//!
//! Ambient life (rings drifting, stars, packets on busy links, the halo's pulse, the
//! corner satellite) ticks at 8 frames a second while a map is on screen, and rests
//! after [`AMBIENT_REST`] without a key: cx left open for days draws nothing. Each
//! tick changes a few cells, and only those reach the terminal.
//!
//! Motion is off with `CX_REDUCED_MOTION=1`, on phones, and where the terminal is
//! reached over a slow link (its startup query answered after more than 80 ms).
//! `CX_AMBIENT=0` turns the ambient life alone off (transitions still play).
use super::views::{Motion, AMBIENT_TICK};
use std::time::{Duration, Instant};

/// How long a transition takes.
pub(super) const GLIDE: Duration = Duration::from_millis(160);
/// How long the attach expand takes (ease-out cubic: it lands within a cell at about
/// three quarters of this, and the attach hands off there, so it costs an attach at
/// most about 40 ms), and the detach shrink.
pub(super) const EXPAND: Duration = Duration::from_millis(45);
pub(super) const SHRINK: Duration = Duration::from_millis(90);

/// A session's tile growing to the full screen before its attach (`grow`), or the
/// full screen shrinking back into its tile after a detach. Drawn by the view layer
/// (`views::mission::render_expand`) over the frame; a key skips it to its end.
#[derive(Clone, Debug)]
pub(super) struct Expand {
    pub d: usize,
    /// The session's runtime key (its view-model id).
    pub key: String,
    /// The tile it grows from; a shrink finds its tile on the frame it draws.
    pub from: Option<ratatui::layout::Rect>,
    pub grow: bool,
    pub start: Instant,
}

impl Expand {
    /// Progress 0..1 of the time while it plays, None once done.
    pub(super) fn progress(&self, now: Instant) -> Option<f32> {
        let d = if self.grow { EXPAND } else { SHRINK };
        let t = now.saturating_duration_since(self.start).as_secs_f32() / d.as_secs_f32();
        (t < 1.0).then_some(t)
    }
    /// How far toward the full screen the rect is (eased): a grow eases out into the
    /// full screen, a shrink eases out of it (it leaves the full screen at once).
    pub(super) fn reach(&self, now: Instant) -> Option<f32> {
        let e = super::views::mission::ease_out(self.progress(now)?);
        Some(if self.grow { e } else { 1.0 - e })
    }
    /// When a grow's rect reaches the full `area` (`expand_rect` snaps the last cell):
    /// the attach hands off then.
    pub(super) fn lands_at(&self, area: ratatui::layout::Rect) -> Instant {
        let Some(from) = self.from.filter(|_| self.grow) else {
            return self.start;
        };
        (0..=EXPAND.as_millis() as u64)
            .map(Duration::from_millis)
            .find(|&t| {
                let e = super::views::mission::ease_out(t.as_secs_f32() / EXPAND.as_secs_f32());
                super::views::mission::expand_rect(from, area, e) == area
            })
            .map_or(self.start + EXPAND, |t| self.start + t)
    }
}
/// How long a stopped session's tile takes to fade out of its list.
pub(super) const LEAVE: Duration = Duration::from_millis(140);

/// A stopped session's tile fading out where it was (its row leaves the list when
/// this ends, before the stop's reply: a stop never waits on its far end to look done).
#[derive(Clone, Debug)]
pub(super) struct Leave {
    pub d: usize,
    /// The session's runtime key (its view-model id).
    pub key: String,
    pub start: Instant,
}

impl Leave {
    /// Progress 0..1 while it plays, None once done.
    pub(super) fn progress(&self, now: Instant) -> Option<f32> {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / LEAVE.as_secs_f32();
        (t < 1.0).then_some(t.max(0.0))
    }
}

/// The ambient life rests this long after the last key (or tap).
pub(super) const AMBIENT_REST: Duration = Duration::from_secs(60);

/// Above this terminal round trip, frames are better spent elsewhere.
const SLOW_LINK_MS: u32 = 80;

pub(super) struct Clock {
    /// The selection the last tracked frame drew (None: off the map).
    shown: Option<String>,
    from: Option<String>,
    start: Option<Instant>,
    /// The device whose map the last tracked frame drew (None: no map on screen).
    root: Option<String>,
    root_from: Option<String>,
    root_start: Option<Instant>,
    reduced: bool,
    /// The ambient life is off (`CX_AMBIENT=0`), transitions or not.
    still: bool,
    /// The ambient clock's epoch, and the last input (it rests after `AMBIENT_REST`).
    epoch: Instant,
    poked: Option<Instant>,
    /// Whether a map is on screen (the ambient life plays only there).
    on_map: bool,
    /// The ambient tick the last frame drew.
    drawn: Option<u32>,
}

/// Whether this terminal gets reduced motion (see the module comment). Over SSH a
/// round trip never measured (the startup query was skipped) counts as slow: nothing
/// says the link is fast enough for frames.
pub(super) fn reduced(env: Option<&str>, phone: bool, rtt_ms: Option<u32>, ssh: bool) -> bool {
    env.is_some_and(|v| !matches!(v.trim(), "" | "0"))
        || phone
        || rtt_ms.is_some_and(|ms| ms > SLOW_LINK_MS)
        || (ssh && rtt_ms.is_none())
}

impl Default for Clock {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Clock {
    pub(super) fn new(reduced: bool) -> Self {
        Self {
            shown: None,
            from: None,
            start: None,
            root: None,
            root_from: None,
            root_start: None,
            reduced,
            still: false,
            epoch: Instant::now(),
            poked: None,
            on_map: false,
            drawn: None,
        }
    }

    /// Input arrived: the ambient life plays (again) for `AMBIENT_REST`.
    pub(super) fn poke(&mut self, now: Instant) {
        self.poked = Some(now);
    }

    /// The ambient tick now, None while it rests.
    pub(super) fn ambient(&self, now: Instant) -> Option<u32> {
        let poked = self.poked?;
        if self.reduced
            || self.still
            || !self.on_map
            || now.saturating_duration_since(poked) > AMBIENT_REST
        {
            return None;
        }
        let t = now.saturating_duration_since(self.epoch);
        Some((t.as_millis() / AMBIENT_TICK.as_millis()) as u32)
    }

    /// Whether the ambient life wants a frame now (a new tick since the last drawn),
    /// recording it as drawn. Once it rests, one last frame draws it still.
    pub(super) fn ambient_due(&mut self, now: Instant) -> bool {
        let tick = self.ambient(now);
        if tick == self.drawn {
            return false;
        }
        self.drawn = tick;
        true
    }

    /// Motion is off for this terminal (the attach expand follows it too).
    pub(super) fn reduced(&self) -> bool {
        self.reduced
    }

    /// The terminal's own setting (environment, phone, measured link).
    pub(super) fn for_terminal() -> Self {
        let c = super::caps::caps();
        let mut clock = Self::new(reduced(
            std::env::var("CX_REDUCED_MOTION").ok().as_deref(),
            c.phone,
            super::caps::terminal_rtt_ms(),
            std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some(),
        ));
        clock.still = std::env::var("CX_AMBIENT").is_ok_and(|v| v.trim() == "0");
        // (Startup counts as input: the map comes up alive.)
        clock.poke(Instant::now());
        clock
    }

    /// The selection the next frame draws on the map (None off the map). A change
    /// starts a transition from the old one, unless motion is reduced or this is the
    /// map's first frame.
    pub(super) fn track(&mut self, sel: Option<&str>, now: Instant) {
        if self.shown.as_deref() == sel {
            return;
        }
        let was = std::mem::replace(&mut self.shown, sel.map(str::to_string));
        match (was, sel) {
            (Some(old), Some(_)) if !self.reduced => {
                self.from = Some(old);
                self.start = Some(now);
            }
            _ => {
                self.from = None;
                self.start = None;
            }
        }
    }

    /// The device whose map the next frame draws (None: no map on screen, or one
    /// under an overlay). A change between two devices starts the map's glide from the
    /// old one, unless motion is reduced; leaving the map drops it.
    pub(super) fn track_root(&mut self, root: Option<&str>, now: Instant) {
        self.on_map = root.is_some();
        if self.root.as_deref() == root {
            return;
        }
        let was = std::mem::replace(&mut self.root, root.map(str::to_string));
        match (was, root) {
            (Some(old), Some(_)) if !self.reduced => {
                self.root_from = Some(old);
                self.root_start = Some(now);
            }
            _ => {
                self.root_from = None;
                self.root_start = None;
            }
        }
    }

    /// Progress 0..=1 of the transition in flight, None when settled.
    fn progress(&self, now: Instant) -> Option<f32> {
        span(self.start, now)
    }

    fn root_progress(&self, now: Instant) -> Option<f32> {
        span(self.root_start, now)
    }

    /// True while a transition is in flight (the loop keeps drawing until it settles).
    pub(super) fn animating(&self, now: Instant) -> bool {
        self.progress(now).is_some() || self.root_progress(now).is_some()
    }

    /// How long the loop may sleep before the next frame is due (None: settled).
    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        if self.animating(now) {
            return Some(super::runtime::FRAME_INTERVAL.min(GLIDE));
        }
        // The next ambient tick (or the rest's one still frame).
        let tick = self.ambient(now)?;
        let next = self.epoch + AMBIENT_TICK * (tick + 1);
        Some(
            next.saturating_duration_since(now)
                .max(Duration::from_millis(1)),
        )
    }

    /// What the view draws now; `index` maps a device id to its view-model index.
    pub(super) fn motion(&self, now: Instant, index: impl Fn(&str) -> Option<usize>) -> Motion {
        let mut m = Motion::default();
        if let (Some(t), Some(from)) = (self.progress(now), self.from.as_deref()) {
            m.from = index(from).and_then(|i| u16::try_from(i).ok());
            m.t = (t * 1000.0) as u16;
        }
        if let (Some(t), Some(from)) = (self.root_progress(now), self.root_from.as_deref()) {
            m.from_root = index(from).and_then(|i| u16::try_from(i).ok());
            m.root_t = (t * 1000.0) as u16;
        }
        m.ambient = self.ambient(now);
        m
    }
}

/// Progress 0..1 of a glide started at `start`, None once done (or none started).
fn span(start: Option<Instant>, now: Instant) -> Option<f32> {
    let t = now.saturating_duration_since(start?).as_secs_f32() / GLIDE.as_secs_f32();
    (t < 1.0).then_some(t.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_animates_briefly_then_settles_to_nothing() {
        let t0 = Instant::now();
        let mut c = Clock::new(false);
        c.track(Some("0"), t0);
        assert!(!c.animating(t0), "the first frame does not animate");
        c.track(Some("1"), t0);
        assert!(c.animating(t0));
        let m = c.motion(t0 + GLIDE / 2, |id| id.parse().ok());
        assert_eq!(m.from, Some(0));
        assert!((400..=600).contains(&m.t), "{m:?}");
        let after = t0 + GLIDE + Duration::from_millis(1);
        assert!(!c.animating(after));
        assert_eq!(c.motion(after, |id| id.parse().ok()), Motion::default());
        assert_eq!(c.wait(after), None);
        // Same selection again: nothing starts.
        c.track(Some("1"), after);
        assert!(!c.animating(after));
    }

    #[test]
    fn reduced_motion_never_animates() {
        let t0 = Instant::now();
        let mut c = Clock::new(true);
        c.track(Some("0"), t0);
        c.track(Some("1"), t0);
        assert!(!c.animating(t0));
        assert!(reduced(Some("1"), false, None, false));
        assert!(!reduced(Some("0"), false, Some(20), false));
        assert!(reduced(None, true, None, false));
        assert!(reduced(None, false, Some(120), false));
        assert!(!reduced(None, false, Some(30), false));
        // Over SSH: a measured fast link animates, an unmeasured one does not.
        assert!(!reduced(None, false, Some(30), true));
        assert!(reduced(None, false, None, true));
        assert!(!reduced(None, false, None, false));
    }

    #[test]
    fn an_expand_plays_once_then_is_done() {
        let t0 = Instant::now();
        let e = Expand {
            d: 0,
            key: "k".into(),
            from: None,
            grow: true,
            start: t0,
        };
        assert_eq!(e.progress(t0), Some(0.0));
        let mid = e.progress(t0 + EXPAND / 2).unwrap();
        assert!((0.45..0.55).contains(&mid), "{mid}");
        assert_eq!(e.progress(t0 + EXPAND), None);
        // From a tile it lands (the full screen, snapped) before its time is up.
        let e = Expand {
            from: Some(ratatui::layout::Rect::new(60, 20, 40, 16)),
            ..e
        };
        let area = ratatui::layout::Rect::new(0, 0, 120, 40);
        let at = e.lands_at(area) - t0;
        assert!(at > EXPAND / 2 && at < EXPAND, "{at:?}");
        // The attach waits for the landing: at most 40 ms on top of it.
        assert!(at <= Duration::from_millis(40), "{at:?}");
        let shrink = Expand { grow: false, ..e };
        assert_eq!(
            shrink.reach(t0),
            Some(1.0),
            "the shrink starts at full screen"
        );
        assert!(
            shrink.reach(t0 + SHRINK / 4).unwrap() < 0.6,
            "and leaves it at once"
        );
    }

    #[test]
    fn ambient_life_ticks_on_the_map_and_rests_without_input() {
        let mut c = Clock::new(false);
        let t0 = c.epoch;
        assert_eq!(c.ambient(t0), None, "nothing plays before the first key");
        c.track_root(Some("0"), t0);
        c.poke(t0);
        assert_eq!(c.ambient(t0), Some(0));
        assert!(c.ambient_due(t0));
        assert!(!c.ambient_due(t0), "one frame per tick");
        let t1 = t0 + AMBIENT_TICK;
        assert_eq!(c.wait(t0 + AMBIENT_TICK / 2), Some(AMBIENT_TICK / 2));
        assert!(c.ambient_due(t1));
        // Off the map: it rests (one still frame), and waits for nothing.
        c.track_root(None, t1);
        assert!(c.ambient_due(t1));
        assert!(!c.ambient_due(t1 + AMBIENT_TICK));
        assert_eq!(c.wait(t1), None);
        // A minute without a key: still, and no frames wanted.
        c.track_root(Some("0"), t1);
        let late = t1 + AMBIENT_REST + AMBIENT_TICK;
        assert_eq!(c.ambient(late), None);
        assert_eq!(c.wait(late), None);
        c.poke(late);
        assert!(c.ambient(late).is_some());
        // Reduced motion: never.
        let mut r = Clock::new(true);
        r.track_root(Some("0"), t0);
        r.poke(t0);
        assert_eq!(r.ambient(t0), None);
        assert_eq!(r.wait(t0), None);
    }

    #[test]
    fn letter_switch_starts_root_glide() {
        let t0 = Instant::now();
        let mut c = Clock::new(false);
        c.track_root(Some("0"), t0);
        assert!(!c.animating(t0), "the first map does not glide");
        // A device letter: another device's map.
        c.track_root(Some("1"), t0);
        assert!(c.animating(t0));
        let m = c.motion(t0 + GLIDE / 2, |id| id.parse().ok());
        assert_eq!((m.from_root, m.from), (Some(0), None));
        assert!((400..=600).contains(&m.root_t), "{m:?}");
        assert!(m.root_moving());
        let after = t0 + GLIDE + Duration::from_millis(1);
        assert!(!c.animating(after));
        assert_eq!(c.motion(after, |id| id.parse().ok()), Motion::default());
        // Off the map (Files, an overlay) and back: no glide from before.
        c.track_root(None, after);
        c.track_root(Some("0"), after);
        assert!(!c.animating(after));
    }

    #[test]
    fn reduced_motion_skips_root_glide() {
        let t0 = Instant::now();
        let mut c = Clock::new(true);
        c.track_root(Some("0"), t0);
        c.track_root(Some("1"), t0);
        assert!(!c.animating(t0));
        assert_eq!(c.motion(t0, |id| id.parse().ok()), Motion::default());
    }

    #[test]
    fn leaving_the_map_drops_the_transition() {
        let t0 = Instant::now();
        let mut c = Clock::new(false);
        c.track(Some("0"), t0);
        c.track(Some("1"), t0);
        c.track(None, t0);
        assert!(!c.animating(t0));
        c.track(Some("2"), t0);
        assert!(!c.animating(t0), "back on the map: no glide from before");
    }
}
