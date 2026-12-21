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
//! Pings: when something happens on a device (a session asks for you or finishes its
//! work; the device comes back or drops), one ripple leaves its node and fades in about
//! a second, drawn every frame while it plays. Nothing happening, nothing drawn.
//!
//! Ambient life (packets on busy links, the halo's pulse, the corner satellite) ticks at 8 frames a second while a map is on screen, and rests
//! after [`AMBIENT_REST`] without a key: cx left open for days draws nothing. Each
//! tick changes a few cells, and only those reach the terminal.
//!
//! Motion is off with `CX_REDUCED_MOTION=1`, on phones, and where the terminal is
//! reached over a slow link (its startup query answered after more than 80 ms).
//! `CX_AMBIENT=0` turns the ambient life alone off (transitions still play).
use super::views::{Motion, Ping, PingTone, AMBIENT_TICK};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The busy glyph (the corner satellite, the reconnect card): three braille dots chase
/// round one cell, a frame per ambient tick. A lone dot read as too faint (user, 12-21).
pub(super) fn comet(tick: usize) -> char {
    // The cell's eight dots clockwise from the top left.
    const RING: [u32; 8] = [0x01, 0x08, 0x10, 0x20, 0x80, 0x40, 0x04, 0x02];
    let dot = |back: usize| RING[(tick + 8 - back % 8) % 8];
    char::from_u32(0x2800 + (dot(0) | dot(1) | dot(2))).unwrap_or('⠶')
}

/// How long a popup takes to rise into place (its rows unrolling as it comes).
pub(super) const POP: Duration = Duration::from_millis(180);

/// How long LINKS takes to come in when it changes form (the map to its list or back).
pub(super) const FORM: Duration = Duration::from_millis(260);

/// LINKS' form as drawn (device, list) and when it began to come in (None: settled).
type LinksSeen = ((u64, bool), Option<Instant>);

/// How long a ping's ripple plays.
pub(super) const PING: Duration = Duration::from_millis(1100);

/// What a device shows for pings: whether it answers (None: no evidence yet), its
/// sessions, and how many wait on you or work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Pulse {
    pub up: Option<bool>,
    pub sessions: u16,
    pub waiting: u16,
    pub working: u16,
}

impl Pulse {
    /// What changed from `was` to here, if worth a ping. Sessions count only between
    /// two answered listings (the first listing, or one after an outage, is news to
    /// cx, not an event); a session stopped mid-work is not "done".
    fn ping(was: Pulse, now: Pulse) -> Option<PingTone> {
        match (was.up, now.up) {
            (Some(false), Some(true)) => return Some(PingTone::Back),
            (Some(true), Some(false)) => return Some(PingTone::Lost),
            (Some(true), Some(true)) => {}
            _ => return None,
        }
        if now.waiting > was.waiting {
            Some(PingTone::Calls)
        } else if now.working < was.working && now.sessions >= was.sessions {
            Some(PingTone::Done)
        } else {
            None
        }
    }
}

/// How long a transition takes.
pub(super) const GLIDE: Duration = Duration::from_millis(160);
/// The hand-off card's arrival (a viewer following a successor on another server):
/// from the last frame to the centered card, then the successor's attach.
pub(super) const HAND_OFF: Duration = Duration::from_millis(200);
/// How far the hand-off card shown `since` has arrived at `now`, 0 to 1 (ease-out cubic).
pub(super) fn hand_off_reach(since: Instant, now: Instant) -> f32 {
    let t = (now.saturating_duration_since(since).as_secs_f32() / HAND_OFF.as_secs_f32()).min(1.0);
    1.0 - (1.0 - t).powi(3)
}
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
    /// Each device's last pulse, and the pings playing (oldest first).
    seen: HashMap<String, Pulse>,
    pings: Vec<(String, PingTone, Instant)>,
    /// Whether the last frame drew a ping (one more frame clears it).
    ping_drawn: bool,
    /// LINKS' form the last frame drew (device, list) and when it began to come in
    /// (None: settled). Written by the frame itself (`links_drawn`).
    links: std::cell::Cell<Option<LinksSeen>>,
    /// The OUTSIDE CX popup: whether it is open, and since when it rises (None:
    /// settled, or closed).
    pop: (bool, Option<Instant>),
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
            seen: HashMap::new(),
            pings: Vec::new(),
            ping_drawn: false,
            links: std::cell::Cell::new(None),
            pop: (false, None),
        }
    }

    /// Whether the OUTSIDE CX popup is open this frame: opening, it rises into place
    /// (unless motion is reduced); closing is at once.
    pub(super) fn track_pop(&mut self, open: bool, now: Instant) {
        if open != self.pop.0 {
            self.pop = (open, (open && !self.reduced).then_some(now));
        }
    }

    /// The popup rising: its progress 0..1, None once settled (or closed).
    fn pop_progress(&self, now: Instant) -> Option<f32> {
        let at = self.pop.1.filter(|_| self.pop.0)?;
        let t = now.saturating_duration_since(at).as_secs_f32() / POP.as_secs_f32();
        (t < 1.0).then_some(t.max(0.0))
    }

    /// The form of LINKS this frame drew (None: none drawn). A change of form (not of
    /// device alone) starts it coming in from now; the frame that first drew it drew
    /// it at the start (`views::Motion::links`), so the two meet without a flash.
    pub(super) fn links_drawn(&self, form: Option<(u64, bool)>, now: Instant) {
        let next = form.map(|f| match self.links.get() {
            Some((was, at)) if was == f => (f, at),
            Some((was, _)) if was.1 != f.1 && !self.reduced => (f, Some(now)),
            _ => (f, None),
        });
        self.links.set(next);
    }

    /// LINKS coming in: its progress 0..1, None once settled.
    fn links_progress(&self, now: Instant) -> Option<f32> {
        let (_, at) = self.links.get()?;
        let t = now.saturating_duration_since(at?).as_secs_f32() / FORM.as_secs_f32();
        (t < 1.0).then_some(t.max(0.0))
    }

    /// Each device's pulse now (device id, pulse): a change worth it starts a ping.
    /// Whether one started.
    pub(super) fn observe(
        &mut self,
        now: Instant,
        pulses: impl IntoIterator<Item = (String, Pulse)>,
    ) -> bool {
        self.pings
            .retain(|p| now.saturating_duration_since(p.2) < PING);
        let quiet = self.reduced || self.still || !self.on_map;
        let mut started = false;
        for (id, pulse) in pulses {
            let Some(was) = self.seen.insert(id.clone(), pulse) else {
                continue;
            };
            let Some(tone) = Pulse::ping(was, pulse).filter(|_| !quiet) else {
                continue;
            };
            self.pings.retain(|p| p.0 != id);
            if self.pings.len() == 4 {
                self.pings.remove(0);
            }
            self.pings.push((id, tone, now));
            started = true;
        }
        started
    }

    /// Whether a ping plays now.
    fn pinging(&self, now: Instant) -> bool {
        self.on_map
            && self
                .pings
                .iter()
                .any(|p| now.saturating_duration_since(p.2) < PING)
    }

    /// Whether pings want a frame now (each frame while one plays, then one to clear).
    pub(super) fn ping_due(&mut self, now: Instant) -> bool {
        let on = self.pinging(now);
        let due = on || self.ping_drawn;
        self.ping_drawn = on;
        due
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
        self.progress(now).is_some()
            || self.root_progress(now).is_some()
            || self.links_progress(now).is_some()
            || self.pop_progress(now).is_some()
    }

    /// How long the loop may sleep before the next frame is due (None: settled).
    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        if self.animating(now) || self.pinging(now) || self.ping_drawn {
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
        m.pop = self.pop_progress(now).map(|t| (t * 1000.0) as u16);
        if !self.reduced {
            m.links = self
                .links
                .get()
                .map(|((device, list), _)| super::views::LinksShown {
                    device,
                    list,
                    t: self
                        .links_progress(now)
                        .map_or(1000, |t| (t * 1000.0) as u16),
                });
        }
        if self.on_map {
            let live = self.pings.iter().filter_map(|(id, tone, at)| {
                let t = now.saturating_duration_since(*at).as_secs_f32() / PING.as_secs_f32();
                Some(Ping {
                    dev: u16::try_from(index(id)?).ok()?,
                    t: (t < 1.0).then_some((t * 1000.0) as u16)?,
                    tone: *tone,
                })
            });
            for (slot, p) in m.pings.iter_mut().zip(live) {
                *slot = Some(p);
            }
        }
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

    /// Pings come from events only: a session asking for you or finishing, a device
    /// coming back or dropping. Not the first sight of a device, not its first
    /// listing, not a session stopped mid-work; never with reduced motion. A ping
    /// draws each frame for about a second, then one frame clears it.
    #[test]
    fn pings_come_from_events_and_fade_out() {
        let up = |sessions, waiting, working| Pulse {
            up: Some(true),
            sessions,
            waiting,
            working,
        };
        let unknown = Pulse::default();
        let down = Pulse {
            up: Some(false),
            ..Pulse::default()
        };
        use PingTone::*;
        let cases = [
            (up(1, 0, 0), up(1, 1, 0), Some(Calls)),
            (up(1, 0, 1), up(1, 0, 0), Some(Done)),
            (up(2, 0, 1), up(1, 0, 0), None),
            (up(1, 0, 0), up(2, 0, 1), None),
            (down, up(1, 1, 0), Some(Back)),
            (up(1, 1, 0), down, Some(Lost)),
            (unknown, up(1, 1, 0), None),
            (up(1, 1, 0), unknown, None),
            (up(1, 1, 0), up(1, 1, 0), None),
        ];
        for (was, now, want) in cases {
            assert_eq!(Pulse::ping(was, now), want, "{was:?} -> {now:?}");
        }

        let t0 = Instant::now();
        let mut c = Clock::new(false);
        c.track_root(Some("0"), t0);
        let at = |c: &mut Clock, t, p| c.observe(t, [("1".to_string(), p)]);
        assert!(!at(&mut c, t0, up(1, 0, 0)), "first sight is no event");
        assert!(!c.ping_due(t0));
        assert!(at(&mut c, t0, up(1, 1, 0)));
        let m = c.motion(t0, |id| id.parse().ok());
        assert_eq!(
            m.pings[0],
            Some(Ping {
                dev: 1,
                t: 0,
                tone: Calls
            })
        );
        assert!(c.ping_due(t0) && c.wait(t0).is_some());
        let mid = t0 + PING / 2;
        assert!(c.ping_due(mid));
        let end = t0 + PING;
        at(&mut c, end, up(1, 1, 0));
        assert!(c.ping_due(end), "one frame clears the last ripple");
        assert!(!c.ping_due(end));
        assert_eq!(c.motion(end, |id| id.parse().ok()).pings, [None; 4]);

        let mut r = Clock::new(true);
        r.track_root(Some("0"), t0);
        at(&mut r, t0, up(1, 0, 0));
        assert!(!at(&mut r, t0, up(1, 1, 0)), "reduced motion: no ripple");
    }

    /// LINKS changing form (the map to its list or back) comes in over `FORM`, from
    /// the frame that drew it; the same form on another device, a first sight, or no
    /// LINKS at all is no transition; reduced motion never has one.
    #[test]
    fn links_come_in_when_they_change_form() {
        let t0 = Instant::now();
        let c = Clock::new(false);
        c.links_drawn(Some((1, false)), t0);
        assert!(!c.animating(t0), "first sight: settled");
        c.links_drawn(Some((1, false)), t0);
        assert!(!c.animating(t0));
        c.links_drawn(Some((1, true)), t0);
        assert!(c.animating(t0), "the map became the list");
        let m = c.motion(t0 + FORM / 2, |_| None).links.unwrap();
        assert!(
            m.list && m.device == 1 && (400..600).contains(&m.t),
            "{m:?}"
        );
        // (Drawn again mid-way: it keeps coming in, not restarting.)
        c.links_drawn(Some((1, true)), t0 + FORM / 2);
        assert!(c.animating(t0 + FORM / 2));
        assert!(!c.animating(t0 + FORM));
        assert_eq!(c.motion(t0 + FORM, |_| None).links.unwrap().t, 1000);
        c.links_drawn(Some((2, true)), t0 + FORM);
        assert!(
            !c.animating(t0 + FORM),
            "another device's list: no change of form"
        );
        c.links_drawn(None, t0 + FORM);
        c.links_drawn(Some((2, false)), t0 + FORM);
        assert!(!c.animating(t0 + FORM), "back from another view: settled");

        let r = Clock::new(true);
        r.links_drawn(Some((1, false)), t0);
        r.links_drawn(Some((1, true)), t0);
        assert!(!r.animating(t0));
        assert_eq!(r.motion(t0, |_| None).links, None);
    }

    /// The OUTSIDE CX popup rises into place over `POP` as it opens, then settles;
    /// closing is at once; with reduced motion it is simply there.
    #[test]
    fn a_popup_rises_as_it_opens_and_closes_at_once() {
        let t0 = Instant::now();
        let mut c = Clock::new(false);
        c.track_pop(false, t0);
        assert!(!c.animating(t0));
        c.track_pop(true, t0);
        assert!(c.animating(t0));
        assert_eq!(c.motion(t0, |_| None).pop, Some(0));
        c.track_pop(true, t0 + POP / 2);
        let mid = c.motion(t0 + POP / 2, |_| None).pop.unwrap();
        assert!((400..600).contains(&mid), "{mid}");
        assert_eq!(c.motion(t0 + POP, |_| None).pop, None);
        assert!(!c.animating(t0 + POP));
        c.track_pop(false, t0 + POP);
        assert_eq!(c.motion(t0 + POP, |_| None).pop, None);
        let mut r = Clock::new(true);
        r.track_pop(true, t0);
        assert!(!r.animating(t0));
        assert_eq!(r.motion(t0, |_| None).pop, None);
    }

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
