//! File browser: navigation/selection state, transfer submission and drawer labels.
//! The Files screen is drawn by `views/mission/views.rs` from `viewmodel.rs`.
use super::*;

/// Visible (hidden/filter-applied) rows; cached in the browser's index, so this is
/// cheap to call per frame or per key.
pub(super) fn browser_entries(b: &Browser) -> VisibleRows {
    b.index
        .borrow_mut()
        .visible(&b.entries, b.show_hidden, &b.filter)
}
/// Search matches over the visible rows (one entry per row), cached per query.
pub(super) fn browser_matches(b: &Browser) -> file_index::RowMatches {
    b.index
        .borrow_mut()
        .search(&b.entries, b.show_hidden, &b.filter, &b.search)
}
/// How long a folder or file stays highlighted before its listing/preview is fetched:
/// at once, as yazi does. Moving on drops a queued prefetch (`App::send_hover`).
const PREFETCH_DELAY: Duration = Duration::ZERO;
/// Folders kept in the listing cache (least recently used goes first).
pub(super) const CACHE_FOLDERS: usize = 128;

pub(super) fn human_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KiB", size as f64 / 1024.0)
    } else if size < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GiB", size as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}
pub(super) fn transfer_spinner(frame: usize, plain: bool) -> &'static str {
    let frames: &[&str] = if plain {
        &["|", "/", "-", "\\"]
    } else {
        &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
    };
    frames[frame % frames.len()]
}
pub(super) fn transfer_name(job: &Value) -> String {
    let path = job["source_display"]
        .as_str()
        .or(job["source_path"].as_str())
        .unwrap_or("file");
    safe_label(path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path))
}
pub(super) fn transfer_status(job: &Value) -> String {
    let state = safe_label(job["status"].as_str().unwrap_or("unknown"));
    let skipped = job["skipped"].as_u64().unwrap_or(0);
    if state == "complete" && skipped > 0 {
        format!("complete · {skipped} skipped")
    } else {
        state
    }
}
pub(super) fn transfer_destination(job: &Value) -> String {
    let path = job["actual_destinations"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .or(job["destination_display"].as_str())
        .or(job["destination_path"].as_str())
        .unwrap_or("");
    match crate::files::decode_path(path) {
        Ok(p) => safe_label(&crate::files::display(&p.to_string_lossy())),
        Err(_) => safe_label(path),
    }
}

impl App {
    pub(super) fn visible_entries(&self) -> VisibleRows {
        self.browser
            .as_ref()
            .map(browser_entries)
            .unwrap_or_else(VisibleRows::empty)
    }
    /// Debounced background work for the Files view, run every loop iteration:
    /// prefetch a folder highlighted for 150 ms, load the inline peek of a highlighted
    /// file, and keep a streaming preview fed. Returns true when a redraw is needed.
    pub(super) fn files_tick(&mut self, now: Instant) -> bool {
        if self.view == View::Files {
            // The places rail asks the device for its volumes now and then.
            self.request_volumes(false);
        }
        // What the previous pass queued (the runtime flushes after each frame).
        self.flush_hover();
        if self.view != View::Files {
            return false;
        }
        self.pump_preview_stream();
        let dual = self.other_browser.is_some();
        let Some(b) = self.browser.as_mut() else {
            return false;
        };
        if b.preview.is_some() {
            return false;
        }
        let Some(entry) = browser_entries(b).get(b.selected).cloned() else {
            b.settle = None;
            return false;
        };
        if b.settle
            .as_ref()
            .is_none_or(|(path, _, _)| *path != entry.path)
        {
            // A new hover: its prefetch starts in this same pass (before the frame that
            // shows the move), so a preview kept in memory is in that frame.
            b.settle = Some((entry.path.clone(), now, false));
        }
        let (_, since, done) = b.settle.as_ref().unwrap();
        if *done || now.duration_since(*since) < PREFETCH_DELAY {
            return false;
        }
        b.settle.as_mut().unwrap().2 = true;
        let device = b.device;
        let peek = b.peek_shown.get() && !dual;
        // (A rested folder's column shows now, even from a listing already in hand.)
        let mut dirty = peek && entry.shows_as() == "directory";
        if entry.shows_as() == "directory" {
            let key = (
                device,
                entry.path.clone(),
                browser_scope_key(b.container.as_ref()),
            );
            let cached = self.browser_cache.get(&key).map(|c| c.entries.clone());
            let b = self.browser.as_mut().unwrap();
            let current = b.peek.as_ref().is_some_and(|p| {
                p.path == entry.path && p.preview.is_none() && !(p.loading && cached.is_some())
            });
            if peek && !current {
                let mut child = Browser::new(device, entry.path.clone());
                child.show_hidden = b.show_hidden;
                // Uncached: "loading" until the prefetch reply fills it (never "Empty folder").
                child.loading = cached.is_none();
                if let Some(entries) = &cached {
                    child.entries = entries.clone();
                }
                b.peek = Some(Box::new(child));
                dirty = true;
            }
            if cached.is_none() && !b.prefetch.contains(&entry.path) {
                let path = entry.path.clone();
                // Also while the folder itself is still loading (a first page, or the
                // last listing painted from memory): the hover channel is its own, so an
                // Enter straight after opening is served by this reply.
                let sent = b.prefetch.len() < 4
                    && self.send_hover(device, Operation::List { path: path.clone() });
                if let Some(b) = self.browser.as_mut() {
                    if sent {
                        b.prefetch.insert(path);
                    } else {
                        // Listing or prefetch slots busy: ask again after another debounce.
                        b.settle = Some((path, now, false));
                    }
                }
            }
        } else if peek && entry.shows_as() == "file" {
            let wanted = b
                .peek
                .as_ref()
                .is_none_or(|p| p.preview_path.as_ref() != Some(&entry.path));
            if wanted {
                // Keep the finished preview just left (keyed by the file's identity, so
                // a changed file reads again), and reuse one kept for this file.
                if let Some(old) = b.peek.take() {
                    if let (Some(path), true) = (
                        old.preview_path.clone(),
                        old.preview.is_some() && old.preview_pending_page.is_none(),
                    ) {
                        let identity = old.entries.first().and_then(|e| e.identity.clone());
                        b.peek_cache.retain(|(p, _, _)| *p != path);
                        if b.peek_cache.len() >= 16 {
                            b.peek_cache.remove(0);
                        }
                        b.peek_cache.push((path, identity, old));
                    }
                }
                if let Some(i) = b
                    .peek_cache
                    .iter()
                    .position(|(p, id, _)| *p == entry.path && *id == entry.identity)
                {
                    b.peek = Some(b.peek_cache.remove(i).2);
                    return true;
                }
                let mut child = Box::new(Browser::new(device, b.path.clone()));
                child.path = b.path.clone();
                child.entries = vec![entry.clone()].into();
                child.preview_path = Some(entry.path.clone());
                child.preview_pending_page = Some(1);
                child.peek_value = None;
                child.source = true;
                b.peek = Some(child);
                let generation = self.generation;
                // Images come fitted to the preview's pixel box (decoded on the helper).
                let image = yazi::openers::mime(&entry.name, false).starts_with("image/")
                    && !entry.name.to_ascii_lowercase().ends_with(".svg");
                let (bw, bh) = self.yz.preview_px.get();
                let op = if image && bw > 0 && bh > 0 && b.container.is_none() {
                    Operation::PreviewImage {
                        path: entry.path.clone(),
                        width: bw,
                        height: bh,
                    }
                } else {
                    Operation::Preview {
                        path: entry.path.clone(),
                    }
                };
                if self.send_hover(device, op) {
                    if let Some(b) = self.browser.as_mut() {
                        if b.peek_inflight.len() >= 16 {
                            b.peek_inflight.remove(0);
                        }
                        b.peek_inflight.push((entry.path.clone(), generation));
                    }
                } else if let Some(p) = self.browser.as_mut().and_then(|b| b.peek.as_mut()) {
                    p.preview_pending_page = None;
                }
                dirty = true;
            }
        }
        dirty
    }
    /// Time until `files_tick` has debounced work to do.
    pub(super) fn files_due(&self, now: Instant) -> Option<Duration> {
        if self.view != View::Files {
            return None;
        }
        let b = self.browser.as_ref()?;
        // An unlisted folder's quiet empty column turns into "Loading..." on time.
        let loading = self
            .yz
            .loading_since
            .get()
            .filter(|_| b.loading && b.entries.is_empty())
            .map(|(_, _, at)| super::yazi::LOADING_QUIET.saturating_sub(now.duration_since(at)))
            .filter(|left| !left.is_zero());
        let settle = b.settle.as_ref().and_then(|(_, since, done)| {
            (!done).then(|| PREFETCH_DELAY.saturating_sub(now.duration_since(*since)))
        });
        match (loading, settle) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
    pub(super) fn chosen_entries(&self) -> Vec<Entry> {
        let Some(b) = &self.browser else {
            return vec![];
        };
        if b.marked.is_empty() {
            browser_entries(b)
                .get(b.selected)
                .cloned()
                .into_iter()
                .collect()
        } else {
            // Marks are path identities, independent of hidden/filter state.
            b.entries
                .iter()
                .filter(|e| b.marked.contains(&e.path))
                .cloned()
                .collect()
        }
    }
    /// Show what a file action leaves in its folder before the device answers, in every
    /// pane listing that folder on device `d`: the new or renamed entry selected, a
    /// removed one gone. The listing its answer brings replaces it (so a refusal only
    /// puts the folder back as it is).
    pub(super) fn show_ahead(&mut self, d: usize, op: &Operation) {
        for (active, b) in [(true, &mut self.browser), (false, &mut self.other_browser)] {
            let Some(b) = b.as_mut().filter(|b| b.device == d) else {
                continue;
            };
            let made = |name: &str, dir: bool| Entry {
                name: name.into(),
                path: join_component(&b.path, name),
                kind: if dir { "directory" } else { "file" }.into(),
                size: 0,
                identity: None,
                hidden: name.starts_with('.'),
                rename_name: Some(name.into()),
                modified: None,
                mode: None,
                target_kind: None,
            };
            let name_of = |path: &str| {
                b.entries
                    .iter()
                    .find(|e| e.path == path)
                    .map(|e| e.name.clone())
            };
            let (gone, new) = match op {
                Operation::Mkdir { path } => {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    (None, Some(made(name, true)).filter(|e| e.path == *path))
                }
                Operation::ReceivePrepare {
                    path,
                    source_identity,
                    ..
                } if source_identity == "cx-create-empty" => {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    (None, Some(made(name, false)).filter(|e| e.path == *path))
                }
                Operation::Rename { path, name, .. } => match name_of(path) {
                    Some(_) => {
                        let kind = b
                            .entries
                            .iter()
                            .find(|e| e.path == *path)
                            .map(|e| e.kind.clone());
                        let mut e = made(name, false);
                        e.kind = kind.unwrap_or(e.kind);
                        (Some(path.clone()), Some(e))
                    }
                    None => (None, None),
                },
                Operation::Remove { path, .. } | Operation::Trash { path, .. } => {
                    (name_of(path).map(|_| path.clone()), None)
                }
                _ => (None, None),
            };
            if gone.is_none() && new.is_none() {
                continue;
            }
            if let Some(path) = &gone {
                b.marked.remove(path);
                b.entries.retain(|e| e.path != *path);
            }
            if let Some(e) = new.filter(|e| !b.entries.iter().any(|x| x.path == e.path)) {
                // Where a listing sorts it: folders first, then by name.
                let key = |x: &Entry| (x.kind != "directory", x.name.to_lowercase());
                let at = b
                    .entries
                    .iter()
                    .position(|x| key(x) > key(&e))
                    .unwrap_or(b.entries.len());
                let path = e.path.clone();
                b.entries.insert(at, e);
                if active {
                    if let Some(row) = browser_entries(b).position_of(&path) {
                        b.selected = row;
                    }
                    b.restore_selection = Some(path);
                }
            } else if active {
                let rows = browser_entries(b).len();
                b.selected = b.selected.min(rows.saturating_sub(1));
            }
            // A folder cx lists again from its cache must list the change too.
            let folder = b.path.clone();
            self.browser_cache
                .retain(|(cd, p, _), _| !(*cd == d && *p == folder));
        }
    }
    pub(super) fn queue_file_actions(&mut self, actions: Vec<(usize, Operation)>) {
        if !self.file_busy && self.file_queue.is_empty() {
            self.file_errors.clear();
        }
        for (d, op) in &actions {
            self.show_ahead(*d, op);
        }
        for (_, op) in &actions {
            if let Operation::TransferRetry { key } = op {
                self.watched_jobs.insert(key.clone());
            }
        }
        let actions = actions
            .into_iter()
            .map(|(d, op)| (d, self.scoped_file_operation(d, op)))
            .collect::<Vec<_>>();
        self.file_queue.extend(actions);
        self.start_next_file_action();
    }
    pub(super) fn start_next_file_action(&mut self) {
        if !self.file_busy {
            if let Some((d, op)) = self.file_queue.front().cloned() {
                if self.send_explicit(d, op) {
                    self.file_queue.pop_front();
                    self.file_busy = true;
                } else {
                    self.set_notice_as(
                        NoticeKind::Warning,
                        "Request queue busy · file action remains pending".into(),
                    );
                }
            }
        }
    }
    pub(super) fn finish_visual(&mut self) {
        if let Some(b) = &mut self.browser {
            b.visual_anchor = None;
            b.visual_base.clear();
        }
    }
    pub(super) fn live_search(&mut self) {
        if self.view == View::Files {
            if let Some(b) = &mut self.browser {
                b.search = self.text.clone();
                b.restore_selection = None;
                if !b.search.is_empty() {
                    let matches = browser_matches(b);
                    if let Some(index) = matches
                        .iter()
                        .map(|(i, _)| *i)
                        .find(|i| *i >= b.selected)
                        .or_else(|| matches.first().map(|(i, _)| *i))
                    {
                        b.selected = index;
                    }
                }
            }
        } else {
            self.search = self.text.clone();
            self.selected = 0;
            self.container_selected = 0;
        }
    }
    pub(super) fn next_file_match(&mut self, direction: isize) {
        if let Some(b) = &mut self.browser {
            let matches = browser_matches(b);
            let index = if direction > 0 {
                matches
                    .iter()
                    .find(|(i, _)| *i > b.selected)
                    .or_else(|| matches.first())
            } else {
                matches
                    .iter()
                    .rev()
                    .find(|(i, _)| *i < b.selected)
                    .or_else(|| matches.last())
            };
            if let Some((index, _)) = index {
                b.selected = *index;
                b.restore_selection = None;
            }
        }
    }
    pub(super) fn open_browser(&mut self, device: usize, path: String) {
        let scope = self
            .browser
            .as_ref()
            .filter(|b| self.view == View::Files && b.device == device)
            .and_then(|b| b.container.clone());
        self.open_scoped_browser(device, path, scope);
    }
    pub(super) fn open_host_browser(&mut self, device: usize, path: String) {
        self.open_scoped_browser(device, path, None);
    }
    pub(super) fn open_container_browser(&mut self, device: usize, scope: ContainerScope) {
        self.other_browser = None;
        self.destination_active = false;
        let path = self
            .container_locations
            .get(&(device, scope.id.clone()))
            .cloned()
            .unwrap_or_else(|| scope.folder.clone());
        self.open_scoped_browser(device, path, Some(scope));
    }
    pub(super) fn open_scoped_browser(
        &mut self,
        device: usize,
        path: String,
        scope: Option<ContainerScope>,
    ) {
        let entering = self.view != View::Files;
        self.device = device + 1;
        let show_hidden = self
            .browser
            .as_ref()
            .or(self.other_browser.as_ref())
            .is_some_and(|b| b.show_hidden);
        self.finish_visual();
        self.generation += 1;
        // The settled selection already asked for this folder: its reply is the listing.
        let prefetched = self
            .browser
            .as_ref()
            .is_some_and(|b| b.device == device && scope.is_none() && b.prefetch.contains(&path));
        if let Some(mut old) = self.browser.take() {
            old.preview = None;
            old.preview_rich = None;
            old.preview_history.clear();
            old.preview_restore = None;
            old.preview_anchor = None;
            old.preview_link_cells.borrow_mut().clear();
            if let Some(scope) = &old.container {
                self.container_locations
                    .insert((old.device, scope.id.clone()), old.path.clone());
            } else {
                self.file_locations.insert(old.device, old.path.clone());
            }
            self.cache_put(
                (
                    old.device,
                    old.path.clone(),
                    browser_scope_key(old.container.as_ref()),
                ),
                old,
            );
        }
        self.browser = Some(
            self.browser_cache
                .remove(&(device, path.clone(), browser_scope_key(scope.as_ref())))
                .unwrap_or_else(|| Browser::new(device, path)),
        );
        if let Some(b) = &mut self.browser {
            b.show_hidden = show_hidden;
            b.container = scope;
            // Its highlight rests anew: the folder column waits for it (first rows first).
            b.settle = None;
        }
        self.view = View::Files;
        self.focus = Focus::Workspace;
        match self.browser.as_mut().filter(|_| prefetched) {
            Some(b) => {
                b.loading = true;
                b.prefetch.insert(b.path.clone());
            }
            None => self.refresh_browser(),
        }
        self.prefetch_parent();
        if let Some(b) = self.browser.as_ref() {
            let (d, path) = (b.device, b.path.clone());
            self.yazi_warm_hover(d, path);
        }
        if entering {
            self.yazi_warm_devices();
        }
        self.check_providers(device);
    }
    pub(super) fn select_file_device(&mut self) {
        // Files always has one execution host; All devices returns to the local location.
        let device = self
            .device
            .checked_sub(1)
            .or_else(|| self.devices.iter().position(|d| d.target.is_none()));
        if let Some(device) = device {
            if self
                .browser
                .as_ref()
                .is_none_or(|b| b.device != device || b.container.is_some())
            {
                let path = self
                    .file_locations
                    .get(&device)
                    .cloned()
                    .unwrap_or_else(|| "~".into());
                self.open_host_browser(device, path);
            }
        }
    }
    /// A browser handed over without rows (a restart into Files) paints the folder's
    /// last listing (kept in memory or persisted) at once; the refresh reconciles it.
    pub(super) fn fill_browser_from_cache(&mut self) {
        let Some(b) = self.browser.as_ref().filter(|b| b.entries.is_empty()) else {
            return;
        };
        let key = (
            b.device,
            b.path.clone(),
            browser_scope_key(b.container.as_ref()),
        );
        let Some(cached) = self.browser_cache.remove(&key) else {
            return;
        };
        let b = self.browser.as_mut().unwrap();
        b.entries = cached.entries;
        b.display_path = cached.display_path;
        b.parent = cached.parent.or(b.parent.take());
        if let Some(path) = &b.restore_selection {
            b.selected = browser_entries(b).position_of(path).unwrap_or(0);
        }
    }
    pub(super) fn refresh_browser(&mut self) {
        self.generation += 1;
        if let Some(b) = self.browser.as_mut() {
            if b.restore_selection.is_none() {
                b.restore_selection = browser_entries(b)
                    .get(b.selected)
                    .map(|entry| entry.path.clone());
            }
            b.loading = true;
            b.preview = None;
            b.preview_rich = None;
            b.preview_history.clear();
            b.preview_restore = None;
            b.preview_anchor = None;
            b.preview_link_cells.borrow_mut().clear();
            let device = b.device;
            let path = b.path.clone();
            if !self.send(device, Operation::List { path }) {
                if let Some(b) = &mut self.browser {
                    b.loading = false;
                }
                self.set_notice_as(
                    NoticeKind::Warning,
                    "Refresh queue busy · retry shortly".into(),
                );
            }
        }
    }
    pub(super) fn conflict_policy(&self) -> &'static str {
        ["skip", "overwrite", "rename"][self.conflict]
    }
    pub(super) fn active_transfer_keys(&self) -> BTreeSet<String> {
        let mut keys = self.pending_transfers.clone();
        for (_, job) in self.job_rows() {
            if matches!(
                job["status"].as_str(),
                Some("queued" | "running" | "submitting")
            ) {
                if let Some(key) = job["key"].as_str() {
                    keys.insert(key.into());
                }
            }
        }
        keys
    }
    /// Names the clipboard would land on in the browser's folder (from its listing):
    /// empty when nothing clashes. A copy into its own folder never counts (it always
    /// becomes a numbered copy).
    pub(super) fn paste_conflicts(&self) -> Vec<String> {
        let (Some(clip), Some(b)) = (self.clipboard.as_ref(), self.browser.as_ref()) else {
            return Vec::new();
        };
        let here = crate::files::decode_path(&b.path).ok();
        let same_endpoint = clip.device == b.device && clip.container == b.container;
        let taken: BTreeSet<&str> = b.entries.iter().map(|e| e.name.as_str()).collect();
        clip.entries
            .iter()
            .filter(|e| {
                !(same_endpoint
                    && here.is_some()
                    && crate::files::decode_path(&e.path)
                        .ok()
                        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                        == here)
            })
            .filter(|e| taken.contains(e.name.as_str()))
            .map(|e| e.name.clone())
            .collect()
    }
    /// Whether the paste's clashes can be replaced: a move within one device renames
    /// in place and never replaces.
    pub(super) fn paste_can_replace(&self) -> bool {
        match (self.clipboard.as_ref(), self.browser.as_ref()) {
            (Some(c), Some(b)) => !(c.cut && c.device == b.device && c.container == b.container),
            _ => false,
        }
    }
    /// Paste into the browser's folder: at once when no name is taken there, else ask
    /// (replace all, keep both, cancel) first.
    pub(super) fn paste(&mut self) {
        let names = self.paste_conflicts();
        if names.is_empty() {
            self.submit_transfer();
            return;
        }
        self.dialog = Some(Dialog::PasteConflict(names));
        // (Keep both: the choice that loses nothing is where Enter lands.)
        self.dialog_selected = usize::from(self.paste_can_replace());
        self.dialog_detail_focus = false;
        self.dialog_scroll = 0;
    }
    /// The paste prompt's choices in order: (key, label, policy; None cancels).
    pub(super) fn paste_choices(&self) -> Vec<(&'static str, &'static str, Option<usize>)> {
        let mut v = Vec::new();
        if self.paste_can_replace() {
            v.push(("r", "Replace all", Some(1)));
        }
        v.push(("b", "Keep both", Some(2)));
        v.push(("esc", "Cancel", None));
        v
    }
    pub(super) fn submit_transfer(&mut self) {
        let (Some(clip), Some(b)) = (self.clipboard.clone(), self.browser.as_ref()) else {
            return;
        };
        let Some(local) = self.devices.iter().position(|d| d.target.is_none()) else {
            return;
        };
        let destination = self.devices[b.device].clone();
        let destination_path = b.path.clone();
        let destination_container = b.container.clone();
        let active = self.active_transfer_keys();
        if self.submitted.iter().any(|(key, spec)| {
            active.contains(key)
                && spec.source.id == self.devices[clip.device].id
                && spec.destination.id == destination.id
                && spec.source_container == clip.container
                && spec.destination_container == destination_container
                && spec.destination_path == destination_path
                && clip.entries.iter().any(|e| e.path == spec.source_path)
        }) {
            self.set_notice_as(
                NoticeKind::Warning,
                "Transfer already pending · T shows progress".into(),
            );
            return;
        }
        let mut actions = Vec::new();
        for entry in &clip.entries {
            let spec = crate::model::TransferSpec {
                source_container: clip.container.clone(),
                destination_container: destination_container.clone(),
                source: self.devices[clip.device].clone(),
                source_path: entry.path.clone(),
                destination: destination.clone(),
                destination_path: destination_path.clone(),
                conflict: self.conflict_policy().into(),
                key: unique_key(),
                cut: clip.cut,
                source_identity: if clip.cut {
                    entry.identity.clone()
                } else {
                    None
                },
            };
            if self.submitted.len() >= 256 {
                if let Some(key) = self.submitted.keys().next().cloned() {
                    self.submitted.remove(&key);
                }
            }
            self.pending_transfers.insert(spec.key.clone());
            self.submitted.insert(spec.key.clone(), spec.clone());
            if clip.cut {
                self.submitted_clipboards
                    .insert(spec.key.clone(), clip.id.clone());
            }
            actions.push((local, spec.operation()));
        }
        self.set_notice(format!(
            "{} {} items · {} → {} · existing: {}",
            if clip.cut { "Moving" } else { "Copying" },
            clip.entries.len(),
            file_endpoint_label(&self.devices[clip.device], &clip.container),
            file_endpoint_label(&destination, &destination_container),
            self.conflict_policy()
        ));
        self.queue_file_actions(actions);
        self.transfer_drawer = true;
    }
    pub(super) fn job_rows(&self) -> Vec<(usize, Value)> {
        let mut unique = HashMap::new();
        for (d, value) in &self.jobs {
            if let Some(jobs) = value["jobs"].as_array() {
                for job in jobs {
                    let key = (
                        job["key"].as_str().unwrap_or("").to_string(),
                        job["source_host"].as_str().unwrap_or("").to_string(),
                        job["destination_host"].as_str().unwrap_or("").to_string(),
                    );
                    let row = unique.entry(key).or_insert((*d, job.clone()));
                    // Prefer the viewer's durable forwarding reference, which knows job ownership.
                    if (self.devices[*d].target.is_none() && self.devices[row.0].target.is_some())
                        || (self.devices[*d].target.is_none()
                            == self.devices[row.0].target.is_none()
                            && *d < row.0)
                    {
                        *row = (*d, job.clone());
                    }
                }
            }
        }
        let mut rows = unique
            .into_values()
            .filter(|(_, job)| {
                fuzzy_score(
                    &self.job_filter,
                    &format!(
                        "{} {} {} {} {} {}",
                        transfer_name(job),
                        transfer_status(job),
                        job["source_host"].as_str().unwrap_or(""),
                        job["destination_host"].as_str().unwrap_or(""),
                        job["source_display"]
                            .as_str()
                            .or(job["source_path"].as_str())
                            .unwrap_or(""),
                        transfer_destination(job)
                    ),
                )
                .is_some()
            })
            .collect::<Vec<_>>();
        rows.sort_by(|(a, x), (b, y)| {
            y["updated"]
                .as_u64()
                .cmp(&x["updated"].as_u64())
                .then_with(|| a.cmp(b))
                .then_with(|| x["key"].as_str().cmp(&y["key"].as_str()))
        });
        rows
    }
    pub(super) fn parent_directory(&mut self) {
        if let Some(b) = &self.browser {
            if let Some(path) = b.parent.clone() {
                let child = b.path.clone();
                self.open_browser(b.device, path);
                // Up hovers the folder just left (yazi's `leave`).
                if let Some(b) = self.browser.as_mut() {
                    if let Some(i) = browser_entries(b).position_of(&child) {
                        b.selected = i;
                        b.restore_selection = Some(child);
                    }
                }
            }
        }
    }
    /// Store a folder in the listing cache, evicting the least recently used.
    pub(super) fn cache_put(&mut self, key: (usize, String, String), mut b: Browser) {
        static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        b.used = CLOCK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !self.browser_cache.contains_key(&key) && self.browser_cache.len() >= CACHE_FOLDERS {
            if let Some(old) = self
                .browser_cache
                .iter()
                .min_by_key(|(_, b)| b.used)
                .map(|(k, _)| k.clone())
            {
                self.browser_cache.remove(&old);
            }
        }
        self.browser_cache.insert(key, b);
    }
    /// A listing first page that arrived for a folder other than the visible one: it
    /// fills (or refreshes) the cache, so the parent column, the preview and the next
    /// visit paint from memory. The visible folder keeps its own state.
    pub(super) fn cache_listing(&mut self, device: usize, path: &str, value: &Value) {
        if value.is_null() || value["entries"].as_array().is_none() {
            return;
        }
        let path = value["path"].as_str().unwrap_or(path).to_owned();
        if self
            .browser
            .as_ref()
            .is_some_and(|b| b.device == device && (b.path == path || b.container.is_some()))
        {
            return;
        }
        let key = (device, path.clone(), browser_scope_key(None));
        let mut cached = self
            .browser_cache
            .remove(&key)
            .unwrap_or_else(|| Browser::new(device, path));
        let keep = browser_entries(&cached)
            .get(cached.selected)
            .map(|e| e.path.clone());
        apply::files::apply_location(&mut cached, value);
        cached.entries = apply::files::parse_entries(value).into();
        cached.total = value["total"].as_u64();
        cached.loading = false;
        if let Some(keep) = keep {
            cached.selected = browser_entries(&cached).position_of(&keep).unwrap_or(0);
        }
        self.cache_put(key, cached);
    }
    /// Ask for the parent folder's listing when the cache has none (the parent column).
    pub(super) fn prefetch_parent(&mut self) {
        let Some(b) = self.browser.as_ref().filter(|b| b.container.is_none()) else {
            return;
        };
        let Some(parent) = b.parent.clone() else {
            return;
        };
        let key = (b.device, parent.clone(), browser_scope_key(None));
        if self.browser_cache.contains_key(&key) || b.prefetch.contains(&parent) {
            return;
        }
        let device = b.device;
        if self.send(
            device,
            Operation::List {
                path: parent.clone(),
            },
        ) {
            if let Some(b) = self.browser.as_mut() {
                b.prefetch.insert(parent);
            }
        }
    }
}
