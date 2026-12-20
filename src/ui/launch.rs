//! Session launch flows: device/provider choice, permission prompts, shells and adoption.
use super::*;

/// A YOLO launch that may wait for a remote device's capabilities (`yolo_ready`).
#[derive(Clone)]
pub(super) struct PendingLaunch {
    pub(super) device: usize,
    pub(super) directory: String,
    pub(super) provider: String,
    pub(super) resume: bool,
    pub(super) pick: bool,
}
/// A launch waiting on its device's answer: when it was asked for, and the screen
/// (view, device) it was asked from.
pub(super) type Waiting = (PendingLaunch, Instant, (View, usize));

/// A folder listing the "start in" palette asked for while a path is typed.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum WhereListing {
    /// Asked for; no reply yet.
    Asked,
    /// The folder as the device names it (`launch_dir`'s spelling), its label, and its
    /// child folders as (name, path, label, hidden).
    Listed {
        path: String,
        label: String,
        folders: Vec<(String, String, String, bool)>,
    },
    /// The folder could not be listed (missing, not a folder, unreadable).
    Failed,
}
/// Child folders of one listing a typed path considers (its first page is bounded too).
const WHERE_FOLDERS: usize = 4000;
/// Folder rows a typed path shows at most.
const WHERE_ROWS: usize = 200;
/// Listings kept while the palette stays open.
const WHERE_LISTINGS: usize = 32;

/// A query that names a path (`~`, `/…`, `./…`, `../…`, or any `/`): the folder to list
/// (everything up to the last `/`, relative ones under `base`, `launch_dir`'s spelling)
/// and the fragment after it that filters its child folders.
pub(in crate::ui) fn where_path_query(query: &str, base: &str) -> Option<(String, String)> {
    let query = query.trim_start();
    if query == "~" {
        return Some(("~".into(), String::new()));
    }
    // (`~user` is not expanded.)
    if (query.starts_with('~') && !query.starts_with("~/")) || !query.contains('/') {
        return None;
    }
    let (head, fragment) = query.rsplit_once('/')?;
    let dir = if head.is_empty() {
        "/".to_owned()
    } else if head.starts_with('/') || head.starts_with('~') {
        head.to_owned()
    } else if base == "~" || base.starts_with("~/") {
        format!("{base}/{head}")
    } else {
        let base = crate::files::decode_path(base).ok()?;
        crate::files::encode_path(&base.join(head))
    };
    Some((dir, fragment.to_owned()))
}

/// A bare word where an agent starts (no `/`, not `~…`): the folders whose child
/// folders it may name, the launch folder first, then the home (`cx` finds `~/cx`).
pub(in crate::ui) fn where_word_dirs(query: &str, base: &str) -> Vec<String> {
    let query = query.trim();
    if query.is_empty() || query.contains('/') || query.starts_with('~') {
        return Vec::new();
    }
    let mut dirs = vec![base.to_owned()];
    if base != "~" {
        dirs.push("~".into());
    }
    dirs
}

impl App {
    /// Record sessions that ended on device `d` (newest first, at most 32 in all).
    pub(super) fn note_ended(&mut self, d: usize, gone: Vec<Session>) {
        let id = self.devices[d].id.clone();
        let now = transport::now();
        for s in gone {
            let key = workspaces::runtime_key(&s);
            self.ended
                .retain(|(x, e, _)| *x != id || workspaces::runtime_key(e) != key);
            self.ended.insert(0, (id.clone(), s, now));
        }
        self.ended.truncate(32);
    }
    /// What a device with nothing running offers besides new sessions (the launch
    /// panel, in slot order from `s`): the newest session that ended there, then recent
    /// folders (other ended sessions', pinned ones', the last Files folder; at most five).
    pub(super) fn launch_items(&self, d: usize) -> (Option<(&Session, u64)>, Vec<String>) {
        let id = &self.devices[d].id;
        let ended: Vec<(&Session, u64)> = self
            .ended
            .iter()
            .filter(|(x, s, _)| x == id && s.container.is_none())
            .map(|(_, s, at)| (s, *at))
            .collect();
        let resume = ended.first().copied();
        let pinned = self
            .pins
            .iter()
            .filter(|p| workspaces::device_matches(&self.devices[d], &p.device))
            .map(|p| &p.session)
            .filter(|s| s.container.is_none());
        let mut dirs: Vec<String> = Vec::new();
        let candidates = ended
            .iter()
            .map(|(s, _)| *s)
            .chain(pinned)
            .map(|s| s.directory.clone())
            .chain(self.file_locations.get(&d).cloned());
        for dir in candidates {
            let own = resume.is_some_and(|(s, _)| s.directory == dir);
            if !dir.is_empty() && !own && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs.truncate(5);
        (resume, dirs)
    }
    /// A launch panel key (`d g q ...` while nothing runs on `d`): resume the session
    /// that ended (the agent's latest conversation in its folder, or a shell there), or
    /// open the launch chooser in a recent folder. False when the key names nothing.
    pub(super) fn launch_item(&mut self, d: usize, c: char) -> bool {
        let Some(i) = self.slot_pool().iter().position(|k| *k == c) else {
            return false;
        };
        let (resume, dirs) = self.launch_items(d);
        let resume = resume.map(|(s, _)| (s.provider.clone(), s.directory.clone()));
        let skip = usize::from(resume.is_some());
        match (i, resume) {
            (0, Some((provider, dir))) => {
                let agent = crate::model::agent(&provider).is_some();
                let provider = if agent { provider.as_str() } else { "shell" };
                self.quick_launch(d, dir, provider, agent);
            }
            _ => match dirs.get(i.wrapping_sub(skip)) {
                Some(dir) => self.open_session_chooser(d, dir.clone()),
                None => return false,
            },
        }
        true
    }
    /// From the device's last Info, however old: the chooser never waits for a recheck
    /// (opening it starts one). A launch the device can no longer run says why there.
    pub(super) fn provider_choices(&self, device: usize) -> Vec<&'static str> {
        let mut choices = vec!["shell"];
        if let Some((available, _)) = self.providers.get(&device) {
            for agent in crate::model::AGENTS {
                if available.iter().any(|p| p == agent.id) {
                    choices.push(agent.id);
                }
            }
            if available.iter().any(|p| p == "containers-v1") {
                choices.push("container");
            }
        }
        choices
    }
    pub(super) fn host_session_choices(&self, device: usize) -> Vec<&'static menus::SessionChoice> {
        let available = self.provider_choices(device);
        menus::HOST
            .iter()
            .filter(|choice| available.contains(&choice.provider))
            .collect()
    }
    /// Attach to a tmux session, or move a terminal started outside CX into
    /// managed tmux first when the device has a verified relay.
    pub(super) fn adopt_external_session(&mut self, device: usize, session: Session) {
        let Some(origin) = session.origin.clone().filter(|_| session.external) else {
            self.check_session(device, session, false);
            return;
        };
        let Some(caps) = self
            .providers
            .get(&device)
            .filter(|(_, checked)| transport::now().saturating_sub(*checked) < 60)
            .map(|(caps, _)| caps.clone())
        else {
            self.pending_adoption = Some((self.devices[device].clone(), session, Instant::now()));
            self.check_providers(device);
            self.set_notice("Checking terminal availability… · Esc cancels".into());
            return;
        };
        self.pending_adoption = None;
        if caps.iter().any(|c| c == "adopt-reptyr-v1") {
            if origin.holder.is_none() {
                self.set_notice_as(
                    NoticeKind::Warning,
                    "This terminal's owner is not accessible, so it cannot be moved".into(),
                );
            } else if self.send(
                device,
                Operation::AdoptSession {
                    id: session.id.clone(),
                    origin,
                    boot_id: session.boot_id.clone(),
                },
            ) {
                // Async move with the animated loader. A local move that needs a
                // sudo password gets it through the persistent askpass broker
                // the event loop services, so the loop never blocks.
                self.creating = true;
                self.set_notice("Moving terminal into CX…".into());
            }
        } else if !outside_tmux(&session) {
            self.check_session(device, session, false);
        } else if caps.iter().any(|c| c == "adopt-session-v1") {
            match self.adoption_unavailable.get(&device) {
                // (Yama scope 3: no relay can help.)
                Some(why) if !why.contains("install") => {
                    self.set_notice_as(NoticeKind::Warning, format!("Cannot move: {why}"))
                }
                // Set the relay up from inside CX rather than asking the user to run a
                // CLI command; the move continues once it is installed.
                _ => self.pending_ptrace = Some((device, session)),
            }
        } else {
            self.set_notice_as(
                NoticeKind::Warning,
                "Update CX on this device to move terminals".into(),
            );
        }
    }
    pub(super) fn check_providers(&mut self, device: usize) {
        if !self.background_checks_enabled(device) {
            return;
        }
        if !self.provider_loading.contains(&device)
            && self
                .providers
                .get(&device)
                .is_none_or(|(_, checked)| transport::now().saturating_sub(*checked) >= 60)
            && self.send(device, Operation::Info)
        {
            self.provider_loading.insert(device);
        }
    }
    pub(super) fn device_choices(&self, purpose: ChooseDevice) -> Vec<Option<usize>> {
        let mut choices = Vec::new();
        if matches!(
            purpose,
            ChooseDevice::Work
                | ChooseDevice::Network
                | ChooseDevice::Containers
                | ChooseDevice::AddGateway
        ) {
            choices.push(None);
        }
        choices.extend(
            (0..self.devices.len())
                .filter(|d| {
                    self.device_matches(*d)
                        && (purpose != ChooseDevice::AddGateway
                            || self.devices[*d].target.is_some())
                })
                .map(Some),
        );
        choices
    }
    pub(super) fn session_shortcut(&mut self) {
        if self.creating {
            return;
        }
        self.launch_provider = None;
        if self.view == View::Containers {
            if let Some((d, c)) = self.selected_container() {
                if (c.devcontainer || c.allowed) && c.state == "running" {
                    self.open_container_chooser(d, c.scope());
                } else {
                    self.open_container_actions();
                }
            }
            return;
        }
        if self.view == View::Files {
            if let Some(b) = &self.browser {
                if let Some(scope) = &b.container {
                    let mut scope = scope.clone();
                    scope.folder = b.path.clone();
                    self.open_container_chooser(b.device, scope);
                    return;
                }
            }
        }
        if self.focus == Focus::Workspace && self.view == View::Work {
            if let Some((d, session)) = self.selected_session() {
                if let Some(scope) = session.container {
                    self.open_container_chooser(d, scope);
                    return;
                }
            }
        }
        // (Files' card is its folder's; a device's asks where its types start.)
        if self.view != View::Files {
            if let Some(d) = self.actual_device() {
                return self.open_device_card(d);
            }
        }
        if let Some((d, path)) = self.browser.as_ref().map(|b| (b.device, b.path.clone())) {
            self.open_session_chooser(d, path);
        } else {
            self.dialog = Some(Dialog::Device(ChooseDevice::SessionChooser));
            self.dialog_selected = 0;
        }
    }
    /// The New card (`Dialog::SessionChooser`) for `path` on `d`: every type the device
    /// starts, and the folder's running sessions.
    pub(super) fn open_session_chooser(&mut self, d: usize, path: String) {
        self.check_providers(d);
        self.dialog = Some(Dialog::SessionChooser(d, path));
        self.dialog_selected = 0;
        self.card_session = None;
        self.card_open = false;
    }
    /// A device's New card (its screen, the hub, Enter on an empty device): no folder is
    /// decided there, so a type asks where first (`card_launch`), the default
    /// (`launch_dir`) on top.
    pub(super) fn open_device_card(&mut self, d: usize) {
        self.open_session_chooser(d, self.launch_dir(d));
        self.card_open = true;
    }
    /// A device's `n`: its New card (`open_device_card`: the folder comes next). A
    /// selected container session scopes new work to its container's own chooser instead.
    pub(super) fn open_new_card(&mut self, d: usize) {
        if let Some(scope) = self
            .selected_session()
            .filter(|(sd, _)| *sd == d)
            .and_then(|(_, s)| s.container)
        {
            if !self.creating {
                self.open_container_chooser(d, scope);
            }
            return;
        }
        if !self.launch_blocked(d) {
            self.open_device_card(d);
        }
    }
    /// The New card's row: sessions running in its folder on `d` (on the host, cx's own
    /// and moved-in ones), in the device's tile order. A folder matches by the label it
    /// shows (`~/x` and its absolute spelling are one folder).
    pub(super) fn card_sessions(&self, d: usize, path: &str) -> Vec<Session> {
        let device = &self.devices[d];
        let local = device.target.is_none();
        let label = |dir: &str| -> Option<String> {
            let plain = if dir == "~" {
                dir.to_owned()
            } else {
                crate::files::decode_path(dir)
                    .ok()?
                    .to_string_lossy()
                    .into_owned()
            };
            (!plain.is_empty()).then(|| super::viewmodel::tilde(&plain, &device.account, local))
        };
        let Some(want) = label(path) else {
            return Vec::new();
        };
        self.slot_sessions(d)
            .into_iter()
            .filter(|s| {
                s.container.is_none()
                    && !super::is_discovered_external(s)
                    && label(&s.directory).as_deref() == Some(want.as_str())
            })
            .cloned()
            .collect()
    }
    /// Whether `provider` was launched on `d` before (its mode is remembered): the card
    /// asks for the mode only before the first launch.
    pub(super) fn mode_known(&self, d: usize, provider: &str) -> bool {
        let key = (self.devices[d].id.clone(), provider.to_string());
        store::launch_modes_known().is_ok_and(|k| k.contains(&key))
            || store::launch_yolo().is_ok_and(|y| y.contains(&key))
    }
    /// A letter (or Enter) on the New card: that type in the card's folder, at once, in
    /// the mode it was last started in there (the device keys' quick launch); Shift
    /// (`resume`) continues its last conversation there instead. A type never started
    /// on the device asks its mode once. Devcontainer opens the device's containers.
    /// A device's card (`card_open`) asks where first: its folder list (the card's
    /// default on top), then the same start there (`card_start`); Esc, the card again.
    pub(super) fn card_launch(&mut self, d: usize, path: String, provider: &str, resume: bool) {
        if !self.provider_choices(d).contains(&provider) {
            self.check_providers(d);
            let name = safe_label(&self.devices[d].name);
            self.set_notice_as(
                NoticeKind::Warning,
                if self.provider_loading.contains(&d) {
                    "Checking availability · choose again when ready".into()
                } else {
                    format!("{provider} is unavailable on {name} · install its runtime or update the helper")
                },
            );
            return;
        }
        if resume && crate::model::agent(provider).is_none() {
            self.set_notice(match provider {
                "shell" => "A shell has nothing to resume · s starts one".into(),
                _ => "Nothing to resume here".into(),
            });
            return;
        }
        if provider != "container" && self.launch_blocked(d) {
            return;
        }
        if self.card_open && provider != "container" {
            let kind = crate::model::agent(provider).map_or("shell", |a| a.id);
            self.open_where(d, kind, resume);
            if self.launch_where.is_some() {
                self.dialog = None;
                self.card_session = None;
                self.card_where = Some((d, path));
                self.card_then = true;
            }
            return;
        }
        self.dialog = None;
        self.card_session = None;
        self.card_start(d, path, provider, resume);
    }
    /// The New card's type starting in `path` (its folder, or the one its folder list
    /// chose): a shell at once, an agent in its remembered mode (asked once).
    pub(super) fn card_start(&mut self, d: usize, path: String, provider: &str, resume: bool) {
        match provider {
            "container" => {
                self.device = d + 1;
                self.open_containers();
            }
            "shell" => self.quick_launch(d, path, provider, false),
            _ if !self.mode_known(d, provider) => {
                self.ask_permissions(d, path, provider.to_string(), resume, false);
            }
            _ => self.quick_launch(d, path, provider, resume),
        }
    }
    /// The New card's keys. Its type letters start (`c x a o s`, `d`) and their capitals
    /// resume; arrows (and `h j k l`) move along a row, Up from the cards reaches the
    /// folder's sessions and Down comes back; Enter starts or attaches the selection
    /// (Shift+Enter resumes); Tab or `/` changes the folder. Esc (the shared dialog
    /// keys) closes it; nothing else does. False: not the card's key.
    pub(super) fn new_card_key(&mut self, key: KeyEvent, d: usize, path: String) -> bool {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        let sessions = self.card_sessions(d, &path);
        let choices: Vec<(char, &'static str)> = self
            .host_session_choices(d)
            .iter()
            .map(|c| (c.key, c.provider))
            .collect();
        let count = choices.len();
        let columns = self.card_columns.get().clamp(1, count.max(1));
        self.dialog_selected = self.dialog_selected.min(count.saturating_sub(1));
        self.card_session = self
            .card_session
            .filter(|_| !sessions.is_empty())
            .map(|i| i.min(sessions.len() - 1));
        let shift = key.modifiers.contains(KeyModifiers::SHIFT) || self.shift_held;
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('/') => self.card_folder(d, path),
            KeyCode::Up | KeyCode::Char('k') => {
                if self.card_session.is_none() {
                    if self.dialog_selected >= columns {
                        self.dialog_selected -= columns;
                    } else if !sessions.is_empty() {
                        self.card_session = Some(self.dialog_selected.min(sessions.len() - 1));
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.card_session.is_some() {
                    self.card_session = None;
                } else if self.dialog_selected + columns < count {
                    self.dialog_selected += columns;
                }
            }
            // Along the sessions' row (along the cards: the shared dialog keys, counts
            // and `gg` / `G` included).
            KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l')
                if self.card_session.is_some() =>
            {
                let back = matches!(key.code, KeyCode::Left | KeyCode::Char('h'));
                let i = self.card_session.unwrap_or(0);
                self.card_session = Some(if back {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(sessions.len() - 1)
                });
            }
            KeyCode::Home if self.card_session.is_some() => self.card_session = Some(0),
            KeyCode::End if self.card_session.is_some() => {
                self.card_session = Some(sessions.len() - 1)
            }
            KeyCode::Enter => match self.card_session {
                Some(i) => {
                    self.dialog = None;
                    self.card_session = None;
                    self.open_session(d, sessions[i].clone(), false);
                }
                None => {
                    if let Some((_, provider)) = choices.get(self.dialog_selected) {
                        self.card_launch(d, path, provider, shift);
                    }
                }
            },
            KeyCode::Char(c) if choices.iter().any(|(k, _)| *k == c.to_ascii_lowercase()) => {
                let lower = c.to_ascii_lowercase();
                if let Some(at) = choices.iter().position(|(k, _)| *k == lower) {
                    self.dialog_selected = at;
                    self.card_session = None;
                    let provider = choices[at].1;
                    self.card_launch(d, path, provider, c.is_ascii_uppercase());
                }
            }
            // A type this device does not start (yet): nothing, quietly.
            KeyCode::Char(c) if c.is_ascii_alphabetic() && !matches!(c, 'g' | 'G' | 'h' | 'l') => {}
            _ => return false,
        }
        true
    }
    /// Tab or `/` on the New card: the "start in" list picks its folder (the card's on
    /// top), then the card comes back there; Esc brings it back as it was.
    pub(super) fn card_folder(&mut self, d: usize, path: String) {
        self.dialog = None;
        self.open_palette("");
        // (No agent yet: no continue rows, no account, no picker.)
        self.launch_where = Some((d, "shell", true));
        self.card_where = Some((d, path));
        self.where_listings.clear();
        self.request_recent_folders(d);
    }
    /// Esc on a folder list the New card opened (Tab, or a device's card's type): the
    /// card again, as it was (a device's card still asks where next).
    pub(super) fn where_back_to_card(&mut self) {
        if let Some((d, path)) = self.card_where.take() {
            self.launch_where = None;
            self.card_then = false;
            let open = self.card_open;
            self.open_session_chooser(d, path);
            self.card_open = open;
        }
    }
    pub(super) fn choose_device(&mut self, purpose: ChooseDevice) {
        if self.device > 0 && purpose != ChooseDevice::Destination {
            self.chosen_device(self.device - 1, purpose);
        } else {
            self.dialog = Some(Dialog::Device(purpose));
            self.dialog_selected = self.actual_device().unwrap_or(0);
        }
    }
    pub(super) fn chosen_device(&mut self, d: usize, purpose: ChooseDevice) {
        let chooser = matches!(self.dialog.take(), Some(Dialog::Device(_)));
        match purpose {
            ChooseDevice::Work | ChooseDevice::Network => {
                self.device = d + 1;
                self.view = if purpose == ChooseDevice::Work {
                    View::Work
                } else {
                    View::Network
                };
                self.focus = Focus::Workspace;
                self.network_selected = 0;
                self.refresh();
            }
            ChooseDevice::AddGateway => {
                self.pending_add_via = self.devices[d]
                    .target
                    .as_ref()
                    .map(|_| self.devices[d].clone());
                self.network_add_target = None;
                self.input = Some(Input::Add);
                self.text.clear();
            }
            ChooseDevice::Containers => {
                self.device = d + 1;
                self.open_containers();
            }
            ChooseDevice::SessionChooser => self.open_device_card(d),
            ChooseDevice::New => {
                self.check_providers(d);
                self.work[d].loading = self.send(d, Operation::Sessions);
                if self.launch_provider.is_some() {
                    self.open_browser(d, "~".into());
                } else {
                    self.dialog_back = chooser
                        .then_some((Dialog::Device(ChooseDevice::New), self.dialog_selected));
                    self.dialog = Some(Dialog::Provider(d, None));
                    self.dialog_selected = 0;
                }
            }
            ChooseDevice::Files => {
                self.device = d + 1;
                self.open_host_browser(d, "~".into());
            }
            ChooseDevice::Destination => {
                self.device = d + 1;
                if !self.destination_active {
                    self.other_browser = self.browser.take();
                    self.destination_active = true;
                }
                if self
                    .providers
                    .get(&d)
                    .is_some_and(|(caps, _)| caps.iter().any(|v| v == "containers-v1"))
                    || self.containers.contains_key(&d)
                {
                    self.send(d, Operation::Containers);
                    self.containers_loading.insert(d);
                    self.dialog = Some(Dialog::DestinationScope(d, self.destination_containers(d)));
                    self.dialog_selected = 0;
                } else {
                    self.open_host_browser(d, self.destination_dir(d));
                }
            }
        }
    }
    /// Where a destination browser on `d` opens: the folder Files last showed there,
    /// else its home.
    pub(super) fn destination_dir(&self, d: usize) -> String {
        self.file_locations
            .get(&d)
            .cloned()
            .unwrap_or_else(|| "~".into())
    }
    pub(super) fn start_at(&mut self, d: usize, directory: String, provider: String) {
        if !self.provider_choices(d).contains(&provider.as_str()) {
            self.check_providers(d);
            self.set_notice_as(
                NoticeKind::Warning,
                "Launch profile unavailable or not yet checked on this device".into(),
            );
            return;
        }
        let rows = self.scoped_sessions(d, &directory, None, &provider);
        if !rows.is_empty() || container_agents::has_history(None, &provider) {
            self.dialog = Some(Dialog::SessionPicker(d, directory, None, provider, rows));
            self.dialog_selected = 0;
            self.refresh_sessions_on(d);
        } else {
            self.create_at(d, directory, provider);
        }
    }
    pub(super) fn create_at(&mut self, d: usize, directory: String, provider: String) {
        if provider != "shell" {
            self.ask_permissions(d, directory, provider, false, false);
            return;
        }
        self.create_permission_session(d, directory, provider, false, false, false);
    }
    /// Where `c x s` start on device `d`: on this device the folder cx was started in,
    /// elsewhere the last folder Files showed there, else the device's home.
    pub(super) fn launch_dir(&self, d: usize) -> String {
        self.here
            .clone()
            .filter(|_| self.devices[d].target.is_none())
            .or_else(|| self.file_locations.get(&d).cloned())
            .unwrap_or_else(|| "~".into())
    }
    /// `c x a o s` (`C X A O` resume) on a device: the palette asks where first, listing
    /// that device's folders (`where_folders`); its first row is where the keys used to
    /// start, so `c ⏎` is the old launch. (`agent` is `shell` for a shell.)
    pub(super) fn open_where(&mut self, d: usize, agent: &'static str, resume: bool) {
        if self.launch_blocked(d) || self.agent_missing(d, agent) {
            return;
        }
        self.open_palette("");
        self.launch_where = Some((d, agent, resume));
        // (Typed paths list afresh each time the palette asks.)
        self.where_listings.clear();
        self.request_recent_folders(d);
        self.request_agent_history(d, agent);
    }
    /// Ask a device when its listed folders last had a conversation of `agent` (for the
    /// folder list's continue rows), at most once every 20 s, when its helper can.
    pub(super) fn request_agent_history(&mut self, d: usize, agent: &'static str) {
        let supported = self
            .providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == "agent-history-v1"));
        let key = (d, agent);
        let asked = self.agent_history.get(&key).map_or(0, |(_, at)| *at);
        let now = transport::now();
        if !supported || agent != crate::model::CLAUDE.id || now.saturating_sub(asked) < 20 {
            return;
        }
        let dirs: Vec<String> = self
            .where_folders(d)
            .into_iter()
            .map(|(dir, _, _)| dir)
            .take(128)
            .collect();
        let op = Operation::AgentHistory {
            provider: agent.into(),
            dirs,
        };
        if self.send(d, op) {
            let dates = self
                .agent_history
                .remove(&key)
                .map(|(v, _)| v)
                .unwrap_or_default();
            self.agent_history.insert(key, (dates, now));
        }
    }
    /// When `dir` on `d` last had a conversation of `agent`, as far as cx knows: the
    /// device's history dates (`AgentHistory`) or a session of it cx saw end there.
    pub(super) fn last_conversation(&self, d: usize, agent: &str, dir: &str) -> Option<u64> {
        let id = &self.devices[d].id;
        let dated = crate::model::agent(agent)
            .and_then(|a| self.agent_history.get(&(d, a.id)))
            .and_then(|(dates, _)| dates.get(dir).copied());
        let ended = self
            .ended
            .iter()
            .filter(|(x, s, _)| {
                x == id && s.container.is_none() && s.provider == agent && s.directory == dir
            })
            .map(|(_, _, at)| *at)
            .max();
        dated.max(ended)
    }
    /// The Claude account a launch in `dir` on `d` uses (`store::resolve_launch_account`
    /// over the accounts the device last reported). None: its plain `claude`.
    pub(super) fn launch_account(&self, d: usize, dir: &str) -> Option<String> {
        let (accounts, default) = self.claude_accounts.get(&d)?;
        store::resolve_launch_account(
            &self.devices[d].id,
            dir,
            self.devices[d].target.is_none(),
            accounts,
            default.as_deref(),
        )
    }
    /// Ctrl+A while the folder list asks where Claude starts: the selected folder's next
    /// account (plain, then each design account), remembered for that folder.
    pub(super) fn where_cycle_account(&mut self) {
        let Some((d, agent, _)) = self.launch_where else {
            return;
        };
        let name = safe_label(&self.devices[d].name);
        if agent != crate::model::CLAUDE.id {
            self.set_notice("Accounts apply to Claude only".into());
            return;
        }
        let accounts = match self.claude_accounts.get(&d) {
            Some((a, _)) if !a.is_empty() => a.clone(),
            _ => {
                self.set_notice(format!(
                    "No Claude design accounts on {name} · log one in there with cdesign"
                ));
                return;
            }
        };
        let Some(dir) = self.where_selected_dir() else {
            return;
        };
        let current = self.launch_account(d, &dir);
        let mut choices: Vec<Option<String>> = vec![None];
        choices.extend(accounts.into_iter().map(Some));
        let at = choices.iter().position(|c| *c == current).unwrap_or(0);
        let next = choices[(at + 1) % choices.len()].clone();
        match store::set_launch_account(&self.devices[d].id, &dir, next.as_deref()) {
            Ok(()) => self.set_notice(match &next {
                Some(a) => format!("Claude here starts as {a} (claude.ai) · Ctrl+A changes"),
                None => {
                    "Claude here starts with this device's default login · Ctrl+A changes".into()
                }
            }),
            Err(e) => {
                let e = safe_text(&format!("{e:#}"));
                self.set_notice_as(NoticeKind::Warning, format!("Account not remembered: {e}"));
            }
        }
    }
    /// The folder of the folder list's selected row (a folder or its continue row).
    fn where_selected_dir(&self) -> Option<String> {
        match self
            .palette_view()
            .into_iter()
            .nth(self.palette_selected)?
            .target
        {
            super::actions::PaletteTarget::Launch(_, dir)
            | super::actions::PaletteTarget::LaunchResume(_, dir) => Some(dir),
            _ => None,
        }
    }
    /// Ctrl+R while the folder list asks where: the agent's own picker of past
    /// conversations in the selected folder (agy and opencode say where theirs is).
    pub(super) fn where_pick(&mut self) {
        let Some((d, agent, _)) = self
            .launch_where
            .filter(|(_, agent, _)| crate::model::agent(agent).is_some())
            .filter(|_| self.card_where.is_none() || self.card_then)
        else {
            return;
        };
        let Some(dir) = self.where_selected_dir() else {
            return;
        };
        if let Some(hint) = crate::model::agent(agent)
            .filter(|a| a.resume_pick.is_none())
            .and_then(|a| a.pick_hint)
        {
            self.set_notice(hint.into());
            return;
        }
        self.launch_where = None;
        self.card_where = None;
        self.card_then = false;
        self.input = None;
        self.text.clear();
        self.quick_launch_with(d, dir, agent, true, true);
    }
    /// Ask a device for its zoxide folders, at most once a minute, when its helper can.
    fn request_recent_folders(&mut self, d: usize) {
        let supported = self
            .providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == "recent-folders-v1"));
        let asked = self.recent_folders.get(&d).map_or(0, |(_, at)| *at);
        let now = transport::now();
        if supported && now.saturating_sub(asked) >= 60 && self.send(d, Operation::RecentFolders) {
            let dirs = self
                .recent_folders
                .remove(&d)
                .map(|(v, _)| v)
                .unwrap_or_default();
            self.recent_folders.insert(d, (dirs, now));
        }
    }
    /// Where an agent can start on `d`, in order: where its keys start (the folder cx
    /// was started in, on this device), folders of its running sessions, cx's recent
    /// ones (ended and pinned sessions', Files'), then its zoxide folders. Each as
    /// (folder as `launch_dir` spells it, label, why it is listed); one row per folder.
    pub(super) fn where_folders(&self, d: usize) -> Vec<(String, String, &'static str)> {
        let device = &self.devices[d];
        let local = device.target.is_none();
        let mut out: Vec<(String, String, &'static str)> = Vec::new();
        let mut add = |dir: String, why: &'static str| {
            let plain = if dir == "~" {
                dir.clone()
            } else {
                match crate::files::decode_path(&dir) {
                    Ok(p) => p.to_string_lossy().into_owned(),
                    Err(_) => return,
                }
            };
            // (The home is `~` however it was spelled.)
            let label = safe_label(&super::viewmodel::tilde(&plain, &device.account, local));
            if plain.is_empty() || out.iter().any(|(_, l, _)| *l == label) {
                return;
            }
            out.push((dir, label, why));
        };
        let start = if local && self.here.is_some() {
            "where cx started"
        } else {
            "default"
        };
        add(self.launch_dir(d), start);
        for s in &self.work[d].sessions {
            if s.container.is_none() && !s.directory.is_empty() && !super::is_discovered_external(s)
            {
                add(s.directory.clone(), "running");
            }
        }
        for dir in self.launch_items(d).1 {
            add(dir, "recent");
        }
        if let Some((dirs, _)) = self.recent_folders.get(&d) {
            for p in dirs {
                add(crate::files::encode_path(std::path::Path::new(p)), "");
            }
        }
        out
    }
    /// Tab while the palette asks where: browse the selected folder in Files instead.
    pub(super) fn where_browse(&mut self) {
        let Some(
            super::actions::PaletteTarget::Launch(d, dir)
            | super::actions::PaletteTarget::LaunchResume(d, dir),
        ) = self
            .palette_view()
            .into_iter()
            .nth(self.palette_selected)
            .map(|i| i.target)
        else {
            return;
        };
        self.launch_where = None;
        self.card_where = None;
        self.card_then = false;
        self.input = None;
        self.text.clear();
        self.open_host_browser(d, dir);
        self.focus = Focus::Workspace;
    }
    /// Enter on an ended pin in Ctrl+P: back to its place. Its agent (a shell for
    /// anything else) starts fresh in its folder on its device by the quick launch, never
    /// resumed by recency. Still running: it attaches. Not confirmed ended (an old or
    /// failed listing): the attach check decides, as a tile's Enter does. In a
    /// container: the saved-work dialog (a container is never retargeted by name). An
    /// unknown folder starts nothing.
    pub(super) fn relaunch_pin(&mut self, d: usize, key: &str) {
        let Some(s) = self
            .pins
            .iter()
            .find(|p| {
                workspaces::device_matches(&p.device, &self.devices[d])
                    && workspaces::runtime_key(&p.session) == key
            })
            .map(|p| p.session.clone())
        else {
            return;
        };
        if !self.pin_ended(d, &s) {
            self.open_device(d);
            self.reconcile_session_selection(Some((d, key.to_string())));
            return self.open_session(d, s, false);
        }
        if s.directory.is_empty() {
            self.open_device(d);
            return self.set_notice("Its folder was never known · nothing started".into());
        }
        if s.container.is_some() {
            self.open_device(d);
            self.dialog = Some(Dialog::PinnedEnded(d, s));
            self.dialog_selected = 0;
            return;
        }
        let provider = if crate::model::agent(&s.provider).is_some() {
            s.provider.as_str()
        } else {
            "shell"
        };
        self.open_device(d);
        self.quick_launch(d, s.directory.clone(), provider, false);
    }
    /// The folder a typed path names and the fragment after it (`where_path_query`),
    /// while the palette asks where on device `d`.
    pub(super) fn where_path(&self) -> Option<(usize, String, String)> {
        let (d, _, _) = self.launch_where?;
        let (dir, fragment) = where_path_query(&self.text, &self.launch_dir(d))?;
        Some((d, dir, fragment))
    }
    /// A bare word typed where an agent starts on device `d`: the folders it may name a
    /// child of (`where_word_dirs`) and the word.
    pub(super) fn where_word(&self) -> Option<(usize, Vec<String>, String)> {
        let (d, _, _) = self.launch_where?;
        let dirs = where_word_dirs(&self.text, &self.launch_dir(d));
        (!dirs.is_empty()).then(|| (d, dirs, self.text.trim().to_owned()))
    }
    /// After the query changed: ask the device for the folder a typed path names (or,
    /// for a bare word, the launch folder and the home), once per folder while the
    /// palette is open (a warm read: never blocks, never notifies).
    pub(super) fn where_request_listing(&mut self) {
        let (d, dirs) = match (self.where_path(), self.where_word()) {
            (Some((d, dir, _)), _) => (d, vec![dir]),
            (None, Some((d, dirs, _))) => (d, dirs),
            (None, None) => return,
        };
        for dir in dirs {
            let key = (d, dir);
            if self.where_listings.contains_key(&key) {
                continue;
            }
            if self.where_listings.len() >= WHERE_LISTINGS {
                self.where_listings.retain(|_, l| *l == WhereListing::Asked);
            }
            let path = key.1.clone();
            if self.send_warm(d, Operation::List { path }, false) {
                self.where_listings.insert(key, WhereListing::Asked);
            }
        }
    }
    /// A listing reply (`Operation::List` of `asked`): the typed path's folders, when it
    /// is still the folder the query names; a reply for another folder is dropped (and
    /// asked again if the query comes back to it).
    pub(super) fn where_listed(&mut self, d: usize, asked: &str, result: &Result<Value>) {
        let key = (d, asked.to_owned());
        if self.where_listings.get(&key) != Some(&WhereListing::Asked) {
            return;
        }
        let current = self
            .where_path()
            .is_some_and(|(at, dir, _)| at == d && dir == asked)
            || self
                .where_word()
                .is_some_and(|(at, dirs, _)| at == d && dirs.iter().any(|x| x == asked));
        let listing = match result {
            _ if !current => None,
            Ok(value) => value["entries"].as_array().map(|entries| {
                let device = &self.devices[d];
                let local = device.target.is_none();
                let label = |path: &str| {
                    let plain = crate::files::decode_path(path)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    safe_label(&super::viewmodel::tilde(&plain, &device.account, local))
                };
                let path = value["path"].as_str().unwrap_or(asked).to_owned();
                let folders = entries
                    .iter()
                    .take(WHERE_FOLDERS)
                    .filter(|e| {
                        e["kind"] == "directory"
                            || (e["kind"] == "symlink" && e["target_kind"] == "directory")
                    })
                    .filter_map(|e| {
                        let name = e["name"].as_str()?;
                        let path = e["path"].as_str()?;
                        Some((
                            safe_label(name),
                            path.to_owned(),
                            label(path),
                            name.starts_with('.'),
                        ))
                    })
                    .collect();
                WhereListing::Listed {
                    label: label(&path),
                    path,
                    folders,
                }
            }),
            Err(_) => Some(WhereListing::Failed),
        };
        match listing {
            Some(l) => self.where_listings.insert(key, l),
            None => self.where_listings.remove(&key),
        };
    }
    /// The palette rows while a typed path names a folder: its child folders matching
    /// the fragment (dot-folders after the others, first for a `.` fragment), the folder itself (first when
    /// nothing follows the last `/`), then the usual folders that match the whole query.
    /// None when the query is no path.
    pub(super) fn where_path_rows(&self) -> Option<Vec<super::actions::PaletteItem>> {
        let Some((d, dir, fragment)) = self.where_path() else {
            return self.where_word_rows();
        };
        let item = |dir: &str, label: String, detail: &str| super::actions::PaletteItem {
            section: "Start in",
            id: format!("where:{}:{dir}", self.devices[d].id),
            label,
            detail: detail.into(),
            key: "Enter".into(),
            target: super::actions::PaletteTarget::Launch(d, dir.to_owned()),
        };
        let mut rows = Vec::new();
        let listing = self.where_listings.get(&(d, dir.clone()));
        if let Some(WhereListing::Listed {
            path,
            label,
            folders,
        }) = listing
        {
            // Dot-folders are listed too, after the others unless a `.` asks for them.
            let dots = fragment.starts_with('.');
            let mut matched: Vec<_> = folders
                .iter()
                .enumerate()
                .filter_map(|(i, f)| Some((f.3 && !dots, fuzzy_score(&fragment, &f.0)?, i, f)))
                .collect();
            matched.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
            rows.extend(
                matched
                    .into_iter()
                    .take(WHERE_ROWS)
                    .map(|(_, _, _, f)| item(&f.1, f.2.clone(), "")),
            );
            let here = item(path, label.clone(), "this folder");
            if fragment.is_empty() {
                rows.insert(0, here);
            } else {
                rows.push(here);
            }
        } else if fragment.is_empty() && listing == Some(&WhereListing::Asked) {
            // (Its listing is on the way: the folder as typed is already a place to
            // start, so Tab then ⏎ never waits on the reply.)
            let typed = self.text.trim().trim_end_matches('/');
            rows.push(item(
                &dir,
                safe_label(if typed.is_empty() { "/" } else { typed }),
                "this folder",
            ));
        }
        let query = self.text.trim();
        let mut others: Vec<_> = self
            .where_folders(d)
            .into_iter()
            .enumerate()
            .filter(|(_, (_, label, _))| !rows.iter().any(|r| r.label == *label))
            .filter_map(|(i, (dir, label, why))| {
                Some((fuzzy_score(query, &label)?, i, item(&dir, label, why)))
            })
            .collect();
        others.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        rows.extend(others.into_iter().map(|(_, _, i)| i));
        Some(rows)
    }
    /// The palette rows while a bare word is typed where an agent starts: child folders
    /// of the launch folder and the home whose name starts with the word (an exact name
    /// first, the launch folder's before the home's), then the usual folders matching
    /// it, then other child folders it fuzzily matches. None when the query is no word.
    fn where_word_rows(&self) -> Option<Vec<super::actions::PaletteItem>> {
        let (d, dirs, word) = self.where_word()?;
        let item = |dir: &str, label: String, detail: &'static str| super::actions::PaletteItem {
            section: "Start in",
            id: format!("where:{}:{dir}", self.devices[d].id),
            label,
            detail: detail.into(),
            key: "Enter".into(),
            target: super::actions::PaletteTarget::Launch(d, dir.to_owned()),
        };
        let lower = word.to_lowercase();
        let dots = word.starts_with('.');
        // (exact, which folder, score, order, path, label)
        let mut strong = Vec::new();
        let mut weak = Vec::new();
        let mut seen = BTreeSet::new();
        for (at, dir) in dirs.iter().enumerate() {
            let Some(WhereListing::Listed { folders, .. }) =
                self.where_listings.get(&(d, dir.clone()))
            else {
                continue;
            };
            for (i, f) in folders.iter().enumerate() {
                let Some(score) = fuzzy_score(&word, &f.0) else {
                    continue;
                };
                if !seen.insert(f.1.clone()) {
                    continue;
                }
                let name = f.0.to_lowercase();
                // Dot-folders after the others unless a `.` asks for them.
                let row = (
                    f.3 && !dots,
                    name != lower,
                    at,
                    -score,
                    i,
                    f.1.clone(),
                    f.2.clone(),
                );
                if name.starts_with(&lower) {
                    strong.push(row);
                } else {
                    weak.push(row);
                }
            }
        }
        strong.sort();
        weak.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.3.cmp(&b.3))
                .then(a.2.cmp(&b.2))
                .then(a.4.cmp(&b.4))
        });
        let mut rows: Vec<_> = strong
            .into_iter()
            .take(WHERE_ROWS)
            .map(|r| item(&r.5, r.6, ""))
            .collect();
        let mut others: Vec<_> = self
            .where_folders(d)
            .into_iter()
            .enumerate()
            .filter(|(_, (_, label, _))| !rows.iter().any(|r| r.label == *label))
            .filter_map(|(i, (dir, label, why))| {
                Some((fuzzy_score(&word, &label)?, i, item(&dir, label, why)))
            })
            .collect();
        others.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        rows.extend(others.into_iter().map(|(_, _, i)| i));
        rows.extend(
            weak.into_iter()
                .filter(|r| !rows.iter().any(|x| x.label == r.6))
                .take(WHERE_ROWS)
                .map(|r| item(&r.5, r.6, ""))
                .collect::<Vec<_>>(),
        );
        Some(rows)
    }
    /// Tab while a path is typed, or Right at the query's end: the query becomes the
    /// selected folder and a `/`, so its child folders list next (a shell's completion).
    pub(super) fn where_complete(&mut self) {
        let Some(item) = self.palette_view().into_iter().nth(self.palette_selected) else {
            return;
        };
        let super::actions::PaletteTarget::Launch(d, dir) = item.target else {
            return;
        };
        // A child of the typed folder keeps the query's spelling; any other folder is
        // spelled as its row shows it.
        let typed = self.where_path().and_then(|(at, asked, _)| {
            let Some(WhereListing::Listed { path, folders, .. }) =
                self.where_listings.get(&(at, asked))
            else {
                return None;
            };
            let head = &self.text[..self.text.rfind('/')? + 1];
            if *path == dir {
                return Some(head.to_owned());
            }
            folders
                .iter()
                .find(|f| f.1 == dir)
                .map(|f| format!("{head}{}/", f.0))
        });
        let text = typed.unwrap_or_else(|| {
            if dir == "~" {
                return "~/".into();
            }
            let device = &self.devices[d];
            let plain = crate::files::decode_path(&dir)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let t = super::viewmodel::tilde(&plain, &device.account, device.target.is_none());
            format!("{}/", t.trim_end_matches('/'))
        });
        self.text = text;
        self.rename_cursor = self.text.len();
        self.palette_selected = 0;
        self.where_request_listing();
    }
    /// The one quick launch (the hub's and a device's `c x s C X`, Files' `!` keys, the
    /// launch panel's resume): `provider` in `directory` on `d`, resumed or new, in the
    /// mode it was last started in on that device, attached once it starts. No dialog.
    pub(super) fn quick_launch(
        &mut self,
        d: usize,
        directory: String,
        provider: &str,
        resume: bool,
    ) {
        self.quick_launch_with(d, directory, provider, resume, false);
    }
    /// `quick_launch`, optionally through the agent's own picker (`pick`, with `resume`).
    pub(super) fn quick_launch_with(
        &mut self,
        d: usize,
        directory: String,
        provider: &str,
        resume: bool,
        pick: bool,
    ) {
        if self.launch_blocked(d) || self.agent_missing(d, provider) {
            return;
        }
        let yolo = provider != "shell" && self.last_yolo(d, provider);
        let then = PendingLaunch {
            device: d,
            directory,
            provider: provider.into(),
            resume,
            pick,
        };
        if yolo && !self.yolo_ready(then.clone()) {
            return;
        }
        self.launch_provider = None;
        self.create_permission_session(d, then.directory, then.provider, yolo, resume, pick);
    }
    /// The device's Info from the last minute says the agent is missing: nothing starts
    /// (it would only fail in its pane) and a notice says so. Older or no Info: the
    /// device decides.
    fn agent_missing(&mut self, d: usize, provider: &str) -> bool {
        let missing = crate::model::agent(provider).is_some()
            && self.providers.get(&d).is_some_and(|(caps, checked)| {
                transport::now().saturating_sub(*checked) < 60
                    && !caps.iter().any(|c| c == provider)
            });
        if missing {
            let name = safe_text(&self.devices[d].name);
            self.set_notice(format!("{provider} isn't installed on {name}"));
        }
        missing
    }
    /// Nothing starts while a session is being created, or on a device that failed; a
    /// notice says which. True when blocked.
    pub(super) fn launch_blocked(&mut self, d: usize) -> bool {
        if self.creating {
            self.set_notice("A session is already starting…".into());
        } else if let Some(e) = &self.work[d].error {
            let e = safe_text(e);
            self.set_notice_as(NoticeKind::Warning, format!("Not started: {e}"));
        } else {
            return false;
        }
        true
    }
    /// Default / YOLO for an agent launch, the last mode used for it there preselected.
    pub(super) fn ask_permissions(
        &mut self,
        d: usize,
        directory: String,
        provider: String,
        resume: bool,
        pick: bool,
    ) {
        self.dialog_selected = usize::from(self.last_yolo(d, &provider));
        self.dialog = Some(Dialog::Permissions(d, directory, provider, resume, pick));
    }
    /// Whether the last launch of `provider` on device `d` was YOLO. Read from the
    /// shared state each time, so another viewer's (or the CLI's) choice counts.
    pub(super) fn last_yolo(&self, d: usize, provider: &str) -> bool {
        store::launch_yolo()
            .unwrap_or_default()
            .contains(&(self.devices[d].id.clone(), provider.to_string()))
    }
    /// YOLO on a remote device needs a helper that knows it. True when it is known to.
    /// Otherwise a notice: the helper is old, or (its capabilities are stale or unread)
    /// cx asks the device and starts `then` once it answers (`resume_pending_launch`).
    pub(super) fn yolo_ready(&mut self, then: PendingLaunch) -> bool {
        let d = then.device;
        if self.devices[d].target.is_none() {
            return true;
        }
        match self
            .providers
            .get(&d)
            .filter(|(_, checked)| transport::now().saturating_sub(*checked) < 60)
        {
            Some((caps, _)) if caps.iter().any(|c| c == "session-yolo-v1") => return true,
            Some(_) => self.set_notice_as(
                NoticeKind::Warning,
                "YOLO needs an updated execution helper · update this device, then retry".into(),
            ),
            None => {
                self.check_providers(d);
                if self.provider_loading.contains(&d) {
                    let name = safe_label(&self.devices[d].name);
                    let waiting = (then, Instant::now(), (self.view, self.device));
                    let dropped = match self.pending_launch.replace(waiting) {
                        Some(_) => " · the earlier waiting launch is dropped",
                        None => "",
                    };
                    self.set_notice(format!(
                        "Checking {name} for YOLO · starts when it answers{dropped}"
                    ));
                } else {
                    self.set_notice_as(
                        NoticeKind::Warning,
                        "Not started: device unavailable".into(),
                    );
                }
            }
        }
        false
    }
    /// The device's capabilities arrived (`ok`) or failed: start the launch waiting on
    /// them, unless the user has since moved on (another device's screen, Files, an
    /// attached session) or it waited too long; a dropped launch always says so.
    pub(super) fn resume_pending_launch(&mut self, d: usize, ok: bool) {
        let Some((p, asked, at)) = self.pending_launch.take_if(|w| w.0.device == d) else {
            return;
        };
        let name = safe_label(&self.devices[d].name);
        if !ok || asked.elapsed() > Duration::from_secs(12) {
            self.set_notice_as(
                NoticeKind::Warning,
                format!("Not started: {name} did not answer"),
            );
        } else if at != (self.view, self.device) {
            self.set_notice_as(
                NoticeKind::Warning,
                format!("Not started on {name}: you moved on · press again"),
            );
        } else if self.creating {
            self.set_notice_as(
                NoticeKind::Warning,
                "Not started: another session was starting · press again".into(),
            );
        } else if self.yolo_ready(p.clone()) {
            self.create_permission_session(d, p.directory, p.provider, true, p.resume, p.pick);
        }
    }
    pub(super) fn create_permission_session(
        &mut self,
        d: usize,
        directory: String,
        provider: String,
        yolo: bool,
        resume: bool,
        pick: bool,
    ) {
        if crate::model::agent(&provider).is_some() {
            if let Err(e) = store::set_launch_yolo(&self.devices[d].id, &provider, yolo) {
                let e = safe_text(&format!("{e:#}"));
                self.set_notice_as(NoticeKind::Warning, format!("Mode not remembered: {e}"));
            }
        }
        let key = unique_key();
        // Execution helper generates the label after resolving the directory.
        let name = String::new();
        // Claude's account for this folder (remembered, or a design site's default). It
        // comes only from an Info that listed `claude-accounts-v1`, so an older helper is
        // never sent one it would ignore.
        let claude_account = (provider == crate::model::CLAUDE.id)
            .then(|| self.launch_account(d, &directory))
            .flatten();
        let spec = CreateSession {
            key: key.clone(),
            directory,
            provider: provider.clone(),
            name,
            resume,
            resume_pick: pick,
            claude_account: claude_account.clone(),
            model: None,
            effort: None,
            resume_id: None,
        };
        self.creating = self.send(
            d,
            if yolo {
                Operation::CreateYolo(spec)
            } else {
                Operation::Create(spec)
            },
        );
        self.set_notice_as(
            NoticeKind::Warning,
            if self.creating {
                match &claude_account {
                    Some(a) => format!(
                        "Creating {provider} as {a} on {}…",
                        identity(&self.devices[d])
                    ),
                    None => format!("Creating {provider} on {}…", identity(&self.devices[d])),
                }
            } else {
                "Request queue busy · retry shortly".into()
            },
        );
    }
}
