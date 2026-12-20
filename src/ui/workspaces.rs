//! Session navigation uses runtime identity, never a title or a shared folder.
use super::*;

pub(super) fn same_scope(a: Option<&ContainerScope>, b: Option<&ContainerScope>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.engine == b.engine && a.id == b.id && a.started_at == b.started_at && a.user == b.user
        }
        _ => false,
    }
}
/// A session's runtime identity (`succession::runtime_key`, which `pins` re-exports: the
/// one its device keeps pins by and handoffs name).
pub(super) fn runtime_key(s: &Session) -> String {
    crate::succession::runtime_key(s)
}
/// Sessions whose attach is identity-checked on the execution host attach
/// directly. Legacy rows without terminal identity keep the verification
/// round trip, because tmux reuses `$N` and names can be recreated.
pub(super) fn optimistic_attach(s: &Session) -> bool {
    s.terminal.is_some() && !(s.external && s.origin.is_some())
}
pub(super) fn device_matches(a: &Device, b: &Device) -> bool {
    a.id == b.id && a.target == b.target && a.account == b.account && a.host == b.host
}

impl App {
    pub(super) fn pin_matches(&self, pin: &store::SessionPin, d: usize, s: &Session) -> bool {
        device_matches(&pin.device, &self.devices[d]) && runtime_key(&pin.session) == runtime_key(s)
    }
    pub(super) fn pinned(&self, d: usize, s: &Session) -> bool {
        self.pinned_at(d, s).is_some()
    }
    /// When the session was pinned (None: not pinned): pinned tiles come first, in it.
    pub(super) fn pinned_at(&self, d: usize, s: &Session) -> Option<u64> {
        self.pins
            .iter()
            .find(|p| self.pin_matches(p, d, s))
            .map(|p| p.pinned_at)
    }
    /// A pin on `d` is this viewer's only: its cx answered without `pins-v1`, so the
    /// pin is kept here and other viewers do not see it (not known yet: false).
    pub(super) fn pinned_here_only(&self, d: usize) -> bool {
        self.providers
            .get(&d)
            .is_some_and(|(caps, _)| !caps.is_empty() && !caps.iter().any(|c| c == "pins-v1"))
    }
    pub(super) fn observed(&self, d: usize, s: &Session) -> bool {
        {
            let key = runtime_key(s);
            self.work[d]
                .sessions
                .iter()
                .any(|current| std::ptr::eq(current, s) || runtime_key(current) == key)
        }
    }
    pub(super) fn session_status(&self, d: usize, s: &Session) -> &'static str {
        let w = &self.work[d];
        if w.error.is_some() {
            "? stale"
        } else if w.fetched == 0 || transport::now().saturating_sub(w.fetched) > 60 {
            "? cached"
        } else if !self.observed(d, s) {
            "not seen"
        } else if s.external {
            "+ ext"
        } else {
            "+ live"
        }
    }
    /// The device keeps pins itself (`pins-v1`): every viewer sees the same.
    pub(super) fn device_pins(&self, d: usize) -> bool {
        self.providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == "pins-v1"))
    }
    /// `P`: pin or unpin the selected session. On a device that keeps pins (`pins-v1`)
    /// the pin is its device's (shown here at once, sent as `PinSet`); elsewhere it is
    /// this viewer's own, and says so.
    pub(super) fn toggle_pin(&mut self) {
        let Some((d, s)) = self.selected_session() else {
            return;
        };
        let remove = self.pinned(d, &s);
        let shared = self.device_pins(d);
        let before = self
            .pins
            .iter()
            .find(|p| self.pin_matches(p, d, &s))
            .cloned();
        let pin = store::SessionPin {
            device: self.devices[d].clone(),
            session: s.clone(),
            pinned_at: transport::now(),
            shared,
        };
        match store::change_session_pin(&pin, remove, |p| self.pin_matches(p, d, &s)) {
            Ok(pins) => {
                self.pins = pins;
                self.selected = self
                    .session_rows()
                    .iter()
                    .position(|(i, row)| *i == d && runtime_key(row) == runtime_key(&s))
                    .unwrap_or(0);
                if shared {
                    self.send_pin(d, &s, !remove, None, before);
                }
                let name = safe_label(&self.devices[d].name);
                self.set_notice(if remove {
                    "Unpinned · back in its usual place".into()
                } else if shared {
                    format!("Pinned · first on {name} and in Ctrl+P, on every viewer")
                } else if self.pinned_here_only(d) {
                    format!("Pinned here only · {name}'s cx is older: update it to share pins")
                } else {
                    "Pinned · first on this device and in Ctrl+P, kept after it ends".into()
                });
            }
            Err(e) => self.set_notice_as(NoticeKind::Error, format!("Could not save pin: {e}")),
        }
    }
    /// Ask `d` to pin or unpin `s` (its listing confirms it); `before` is this viewer's
    /// record as it was, put back should the device refuse.
    fn send_pin(
        &mut self,
        d: usize,
        s: &Session,
        pinned: bool,
        pinned_at: Option<u64>,
        before: Option<store::SessionPin>,
    ) {
        let op = Operation::PinSet {
            session: Box::new(s.clone()),
            pinned,
            pinned_at,
        };
        if self.send(d, op) {
            self.pin_pending
                .insert((self.devices[d].id.clone(), runtime_key(s)), before);
        }
    }
    /// `PinSet`'s answer: the device's pin time is the one shown; a refusal puts this
    /// viewer's record back as it was and says why.
    pub(super) fn pin_answered(&mut self, d: usize, s: &Session, result: Result<Option<u64>>) {
        let id = (self.devices[d].id.clone(), runtime_key(s));
        let before = self.pin_pending.remove(&id).flatten();
        let device = self.devices[d].clone();
        let key = runtime_key(s);
        let matches = |p: &store::SessionPin| {
            device_matches(&p.device, &device) && runtime_key(&p.session) == key
        };
        let changed = match result {
            Ok(at) => store::change_session_pins(|pins| {
                for p in pins.iter_mut().filter(|p| matches(p)) {
                    p.shared = true;
                    if let Some(at) = at {
                        p.pinned_at = at;
                    }
                }
                Ok(())
            }),
            Err(e) => {
                self.set_notice_as(
                    NoticeKind::Error,
                    format!(
                        "Could not change the pin on {}: {}",
                        safe_label(&device.name),
                        safe_text(&e.to_string())
                    ),
                );
                store::change_session_pins(|pins| {
                    pins.retain(|p| !matches(p));
                    pins.extend(before);
                    Ok(())
                })
            }
        };
        if let Ok(pins) = changed {
            self.pins = pins;
        }
        self.work[d].loading = self.send(d, Operation::Sessions);
    }
    /// A listing from a device that keeps pins: this viewer's records follow it for
    /// every runtime it lists (pinned or unpinned on any viewer). Once a run, this
    /// viewer's own pins on it (from before the device kept pins) move to it.
    ///
    /// Before its capabilities are known, a listing that carries pins is evidence enough
    /// to show them; only a device known to keep pins clears or receives them.
    pub(super) fn sync_device_pins(&mut self, d: usize) {
        let listed: Vec<Session> = self.work[d]
            .sessions
            .iter()
            .filter(|s| !super::is_discovered_external(s))
            .cloned()
            .collect();
        let full = self.device_pins(d);
        if !full && !listed.iter().any(|s| s.pinned_at.is_some()) {
            return;
        }
        let device = self.devices[d].clone();
        let migrate = full && self.pins_migrated.insert(device.id.clone());
        let mut moves = Vec::new();
        let pending = &self.pin_pending;
        let changed = store::change_session_pins(|pins| {
            for s in &listed {
                let key = runtime_key(s);
                if pending.contains_key(&(device.id.clone(), key.clone())) {
                    continue;
                }
                let at = pins.iter().position(|p| {
                    device_matches(&p.device, &device) && runtime_key(&p.session) == key
                });
                match (s.pinned_at, at) {
                    (Some(when), None) => pins.push(store::SessionPin {
                        device: device.clone(),
                        session: s.clone(),
                        pinned_at: when,
                        shared: true,
                    }),
                    (Some(when), Some(i)) => {
                        pins[i].pinned_at = when;
                        pins[i].shared = true;
                        pins[i].session = s.clone();
                    }
                    (None, Some(i)) if full && pins[i].shared => {
                        pins.remove(i);
                    }
                    (None, Some(i)) if migrate => moves.push(pins[i].clone()),
                    _ => {}
                }
            }
            Ok(())
        });
        if let Ok(pins) = changed {
            self.pins = pins;
        }
        for pin in moves {
            let s = pin.session.clone();
            self.send_pin(d, &s, true, Some(pin.pinned_at), Some(pin));
        }
    }
    /// How an attach ended, back on cx's screen. Only a detach (or the session's end
    /// while attached) lands on the hub; a failed attach never moves the viewer.
    ///
    /// Whether the session still runs (`running`, from its device's tmux): an `exit` or
    /// a quit agent ends it, and it says so and goes. Not known (None: another device),
    /// the next listing of its device decides.
    pub(super) fn attach_returned(
        &mut self,
        d: usize,
        s: &Session,
        result: Result<()>,
        left: Option<String>,
        running: Option<bool>,
    ) {
        self.returned = None;
        match result {
            Ok(()) if running == Some(false) && left.is_none() => {
                self.returned_from(d, s);
                self.last_session = None;
                self.session_gone(d, &runtime_key(s));
                if !self.notice.contains("ended") {
                    // (Not listed yet, as when cx opens after `cx claude`.)
                    self.set_notice(format!("{} ended", session_preview::label(s)));
                }
                self.notice_started = self
                    .notice_started
                    .and_then(|t| t.checked_sub(notifications::TRANSITION));
            }
            Ok(()) => {
                self.returned_from(d, s);
                self.start_expand(d, s, false);
                if running.is_none() && left.is_none() {
                    self.returned = Some((d, runtime_key(s), session_preview::label(s)));
                }
                self.set_notice(
                    left.unwrap_or_else(|| format!("Returned from {}", identity(&self.devices[d]))),
                );
                // Back at once: the notice appears without its fade-in.
                self.notice_started = self
                    .notice_started
                    .and_then(|t| t.checked_sub(notifications::TRANSITION));
            }
            // The device refused it: the terminal ended or changed since it was listed.
            Err(e) if e.is::<sessions::Gone>() => self.session_gone(d, &runtime_key(s)),
            Err(e) => self.set_notice_as(
                NoticeKind::Error,
                safe_text(&format!("Attachment failed: {e:#}")),
            ),
        }
        self.refresh_work();
    }
    /// The attached session handed off (`--replace`): its successor, on `device`,
    /// attaches now with a notice. The old one stays listed, faint and last on its
    /// device. A watch (read-only) stays a watch. False when `device` is not one of this
    /// viewer's.
    pub(super) fn follow_successor(&mut self, device: &Device, next: Session, watch: bool) -> bool {
        let Some(d) = self.devices.iter().position(|x| x.id == device.id) else {
            return false;
        };
        self.returned = None;
        self.returned_from(d, &next);
        let label = session_preview::label(&next);
        self.set_notice(format!("→ {label} (handed off)"));
        // The card says where, from when it first showed (or from now).
        let since = self.handing.as_ref().map_or_else(Instant::now, |(t, _)| *t);
        let mark = crate::succession::mark(next.generation, ascii());
        let card = format!("→ {label}{mark} · {}", self.devices[d].name);
        self.handing = Some((since, card));
        self.pending_attach = Some((d, next, watch));
        self.refresh_work();
        true
    }
    /// The runtime key of the session on `d` that `s` took over: `s` names it
    /// (`replaces`) and it, listed here, names `s` back as its successor. Both ends must
    /// agree, as when a viewer follows.
    pub(super) fn handed_to(&self, d: usize, s: &Session) -> Option<String> {
        let old = s.replaces.as_deref()?;
        let key = runtime_key(s);
        self.work[d]
            .sessions
            .iter()
            .filter(|p| runtime_key(p) == old)
            .any(|p| {
                p.successor
                    .as_deref()
                    .and_then(crate::succession::parse_successor)
                    .is_some_and(|(_, next)| next == key)
            })
            .then(|| old.to_string())
    }
    /// A successor (`--replace`) takes over its predecessor's pin, in the predecessor's
    /// place: the pin of the exact runtime it took over ([`Self::handed_to`]) moves to it,
    /// if the pin was made before that one handed off (a pin made after, on the old
    /// session itself, stays there). A successor that is already pinned keeps its own.
    ///
    /// Only this viewer's own pins move here. A shared pin (`pins-v1`) is its device's:
    /// the device moves it as it lists the pair (`pins::annotate`) and this viewer
    /// follows that listing. A viewer pin not yet on a `pins-v1` device moves here and
    /// then to the device, already on the successor.
    pub(super) fn inherit_pins(&mut self, d: usize) {
        let moves: Vec<(Session, String, store::SessionPin)> = self.work[d]
            .sessions
            .iter()
            .filter(|s| !self.pinned(d, s))
            .filter_map(|s| {
                let old = self.handed_to(d, s)?;
                let pin = self.pins.iter().find(|p| {
                    !p.shared
                        && device_matches(&p.device, &self.devices[d])
                        && runtime_key(&p.session) == old
                        && p.session.successor.is_none()
                })?;
                Some((s.clone(), old, pin.clone()))
            })
            .collect();
        let shared = self.device_pins(d);
        for (s, old, before) in moves {
            let pin = store::SessionPin {
                device: self.devices[d].clone(),
                session: s.clone(),
                pinned_at: before.pinned_at,
                shared: false,
            };
            let device = &self.devices[d];
            let matches = |p: &store::SessionPin| {
                !p.shared
                    && device_matches(&p.device, device)
                    && runtime_key(&p.session) == old
                    && p.session.successor.is_none()
            };
            match store::change_session_pin(&pin, false, matches) {
                Ok(pins) => {
                    self.pins = pins;
                    if shared {
                        self.send_pin(d, &s, true, Some(before.pinned_at), Some(before));
                    }
                }
                Err(e) => self.set_notice_as(NoticeKind::Warning, format!("pin not moved: {e}")),
            }
        }
    }
    /// A listing of device `d` arrived while an attach there that just returned awaits
    /// it (`awaiting_follow`). Moved in place onto a successor (and left it): its tile.
    /// Detached by a hand-off: on to the successor, from this listing when it holds it,
    /// else looked up in the background. An ended session, or a key, ends the wait.
    pub(super) fn follow_listed(&mut self, d: usize) {
        let Some((at, attached, watch, until)) = self.awaiting_follow.clone() else {
            return;
        };
        if at != d {
            return;
        }
        let ret = crate::follow::after_return(&self.work[d].sessions, &attached);
        if let crate::follow::Return::Usual(running) = ret {
            // Not handed off (yet: a listing sent before the return may still arrive).
            if running == Some(false) || Instant::now() > until {
                self.awaiting_follow = None;
            }
            return;
        }
        self.awaiting_follow = None;
        self.after_hand_off(d, &attached, ret, watch);
    }
    /// Where a viewer goes whose attach of `attached` on `d` ended after a hand-off.
    pub(super) fn after_hand_off(
        &mut self,
        d: usize,
        attached: &Session,
        ret: crate::follow::Return,
        watch: bool,
    ) {
        use crate::follow::Return;
        match ret {
            Return::Usual(_) => {}
            Return::Landed(next) => {
                self.returned = None;
                self.returned_from(d, &next);
                self.set_notice(format!(
                    "Left {} (handed off)",
                    session_preview::label(&next)
                ));
            }
            Return::Ended => self.set_notice(format!(
                "{} handed off; its successor has ended",
                session_preview::label(attached)
            )),
            Return::Follow { from, value } => {
                let key = runtime_key(&from);
                let listed = crate::succession::parse_successor(&value).and_then(|(_, next)| {
                    self.work[d]
                        .sessions
                        .iter()
                        .find(|s| {
                            crate::succession::takes_over(s, next, &key) && s.successor.is_none()
                        })
                        .cloned()
                });
                let device = self.devices[d].clone();
                match listed {
                    Some(next) => {
                        self.follow_successor(&device, next, watch);
                    }
                    None => self.start_following(d, &from, value, watch),
                }
            }
        }
    }
    /// `attached` (on `d`) handed off to the successor `value` names: look it up in the
    /// background (it may be on another device, over SSH), saying so meanwhile; the
    /// viewer follows once it is found ([`Self::poll_following`]). A key cancels it.
    pub(super) fn start_following(
        &mut self,
        d: usize,
        attached: &Session,
        value: String,
        watch: bool,
    ) {
        let (tx, rx) = mpsc::channel();
        let (device, key, resolve) = (
            self.devices[d].clone(),
            runtime_key(attached),
            self.resolver,
        );
        std::thread::spawn(move || {
            let _ = tx.send(resolve(&device, &value, vec![key]));
        });
        self.following = Some((attached.clone(), watch, rx));
        let text = format!("following {}…", session_preview::label(attached));
        self.handing = Some((Instant::now(), text.clone()));
        self.set_notice(text);
    }
    /// A background successor lookup answered: follow it, or say why not.
    pub(super) fn poll_following(&mut self) -> bool {
        let Some((_, _, rx)) = &self.following else {
            return false;
        };
        let follow = match rx.try_recv() {
            Ok(f) => f,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => crate::follow::Follow::Stay,
        };
        let (attached, watch, _) = self.following.take().unwrap();
        match follow {
            crate::follow::Follow::To(device, next) => {
                if !self.follow_successor(&device, *next, watch) {
                    let why = crate::follow::not_a_viewer_device(&device.name);
                    self.successor_missing(&attached, &why);
                }
            }
            crate::follow::Follow::Missing(why) => self.successor_missing(&attached, &why),
            crate::follow::Follow::Stay => self.handing = None,
        }
        true
    }
    /// `s` handed off, but its viewer stays: say why.
    pub(super) fn successor_missing(&mut self, s: &Session, why: &str) {
        self.handing = None;
        let label = session_preview::label(s);
        self.set_notice_as(
            NoticeKind::Warning,
            crate::follow::missing_notice(&label, why),
        );
    }
    /// A terminal its device says no longer exists: its tile goes now (the next
    /// listing reconciles), the selection stays where it was, the screen stays put.
    pub(super) fn session_gone(&mut self, d: usize, key: &str) {
        let Some(gone) = self.drop_session(d, key) else {
            return;
        };
        self.set_notice(format!("{} ended · removed", session_preview::label(&gone)));
        if !is_discovered_external(&gone) {
            // Its folder stays offered for a resume, as when a listing drops it.
            self.note_ended(d, vec![gone]);
        }
    }
    /// Take a session's row out of its device's list, the selection kept where it was
    /// (or, when it was on that row, moved to its neighbour on screen).
    pub(super) fn drop_session(&mut self, d: usize, key: &str) -> Option<Session> {
        let at = self.work[d]
            .sessions
            .iter()
            .position(|s| runtime_key(s) == key)?;
        let selected = self.selected_session().map(|(i, s)| (i, runtime_key(&s)));
        // Its neighbour in the order the view shows (the next row, else the one
        // before): where the selection goes when it was on the one that ended. On its
        // device's screen that is its panel's order (SESSIONS tiles, or OUTSIDE CX rows
        // for an outside terminal); on the hub (peek), the hub's order across devices,
        // as its columns and peek's strip of the others draw it. Only rows the filter
        // shows: a hidden one cannot hold it.
        let device_screen = self.view == View::Work && self.device == d + 1;
        let external = is_discovered_external(&self.work[d].sessions[at]);
        let shown: Vec<(usize, String)> = self
            .session_rows()
            .iter()
            .map(|(i, s)| (*i, runtime_key(s)))
            .collect();
        let order: Vec<(usize, String)> = if device_screen {
            let rows = if external {
                self.outside_rows(d)
            } else {
                self.slot_sessions(d)
            };
            rows.iter()
                .map(|s| (d, runtime_key(s)))
                .filter(|(_, k)| k == key || shown.contains(&(d, k.clone())))
                .collect()
        } else {
            let vm = viewmodel::ViewModel::from(&*self);
            super::views::mission::by_attention(&vm.state.sessions)
                .into_iter()
                .filter_map(|x| Some((viewmodel::dev_index(&x.device)?, x.id.clone())))
                .filter(|(i, k)| (*i, k.as_str()) == (d, key) || shown.contains(&(*i, k.clone())))
                .collect()
        };
        let neighbour = order
            .iter()
            .position(|(i, k)| *i == d && k == key)
            .and_then(|i| {
                order
                    .get(i + 1)
                    .or_else(|| i.checked_sub(1).and_then(|j| order.get(j)))
                    .cloned()
            });
        let gone = self.work[d].sessions.remove(at);
        match selected {
            Some((i, k)) if (i, k.as_str()) != (d, key) => {
                self.reconcile_session_selection(Some((i, k)))
            }
            _ => match neighbour {
                Some(n) => self.reconcile_session_selection(Some(n)),
                // Its panel is empty now: on its device's screen the other panel takes
                // the focus (OUTSIDE CX after the last tile, the tiles after the last
                // outside row); elsewhere nothing is left to select.
                None => {
                    self.selected = self.session_rows().len();
                    if device_screen && (external || !self.focus_outside(d, false)) {
                        self.focus_sessions(d);
                    }
                }
            },
        }
        Some(gone)
    }
    /// The 3 s list poll of the picker and device views (other devices every 9 s from a
    /// device's screen); the open device's outside
    /// terminals on every other one (only its screen shows them). A scan
    /// costs ~0.3 s on the lane the list shares (two outside terminals, measured),
    /// so not on each.
    pub(super) fn poll_sessions(&mut self) {
        self.session_polls += 1;
        for d in 0..self.devices.len() {
            // The open device every poll; the others every third (their sessions that
            // need you show on its SESSIONS rule), and every poll on the picker.
            let shown = self.device == 0 || self.device == d + 1 || self.session_polls % 3 == 0;
            if !self.background_checks_enabled(d) || !shown {
                continue;
            }
            // A device pushing its list (watch) needs no poll.
            if !self.sessions_pushed(d) && !self.work[d].loading {
                self.work[d].loading = self.send(d, Operation::Sessions);
            }
            if self.view == View::Work
                && self.device == d + 1
                && self.session_polls % 2 == 1
                && self
                    .providers
                    .get(&d)
                    .is_some_and(|(caps, _)| caps.iter().any(|c| c == "adopt-session-v1"))
            {
                self.request_externals(d);
            }
        }
    }
    /// Ask a device for its outside terminals, unless a scan is already in flight.
    pub(super) fn request_externals(&mut self, d: usize) {
        if !self.external_loading.contains_key(&d) && self.send(d, Operation::ExternalSessions) {
            self.external_loading.insert(d, false);
        }
    }
    /// A move or stop changed a device's outside terminals: a scan in flight is
    /// stale (its answer is dropped and asked for again), else one starts now.
    pub(super) fn externals_changed(&mut self, d: usize) {
        match self.external_loading.get_mut(&d) {
            Some(stale) => *stale = true,
            None => self.request_externals(d),
        }
    }
    /// A device that could not be reached: its cached tiles say why, and opening one
    /// says it again instead of trying.
    fn unreachable(&mut self, d: usize) -> bool {
        let Some(why) = self.work[d].error.clone() else {
            return false;
        };
        self.set_notice_as(NoticeKind::Warning, format!("Not attached · {why}"));
        true
    }
    pub(super) fn open_session(&mut self, d: usize, s: Session, watch: bool) {
        if self.unreachable(d) {
            return;
        }
        if s.external && s.origin.is_some() {
            if watch && outside_tmux(&s) {
                self.set_notice(
                    "This terminal is outside tmux; press Enter to move it into CX".into(),
                );
                return;
            } else if !watch {
                self.adopt_external_session(d, s);
                return;
            }
        }
        // What it ran is gone: nothing to attach to (`⌫ ⌫` removes it).
        if crate::ui::viewmodel::pane_ended(&s) {
            self.set_notice(format!(
                "{} has ended · ⌫ ⌫ removes it",
                session_preview::label(&s)
            ));
            return;
        }
        self.check_session(d, s, watch);
    }
    /// The device's listing from the last minute succeeded without this runtime: it
    /// ended (evidence, never a guess from an old or failed listing).
    pub(super) fn pin_ended(&self, d: usize, s: &Session) -> bool {
        !self.observed(d, s)
            && self.work[d].fetched > 0
            && self.work[d].error.is_none()
            && transport::now().saturating_sub(self.work[d].fetched) <= 60
    }
    pub(super) fn check_session(&mut self, d: usize, s: Session, watch: bool) {
        if self.pin_ended(d, &s) {
            self.dialog = Some(Dialog::PinnedEnded(d, s));
            self.dialog_selected = 0;
            return;
        }
        if self.attach_check.is_some() {
            return;
        }
        // Only a row the device confirmed in a successful refresh within the
        // last minute attaches directly. Errored, offline or startup-cache rows
        // keep the round trip, so an unreachable device fails inside cx with a
        // notice instead of suspending the viewer into a hanging ssh.
        // The tile grows to the full screen while the attach gets going (the check's
        // round trip, or straight away); the hand-off waits at most for its end.
        self.start_expand(d, &s, true);
        if optimistic_attach(&s) && self.session_status(d, &s).starts_with('+') {
            // The checked attach re-verifies server, session and creation
            // identity atomically on the execution host, so a click-time
            // round trip adds latency without adding safety. A refusal
            // refreshes the list and reports it (runtime pending_attach).
            self.pending_attach = Some((d, s, watch));
            return;
        }
        self.generation += 1;
        if self.send_explicit(d, Operation::Sessions) {
            self.work[d].loading = true;
            self.attach_check = Some((d, s, watch, self.generation));
            self.set_notice("Checking the selected terminal…".into());
        } else {
            self.set_notice_as(
                NoticeKind::Warning,
                "Refresh queue busy · attachment was not started".into(),
            );
        }
    }
    pub(super) fn scoped_sessions(
        &self,
        d: usize,
        path: &str,
        scope: Option<&ContainerScope>,
        provider: &str,
    ) -> Vec<Session> {
        let mut seen = BTreeSet::new();
        self.work[d]
            .sessions
            .iter()
            .filter(|s| {
                same_scope(s.container.as_ref(), scope)
                    && s.directory == path
                    && (provider.is_empty() || s.provider == provider)
                    && seen.insert(runtime_key(s))
            })
            .cloned()
            .collect()
    }
    pub(super) fn sessions_here(&mut self) {
        let Some(b) = self.browser.as_ref() else {
            return;
        };
        let path = browser_entries(b)
            .get(b.selected)
            .filter(|e| e.kind == "directory")
            .map(|e| e.path.clone())
            .unwrap_or_else(|| b.path.clone());
        let d = b.device;
        let mut scope = b.container.clone();
        if let Some(c) = scope.as_mut() {
            c.folder = path.clone();
        }
        let rows = self.scoped_sessions(d, &path, scope.as_ref(), "");
        self.dialog = Some(Dialog::SessionPicker(d, path, scope, String::new(), rows));
        self.dialog_selected = 0;
        self.refresh_sessions_on(d);
    }
    pub(super) fn open_container_sessions(&mut self, d: usize, scope: ContainerScope) {
        let mut seen = BTreeSet::new();
        let rows = self.work[d]
            .sessions
            .iter()
            .filter(|s| {
                same_scope(s.container.as_ref(), Some(&scope)) && seen.insert(runtime_key(s))
            })
            .cloned()
            .collect();
        self.dialog = Some(Dialog::SessionPicker(
            d,
            String::new(),
            Some(scope),
            String::new(),
            rows,
        ));
        self.dialog_selected = 0;
        self.refresh_sessions_on(d);
    }
    pub(super) fn refresh_sessions_on(&mut self, d: usize) {
        if !self.work[d].loading {
            self.work[d].loading = self.send_explicit(d, Operation::Sessions);
        }
    }
    pub(super) fn reconcile_picker(&mut self, d: usize) {
        let Some(Dialog::SessionPicker(device, path, scope, provider, prior)) = self.dialog.clone()
        else {
            return;
        };
        if device != d {
            return;
        }
        let selected = prior.get(self.dialog_selected).cloned();
        let action_offset = self.dialog_selected.saturating_sub(prior.len());
        let mut rows = if let Some(scope) = scope.as_ref() {
            self.work[d]
                .sessions
                .iter()
                .filter(|s| {
                    same_scope(s.container.as_ref(), Some(scope))
                        && (path.is_empty() || s.directory == path)
                        && (provider.is_empty() || s.provider == provider)
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            self.scoped_sessions(d, &path, None, &provider)
        };
        let mut seen = BTreeSet::new();
        rows.retain(|s| seen.insert(runtime_key(s)));
        self.dialog_selected = if let Some(selected) = selected {
            if let Some(index) = rows
                .iter()
                .position(|s| runtime_key(s) == runtime_key(&selected))
            {
                index
            } else {
                rows.push(selected);
                rows.len() - 1
            }
        } else {
            rows.len()
                + action_offset.min(usize::from(container_agents::has_history(
                    scope.as_ref(),
                    &provider,
                )))
        };
        self.dialog = Some(Dialog::SessionPicker(device, path, scope, provider, rows));
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct NavigationCache {
    version: u32,
    devices: Vec<DeviceCache>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct DeviceCache {
    device: Device,
    sessions: Vec<Session>,
    browsers: Vec<Browser>,
}
/// Folders up to this many entries are persisted whole; bigger ones keep a head.
const PERSIST_ENTRIES: usize = 2048;
/// The head of a big folder that is persisted (a few screens at any size).
const PERSIST_HEAD: usize = 256;
impl NavigationCache {
    pub(super) fn snapshot(app: &App) -> Self {
        let devices = app
            .devices
            .iter()
            .enumerate()
            .map(|(d, device)| {
                let mut seen = BTreeSet::new();
                let browsers = app
                    .browser
                    .iter()
                    .chain(app.other_browser.iter())
                    .chain(app.browser_cache.values())
                    .filter(|b| b.device == d && (!b.loading || !b.entries.is_empty()))
                    .filter(|b| {
                        seen.insert((b.path.clone(), browser_scope_key(b.container.as_ref())))
                    })
                    .take(24)
                    .map(|b| {
                        // Retain only navigation, never preview contents, clipboard or selected mutation state.
                        let mut clean = Browser::new(d, b.path.clone());
                        clean.container = b.container.clone();
                        clean.display_path = b.display_path.clone();
                        clean.parent = b.parent.clone();
                        if b.entries.len() > PERSIST_ENTRIES {
                            // A big folder keeps its first screens (it paints at once when
                            // reopened; the reply brings the rest) and its size.
                            clean.entries = b.entries.iter().take(PERSIST_HEAD).cloned().collect();
                            clean.total = Some(b.total.unwrap_or(b.entries.len() as u64));
                        } else {
                            clean.entries = b.entries.clone();
                        }
                        clean.selected = b.selected.min(clean.entries.len().saturating_sub(1));
                        clean.restore_selection =
                            browser_entries(b).get(b.selected).map(|e| e.path.clone());
                        clean
                    })
                    .collect();
                // The device's last sighting rides in its record (the hub ages it).
                let mut device = device.clone();
                device.observed_at = app.work[d]
                    .fetched
                    .max(app.seen.get(&device.id).copied().unwrap_or(0));
                DeviceCache {
                    device,
                    sessions: app.work[d]
                        .sessions
                        .iter()
                        .take(512)
                        .cloned()
                        .map(|mut s| {
                            s.activity = None;
                            s.idle_seconds = None;
                            s.agent_tasks.clear();
                            s
                        })
                        .collect(),
                    browsers,
                }
            })
            .take(128)
            .collect();
        Self {
            version: 1,
            devices,
        }
    }
    pub(super) fn restore(self, app: &mut App) {
        if self.version != 1 || self.devices.len() > 128 {
            return;
        }
        for cached in self.devices {
            let Some(d) = app
                .devices
                .iter()
                .position(|d| device_matches(d, &cached.device))
            else {
                continue;
            };
            if cached.sessions.len() <= 512 {
                // Outside terminals are bound to a process that may be gone: they
                // show again once the device lists them.
                app.work[d].sessions = cached.sessions;
                app.work[d].sessions.retain(|s| !is_discovered_external(s));
            }
            if cached.device.observed_at > 0 {
                app.seen
                    .insert(app.devices[d].id.clone(), cached.device.observed_at);
            }
            for mut b in cached.browsers.into_iter().take(24) {
                if b.entries.len() > PERSIST_ENTRIES {
                    continue;
                }
                b.device = d;
                b.marked.clear();
                b.loading = true;
                // Persisted identities are stale hints; mutations require a fresh listing.
                for entry in b.entries.iter_mut() {
                    entry.identity = None;
                }
                app.browser_cache.insert(
                    (d, b.path.clone(), browser_scope_key(b.container.as_ref())),
                    b,
                );
            }
        }
    }
}

/// Cache writes are coalesced and kept off the input/render thread.
pub(super) struct CacheWriter {
    tx: mpsc::SyncSender<NavigationCache>,
    worker: thread::JoinHandle<()>,
}
impl CacheWriter {
    pub(super) fn save(&self, snapshot: NavigationCache) {
        let _ = self.tx.try_send(snapshot);
    }
    pub(super) fn finish(self, snapshot: NavigationCache) {
        let _ = self.tx.send(snapshot);
        drop(self.tx);
        let _ = self.worker.join();
    }
}
pub(super) fn cache_writer() -> CacheWriter {
    let (tx, rx) = mpsc::sync_channel::<NavigationCache>(1);
    let worker = thread::spawn(move || {
        while let Ok(mut snapshot) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                snapshot = newer;
            }
            let _ = store::write_state("ui-navigation.json", &snapshot, 2 * 1024 * 1024);
        }
    });
    CacheWriter { tx, worker }
}

pub(super) fn navigation_read(op: &Operation) -> bool {
    match op {
        Operation::List { .. }
        | Operation::ListPage { .. }
        | Operation::Preview { .. }
        | Operation::PreviewImage { .. }
        | Operation::PreviewPage { .. } => true,
        Operation::ContainerFiles { operation, .. } => navigation_read(operation),
        _ => false,
    }
}

/// Replies already reject old navigation generations. Discard those reads before
/// they consume helper time, retaining mutation ordering and reply accounting.
pub(super) fn superseded_reads(tasks: &mut VecDeque<Task>, incoming: &Task) -> Vec<Task> {
    if incoming.generation == super::WARM_GENERATION {
        return Vec::new();
    }
    if incoming.hover {
        // A new hover outdates every queued hover prefetch of the same device.
        let (dropped, kept): (VecDeque<Task>, VecDeque<Task>) =
            std::mem::take(tasks).into_iter().partition(|t| {
                t.hover && t.device == incoming.device && t.generation != super::WARM_GENERATION
            });
        *tasks = kept;
        return dropped.into();
    }
    let preview = matches!(incoming.op, Operation::SessionPreview { .. });
    // Thumbnail captures (one per tile) neither replace nor are replaced by a poll.
    let thumb = |t: &Task| t.generation == super::session_preview::THUMB_GENERATION;
    if (!preview && !navigation_read(&incoming.op)) || thumb(incoming) {
        return Vec::new();
    }
    let mut discarded = Vec::new();
    let mut retained = VecDeque::new();
    while let Some(task) = tasks.pop_front() {
        let same_kind = if preview {
            matches!(task.op, Operation::SessionPreview { .. })
        } else {
            navigation_read(&task.op)
        };
        if task.generation < incoming.generation && same_kind && !thumb(&task) {
            discarded.push(task);
        } else {
            retained.push_back(task);
        }
    }
    *tasks = retained;
    discarded
}
