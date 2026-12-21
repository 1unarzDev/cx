//! The design's screens as a controller: the network hub (start view), a device's
//! sessions, peek, the edge policy editor, keys and the send-to picker. One grammar:
//! a device letter, then a verb or a session slot (docs/design/concept-mission.md 6).
//! Keys, taps and context-menu rows all end in the same methods here.
use super::viewmodel::{dev_id, dev_index};
use super::views::mission::HOME;
use super::*;

/// The edge editor: which link (`a-b`, the opener first) and which lane has the bar.
pub(super) struct EdgeEdit {
    pub id: String,
    pub lane: usize,
    /// Policies before each change, newest last (`u` restores one).
    pub undo: Vec<(usize, usize, crate::edges::Policy)>,
}

/// A second `Esc` within this long goes to the hub (for layouts where `` ` `` is dead).
pub(super) const DOUBLE_ESC: Duration = Duration::from_millis(400);

/// The keys screen's masked entry. The value is never drawn, logged or copied out of this
/// buffer except into the store, and is wiped when the entry is dropped.
pub(super) struct SecretEntry {
    pub name: String,
    /// Typing the new secret's name (plain text) before its value.
    pub naming: bool,
    pub value: zeroize::Zeroizing<String>,
    /// Editing the variable new sessions get the secret in (`v`), not its value.
    pub var: Option<String>,
}

impl SecretEntry {
    /// The value's buffer is allocated once at its limit, so typing never reallocates
    /// and leaves no unwiped copy behind.
    pub fn new(name: String, naming: bool) -> SecretEntry {
        SecretEntry {
            name,
            naming,
            value: zeroize::Zeroizing::new(String::with_capacity(SECRET_INPUT_LIMIT)),
            var: None,
        }
    }
    /// Typed or pasted text: the name while naming, else the value (control characters
    /// dropped, bounded).
    fn push(&mut self, text: &str) {
        let field: &mut String = if let Some(var) = &mut self.var {
            var
        } else if self.naming {
            &mut self.name
        } else {
            &mut self.value
        };
        for c in text.chars().filter(|c| !c.is_control()) {
            if field.len() + c.len_utf8() > SECRET_INPUT_LIMIT {
                break;
            }
            field.push(c);
        }
    }
}

/// The hub's invite (`+`): the ssh-overlay one-shot listener on its own thread. Dropping
/// this closes it (Esc, `R`, quitting) within a poll, so no listener outlives the screen.
pub(super) struct InviteRun {
    pub rx: mpsc::Receiver<std::result::Result<InviteEvent, String>>,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The invite once its listener is up, and when it expires.
    pub shown: Option<(crate::mesh::Invite, Instant)>,
    /// Seconds left when last drawn (the countdown redraws once a second).
    pub drawn_secs: std::cell::Cell<u64>,
}
/// A device screen's panels, top to bottom; one has the focus (`App::panel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Panel {
    Sessions,
    Outside,
    Links,
}
pub(super) enum InviteEvent {
    Ready(crate::mesh::Invite),
    Joined(serde_json::Value),
}
impl Drop for InviteRun {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
/// How long a hub invite stays open (its expiry bar's full length).
pub(super) const INVITE_TTL: Duration = crate::mesh::ssh_overlay::DEFAULT_TTL;
/// The longest secret the entry takes (the store's own limit is larger).
const SECRET_INPUT_LIMIT: usize = 16 * 1024;

impl App {
    /// The viewer's own device (the local one), else the first.
    pub(super) fn local_index(&self) -> usize {
        self.devices
            .iter()
            .position(|d| d.target.is_none())
            .unwrap_or(0)
    }
    /// Device letters, kept stable while devices stay listed (see `hotkeys`).
    pub(super) fn hotkeys(&self) -> std::cell::Ref<'_, BTreeMap<String, char>> {
        let stale = {
            let map = self.hotkeys.borrow();
            map.len() != self.devices.len() || self.devices.iter().any(|d| !map.contains_key(&d.id))
        };
        if stale {
            let list: Vec<(&str, &str)> = self
                .devices
                .iter()
                .map(|d| (d.id.as_str(), d.name.as_str()))
                .collect();
            let next = hotkeys::assign(&list, &self.hotkeys.borrow());
            *self.hotkeys.borrow_mut() = next;
        }
        self.hotkeys.borrow()
    }
    /// Session keys on device screens: the letters the action keys and the devices'
    /// letters leave (`mission::slots`).
    pub(super) fn slot_pool(&self) -> Vec<char> {
        super::views::mission::slots(self.hotkeys().values().copied())
    }
    /// A device's sessions, pinned first, then in key order (`d g q ...`, then those
    /// without a key): the order its tiles are drawn in.
    pub(super) fn slot_sessions(&self, d: usize) -> Vec<&Session> {
        self.slot_keys(d).into_iter().map(|(s, _)| s).collect()
    }
    /// Creation order: keys are given out in it.
    fn created_sessions(&self, d: usize) -> Vec<&Session> {
        let mut v: Vec<&Session> = self.work[d].sessions.iter().collect();
        v.sort_by_key(|s| {
            let created = s
                .terminal
                .as_ref()
                .and_then(|t| t.created.parse::<u64>().ok());
            (created.unwrap_or(u64::MAX), s.started.clone(), s.id.clone())
        });
        v
    }
    /// A device's sessions with their keys (`SLOTS`), pinned ones first (by when they
    /// were pinned), then in key order: a session keeps its
    /// key until it ends and a new one takes the first free key; past the pool, none.
    /// Outside-cx terminals never have tiles or keys (OUTSIDE CX lists them).
    pub(super) fn slot_keys(&self, d: usize) -> Vec<(&Session, Option<char>)> {
        let mut list = self.created_sessions(d);
        list.retain(|s| !super::is_discovered_external(s));
        let live: Vec<String> = list.iter().map(|s| workspaces::runtime_key(s)).collect();
        let mut memo = self.slot_memo.borrow_mut();
        let pool = self.slot_pool();
        // A successor (`--replace`) takes its predecessor's key; the predecessor gets a new one.
        let handed: Vec<(String, String)> = list
            .iter()
            .zip(&live)
            .filter_map(|(s, k)| Some((k.clone(), self.handed_to(d, s)?)))
            .collect();
        let prev = inherit_slots(
            memo.get(&self.devices[d].id).map_or(&[][..], |v| v),
            &handed,
        );
        let keys = assign_slots(&prev, &live, &pool);
        let mut out: Vec<(&Session, Option<char>)> = list
            .into_iter()
            .zip(&live)
            .map(|(s, k)| (s, keys.iter().find(|(x, _)| x == k).map(|(_, c)| *c)))
            .collect();
        memo.insert(self.devices[d].id.clone(), keys);
        out.sort_by_key(|(_, k)| {
            k.and_then(|k| pool.iter().position(|c| *c == k))
                .unwrap_or(usize::MAX)
        });
        // Pinned sessions first, in the order they were pinned (each keeps its key);
        // a session that handed off (`--replace`) last.
        drop(memo);
        out.sort_by_key(|(s, _)| {
            (
                s.successor.is_some(),
                self.pinned_at(d, s).map_or((1, 0), |at| (0, at)),
            )
        });
        out
    }
    /// Start the attach expand from the session's tile (when it is on screen), or the
    /// detach shrink back into it; never with reduced motion.
    pub(super) fn start_expand(&mut self, d: usize, s: &Session, grow: bool) {
        let key = workspaces::runtime_key(s);
        let from = self.tile_rect(d, &key);
        if self.motion.reduced() || (grow && from.is_none()) {
            return;
        }
        // The attach's connection warms while the tile grows (a no-op when warm).
        if grow {
            crate::transport::prewarm(&self.devices[d]);
        }
        self.expand = Some(motion::Expand {
            d,
            key,
            from: from.filter(|_| grow),
            grow,
            // A shrink's first frame is one frame in: the hub shows at once.
            start: if grow {
                Instant::now()
            } else {
                Instant::now()
                    .checked_sub(runtime::FRAME_INTERVAL)
                    .unwrap_or_else(Instant::now)
            },
        });
    }
    /// Where the last frame drew a session's tile.
    fn tile_rect(&self, d: usize, key: &str) -> Option<Rect> {
        let id = format!("session:{}:{key}", dev_id(d));
        let nav = self.nav.borrow();
        nav.iter().find(|(_, a)| *a == id).map(|(r, _)| *r)
    }
    /// When the notice on screen arrived, for its fade and slide; None with reduced
    /// motion (it shows and leaves at once: on a slow link each frame of it costs).
    pub(super) fn notice_start(&self) -> Option<Instant> {
        self.notice_started.filter(|_| !self.motion.reduced())
    }
    /// True while the expand or shrink plays.
    pub(super) fn expanding(&self, now: Instant) -> bool {
        self.expand
            .as_ref()
            .is_some_and(|e| e.progress(now).is_some())
    }
    /// True while a grow has not yet reached the full `area` (the attach waits for it).
    pub(super) fn attach_waits(&self, now: Instant, area: Rect) -> bool {
        self.expand
            .as_ref()
            .is_some_and(|e| e.grow && e.progress(now).is_some() && now < e.lands_at(area))
    }
    /// A remote attach, prepared, starts once its grow is within one round trip of
    /// landing: the ssh client shows nothing before the far end answers.
    pub(super) fn attach_starts_early(&self, now: Instant, area: Rect) -> bool {
        let (Some(e), Some((d, s, _))) = (self.expand.as_ref(), self.pending_attach.as_ref())
        else {
            return false;
        };
        let prepared = self
            .attach_prep
            .as_ref()
            .is_some_and(|(k, h)| *k == workspaces::runtime_key(s) && h.is_finished());
        let lead = self.devices[*d]
            .target
            .as_ref()
            .and_then(|_| self.vitals.get(&self.devices[*d].id))
            .and_then(|v| v.link().1.into_iter().flatten().reduce(f32::min))
            .map_or(Duration::ZERO, |ms| {
                Duration::from_secs_f32(ms.min(60.0) / 1000.0)
            });
        e.grow && prepared && !lead.is_zero() && now + lead >= e.lands_at(area)
    }
    /// What the frame drawn at `now` lays over the screen: the session, its tile and how
    /// far toward the full screen it is (eased, 0..=1).
    pub(super) fn expand_frame(&self, now: Instant) -> Option<(String, Rect, f32)> {
        let e = self.expand.as_ref()?;
        let reach = e.reach(now)?;
        let tile = e.from.or_else(|| self.tile_rect(e.d, &e.key))?;
        Some((e.key.clone(), tile, reach))
    }
    /// The session holding key `c` on device `d`.
    pub(super) fn session_for_key(&self, d: usize, c: char) -> Option<Session> {
        self.slot_keys(d)
            .into_iter()
            .find(|(_, k)| *k == Some(c))
            .map(|(s, _)| s.clone())
    }
    pub(super) fn device_for_letter(&self, c: char) -> Option<usize> {
        let letters = self.hotkeys();
        self.devices
            .iter()
            .position(|d| letters.get(&d.id) == Some(&c))
    }
    /// First run: only this device, no links and no sessions yet, not dismissed.
    pub(super) fn onboarding(&self) -> bool {
        !self.onboarding_dismissed
            && (self.view == View::Network
                || (self.view == View::Work && self.device == self.local_index() + 1))
            && self.devices.iter().all(|d| d.target.is_none())
            && self.edge_views.is_empty()
            && self.work.iter().all(|w| w.sessions.is_empty())
    }
    /// The device the hub's map draws selected, when the map is on screen with the keys
    /// (the animation clock follows it).
    pub(super) fn map_selection(&self) -> Option<String> {
        let map = self.view == View::Network
            && !self.onboarding()
            && !self.help
            && self.invite.is_none()
            && self.edge.is_none()
            && !self.peek;
        if map {
            return Some(
                self.hub_device
                    .clone()
                    .unwrap_or_else(|| dev_id(self.local_index())),
            );
        }
        // A device's LINKS with the keys: its selected link's far device (the glide
        // between links is the picker's).
        let links = self.view == View::Work
            && self.device > 0
            && !self.onboarding()
            && !self.help
            && self.invite.is_none()
            && self.edge.is_none();
        links.then(|| self.device_link.clone()).flatten()
    }
    /// The device whose map is on screen: the picker's centre (this device) or the
    /// open device's (its LINKS); None off the maps or under an overlay. The animation
    /// clock glides the map when it changes (a device letter, the picker, Esc).
    pub(super) fn map_root(&self) -> Option<String> {
        let clear =
            !self.onboarding() && !self.help && self.invite.is_none() && self.edge.is_none();
        match self.view {
            View::Network if clear => Some(dev_id(self.local_index())),
            View::Work if clear && self.device > 0 => Some(dev_id(self.device - 1)),
            _ => None,
        }
    }
    // ------------------------------------------------------------------ navigation

    /// This device's screen (Esc Esc, Esc from another device, the start view).
    pub(super) fn go_home(&mut self) {
        self.input = None;
        self.help = false;
        self.open_device(self.local_index());
    }
    /// The start view: this device's screen. A restored handoff keeps its view, except
    /// the picker (the hub was a start view before), which lands on this device too.
    pub(super) fn start_view(&mut self, restored: bool) {
        if !restored || self.view == View::Network {
            self.open_device(self.local_index());
        }
    }
    /// The device picker (`H`): the map of every device, the one you came from
    /// selected; a letter or `⏎` opens one, Esc goes back where you were.
    pub(super) fn open_picker(&mut self) {
        // The selection, by id: the hub's list holds every device's rows, so the same
        // index there is another session.
        let selected = self
            .selected_session()
            .map(|(d, s)| (d, workspaces::runtime_key(&s)));
        self.close_screens();
        self.input = None;
        self.help = false;
        let from = (self.view == View::Work && self.device > 0)
            .then(|| self.device - 1)
            .or(self.hub_return);
        self.hub_return = from;
        self.hub_device = Some(dev_id(from.unwrap_or_else(|| self.local_index())));
        if self.view != View::Network {
            self.view = View::Network;
            self.reload_edges();
            self.refresh_work();
        }
        self.device = 0;
        self.search.clear();
        self.focus = Focus::Workspace;
        // It stays where the hub's view model lists it; else the first that lists in
        // the hub's order (peek's session), else none.
        self.reconcile_session_selection(selected);
        if self.selected_session().is_none() {
            let vm = viewmodel::ViewModel::from(&*self);
            let first = super::views::mission::by_attention(&vm.state.sessions)
                .into_iter()
                .find_map(|x| Some((viewmodel::dev_index(&x.device)?, x.id.clone())));
            self.reconcile_session_selection(first);
        }
    }
    /// Esc on the picker: the device it was opened from, else this one.
    fn close_picker(&mut self) {
        let d = self.hub_return.unwrap_or_else(|| self.local_index());
        self.open_device(d);
    }
    fn close_screens(&mut self) {
        self.peek = false;
        self.stop_armed = None;
        self.send_pick = false;
        self.edge = None;
        self.edge_pending = false;
        self.device_link = None;
        self.close_invite();
    }
    /// Close the invite, if one is open: its listener stops within a poll (its thread,
    /// in `invite_thread`, is waited on by the next invite's). True when one was open.
    fn close_invite(&mut self) -> bool {
        self.invite.take().is_some()
    }
    /// Outside-cx terminals on device `d` that cx could move in (shown or not).
    pub(super) fn outside_count(&self, d: usize) -> usize {
        self.outside_rows(d).len()
    }
    /// An outside terminal worth listing: one cx could move in. Its owner (the
    /// terminal holding it) is known, and the device has not said moving is impossible
    /// there (a missing cx-reptyr or an old cx is fixable: ⏎ says how). The rest cannot
    /// be previewed or moved, so they are not shown at all.
    fn movable(&self, d: usize, s: &Session) -> bool {
        super::is_discovered_external(s)
            && s.origin.as_ref().is_some_and(|o| o.holder.is_some())
            && self
                .adoption_unavailable
                .get(&d)
                .is_none_or(|why| why.contains("install"))
    }
    /// The open device's outside-cx terminals, newest first: the OUTSIDE CX panel's
    /// rows (never tiles, never keys).
    pub(super) fn outside_rows(&self, d: usize) -> Vec<&Session> {
        let mut v: Vec<&Session> = self.work.get(d).map_or_else(Vec::new, |w| {
            w.sessions.iter().filter(|s| self.movable(d, s)).collect()
        });
        let ticks = |s: &Session| {
            s.started
                .strip_prefix("ext:")
                .and_then(|t| t.parse::<u64>().ok())
                .unwrap_or(0)
        };
        v.sort_by(|a, b| ticks(b).cmp(&ticks(a)).then_with(|| a.id.cmp(&b.id)));
        v
    }
    /// Whether the hub's view model lists device `d`'s session `s` (`viewmodel::sessions`,
    /// what peek and its strip of the others draw): a live session's tile, or an outside
    /// terminal's row while its OUTSIDE CX is open. (The fleet board shows tiles only,
    /// not those rows.) The list (`session_rows`) holds more (outside terminals with
    /// OUTSIDE CX closed, pinned sessions not running); on the hub none of those is ever
    /// selected, so what peek draws and what `⌫ ⌫` stops are one session.
    pub(super) fn hub_lists(&self, d: usize, s: &Session) -> bool {
        let key = workspaces::runtime_key(s);
        let live = self
            .work
            .get(d)
            .is_some_and(|w| w.sessions.iter().any(|x| workspaces::runtime_key(x) == key));
        live && (!super::is_discovered_external(s)
            || (self.outside_open == Some(d) && self.movable(d, s)))
    }
    /// The device screen's focused panel: its LINKS, an OUTSIDE CX row, else SESSIONS.
    pub(super) fn panel(&self) -> Panel {
        if self.device_link.is_some() {
            Panel::Links
        } else if self
            .selected_session()
            .is_some_and(|(_, s)| super::is_discovered_external(&s))
        {
            Panel::Outside
        } else {
            Panel::Sessions
        }
    }
    /// An OUTSIDE CX row of the open device has the focus.
    pub(super) fn outside_focused(&self) -> bool {
        self.view == View::Work && self.device > 0 && self.panel() == Panel::Outside
    }
    /// Remember the tile SESSIONS had, as the focus leaves it.
    fn leave_sessions(&mut self) {
        if self.panel() == Panel::Sessions {
            if let Some((d, s)) = self.selected_session() {
                self.last_tile = Some((d, workspaces::runtime_key(&s)));
            }
        }
    }
    /// Focus SESSIONS on its last tile (else its first; nothing when none runs). The
    /// OUTSIDE CX popup closes.
    pub(super) fn focus_sessions(&mut self, d: usize) {
        self.device_link = None;
        self.outside_open = None;
        let tiles: Vec<String> = self
            .slot_sessions(d)
            .iter()
            .map(|s| workspaces::runtime_key(s))
            .collect();
        let key = self
            .last_tile
            .as_ref()
            .filter(|(i, k)| *i == d && tiles.contains(k))
            .map(|(_, k)| k.clone())
            .or_else(|| tiles.first().cloned());
        match key {
            Some(k) => self.reconcile_session_selection(Some((d, k))),
            None => self.selected = self.session_rows().len(),
        }
    }
    /// Open OUTSIDE CX and focus its first (or last) row; false when none is listed.
    pub(super) fn focus_outside(&mut self, d: usize, last: bool) -> bool {
        let rows: Vec<String> = self
            .outside_rows(d)
            .iter()
            .map(|s| workspaces::runtime_key(s))
            .collect();
        let pick = if last { rows.last() } else { rows.first() };
        let Some(k) = pick.cloned() else {
            return false;
        };
        self.leave_sessions();
        self.device_link = None;
        self.outside_open = Some(d);
        self.reconcile_session_selection(Some((d, k)));
        true
    }
    /// Focus LINKS on the neighbour the frame drew first; false when it drew none.
    fn focus_links(&mut self, d: usize) -> bool {
        let own = format!("device:{}", dev_id(d));
        let first = self.nav.borrow().iter().find_map(|(_, a)| {
            a.strip_prefix("device:")
                .filter(|_| *a != own)
                .map(str::to_string)
        });
        let Some(n) = first else {
            return false;
        };
        self.leave_sessions();
        self.outside_open = None;
        self.device_link = Some(n);
        true
    }
    /// `U`: open the OUTSIDE CX popup on its first row, or close it, the focus back
    /// on the tile it left. (Only `U`, its chip, or a tap opens it: the panels never
    /// step into it.)
    pub(super) fn toggle_outside(&mut self, d: usize) {
        if self.outside_open == Some(d) && self.panel() == Panel::Outside {
            self.focus_sessions(d);
        } else if !self.focus_outside(d, false) {
            self.set_notice(format!(
                "Nothing runs outside cx on {}",
                self.devices[d].name
            ));
        }
    }
    /// Ctrl+j / Tab (`step` 1) or Ctrl+k / Shift+Tab (-1): the next panel the screen
    /// has, SESSIONS then LINKS, round. (OUTSIDE CX is a popup `U` opens, never a
    /// panel on the way: from it, these close it.)
    pub(super) fn cycle_panel(&mut self, d: usize, step: isize) {
        if self.panel() == Panel::Outside {
            return self.focus_sessions(d);
        }
        let mut order = vec![Panel::Sessions];
        let own = format!("device:{}", dev_id(d));
        if self
            .nav
            .borrow()
            .iter()
            .any(|(_, a)| a.starts_with("device:") && *a != own)
        {
            order.push(Panel::Links);
        }
        let at = order.iter().position(|p| *p == self.panel()).unwrap_or(0) as isize;
        let next = (at + step).rem_euclid(order.len() as isize) as usize;
        if next as isize != at {
            self.focus_panel(d, order[next], step < 0);
        }
    }
    /// Move the focus to panel `p` (entering a list from its end when `from_below`).
    fn focus_panel(&mut self, d: usize, p: Panel, from_below: bool) {
        match p {
            Panel::Sessions => self.focus_sessions(d),
            Panel::Outside => {
                self.focus_outside(d, from_below);
            }
            Panel::Links => {
                self.focus_links(d);
            }
        }
    }
    /// Up or down within OUTSIDE CX; past its first row the tiles, past its last LINKS.
    fn outside_move(&mut self, d: usize, dy: i32) {
        let rows: Vec<String> = self
            .outside_rows(d)
            .iter()
            .map(|s| workspaces::runtime_key(s))
            .collect();
        let at = self
            .selected_session()
            .and_then(|(_, s)| rows.iter().position(|k| *k == workspaces::runtime_key(&s)))
            .unwrap_or(0);
        // (Its ends stay put: Esc, `U` or Tab closes it.)
        if (dy < 0 && at == 0) || (dy > 0 && at + 1 >= rows.len()) {
        } else if dy != 0 {
            let next = if dy < 0 { at - 1 } else { at + 1 };
            self.reconcile_session_selection(Some((d, rows[next].clone())));
        }
    }
    /// SESSIONS is a grid, in its drawn order (`tile_cols` per row): left and right
    /// along a row, up and down along a column, never wrapping round a row's end. Down
    /// from a row onto a shorter last row lands on its last tile; the edges stay put.
    fn tile_grid(&mut self, dx: i32, dy: i32) {
        let d = self.device.saturating_sub(1);
        let slots: Vec<String> = self
            .slot_sessions(d)
            .iter()
            .map(|s| workspaces::runtime_key(s))
            .collect();
        let Some(at) = self.selected_session().and_then(|(_, s)| {
            let k = workspaces::runtime_key(&s);
            slots.iter().position(|x| *x == k)
        }) else {
            return;
        };
        let (n, cols) = (slots.len(), self.tile_cols.get().max(1));
        let next = if dx != 0 {
            let col = at % cols;
            match dx.signum() {
                -1 if col > 0 => at - 1,
                1 if col + 1 < cols && at + 1 < n => at + 1,
                _ => return,
            }
        } else if dy < 0 {
            match at.checked_sub(cols) {
                Some(up) => up,
                None => return,
            }
        } else if at / cols < (n - 1) / cols {
            (at + cols).min(n - 1)
        } else {
            return;
        };
        if next != at {
            self.reconcile_session_selection(Some((d, slots[next].clone())));
        }
    }
    /// A device's sessions (its letter from the picker, a node tap).
    pub(super) fn open_device(&mut self, d: usize) {
        if d >= self.devices.len() {
            return;
        }
        self.close_screens();
        self.outside_open = None;
        self.last_tile = None;
        self.view = View::Work;
        self.device = d + 1;
        self.search.clear();
        self.focus = Focus::Workspace;
        self.hub_device = Some(dev_id(d));
        // The first session (slot a) is selected, else the new-session tile.
        let first = self
            .slot_sessions(d)
            .first()
            .map(|s| workspaces::runtime_key(s));
        self.reconcile_session_selection(first.map(|k| (d, k)));
        if !self.work[d].loading {
            self.work[d].loading = self.send(d, Operation::Sessions);
        }
        // Its outside-cx row counts them now, not at the next 6 s scan.
        if self
            .providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == "adopt-session-v1"))
        {
            self.request_externals(d);
        }
    }
    /// The edge graph from the state files (on refresh and after a policy change; never
    /// from render).
    pub(super) fn reload_edges(&mut self) {
        if let Ok(graph) = crate::edges::graph() {
            self.edge_views = graph;
        }
        // Each device's route (its jump hops), read from the same local state.
        for (d, device) in self.devices.iter().enumerate() {
            self.network_jump_routes.insert(
                d,
                device
                    .target
                    .as_deref()
                    .map(|target| store::route(target).ok())
                    .unwrap_or_else(|| Some(Vec::new())),
            );
        }
    }
    /// Select a session by identity across all devices (the hub's scope).
    fn select_session(&mut self, d: usize, key: String) {
        self.reconcile_session_selection(Some((d, key)));
    }
    /// An arrow (or `h j k l`) in the hub's map or tiles, or in a device's tiles: the
    /// nearest item the last frame drew that way, else along the zone's order (left and
    /// right), else into the other zone (down from the map, up from the tiles).
    /// A count repeats it (`3j`).
    fn arrow(&mut self, dx: i32, dy: i32) {
        for _ in 0..self.navigation.take_count().unwrap_or(1).min(64) {
            self.arrow_once(dx, dy);
        }
    }
    fn arrow_once(&mut self, dx: i32, dy: i32) {
        // OUTSIDE CX is a list: up and down along its rows, out of either end.
        if self.view == View::Work && self.device > 0 && self.panel() == Panel::Outside {
            return self.outside_move(self.device - 1, dy);
        }
        // SESSIONS moves as a grid by its order, never by what lies nearest.
        if self.view == View::Work && self.device > 0 && self.panel() == Panel::Sessions {
            return self.tile_grid(dx, dy);
        }
        match self.spatial(dx, dy) {
            Some(true) => return,
            // Not drawn (no frame yet, or scrolled off): along the order. (With no
            // session at all, only the panels remain.)
            None if self.view != View::Work
                && self.device_link.is_none()
                && self.selected_session().is_some() =>
            {
                return self.screen_move((dx + dy) as isize)
            }
            _ => {}
        }
        if self.view == View::Work {
            // Nothing drawn that way: arrows stay in their panel (Ctrl+j/k and Tab
            // change it).
            return;
        }
        // (On the map, nothing that way stays put: no jump along the order.)
        if self.view != View::Network {
            self.screen_move((dx + dy) as isize);
        }
    }
    /// Move to the nearest drawn item in direction (`dx`, `dy`) of the selection's own:
    /// whether one lay that way, None when the selection was not drawn.
    fn spatial(&mut self, dx: i32, dy: i32) -> Option<bool> {
        let graph = self.view == View::Network;
        let current = if graph {
            let d = self.hub_device.clone();
            format!("device:{}", d.unwrap_or_else(|| dev_id(self.local_index())))
        } else if let Some(n) = &self.device_link {
            format!("device:{n}")
        } else {
            let (d, s) = self.selected_session()?;
            format!("session:{d}:{}", workspaces::runtime_key(&s))
        };
        let kind = if graph || self.device_link.is_some() {
            "device:"
        } else {
            "session:"
        };
        // The map works its moves out from what it drew (`views::mission::spatial`).
        let dir = match (dx.signum(), dy.signum()) {
            (-1, _) => 0,
            (1, _) => 1,
            (_, -1) => 2,
            _ => 3,
        };
        let planned = graph
            .then(|| {
                let moves = self.moves.borrow();
                let m = moves.iter().find(|(id, _)| *id == current)?;
                Some(m.1[dir].clone())
            })
            .flatten();
        // (A device's own node in its LINKS is where they start, not a stop.)
        let own = (self.view == View::Work && self.device > 0)
            .then(|| format!("device:{}", dev_id(self.device - 1)));
        let nav: Vec<(Rect, String)> = self
            .nav
            .borrow()
            .iter()
            .filter(|(_, a)| Some(a) != own.as_ref())
            .cloned()
            .collect();
        let from = nav.iter().find(|(_, a)| *a == current).map(|(r, _)| *r)?;
        let items: Vec<(Rect, &str)> = nav
            .iter()
            .filter(|(r, a)| a.starts_with(kind) && (*a == current || *r != from))
            .map(|(r, a)| (*r, a.as_str()))
            .collect();
        // The opposite of the last move goes back where it came from (and the one before
        // it, in turn); a selection moved some other way starts afresh. (A visit to the
        // other zone keeps it: Down into the tiles and Up again, then Up retraces.)
        if self
            .arrows
            .last()
            .is_some_and(|(_, to, ..)| *to != current && to.starts_with(kind))
        {
            self.arrows.clear();
        }
        let back = self.arrows.last().and_then(|(from, _, bx, by)| {
            ((*bx, *by) == (-dx, -dy) && items.iter().any(|(_, a)| a == from)).then(|| from.clone())
        });
        let to = if let Some(from) = back {
            self.arrows.pop();
            from
        } else {
            let next = match planned {
                Some(planned) => planned,
                None => toward(&items, &current, dx, dy).map(str::to_string),
            };
            let Some(to) = next else {
                return Some(false);
            };
            if self.arrows.len() >= 64 {
                self.arrows.remove(0);
            }
            self.arrows.push((current, to.clone(), dx, dy));
            to
        };
        let mut parts = to.splitn(3, ':').skip(1);
        match (parts.next(), parts.next()) {
            (Some(id), None) if self.device_link.is_some() => {
                self.device_link = Some(id.to_string())
            }
            (Some(id), None) => self.hub_device = Some(id.to_string()),
            (Some(d), Some(key)) => self.select_session(dev_index(d)?, key.to_string()),
            _ => return None,
        }
        Some(true)
    }
    /// Move within the focused zone (keys, wheel).
    pub(super) fn screen_move(&mut self, delta: isize) {
        match self.view {
            View::Network => {
                let order = self.hub_order.borrow().clone();
                if order.is_empty() {
                    return;
                }
                let current = self
                    .hub_device
                    .clone()
                    .unwrap_or_else(|| dev_id(self.local_index()));
                let at = order.iter().position(|id| *id == current).unwrap_or(0);
                self.hub_device = Some(order[shift(at, delta, order.len())].clone());
            }
            View::Work if self.device > 0 => {
                // Its tiles, in key order (the panels are Tab's and the arrows').
                let d = self.device - 1;
                let slots: Vec<String> = self
                    .slot_sessions(d)
                    .iter()
                    .map(|s| workspaces::runtime_key(s))
                    .collect();
                match self.panel() {
                    // (The wheel over OUTSIDE CX walks its rows.)
                    Panel::Outside => return self.outside_move(d, delta.signum() as i32),
                    Panel::Links => return,
                    Panel::Sessions if slots.is_empty() => return,
                    Panel::Sessions => {}
                }
                let current = self
                    .selected_session()
                    .and_then(|(_, s)| {
                        let k = workspaces::runtime_key(&s);
                        slots.iter().position(|x| *x == k)
                    })
                    .unwrap_or(0);
                let next = shift(current, delta, slots.len());
                self.reconcile_session_selection(Some((d, slots[next].clone())));
            }
            View::Secrets => {
                let n = viewmodel::ViewModel::from(&*self).state.secrets.len();
                self.secret_selected = shift(self.secret_selected, delta, n.max(1));
            }
            _ => {}
        }
    }

    // --------------------------------------------------------------------- verbs

    fn attach_selected(&mut self) {
        if let Some((d, s)) = self.selected_session() {
            self.peek = false;
            self.open_session(d, s, false);
        }
    }
    /// A session slot on the current device (`d g q`).
    fn attach_session(&mut self, d: usize, s: Session) {
        self.reconcile_session_selection(Some((d, workspaces::runtime_key(&s))));
        self.peek = false;
        self.open_session(d, s, false);
    }
    /// New claude / codex / shell on the device: the folder list asks where first, then
    /// it starts attached; an agent in the mode it was last started in there.
    fn new_session(&mut self, d: usize, provider: &str) {
        self.launch(d, provider, false);
    }
    /// `C` / `X`: the agent's last conversation there (`claude --continue`, `codex
    /// resume --last`), in the mode it was last started in.
    fn resume_session(&mut self, d: usize, provider: &str) {
        self.launch(d, provider, true);
    }
    fn launch(&mut self, d: usize, provider: &str, resume: bool) {
        // A selected container session scopes new work to its container, whose own
        // chooser asks for the agent and its history (the remembered mode is the host's).
        if let Some(scope) = self
            .selected_session()
            .filter(|(sd, _)| *sd == d)
            .and_then(|(_, s)| s.container)
        {
            if !self.creating {
                self.open_container_chooser(d, scope);
                if provider != "shell" {
                    self.set_notice("In a container: choose its agent here".into());
                }
            }
            return;
        }
        self.ask_where(d, provider, resume);
    }
    /// A device's screen (and the hub) is no folder's: every type asks where first (its
    /// folders, the default on top, so letter+Enter is two keys). A shell never resumes.
    /// (Files is a folder: its keys start there at once.)
    fn ask_where(&mut self, d: usize, provider: &str, resume: bool) {
        match crate::model::agent(provider) {
            Some(agent) => self.open_where(d, agent.id, resume),
            None if resume => {
                self.set_notice("A shell has nothing to resume · s starts one".into())
            }
            None => self.open_where(d, "shell", false),
        }
    }
    /// The hub's bare `c x s C X`: this device, asking where like a device's screen
    /// (never a device letter, never scoped by the hub's selection).
    fn launch_here(&mut self, provider: &str, resume: bool) {
        let d = self.local_index();
        self.ask_where(d, provider, resume);
    }
    /// `-`: re-attach the last detached session, from any screen.
    pub(super) fn attach_last(&mut self) {
        if let Some((d, s)) = self.last_detached() {
            self.open_session(d, s, false);
        }
    }
    /// The last detached session, if it still runs; otherwise a notice says why.
    pub(super) fn last_detached(&mut self) -> Option<(usize, Session)> {
        let Some((d, key)) = self.last_session.clone() else {
            self.set_notice("No session detached yet".into());
            return None;
        };
        let Some(s) = self
            .work
            .get(d)
            .and_then(|w| {
                w.sessions
                    .iter()
                    .find(|s| workspaces::runtime_key(s) == key)
            })
            .cloned()
        else {
            self.set_notice("The last session has ended".into());
            return None;
        };
        Some((d, s))
    }
    /// After a detach: the session's device, the tile you left selected, so `⏎`
    /// (or `-`) re-attaches.
    pub(super) fn returned_from(&mut self, d: usize, s: &Session) {
        let key = workspaces::runtime_key(s);
        self.last_session = Some((d, key.clone()));
        self.open_device(d);
        self.select_session(d, key);
    }
    /// `⌫ *` on a stale session: stop every stale session on device `d`, each by the
    /// runtime identity listed now (rechecked on its device), never by position.
    fn stop_stale(&mut self, d: usize) {
        let stale: Vec<Session> = self.work[d]
            .sessions
            .iter()
            .filter(|s| viewmodel::is_stale(self, d, s) && !self.is_stopping(d, s))
            .cloned()
            .collect();
        let mut sent = 0;
        for s in stale {
            if self.stoppable(d, &s) {
                self.send_stop(d, s);
                sent += 1;
            }
        }
        if sent > 0 {
            self.set_notice(format!(
                "Stopping {sent} stale {} on {}…",
                if sent == 1 { "session" } else { "sessions" },
                identity(&self.devices[d])
            ));
        }
    }
    /// `⌫`: the selected session asks inline; a second `⌫` stops it.
    fn arm_stop(&mut self) {
        // Off a device's screen only a session you can see: peek.
        let hub = !(self.view == View::Work && self.device > 0);
        if hub && !self.peek {
            return;
        }
        let Some((d, session)) = self.selected_session() else {
            return;
        };
        if self.stoppable(d, &session) {
            self.stop_armed = Some((d, session));
        }
    }
    /// Retry a device the ticker names (`s r`), or the current one.
    /// `R`: reload a device: what it can start, its sessions and its terminals outside
    /// cx (its vitals poll on their own), at once.
    fn retry(&mut self, d: usize) {
        // (A listing in flight already answers for its sessions: never a second.)
        if d < self.devices.len() {
            let adopts = self
                .providers
                .get(&d)
                .is_some_and(|(caps, _)| caps.iter().any(|c| c == "adopt-session-v1"));
            self.providers.remove(&d);
            self.check_providers(d);
            if !self.work[d].loading {
                self.work[d].loading = self.send_explicit(d, Operation::Sessions);
            }
            if adopts {
                self.request_externals(d);
            }
            self.set_notice(format!("Reloading {}…", identity(&self.devices[d])));
        }
    }
    pub(super) fn open_secrets(&mut self) {
        self.close_screens();
        self.view = View::Secrets;
        self.focus = Focus::Workspace;
        // Names and metadata only: the index, never a backend or a value.
        let list = crate::store::ensure()
            .map(|dir| {
                crate::secrets::Secrets::at(dir, None)
                    .list()
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        self.secret_list = list;
    }
    /// A card's slot key (or `⏎`): its masked entry (set, or rotate a set one); past the
    /// last card, a new secret (its name first).
    fn secret_card(&mut self, i: usize) {
        let name = self.secret_list.get(i).map(|m| m.name.clone()).or_else(|| {
            // The missing cards the view adds after the stored ones.
            let vm = viewmodel::ViewModel::from(&*self);
            vm.state.secrets.get(i).map(|s| s.key.clone())
        });
        match name {
            Some(name) => {
                self.secret_selected = i;
                self.secret_entry = Some(SecretEntry::new(name, false));
            }
            None => self.new_secret(),
        }
    }
    fn new_secret(&mut self) {
        self.secret_entry = Some(SecretEntry::new(String::new(), true));
    }
    /// Keys while the masked entry is open: it owns them all (Ctrl+C still quits).
    fn secret_entry_key(&mut self, key: KeyEvent) {
        let Some(e) = self.secret_entry.as_mut() else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.secret_entry = None,
            KeyCode::Char('u') if ctrl => {
                e.value.clear();
                if e.naming {
                    e.name.clear();
                }
                if let Some(var) = &mut e.var {
                    var.clear();
                }
            }
            KeyCode::Char(c) if !ctrl => e.push(&c.to_string()),
            KeyCode::Backspace if e.var.is_some() => {
                if let Some(var) = &mut e.var {
                    var.pop();
                }
            }
            KeyCode::Enter if e.var.is_some() => {
                let name = e.name.clone();
                let var = e.var.take().unwrap_or_default();
                self.secret_entry = None;
                let expose = self.secret_meta(&name).is_some_and(|m| m.expose);
                self.save_exposure(&name, expose, Some(&var));
            }
            KeyCode::Backspace if e.naming => {
                e.name.pop();
            }
            KeyCode::Backspace => {
                e.value.pop();
            }
            KeyCode::Enter if e.naming => match crate::secrets::validate_name(&e.name) {
                Ok(()) => e.naming = false,
                Err(err) => self.set_notice_as(NoticeKind::Error, safe_text(&format!("{err:#}"))),
            },
            KeyCode::Enter if !e.value.is_empty() => self.save_secret(),
            _ => {}
        }
    }
    /// A paste into the entry (bracketed, so a trailing newline never submits it).
    pub(super) fn secret_paste(&mut self, text: &str) {
        if let Some(e) = self.secret_entry.as_mut() {
            e.push(text.trim_end_matches(['\r', '\n']));
        }
    }
    pub(super) fn secret_entry_open(&self) -> bool {
        self.secret_entry.is_some()
    }
    /// Store the entered value off the UI thread (the keyring is a subprocess).
    fn save_secret(&mut self) {
        let Some(SecretEntry { name, value, .. }) = self.secret_entry.take() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = crate::secrets::Secrets::open()
                .and_then(|s| s.set(&name, &value))
                .map(|m| format!("Saved {} ({})", m.name, m.backend.as_str()));
            drop(value);
            let _ = tx.send(result.map_err(|e| format!("Not saved: {e:#}")));
        });
        self.secret_job = Some(rx);
        self.set_notice("Saving…".into());
    }
    pub(super) fn poll_secret_job(&mut self) -> bool {
        let Some(Ok(result)) = self.secret_job.as_ref().map(|rx| rx.try_recv()) else {
            return false;
        };
        self.secret_job = None;
        match result {
            Ok(text) => {
                if self.view == View::Secrets {
                    self.open_secrets();
                }
                self.set_notice_as(NoticeKind::Success, safe_text(&text));
            }
            Err(e) => self.set_notice_as(NoticeKind::Error, safe_text(&e)),
        }
        true
    }

    /// `+`: open a single-use ssh-overlay invite on this host's mesh/LAN addresses; its
    /// listener runs on its own thread. A running one is closed first (`R`: a new code
    /// revokes one that may already be shared).
    fn invite(&mut self) {
        self.close_screens();
        // The old listener (also one Esc closed) ends within a poll; the new one waits for it
        // off the UI thread, so it finds the port free.
        self.invite = None;
        let previous = self.invite_thread.take();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let opts = crate::mesh::ssh_overlay::InviteOptions {
            cancel: Some(cancel.clone()),
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            let ready = tx.clone();
            let result = crate::mesh::ssh_overlay::invite(&opts, |inv| {
                let _ = ready.send(Ok(InviteEvent::Ready(inv.clone())));
                Ok(())
            });
            let _ = tx.send(
                result
                    .map(InviteEvent::Joined)
                    .map_err(|e| format!("{e:#}")),
            );
        });
        self.invite = Some(InviteRun {
            rx,
            cancel,
            shown: None,
            drawn_secs: Default::default(),
        });
        self.invite_thread = Some(thread);
    }
    /// The invite's news: up (show it), joined or closed (say so); and its countdown.
    pub(super) fn poll_invite(&mut self) -> bool {
        let Some(run) = self.invite.as_mut() else {
            return false;
        };
        let mut dirty = false;
        while let Ok(event) = run.rx.try_recv() {
            match event {
                Ok(InviteEvent::Ready(inv)) => {
                    run.shown = Some((inv, Instant::now() + INVITE_TTL));
                    dirty = true;
                }
                Ok(InviteEvent::Joined(v)) => {
                    self.close_invite();
                    let name = v["name"].as_str().unwrap_or("a device");
                    self.set_notice_as(
                        NoticeKind::Success,
                        safe_text(&format!("{name} joined the mesh")),
                    );
                    return true;
                }
                Err(e) => {
                    self.close_invite();
                    self.set_notice_as(NoticeKind::Error, safe_text(&format!("Invite: {e}")));
                    return true;
                }
            }
        }
        let left = self.invite_secs_left();
        let run = self.invite.as_ref().unwrap();
        dirty | (run.drawn_secs.replace(left) != left)
    }
    pub(super) fn invite_secs_left(&self) -> u64 {
        self.invite
            .as_ref()
            .and_then(|r| r.shown.as_ref())
            .map_or(0, |(_, until)| {
                until.saturating_duration_since(Instant::now()).as_secs()
            })
    }
    /// The invite's keys; `?` and `/` are the keymap's (help, find).
    fn invite_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc => {
                self.close_invite();
                self.set_notice("Invite closed".into());
            }
            KeyCode::Char('R') => self.invite(),
            KeyCode::Char('y') => self.copy_invite(false),
            KeyCode::Char('Y') => self.copy_invite(true),
            KeyCode::Char('?' | '/') => return false,
            _ => {}
        }
        true
    }
    /// `y` (a tap on the code): the code; `Y` (a tap on the command): the whole `cx join` line.
    fn copy_invite(&mut self, command: bool) {
        let Some((inv, _)) = self.invite.as_ref().and_then(|r| r.shown.as_ref()) else {
            return;
        };
        let (what, text) = if command {
            ("the command", inv.one_liner_sh.clone())
        } else {
            ("the code", inv.code.clone())
        };
        self.copy_text(what, text);
    }
    /// `text` to the system clipboard through the terminal (OSC 52, written by the event
    /// loop). No terminal confirms it, so the notice hedges (spec 6).
    pub(super) fn copy_text(&mut self, what: &str, text: String) {
        self.copy_out = Some(text);
        self.set_notice(format!(
            "Copied {what}, if your terminal allows clipboard access"
        ));
    }

    // ---------------------------------------------------------------- edge editor

    fn edge_device_id(&self, d: usize) -> String {
        if self.devices[d].target.is_none() {
            crate::edges::LOCAL.into()
        } else {
            self.devices[d].id.clone()
        }
    }
    /// `e` then a letter: the link between `from` (this device or the hub's viewer) and
    /// that device.
    pub(super) fn open_edge(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        self.reload_edges();
        self.edge_pending = false;
        self.edge = Some(EdgeEdit {
            id: format!("{from}-{to}"),
            lane: 0,
            undo: Vec::new(),
        });
    }
    fn edge_ends(&self) -> Option<(usize, usize)> {
        let e = self.edge.as_ref()?;
        let (a, b) = e.id.split_once('-')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    }
    fn current_policy(&self, from: usize, to: usize) -> crate::edges::Policy {
        use crate::edges::{Access, Policy};
        let (f, t) = (self.edge_device_id(from), self.edge_device_id(to));
        let access = self.edge_views.iter().find_map(|e| {
            if e.from == f && e.to == t {
                Some(e.forward.access)
            } else if e.from == t && e.to == f {
                Some(e.reverse.access)
            } else {
                None
            }
        });
        match access {
            Some(Access::Key) => Policy::Key,
            Some(Access::Refused) => Policy::None,
            _ => Policy::Password,
        }
    }
    /// Apply one direction's policy at once (off the UI thread: enforcement uses SSH).
    fn set_policy(&mut self, from: usize, to: usize, policy: crate::edges::Policy, undoable: bool) {
        // One change at a time: the next one is planned from the graph this one reloads.
        if self.edge_job.is_some() {
            self.set_notice("Still saving the last change…".into());
            return;
        }
        let before = self.current_policy(from, to);
        if undoable {
            if let Some(e) = self.edge.as_mut() {
                e.undo.push((from, to, before));
            }
        }
        let change = crate::edges::Change {
            from: self.edge_device_id(from),
            to: self.edge_device_id(to),
            policy,
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = crate::edges::plan(change)
                .and_then(|plan| crate::edges::apply(&plan).map(|a| (plan, a)))
                .map(|(plan, applied)| crate::edges::render_applied(&plan, &applied));
            let _ = tx.send(result.map_err(|e| format!("{e:#}")));
        });
        self.edge_job = Some(rx);
        self.set_notice(format!(
            "Saving {} → {}: {}…",
            safe_label(&self.devices[from].name),
            safe_label(&self.devices[to].name),
            policy.label()
        ));
    }
    /// A finished policy change: reload the graph and say how it went.
    pub(super) fn poll_edge_job(&mut self) -> bool {
        let Some(rx) = &self.edge_job else {
            return false;
        };
        let Ok(result) = rx.try_recv() else {
            return false;
        };
        self.edge_job = None;
        self.reload_edges();
        match result {
            Ok(text) => {
                let first = text.lines().next().unwrap_or("Saved").to_string();
                self.set_notice_as(NoticeKind::Success, safe_text(&first));
            }
            Err(e) => self.set_notice_as(
                NoticeKind::Error,
                safe_text(&format!("Policy unchanged: {e}")),
            ),
        }
        true
    }
    /// The link's keys (plain keys only; chords are the keymap's); `?` and `/` are the
    /// keymap's too (help, find).
    fn edge_key(&mut self, key: KeyEvent) -> bool {
        use crate::edges::Policy;
        let Some((a, b)) = self.edge_ends() else {
            self.edge = None;
            return true;
        };
        let KeyCode::Char(c) = key.code else {
            match key.code {
                KeyCode::Esc => self.edge = None,
                KeyCode::Down | KeyCode::Up => self.edge_lane(),
                _ => {}
            }
            return true;
        };
        let pol = match c.to_ascii_lowercase() {
            'a' => Some(Policy::Key),
            'p' => Some(Policy::Password),
            'o' => Some(Policy::None),
            _ => None,
        };
        match (c, pol) {
            (_, Some(p)) if c.is_ascii_lowercase() => self.set_policy(a, b, p, true),
            (_, Some(p)) => self.set_policy(b, a, p, true),
            ('j' | 'k', _) => self.edge_lane(),
            ('u', _) => {
                if self.edge_job.is_some() {
                    self.set_notice("Still saving the last change…".into());
                } else if let Some((f, t, p)) = self.edge.as_mut().and_then(|e| e.undo.pop()) {
                    self.set_policy(f, t, p, false);
                } else {
                    self.set_notice("Nothing to undo".into());
                }
            }
            ('?' | '/', _) => return false,
            _ => {}
        }
        true
    }
    fn edge_lane(&mut self) {
        if let Some(e) = self.edge.as_mut() {
            e.lane = 1 - e.lane.min(1);
        }
    }

    // ------------------------------------------------------------------ dispatch

    /// The design's keys, before the static keymap. Returns true when consumed.
    pub(super) fn screen_key(&mut self, key: KeyEvent) -> bool {
        if self.secret_entry.is_some() {
            self.secret_entry_key(key);
            return true;
        }
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        // A pending `e` takes the next key only when it is a device letter: the link to
        // it; any other key drops the `e` and does what it always does.
        if std::mem::take(&mut self.edge_pending) && plain {
            if let Some(d) = match key.code {
                KeyCode::Char(c) => self.device_for_letter(c),
                _ => None,
            } {
                let from = match self.view {
                    View::Work if self.device > 0 => self.device - 1,
                    _ => self.local_index(),
                };
                self.open_edge(from, d);
                return true;
            }
        }
        // `⌫` asked; a second `⌫` stops, `*` on a stale one stops every stale session
        // on its device, a slot key (in a device) asks for that session instead
        // (`⌫ s ⌫`), every other key keeps the session.
        if let Some((d, session)) = self.stop_armed.take() {
            match key.code {
                KeyCode::Backspace => self.send_stop(d, session),
                KeyCode::Char('*') if viewmodel::is_stale(self, d, &session) => self.stop_stale(d),
                KeyCode::Char(c)
                    if plain && self.view == View::Work && self.slot_pool().contains(&c) =>
                {
                    if let Some(k) = self
                        .session_for_key(d, c)
                        .map(|s| workspaces::runtime_key(&s))
                    {
                        self.reconcile_session_selection(Some((d, k)));
                        self.arm_stop();
                    }
                }
                _ => {}
            }
            return true;
        }
        if self.send_pick {
            match key.code {
                KeyCode::Char(c) if plain => {
                    if let Some(d) = self.device_for_letter(c) {
                        self.send_pick = false;
                        self.send_to(d);
                    }
                }
                KeyCode::Esc => self.send_pick = false,
                _ => {}
            }
            return true;
        }
        if !plain {
            return false;
        }
        // (Two Escs in a row: any key between them breaks the pair.)
        if key.code != KeyCode::Esc {
            self.last_esc = None;
        }
        if key.code == KeyCode::Esc {
            let double = self.last_esc.is_some_and(|t| t.elapsed() < DOUBLE_ESC);
            self.last_esc = Some(Instant::now());
            if double {
                self.go_home();
                return true;
            }
        }
        // `H` (and its alias `` ` ``) `-` `+` `K` are the keymap's Global rows (BINDINGS),
        // resolved after this, also over the link editor and the invite, which own the
        // rest of the plain keys.
        if matches!(key.code, KeyCode::Char('H' | '`' | '-' | 'K'))
            || (key.code == KeyCode::Char('+') && self.invite.is_none())
        {
            return false;
        }
        if self.edge.is_some() {
            return self.edge_key(key);
        }
        if self.invite.is_some() {
            return self.invite_key(key);
        }
        if self.peek {
            return self.peek_key(key);
        }
        match self.view {
            // Onboarding answers its own keys; the hub's work beneath it.
            View::Network => (self.onboarding() && self.onboarding_key(key)) || self.hub_key(key),
            View::Work if self.device > 0 => {
                (self.onboarding() && self.onboarding_key(key))
                    || self.device_key(key, self.device - 1)
            }
            View::Secrets => self.secrets_key(key),
            View::Files => self.files_key(key),
            _ => false,
        }
    }
    fn hub_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            // `e` then a device letter: that link (see `screen_key`).
            KeyCode::Char('e') => {
                self.edge_pending = true;
                true
            }
            // The arrows and `h j k l` move on screen, in the map between nodes and in
            // the tiles between tiles (a device's letter when one has it: `gg` and `G`
            // stay first and last).
            KeyCode::Char(c @ ('h' | 'j' | 'k' | 'l')) if self.device_for_letter(c).is_none() => {
                let (dx, dy) = vim_arrow(c);
                self.arrow(dx, dy);
                true
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
                let (dx, dy) = key_arrow(key.code);
                self.arrow(dx, dy);
                true
            }
            KeyCode::Char('G') => false,
            KeyCode::Char('g') if self.device_for_letter('g').is_none() => false,
            KeyCode::Char(c) if c.is_ascii_lowercase() => {
                if let Some(d) = self.device_for_letter(c) {
                    self.open_device(d);
                }
                true
            }
            KeyCode::Enter => {
                self.primary_here();
                true
            }
            KeyCode::Esc => {
                self.close_picker();
                true
            }
            _ => false,
        }
    }
    fn device_key(&mut self, key: KeyEvent, d: usize) -> bool {
        match key.code {
            KeyCode::Char('e') => {
                self.edge_pending = true;
                true
            }
            // A session's key attaches it; a key no session holds does nothing (a digit
            // is never a count here, so `5` means the same whatever runs).
            KeyCode::Char(c) if self.slot_pool().contains(&c) => {
                match self.session_for_key(d, c) {
                    Some(s) => self.attach_session(d, s),
                    // Nothing runs: the launch panel's resume and recent folders.
                    None if self.work[d].sessions.is_empty() => {
                        self.launch_item(d, c);
                    }
                    None => {}
                }
                true
            }
            // OUTSIDE CX: open it on its first row, or fold it (the focus back on the
            // tiles).
            KeyCode::Char('U') => {
                self.toggle_outside(d);
                true
            }
            // `s` a shell (where first, as every type); `n` the New card (every type).
            KeyCode::Char('s') => {
                self.new_session(d, "shell");
                true
            }
            KeyCode::Char('n') => {
                self.open_new_card(d);
                true
            }
            KeyCode::Char(c) if crate::model::agent_for_key(c).is_some() => {
                match crate::model::agent_for_key(c) {
                    Some((agent, true)) => self.resume_session(d, agent.id),
                    Some((agent, false)) => self.new_session(d, agent.id),
                    None => {}
                }
                true
            }
            KeyCode::Char('f') => {
                self.open_files(d);
                true
            }
            KeyCode::Char('R') => {
                self.retry(d);
                true
            }
            // Another device's letter: its screen (this one's own letter stays here).
            KeyCode::Char(c) if self.device_for_letter(c).is_some() => {
                if let Some(n) = self.device_for_letter(c).filter(|n| *n != d) {
                    self.open_device(n);
                }
                true
            }
            // Only these change panel (and Ctrl+j/k: chords are the keymap's, see
            // `screen_key`): SESSIONS, OUTSIDE CX, LINKS, round. Arrows and `h j k l`
            // stay inside the panel, scrolling its tiles.
            KeyCode::Tab => {
                self.cycle_panel(d, 1);
                true
            }
            KeyCode::BackTab => {
                self.cycle_panel(d, -1);
                true
            }
            KeyCode::Char(c @ ('h' | 'j' | 'k' | 'l')) => {
                let (dx, dy) = vim_arrow(c);
                self.arrow(dx, dy);
                true
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
                let (dx, dy) = key_arrow(key.code);
                self.arrow(dx, dy);
                true
            }
            KeyCode::Enter => {
                self.primary_here();
                true
            }
            // `r` (or F2) renames the selected tile, as in peek.
            KeyCode::Char('r') | KeyCode::F(2) if self.panel() == Panel::Sessions => {
                self.start_session_rename();
                true
            }
            KeyCode::Char(' ') if self.panel() == Panel::Outside => {
                self.set_notice("Outside terminals can't be previewed · ⏎ moves it into cx".into());
                true
            }
            KeyCode::Char(' ') if self.device_link.is_none() => {
                self.peek = self.selected_session().is_some();
                true
            }
            KeyCode::Backspace if self.device_link.is_none() => {
                self.arm_stop();
                true
            }
            // Esc leaves: LINKS or OUTSIDE CX for the tiles (folding OUTSIDE CX), else
            // another device's screen for this one's. (This device's own screen is the
            // top: Esc stays.)
            KeyCode::Esc => {
                if self.panel() == Panel::Outside || self.device_link.is_some() {
                    self.focus_sessions(d);
                } else if d != self.local_index() {
                    self.go_home();
                }
                true
            }
            _ => false,
        }
    }
    fn peek_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Enter => self.attach_selected(),
            // Rename the peeked session (Tab, `r`, … names them one after another).
            KeyCode::Char('r') | KeyCode::F(2) => self.start_session_rename(),
            KeyCode::Tab => self.peek_next(1),
            KeyCode::BackTab => self.peek_next(-1),
            KeyCode::Backspace => self.arm_stop(),
            KeyCode::Esc => self.peek = false,
            // Hub letters work in peek: a letter, then a slot (`t a`).
            KeyCode::Char(c) if self.device_for_letter(c).is_some() => {
                if let Some(d) = self.device_for_letter(c) {
                    self.open_device(d);
                }
            }
            _ => return false,
        }
        true
    }
    fn peek_next(&mut self, delta: isize) {
        self.screen_move(delta);
    }
    fn onboarding_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Enter => {
                self.connect_cloudflare();
                true
            }
            KeyCode::Esc => {
                // Plain SSH: the hub, with devices added by address (palette).
                self.onboarding_dismissed = true;
                true
            }
            _ => false,
        }
    }
    /// Onboarding's `⏎ Connect Cloudflare`: the token's masked entry, so the flow is
    /// `⏎`, paste, `⏎`.
    fn connect_cloudflare(&mut self) {
        self.open_secrets();
        let vm = viewmodel::ViewModel::from(&*self);
        let token = crate::secrets::CLOUDFLARE_TOKEN;
        if let Some(i) = vm.state.secrets.iter().position(|s| s.key == token) {
            self.secret_card(i);
        }
    }
    fn secret_meta(&self, name: &str) -> Option<&crate::secrets::SecretMeta> {
        self.secret_list.iter().find(|m| m.name == name)
    }
    /// The selected card's secret, when it is stored (the missing cards have none to expose).
    fn selected_secret(&self) -> Option<crate::secrets::SecretMeta> {
        self.secret_list.get(self.secret_selected).cloned()
    }
    /// `e`: turn "expose to new sessions on this device" on or off for the selected secret.
    fn toggle_exposure(&mut self) {
        if let Some(m) = self.selected_secret() {
            self.save_exposure(&m.name, !m.expose, m.env.as_deref());
        }
    }
    /// `v`: edit the variable new sessions get the selected secret in.
    fn edit_variable(&mut self) {
        if let Some(m) = self.selected_secret() {
            let mut entry = SecretEntry::new(m.name.clone(), false);
            entry.var = Some(m.env_var());
            self.secret_entry = Some(entry);
        }
    }
    /// Only the index changes (names and flags, no backend), so it is written here.
    fn save_exposure(&mut self, name: &str, expose: bool, var: Option<&str>) {
        let result = crate::store::ensure()
            .and_then(|dir| crate::secrets::Secrets::at(dir, None).set_exposure(name, expose, var));
        match result {
            Ok(m) => {
                self.open_secrets();
                let text = if m.expose {
                    format!("New sessions here get {} as ${}", m.name, m.env_var())
                } else {
                    format!("New sessions no longer get {}", m.name)
                };
                self.set_notice_as(NoticeKind::Success, safe_text(&text));
            }
            Err(e) => self.set_notice_as(NoticeKind::Error, safe_text(&format!("{e:#}"))),
        }
    }
    fn secrets_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('e') => self.toggle_exposure(),
            KeyCode::Char('v') => self.edit_variable(),
            KeyCode::Char(c) if HOME.contains(&c) => {
                let i = HOME.iter().position(|s| *s == c).unwrap_or(0);
                self.secret_card(i);
            }
            KeyCode::Enter => self.secret_card(self.secret_selected),
            KeyCode::Char('h') => self.new_secret(),
            KeyCode::Esc => self.go_home(),
            _ => return false,
        }
        true
    }
    /// Files: `s` raises the send-to picker (a device letter sends).
    fn files_key(&mut self, key: KeyEvent) -> bool {
        let list = self.browser.as_ref().is_some_and(|b| b.preview.is_none());
        match key.code {
            KeyCode::Char('s') if list && self.input.is_none() => {
                if self.chosen_entries().is_empty() {
                    return false;
                }
                self.send_pick = true;
                true
            }
            _ => false,
        }
    }
    /// Files' `y`: the previewed file's path, else the selected entry's.
    fn copy_path(&mut self) {
        let Some(b) = self.browser.as_ref() else {
            return;
        };
        let path = match (&b.preview, &b.preview_path) {
            (Some(_), Some(p)) => Some(p.clone()),
            _ => browser_entries(b).get(b.selected).map(|e| e.path.clone()),
        };
        // (A path that is not UTF-8 travels encoded: its text, as the screen shows it.)
        if let Some(path) = path {
            let text =
                crate::files::decode_path(&path).map_or(path, |p| p.to_string_lossy().into_owned());
            self.copy_text("the path", text);
        }
    }
    /// A device's files: where its browser already is (the launch folder for this
    /// device), else the folder last seen there, else its home. Only the focused
    /// location changes; a transfer's other location stays.
    pub(super) fn open_files(&mut self, d: usize) {
        self.close_screens();
        self.device = d + 1;
        self.view = View::Files;
        self.select_file_device();
        self.generation += 1;
        self.refresh_browser();
    }
    /// Send the chosen files (else the hovered entry) to device `d`: its destination
    /// browser opens at the folder Files last showed there (`destination_dir`), Enter
    /// there transfers (the existing destination flow; its status line says so).
    fn send_to(&mut self, d: usize) {
        self.execute(Action::Copy);
        // (The status line names what goes where; no "copied" toast over it.)
        self.set_notice(String::new());
        self.chosen_device(d, ChooseDevice::Destination);
    }

    /// `⏎` (and its chips): open or attach what the screen has selected.
    fn primary_here(&mut self) {
        if self.secret_entry.is_some() {
            return self.secret_entry_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        if self.input == Some(Input::Palette) {
            return self.run_palette_selected();
        }
        match self.view {
            _ if self.peek => self.attach_selected(),
            View::Network => {
                let local = self.local_index();
                let d = self
                    .hub_device
                    .as_deref()
                    .and_then(dev_index)
                    .unwrap_or(local);
                self.open_device(d);
            }
            View::Work if self.device > 0 => {
                if let Some(n) = self.device_link.as_deref().and_then(dev_index) {
                    // A device on the map: its screen (its link's editor is `e` and
                    // its letter).
                    self.open_device(n);
                } else if self.selected_session().is_some() {
                    // (An OUTSIDE CX row: moved into cx, then attached.)
                    self.attach_selected();
                } else if !self.launch_blocked(self.device - 1) {
                    // Nothing selected: the full chooser (agent, its folder, its mode).
                    self.open_device_card(self.device - 1);
                }
            }
            _ => self.primary(),
        }
    }
    /// `esc` (and its chips): back one level.
    fn back_here(&mut self) {
        self.edge_pending = false;
        if self.close_invite() {
            self.set_notice("Invite closed".into());
        } else if self.secret_entry.take().is_some() {
        } else if self.input == Some(Input::Palette) {
            self.input = None;
            self.text.clear();
            self.where_back_to_card();
        } else if self.edge.is_some() {
            self.edge = None;
        } else if self.peek {
            self.peek = false;
        } else if self.send_pick {
            self.send_pick = false;
        } else if self.help {
            self.help = false;
        } else if self.view == View::Network {
            self.close_picker();
        } else if self.view == View::Secrets
            || (self.view == View::Work && self.device != self.local_index() + 1)
        {
            self.go_home();
        } else if self.view == View::Work {
            // This device's own screen is the top.
        } else {
            self.back();
        }
    }
    /// The rename field for the selected session, filled with its name now: Enter
    /// saves (empty gives the name back to its agent), Esc keeps it.
    pub(super) fn start_session_rename(&mut self) {
        let Some((d, s)) = self.selected_session() else {
            return;
        };
        if super::is_discovered_external(&s) {
            return self.set_notice("Move it into cx (⏎) to rename it".into());
        }
        let can = self
            .providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == "session-rename-v1"));
        if !can {
            return self.set_notice_as(
                NoticeKind::Warning,
                format!(
                    "{} needs cx 0.8 or newer to rename sessions (cx update --device {})",
                    self.devices[d].name, self.devices[d].name
                ),
            );
        }
        self.text = session_preview::label(&s);
        self.rename_cursor = self.text.len();
        self.session_rename = Some((d, s));
        self.input = Some(Input::Rename);
    }
    /// Send the rename the field holds (`None` when emptied: the agent's name again).
    pub(super) fn submit_session_rename(&mut self) {
        let Some((d, s)) = self.session_rename.take() else {
            return;
        };
        let name = self.text.trim().to_string();
        self.input = None;
        self.text.clear();
        if name == session_preview::label(&s) {
            return self.set_notice_as(NoticeKind::Warning, "Name unchanged".into());
        }
        self.send(
            d,
            Operation::RenameSession {
                id: s.id.clone(),
                pid: s.pid,
                started: s.started.clone(),
                boot_id: s.boot_id.clone(),
                name: (!name.is_empty()).then_some(name),
            },
        );
    }
    /// The `LINKS` rule's tap: LINKS, or back to the tiles.
    fn toggle_zone(&mut self) {
        if self.view == View::Work && self.device > 0 {
            let d = self.device - 1;
            if self.panel() == Panel::Links {
                self.focus_sessions(d);
            } else {
                self.focus_links(d);
            }
        }
    }
    /// Select what a view target shows (a right-click or long press, before its menu).
    pub(super) fn select_target(&mut self, action: &str) {
        let mut parts = action.splitn(3, ':');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("device"), Some(d), _) => {
                if self.view == View::Network {
                    self.hub_device = Some(d.to_string());
                }
            }
            (Some("session" | "tile"), Some(d), Some(key)) => {
                if let Some(d) = dev_index(d) {
                    self.select_session(d, key.to_string());
                }
            }
            (Some("outside-row"), Some(d), Some(key)) => {
                if let Some(d) = dev_index(d) {
                    self.leave_sessions();
                    self.select_session(d, key.to_string());
                }
            }
            _ => {}
        }
    }
    /// A tap on a view target: the same method its key runs. False for an action no
    /// screen knows (every target a frame registers is known: see the tests).
    pub(super) fn view_action(&mut self, action: &str) -> bool {
        let mut parts = action.splitn(3, ':');
        let (head, a, b) = (parts.next().unwrap_or(""), parts.next(), parts.next());
        let current = self
            .device
            .checked_sub(1)
            .filter(|_| self.view == View::Work);
        match (head, a, b) {
            ("device", Some(d), _) => {
                if self.send_pick {
                    self.send_pick = false;
                    if let Some(d) = dev_index(d) {
                        self.send_to(d);
                    }
                } else if let Some(d) = dev_index(d) {
                    self.open_device(d);
                }
            }
            ("outside", Some(d), _) => {
                if let Some(d) = dev_index(d) {
                    self.toggle_outside(d);
                }
            }
            ("send", Some(d), _) => {
                if let Some(d) = dev_index(d) {
                    self.send_pick = false;
                    self.send_to(d);
                }
            }
            // An OUTSIDE CX row: a tap selects it; a tap on the selected one moves it in.
            ("outside-row", Some(d), Some(key)) => {
                if let Some(d) = dev_index(d) {
                    let focused = self
                        .selected_session()
                        .is_some_and(|(sd, s)| sd == d && workspaces::runtime_key(&s) == key);
                    if focused {
                        self.attach_selected();
                    } else {
                        self.leave_sessions();
                        self.select_session(d, key.to_string());
                    }
                }
            }
            ("session", Some(d), Some(key)) => {
                if let Some(d) = dev_index(d) {
                    self.select_session(d, key.to_string());
                    self.attach_selected();
                }
            }
            // A tile: a tap focuses it; a tap on the focused tile attaches (as `⏎`).
            ("tile", Some(d), Some(key)) => {
                // The picker's previews: that device's screen, the tile selected.
                if let Some(d) = dev_index(d).filter(|_| self.view == View::Network) {
                    self.open_device(d);
                    self.select_session(d, key.to_string());
                } else if let Some(d) = dev_index(d) {
                    let focused = self.view != View::Network
                        && self
                            .selected_session()
                            .is_some_and(|(sd, s)| sd == d && workspaces::runtime_key(&s) == key);
                    if focused {
                        self.attach_selected();
                    } else {
                        self.select_session(d, key.to_string());
                    }
                }
            }
            ("new", Some(d), Some("card")) => {
                if let Some(d) = dev_index(d) {
                    self.open_new_card(d);
                }
            }
            ("new", Some(d), Some(provider)) => {
                if let Some(d) = dev_index(d) {
                    self.new_session(d, provider);
                }
            }
            ("resume", Some(d), Some(provider)) if crate::model::agent(provider).is_some() => {
                if let Some(d) = dev_index(d) {
                    self.resume_session(d, provider);
                }
            }
            // The launch panel's resume and folder rows: the key they show.
            ("launch", Some(d), Some(k)) => {
                if let (Some(d), Some(c)) = (dev_index(d), k.chars().next()) {
                    self.launch_item(d, c);
                }
            }
            ("files", Some(d), _) => {
                if let Some(d) = dev_index(d) {
                    self.open_files(d);
                }
            }
            ("edge", Some(id), _) => {
                if let Some((x, y)) = id.split_once('-') {
                    if let (Ok(x), Ok(y)) = (x.parse(), y.parse()) {
                        self.open_edge(x, y);
                    }
                }
            }
            ("policy", Some(from), Some(rest)) => {
                let (to, value) = rest.split_once(':').unwrap_or((rest, ""));
                let policy = match value {
                    "key" => Some(crate::edges::Policy::Key),
                    "password" => Some(crate::edges::Policy::Password),
                    "off" => Some(crate::edges::Policy::None),
                    _ => None,
                };
                if let (Some(f), Some(t), Some(p)) = (dev_index(from), dev_index(to), policy) {
                    self.set_policy(f, t, p, true);
                }
            }
            ("retry", Some(d), _) => {
                if let Some(d) = dev_index(d) {
                    self.retry(d);
                }
            }
            ("palette", Some(i), _) => {
                if let Ok(i) = i.parse::<usize>() {
                    if self.input == Some(Input::Palette) && self.palette_selected == i {
                        self.run_palette_selected();
                    } else if self.input == Some(Input::Palette) {
                        self.palette_selected = i;
                    }
                } else {
                    self.open_palette("");
                }
            }
            ("secret" | "secret-add", Some(name), _) => {
                let vm = viewmodel::ViewModel::from(&*self);
                if let Some(i) = vm.state.secrets.iter().position(|s| s.key == name) {
                    self.secret_card(i);
                }
            }
            // Footer chips and buttons: the verbs their keys run.
            ("back", None, _) => self.back_here(),
            ("hub", None, _) => self.open_picker(),
            // Files' back chip and status hint: the key they name.
            ("yazi", Some(k), _) => {
                if let Some(c) = k.chars().next() {
                    let shift = if c.is_ascii_uppercase() {
                        KeyModifiers::SHIFT
                    } else {
                        KeyModifiers::NONE
                    };
                    self.key(KeyEvent::new(KeyCode::Char(c), shift));
                }
            }
            // Files' places rail: open (or mount) that place.
            ("place", Some(i), _) => {
                if let Ok(i) = i.parse() {
                    self.open_place(i);
                }
            }
            // The top bar's device count: the map; its transfer readout: `T`.
            ("devices", None, _) => self.open_picker(),
            ("transfers", None, _) => self.run_cmd(keymap::Cmd::Jobs),
            ("last", None, _) => self.attach_last(),
            // Files' `/ find` chip finds as its key does (in the folder or the preview).
            ("palette" | "find", None, _) if self.view == View::Files => {
                let preview = self.browser.as_ref().is_some_and(|b| b.preview.is_some());
                self.run_cmd(if preview {
                    keymap::Cmd::PreviewSearch
                } else {
                    keymap::Cmd::Search
                });
            }
            // The ticker's `+N` and the top bar's count: `/` finds the devices they name.
            ("palette" | "find" | "notices", None, _) => self.open_palette(""),
            ("invite" | "join" | "new-code", None, _) => self.invite(),
            ("secret-new", None, _) => self.new_secret(),
            ("expose", None, _) => self.toggle_exposure(),
            ("variable", None, _) => self.edit_variable(),
            ("secrets", None, _) => self.open_secrets(),
            ("help", None, _) => self.run_cmd(keymap::Cmd::Help),
            ("zone", None, _) => self.toggle_zone(),
            ("connect" | "connect-cloudflare", None, _) => self.connect_cloudflare(),
            ("copy-code", None, _) => self.copy_invite(false),
            ("copy-cmd", None, _) => self.copy_invite(true),
            ("copy-path", None, _) => self.copy_path(),
            ("select", None, _) => self.execute(Action::Select),
            ("edit", None, _) => self.secret_card(self.secret_selected),
            ("attach" | "open" | "go", None, _) => self.primary_here(),
            ("peek" | "preview", None, _) => {
                if self.view == View::Files {
                    self.primary();
                } else {
                    self.peek = self.selected_session().is_some();
                }
            }
            ("stop", None, _) => self.arm_stop(),
            ("files", None, _) => {
                if let Some(d) = current {
                    self.open_files(d);
                }
            }
            ("links", None, _) => self.edge_pending = true,
            ("rename", None, _) => self.start_session_rename(),
            ("retry", None, _) => {
                if let Some(d) = current {
                    self.retry(d);
                }
            }
            ("send", None, _) => {
                if !self.chosen_entries().is_empty() {
                    self.send_pick = true;
                }
            }
            ("copy", None, _) => self.execute(Action::Copy),
            ("peek-next", None, _) => self.peek_next(1),
            ("undo", None, _) => {
                self.edge_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
            }
            ("lane", None, _) => self.edge_lane(),
            ("skip", None, _) => self.onboarding_dismissed = true,
            // The New card (`n`), on the device the screen shows (else this one).
            ("new", None, _) => self.open_new_card(current.unwrap_or_else(|| self.local_index())),
            (verb, None, _)
                if verb
                    .strip_prefix("new-")
                    .is_some_and(|p| p == "shell" || crate::model::agent(p).is_some()) =>
            {
                let p = verb.trim_start_matches("new-");
                match current {
                    Some(d) => self.new_session(d, p),
                    None => self.launch_here(p, false),
                }
            }
            (verb, None, _)
                if verb
                    .strip_prefix("resume-")
                    .is_some_and(|p| crate::model::agent(p).is_some()) =>
            {
                let p = verb.trim_start_matches("resume-");
                match current {
                    Some(d) => self.resume_session(d, p),
                    None => self.launch_here(p, true),
                }
            }
            _ => return false,
        }
        true
    }
}

/// `h j k l` as a direction.
fn vim_arrow(c: char) -> (i32, i32) {
    match c {
        'h' => (-1, 0),
        'l' => (1, 0),
        'k' => (0, -1),
        _ => (0, 1),
    }
}
/// An arrow key as a direction.
fn key_arrow(code: KeyCode) -> (i32, i32) {
    match code {
        KeyCode::Left => (-1, 0),
        KeyCode::Right => (1, 0),
        KeyCode::Up => (0, -1),
        _ => (0, 1),
    }
}

/// The item `dx`/`dy` of `current` among drawn `items` (the arrows' spatial pick):
/// within a ±45° cone (widened to ±63° only if empty), scored by
/// distance with the sideways offset weighed double; of those, the nearest whose own
/// opposite move returns to `current` wins, so every move can be undone.
pub(super) fn toward<'a>(
    items: &[(Rect, &'a str)],
    current: &str,
    dx: i32,
    dy: i32,
) -> Option<&'a str> {
    let ranked = |from: &str, dx: i32, dy: i32| -> Vec<&'a str> {
        // Centres in visual units: a cell is about twice as tall as it is wide.
        let centre = |r: Rect| {
            (
                2 * i32::from(r.x) + i32::from(r.width),
                2 * (2 * i32::from(r.y) + i32::from(r.height)),
            )
        };
        let Some(&(at, _)) = items.iter().find(|(_, a)| *a == from) else {
            return Vec::new();
        };
        let (fx, fy) = centre(at);
        let scored: Vec<(i32, i32, &'a str)> = items
            .iter()
            .filter(|(_, a)| *a != from)
            .filter_map(|&(r, a)| {
                let (x, y) = centre(r);
                let along = (x - fx) * dx + (y - fy) * dy;
                let side = ((x - fx) * dy - (y - fy) * dx).abs();
                (along > 0).then_some((along, side, a))
            })
            .collect();
        for widen in [1, 2] {
            let mut cone: Vec<(i32, &'a str)> = scored
                .iter()
                .filter(|(along, side, _)| *side <= along.saturating_mul(widen))
                .map(|(along, side, a)| (along + 2 * side, *a))
                .collect();
            if !cone.is_empty() {
                cone.sort_by_key(|(score, _)| *score);
                return cone.into_iter().map(|(_, a)| a).collect();
            }
        }
        Vec::new()
    };
    let options = ranked(current, dx, dy);
    options
        .iter()
        .find(|a| ranked(a, -dx, -dy).first() == Some(&current))
        .or(options.first())
        .copied()
}

/// Keys for the live sessions (runtime keys, slot order): each keeps the key it had
/// while it is still in `pool`, the others take the first free ones in `pool` order.
/// `handed` holds (successor key, the key it replaces). A successor with no key of its
/// own takes its predecessor's; the predecessor is left without one, so it gets a free one.
fn inherit_slots(prev: &[(String, char)], handed: &[(String, String)]) -> Vec<(String, char)> {
    let mut out = prev.to_vec();
    for (succ, old) in handed {
        if out.iter().any(|(k, _)| k == succ) {
            continue;
        }
        if let Some(slot) = out.iter_mut().find(|(k, _)| k == old) {
            slot.0 = succ.clone();
        }
    }
    out
}

fn assign_slots(prev: &[(String, char)], live: &[String], pool: &[char]) -> Vec<(String, char)> {
    let mut out: Vec<(String, char)> = prev
        .iter()
        .filter(|(k, c)| live.contains(k) && pool.contains(c))
        .cloned()
        .collect();
    for k in live {
        if out.iter().any(|(x, _)| x == k) {
            continue;
        }
        if let Some(c) = pool.iter().find(|c| out.iter().all(|(_, y)| y != *c)) {
            out.push((k.clone(), *c));
        }
    }
    out
}

#[cfg(test)]
mod slot_tests {
    use super::{assign_slots, inherit_slots};
    fn keys(v: &[(String, char)]) -> String {
        v.iter().map(|(_, c)| *c).collect()
    }
    #[test]
    fn a_successor_takes_its_predecessors_key_once() {
        let s = |x: &str| x.to_string();
        let prev = vec![(s("a"), 'd'), (s("o"), 'g')];
        // `b` replaces `a`: it takes `d`, and `a` is left to get a free key.
        let next = inherit_slots(&prev, &[(s("b"), s("a"))]);
        assert_eq!(next, vec![(s("b"), 'd'), (s("o"), 'g')]);
        // A successor that already has a key keeps it.
        let held = vec![(s("a"), 'd'), (s("b"), 'q')];
        assert_eq!(inherit_slots(&held, &[(s("b"), s("a"))]), held);
    }
    #[test]
    fn a_session_keeps_its_key_until_it_ends_and_new_ones_take_the_first_free() {
        let ids = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // A typical fleet holds `i t b r s`: sessions get the letters left.
        let pool = crate::ui::views::mission::slots("itbrs".chars());
        assert_eq!(pool.iter().collect::<String>(), "dgqwyupzvm123456789");
        let a = assign_slots(&[], &ids(&["1", "2", "3"]), &pool);
        assert_eq!(keys(&a), "dgq");
        // `1` ended: `2` and `3` keep `g` and `q`; the next new one takes `d`.
        let b = assign_slots(&a, &ids(&["2", "3"]), &pool);
        assert_eq!(keys(&b), "gq");
        let c = assign_slots(&b, &ids(&["2", "3", "4"]), &pool);
        assert_eq!(c.iter().find(|(k, _)| k == "4").unwrap().1, 'd');
        // Past the pool a session has none.
        let many: Vec<String> = (0..25).map(|i| i.to_string()).collect();
        let d = assign_slots(&[], &many, &pool);
        assert_eq!(d.len(), pool.len());
        // A key a new device took is given up; the session takes a free one.
        let fewer = crate::ui::views::mission::slots("itbrsd".chars());
        let e = assign_slots(&a, &ids(&["1", "2", "3"]), &fewer);
        assert!(
            e.iter().all(|(_, c)| fewer.contains(c)) && e.len() == 3,
            "{e:?}"
        );
        assert_eq!(super::HOME, ['s', 'd', 'g']);
        // Never an action key: new agents, shell, files, links, motion.
        let all = crate::ui::views::mission::slots(std::iter::empty());
        assert!(all.iter().all(|c| !"ecxaonfhjklACXO".contains(*c)));
    }
}
