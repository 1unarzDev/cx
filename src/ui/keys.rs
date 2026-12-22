//! Key and mouse dispatch for the workspace: focus movement, panel keys and preview mouse.
use super::*;

impl App {
    /// Route a key to the open command panel: Esc closes it, Ctrl+O expands it
    /// full-screen, everything else is delivered to the running command.
    pub(super) fn command_panel_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Esc {
            if let Some(panel) = self.command_panel.take() {
                self.send(panel.device, Operation::PaneClose { id: panel.id });
            }
            return;
        }
        if ctrl && key.code == KeyCode::Char('o') {
            if let Some(panel) = self.command_panel.as_ref() {
                if panel.alive {
                    self.pending_panel_expand = Some((panel.device, command_panel_session(panel)));
                }
            }
            return;
        }
        let alive = self.command_panel.as_ref().is_some_and(|p| p.alive);
        if !alive {
            // A finished command only accepts closing or expanding to scroll.
            return;
        }
        if let Some(bytes) = encode_key(key) {
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let (id, device) = self
                .command_panel
                .as_ref()
                .map(|p| (p.id.clone(), p.device))
                .unwrap();
            self.send(device, Operation::PaneInput { id, hex });
        }
    }
    pub(super) fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        // A key never waits for the expand or shrink, or a stopped tile's fade: it ends
        // them.
        self.expand = None;
        self.finish_leave();
        self.awaiting_follow = None;
        self.following = None;
        self.handing = None;
        // Ctrl+L: the whole screen again, as a shell does (a garbled frame over a
        // lossy link); a focused terminal or secret entry keeps it.
        if key.code == KeyCode::Char('l')
            && key.modifiers == KeyModifiers::CONTROL
            && !self.pane_focused()
            && !self.secret_entry_open()
        {
            self.repaint = true;
            return;
        }
        // Any key brings the selected tile back into sight on the next frame (after the
        // wheel scrolled it away, or a move and its way back between two frames).
        let mut sc = self.tile_scroll.get();
        sc.seen = 0;
        self.tile_scroll.set(sc);
        if key.code != KeyCode::Enter {
            self.pending_adoption = None;
        }
        if self.pane_focused() {
            self.session_pane_key(key);
            return;
        }
        // A command panel captures input (including Ctrl+C) while it is open.
        if self.command_panel.is_some() {
            self.command_panel_key(key);
            return;
        }
        if self.attach_check.take().is_some() || self.pending_attach.take().is_some() {
            self.pending_attach = None;
            self.set_notice("Attachment cancelled".into());
            if key.code == KeyCode::Esc {
                return;
            }
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            // Over the History panel, Ctrl+C closes it (as Esc does), never cx.
            if self.history.is_some() {
                self.history = None;
                return;
            }
            if self.restores.open {
                self.close_restores();
                return;
            }
            // In Files, yazi's Ctrl+C closes the tab (and Files on the last one).
            if self.yazi_active() && self.context_menu.is_none() && !self.help {
                self.yazi_key(key);
                return;
            }
            self.request_quit();
            return;
        }
        self.press = None;
        if self.context_menu.is_some() {
            self.context_menu_key(key);
            return;
        }
        if self.help {
            if let Some(motion) = self.navigation.read(key, 8, false) {
                navigation::Scroll {
                    offset: &mut self.help_scroll,
                    max: 80,
                }
                .apply(motion);
                return;
            }
            if matches!(key.code, KeyCode::Esc | KeyCode::F(1) | KeyCode::Char('?')) {
                self.help = false;
            }
            return;
        }
        // The History panel owns every key while open (Esc and Ctrl+R leave).
        if self.history.is_some() {
            self.history_key(key);
            return;
        }
        if self.restores.open {
            self.restores_key(key);
            return;
        }
        if let Some(dialog) = self.dialog.clone().filter(|_| self.input.is_none()) {
            if matches!(key.code, KeyCode::Char('?') | KeyCode::F(1)) {
                self.help = true;
                return;
            }
            self.dialog_key(key, dialog);
            return;
        }
        // Ctrl+R opens History from a text field too (the field stays as it was), except
        // where the launch palette's place picker uses it.
        if key.code == KeyCode::Char('r')
            && key.modifiers == KeyModifiers::CONTROL
            && self.input.is_some()
            && !(self.input == Some(Input::Palette) && self.launch_where.is_some())
        {
            self.open_history();
            return;
        }
        // Input fields own every printable key, including navigation shortcuts.
        if let Some(mode) = self.input {
            self.input_key(key, mode);
            return;
        }
        if self.yazi_active() && self.yazi_key(key) {
            self.navigation.reset();
            return;
        }
        if self.screen_key(key) {
            self.navigation.reset();
            return;
        }
        match keymap::resolve(self, &key) {
            Some(cmd) if cmd != keymap::Cmd::Motion => {
                self.run_cmd(cmd);
                self.navigation.reset();
            }
            resolved => {
                // Space is a motion only where it pages (the preview, like a pager).
                let key = if resolved.is_some() && key.code == KeyCode::Char(' ') {
                    KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)
                } else {
                    key
                };
                if let Some(motion) =
                    self.navigation
                        .read(key, if self.pdf_preview_active() { 1 } else { 10 }, false)
                {
                    panels::active(self).apply(motion);
                }
            }
        }
    }
    /// Run a keymap command. Keys, footer chips, tabs and context-menu rows
    /// all arrive here, so a tap and its key share one implementation.
    pub(super) fn run_cmd(&mut self, cmd: keymap::Cmd) {
        use keymap::Cmd;
        match cmd {
            Cmd::Motion => {}
            Cmd::Goto(view) => self.goto_view(view),
            Cmd::NextPanel => self.cycle_focus(false),
            Cmd::PrevPanel => self.cycle_focus(true),
            Cmd::Palette => self.open_palette(""),
            Cmd::History => self.open_history(),
            Cmd::Restore => self.open_restores(),
            Cmd::RunCommand => self.execute(Action::Command),
            Cmd::Help => {
                self.help = true;
                self.help_scroll = 0;
            }
            Cmd::Quit => self.request_quit(),
            Cmd::Primary => self.primary(),
            Cmd::Back => self.back(),
            Cmd::Search => {
                self.finish_visual();
                self.input = Some(Input::Search);
                self.focus = Focus::Workspace;
                self.text = if self.view == View::Files {
                    self.browser
                        .as_ref()
                        .map(|b| b.search.clone())
                        .unwrap_or_default()
                } else {
                    self.search.clone()
                };
                self.rename_cursor = self.text.len();
            }
            Cmd::New => self.session_shortcut(),
            Cmd::Jobs => self.execute(Action::Jobs),
            Cmd::Watch => self.execute(Action::Observe),
            Cmd::View(verb) => {
                self.view_action(verb);
            }
            Cmd::Pin => self.toggle_pin(),
            Cmd::AgentTasks => {
                if let Some((device, session)) = self.selected_session() {
                    self.dialog =
                        Some(Dialog::AgentTasks(self.devices[device].id.clone(), session));
                    self.dialog_selected = 0;
                    self.dialog_scroll = 0;
                    self.dialog_detail_focus = false;
                }
            }
            Cmd::EditAccess => self.edit_access(),
            Cmd::RemoveDevice => {
                if self.device > 0 {
                    self.dialog_selected = 0;
                    self.dialog = Some(Dialog::RemoveDevice(self.device - 1));
                }
            }
            Cmd::EditDevice => {
                if self.device > 0 {
                    self.dialog_selected = 0;
                    self.dialog = Some(Dialog::EditDevice(self.device - 1));
                }
            }
            Cmd::Left => {
                if self.view == View::Containers && self.focus == Focus::Workspace {
                    self.container_tree_motion(false);
                } else if self.view == View::Network && self.focus == Focus::Workspace {
                    self.network_tree_motion(false);
                } else if self.view == View::Files && self.focus == Focus::Workspace {
                    self.parent_directory();
                }
            }
            Cmd::Right => {
                if self.view == View::Containers && self.focus == Focus::Workspace {
                    self.container_tree_motion(true);
                } else if self.view == View::Network && self.focus == Focus::Workspace {
                    self.network_tree_motion(true);
                } else if self.view == View::Files && self.focus == Focus::Workspace {
                    if let Some(b) = &self.browser {
                        if let Some(e) = self.visible_entries().get(b.selected).cloned() {
                            if e.kind == "directory" {
                                self.open_browser(b.device, e.path);
                            }
                        }
                    }
                } else {
                    self.focus = Focus::Workspace;
                }
            }
            Cmd::SessionsHere => self.sessions_here(),
            Cmd::NextMatch | Cmd::PrevMatch => {
                let step = if cmd == Cmd::NextMatch { 1 } else { -1 };
                let count = self.navigation.take_count().unwrap_or(1);
                let preview = self.browser.as_ref().is_some_and(|b| b.preview.is_some());
                if !preview {
                    self.finish_visual();
                }
                for _ in 0..count {
                    if preview {
                        self.next_preview_match(step);
                    } else {
                        self.next_file_match(step);
                    }
                }
            }
            Cmd::PreviewLinks => self.show_preview_links(),
            Cmd::PreviewSearch => {
                if self.text_preview_active() {
                    self.input = Some(Input::PreviewSearch);
                    self.text = self.browser.as_ref().unwrap().preview_find.query.clone();
                    self.rename_cursor = self.text.len();
                } else {
                    self.set_notice(
                        if self
                            .browser
                            .as_ref()
                            .is_some_and(|b| b.preview_pending_page.is_some())
                        {
                            "Preview is still loading"
                        } else {
                            "Search is available in text previews"
                        }
                        .into(),
                    );
                }
            }
            Cmd::Do(action) => {
                if self.action_enabled(action) {
                    self.execute(action);
                }
            }
        }
    }
    /// Go to a top-level view without a device-chooser step (P13): the
    /// device rail's scope applies.
    pub(super) fn goto_view(&mut self, view: View) {
        self.finish_visual();
        match view {
            View::Work | View::Containers => {
                if self.view != view {
                    self.view = view;
                    if view == View::Work {
                        self.refresh_work();
                    } else {
                        self.refresh_containers();
                    }
                }
            }
            View::Files if self.view == View::Files => {}
            View::Files => {
                if self.browser.is_some() {
                    self.view = View::Files;
                    self.generation += 1;
                    self.refresh_browser();
                } else if self.view == View::Work && self.selected_session().is_some() {
                    self.execute(Action::Files);
                } else {
                    self.select_file_device();
                }
            }
            View::Network => {
                if self.view != View::Network {
                    self.view = View::Network;
                    self.refresh();
                }
            }
            View::Secrets => self.view = View::Secrets,
        }
        if self.dialog.is_none() {
            self.focus = Focus::Workspace;
        }
    }
    /// Enter: the primary action of the focused panel.
    pub(super) fn primary(&mut self) {
        {
            match self.view {
                View::Secrets => {}
                View::Containers => self.open_container_actions(),
                View::Work => {
                    // Enter attaches directly.
                    if let Some((d, s)) = self.selected_session() {
                        self.open_session(d, s, false);
                    } else if empty_work_can_create(self) {
                        self.session_shortcut();
                    }
                }
                View::Files => {
                    if self.destination_active
                        && self.clipboard.is_some()
                        && self.browser.as_ref().is_some_and(|b| b.preview.is_none())
                    {
                        if self.browser.as_ref().is_some_and(|b| !b.loading) {
                            self.paste();
                        }
                    } else if let Some(b) = &self.browser {
                        if let Some(e) = self.visible_entries().get(b.selected).cloned() {
                            if e.kind == "directory" {
                                self.open_browser(b.device, e.path);
                            } else {
                                self.open_preview(b.device, e.path);
                            }
                        }
                    }
                }
                View::Network => self.open_neighbor(),
            }
        }
    }
    /// Esc: back / clear / focus up one level.
    pub(super) fn back(&mut self) {
        if self.view == View::Files && self.focus == Focus::Workspace {
            if let Some(b) = self.browser.as_mut().filter(|b| b.preview.is_some()) {
                if !b.preview_find.query.is_empty() {
                    b.preview_find = PreviewFind::default();
                    return;
                }
                if !b.preview_history.is_empty() {
                    let device = b.device;
                    let (path, scroll, find) = b.preview_history.pop().unwrap();
                    self.open_preview(device, path);
                    self.browser.as_mut().unwrap().preview_restore = Some((scroll, find));
                    return;
                }
            }
        }
        if self.view == View::Files {
            if let Some(b) = &mut self.browser {
                b.preview_rich = None;
                b.preview_find = PreviewFind::default();
                b.preview_pending_page = None;
                b.preview_path = None;
                if b.preview.take().is_none() {
                    if b.visual_anchor.take().is_some() {
                        b.visual_base.clear();
                    } else if !b.marked.is_empty() {
                        b.marked.clear();
                    } else if !b.filter.is_empty() {
                        b.filter.clear();
                        b.selected = 0;
                    } else if !b.search.is_empty() {
                        b.search.clear();
                    } else {
                        self.view = View::Work;
                        self.generation += 1;
                        b.loading = false;
                    }
                } else {
                    self.generation += 1;
                }
            }
        } else if !self.search.is_empty() {
            self.search.clear();
        }
    }
    /// Whether `session` may be stopped here now (still listed, a kind of session
    /// cx stops, and not refused by its helper's last capability check); says why
    /// not otherwise. A remote check older than a minute refreshes in the background
    /// while `⌫` asks, and `send_stop` looks at it again.
    pub(super) fn stoppable(&mut self, device: usize, session: &Session) -> bool {
        if !self.observed(device, session) {
            self.set_notice("This pinned runtime has ended; no process was stopped".into());
            return false;
        }
        let Ok((_, cap)) = crate::sessions::stop_operation(session) else {
            self.set_notice_as(
                NoticeKind::Warning,
                "Only CX sessions and agents outside tmux can be stopped here".into(),
            );
            return false;
        };
        if self.devices[device].target.is_some() {
            let fresh = self
                .providers
                .get(&device)
                .is_some_and(|(_, checked)| transport::now().saturating_sub(*checked) < 60);
            if fresh && !self.stop_supported(device, cap) {
                self.stop_refused(cap);
                return false;
            }
            self.check_providers(device);
        }
        true
    }
    /// Whether the device's last capability check (any age) allows `cap`; unknown
    /// counts as allowed (its helper re-checks and refuses what it cannot do).
    fn stop_supported(&self, device: usize, cap: &str) -> bool {
        self.devices[device].target.is_none()
            || self
                .providers
                .get(&device)
                .is_none_or(|(caps, _)| caps.iter().any(|c| c == cap))
    }
    fn stop_refused(&mut self, cap: &str) {
        self.set_notice_as(
            NoticeKind::Warning,
            if cap == "stop-external-v1" {
                "Only CX-managed sessions can be stopped here · update cx on that device".into()
            } else {
                "This device's cx cannot stop that session · update it".into()
            },
        );
    }
    /// Stop the session captured when `⌫` asked (its runtime identity, rechecked on
    /// the execution host).
    pub(super) fn send_stop(&mut self, d: usize, session: Session) {
        let Ok((op, cap)) = crate::sessions::stop_operation(&session) else {
            return;
        };
        if !self.stop_supported(d, cap) {
            self.stop_refused(cap);
            return;
        }
        if !self.send(d, op.clone()) {
            self.set_notice("Refresh queue busy; the session was not stopped".into());
            return;
        }
        // Its tile leaves now (fading where it was, unless motion is reduced) and stays
        // out of every listing until the stop answers.
        let key = workspaces::runtime_key(&session);
        self.stopping.push(Stopping {
            device: self.devices[d].id.clone(),
            key: key.clone(),
            op: serde_json::to_string(&op).unwrap_or_default(),
        });
        if self.motion.reduced() {
            self.drop_session(d, &key);
        } else {
            self.finish_leave();
            self.leaving = Some(motion::Leave {
                d,
                key,
                start: Instant::now(),
            });
        }
        self.set_notice(format!("Stopping {}…", session_preview::label(&session)));
    }
    /// End the fade in flight: its row leaves the list now.
    pub(super) fn finish_leave(&mut self) {
        if let Some(l) = self.leaving.take() {
            if l.d < self.work.len() {
                self.drop_session(l.d, &l.key);
            }
        }
    }
    /// Whether `s` on device `d` was stopped and its stop has not answered yet.
    pub(super) fn is_stopping(&self, d: usize, s: &Session) -> bool {
        if self.stopping.is_empty() {
            return false;
        }
        let key = workspaces::runtime_key(s);
        let id = &self.devices[d].id;
        self.stopping
            .iter()
            .any(|x| &x.device == id && x.key == key)
    }
    /// A stop answered: its session lists again as its device says. One that failed
    /// comes back (its fade, if still playing, ends without taking its row).
    pub(super) fn stop_answered(&mut self, d: usize, op: &Operation, failed: bool) {
        let json = serde_json::to_string(op).unwrap_or_default();
        let id = self.devices[d].id.clone();
        let Some(at) = self
            .stopping
            .iter()
            .position(|x| x.device == id && x.op == json)
        else {
            return;
        };
        let gone = self.stopping.remove(at);
        if failed {
            if self
                .leaving
                .as_ref()
                .is_some_and(|l| l.d == d && l.key == gone.key)
            {
                self.leaving = None;
            }
            self.work[d].loading = self.send(d, Operation::Sessions);
            if matches!(op, Operation::StopExternal { .. }) {
                self.externals_changed(d);
            }
        }
    }
    pub(super) fn switch_pane(&mut self) {
        std::mem::swap(&mut self.browser, &mut self.other_browser);
        if let Some(browser) = &self.browser {
            self.device = browser.device + 1;
        }
        self.destination_active = !self.destination_active;
        self.generation += 1;
        self.refresh_browser();
    }
    /// Tab in Files: the two locations of a transfer take turns.
    pub(super) fn cycle_focus(&mut self, reverse: bool) {
        if self.view == View::Files && self.other_browser.is_some() {
            self.switch_pane();
        } else if self.view == View::Work && self.device > 0 && !self.peek {
            self.cycle_panel(self.device - 1, if reverse { -1 } else { 1 });
        }
    }
    pub(super) fn mouse(&mut self, mouse: MouseEvent, area: Rect) -> bool {
        if self.scroll_session_preview(mouse) || self.click_session_preview(mouse) {
            return true;
        }
        if self.pane_focused() {
            return true;
        }
        // Hover never changes state (P16), and pure motion never redraws.
        if mouse.kind == MouseEventKind::Moved {
            return false;
        }
        if self.context_menu.is_some()
            && matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            return true;
        }
        // A device's tiles scroll under the wheel, three lines a notch, as a chat's
        // history does (the selection stays; the next key brings it back into sight).
        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) && self.view == View::Work
            && self.device > 0
            && !self.peek
            && !self.help
            && self.dialog.is_none()
            && self.input.is_none()
        {
            let mut sc = self.tile_scroll.get();
            let step = if mouse.kind == MouseEventKind::ScrollDown {
                3
            } else {
                -3
            };
            sc.wheel = sc.wheel.saturating_add(step);
            self.tile_scroll.set(sc);
            return true;
        }
        if matches!(
            mouse.kind,
            MouseEventKind::Down(_) | MouseEventKind::Up(_) | MouseEventKind::Drag(_)
        ) {
            if let Some(handled) = self.pointer(mouse, Instant::now()) {
                return handled;
            }
            if !matches!(mouse.kind, MouseEventKind::Down(_)) {
                return false;
            }
        }
        if matches!(
            mouse.kind,
            MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            self.attach_check = None;
            self.pending_attach = None;
        }
        let delta = match mouse.kind {
            MouseEventKind::ScrollDown => 1,
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::Down(event::MouseButton::Left)
                if self.view == View::Files
                    && !self.help
                    && self.dialog.is_none()
                    && self.input.is_none() =>
            {
                let target = self
                    .panels
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(focus, _, rect)| {
                        *focus == Focus::Workspace
                            && rect
                                .contains(ratatui::layout::Position::new(mouse.column, mouse.row))
                    })
                    .map(|(_, destination, _)| *destination);
                let Some(destination) = target else {
                    return false;
                };
                // Click-to-focus on a preview never opens or selects files.
                let browser =
                    if self.other_browser.is_some() && destination != self.destination_active {
                        self.other_browser.as_ref()
                    } else {
                        self.browser.as_ref()
                    };
                if !browser.is_some_and(|b| b.preview.is_some()) {
                    return false;
                }
                if self.other_browser.is_some() && destination != self.destination_active {
                    self.switch_pane();
                }
                self.focus = Focus::Workspace;
                self.preview_mouse(mouse, area);
                return true;
            }
            _ => return self.preview_mouse(mouse, area),
        };
        if mouse.modifiers != KeyModifiers::NONE {
            return false;
        }
        // Wheel motion reviews confirmation details; it cannot select the
        // destructive/exit choice and leave a subsequent Enter armed.
        if matches!(
            self.dialog,
            Some(
                Dialog::Delete(..)
                    | Dialog::PasteConflict(..)
                    | Dialog::PendingExit(..)
                    | Dialog::ContainerConfirm(..)
                    | Dialog::DevcontainerUp(..)
            )
        ) {
            self.dialog_scroll = if delta > 0 {
                self.dialog_scroll.saturating_add(1).min(4096)
            } else {
                self.dialog_scroll.saturating_sub(1)
            };
            return true;
        }
        // Inline file search/filter keep the browser visible. Wheel motion uses
        // adjacent rows/lines, not the keyboard's next-match navigation. Preserve
        // the query without re-running live_search and snapping to a match.
        let inline_file_input = self.view == View::Files
            && matches!(
                self.input,
                Some(Input::Search | Input::Filter | Input::PreviewSearch)
            );
        // Other editors/modals own navigation; a wheel never acts behind them.
        if self.help || self.dialog.is_some() || (self.input.is_some() && !inline_file_input) {
            self.key(KeyEvent::new(
                if delta > 0 {
                    KeyCode::Down
                } else {
                    KeyCode::Up
                },
                KeyModifiers::NONE,
            ));
            return true;
        }
        if area.width < 36 || area.height < 10 {
            return false;
        }
        let target = self
            .panels
            .borrow()
            .iter()
            .rev()
            .find(|(_, _, rect)| {
                rect.contains(ratatui::layout::Position::new(mouse.column, mouse.row))
            })
            .map(|(focus, destination, _)| (*focus, *destination));
        let Some((focus, destination)) = target else {
            return false;
        };
        if focus == Focus::Workspace
            && self.other_browser.is_some()
            && destination != self.destination_active
        {
            self.switch_pane();
        }
        self.focus = focus;
        if focus == Focus::Workspace && self.preview_mouse(mouse, area) {
            return true;
        }
        self.move_selection(delta);
        true
    }
    pub(super) fn preview_mouse(&mut self, mouse: MouseEvent, area: Rect) -> bool {
        if self.help || self.dialog.is_some() || self.input.is_some() {
            return false;
        }
        if self.markdown_preview_active() {
            if matches!(mouse.kind, MouseEventKind::Down(event::MouseButton::Left)) {
                let tag = self.browser.as_ref().and_then(|b| {
                    link_cells(b)
                        .iter()
                        .find(|(x, y, _)| *x == mouse.column && *y == mouse.row)
                        .map(|(_, _, tag)| *tag)
                });
                if let Some(tag) = tag {
                    let links = self
                        .browser
                        .as_ref()
                        .and_then(|b| b.preview.as_ref())
                        .map(|s| markdown_preview_links(s))
                        .unwrap_or_default();
                    let matches: Vec<_> = links
                        .iter()
                        .enumerate()
                        .filter(|(_, l)| markdown_link_tag(&l.target) == tag)
                        .collect();
                    if matches.is_empty() {
                        return false;
                    }
                    let target = matches.first().map(|(_, l)| l.target.as_str());
                    let unique = target.is_some()
                        && matches
                            .iter()
                            .all(|(_, l)| Some(l.target.as_str()) == target);
                    if unique
                        && mouse
                            .modifiers
                            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL)
                    {
                        let link = matches[0].1.clone();
                        self.open_markdown_link(&link);
                    } else {
                        self.show_preview_links();
                        if unique {
                            self.dialog_selected = matches[0].0;
                        }
                    }
                    return true;
                }
            }
            return false;
        }
        if !self.pdf_preview_active() {
            return false;
        }
        if !native_preview_area(self, area)
            .is_some_and(|r| r.contains(ratatui::layout::Position::new(mouse.column, mouse.row)))
        {
            return false;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => self.move_selection(1),
            MouseEventKind::ScrollUp => self.move_selection(-1),
            _ => return false,
        }
        true
    }
    pub(super) fn move_selection(&mut self, delta: isize) {
        panels::active(self).move_by(delta);
    }
}
