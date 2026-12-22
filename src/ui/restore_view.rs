//! The Restore popup (`Z`): sessions a restart ended, on every device whose cx has
//! `restore-v1`. It opens by itself the first time a listing brings some (over Files, and
//! for later ones, a notice says so instead); Enter restores one, `a` all, `x` drops one,
//! `X` all, `u` brings the last dropped back, Esc leaves them for later. Restores go out
//! one per device at a time and carry on with the popup closed.
use super::theme::{accent, muted, overlay_block, tok, Tok};
use super::*;
use crate::restore::{Lost, CAPABILITY, FAILED};

/// Keys typed as the popup opens by itself were meant for the screen under it: until this
/// long without one.
const SETTLE: Duration = Duration::from_millis(700);

/// Device id and session id: devices move, a listing's order changes.
type Key = (String, String);
/// A session on the list, and the restore it failed: that is news again.
type Seen = (Key, Option<u64>);
#[derive(Default)]
pub(super) struct Restores {
    pub(super) open: bool,
    /// By key, not row: rows go as restores finish and listings arrive.
    selected: Option<Key>,
    /// When it opened by itself.
    opened: Option<Instant>,
    /// Each device's latest listing, by device id.
    waiting: BTreeMap<String, Vec<Lost>>,
    /// Asked to be restored, in order; the first of a device is on its way.
    queue: Vec<Key>,
    /// Why a restore failed; it stays on the list.
    failed: BTreeMap<Key, String>,
    /// Sessions the popup already opened for.
    seen: BTreeSet<Seen>,
    /// The popup opened by itself already.
    greeted: bool,
    /// Sessions dismissed together, the last ones last: `u` goes back through them.
    dropped: Vec<Vec<Key>>,
}
impl Restores {
    fn count(&self) -> usize {
        self.waiting.values().map(Vec::len).sum()
    }
}

impl App {
    /// The waiting sessions, this device's first.
    fn restore_rows(&self) -> Vec<(usize, &Lost)> {
        let mut order: Vec<usize> = (0..self.devices.len()).collect();
        order.sort_by_key(|d| self.devices[*d].target.is_some());
        order
            .into_iter()
            .filter_map(|d| Some((d, self.restores.waiting.get(&self.devices[d].id)?)))
            .flat_map(|(d, l)| l.iter().map(move |l| (d, l)))
            .collect()
    }
    fn restore_key_of(&self, d: usize, id: &str) -> Key {
        (self.devices[d].id.clone(), id.to_owned())
    }
    fn restore_keys(&self) -> Vec<Key> {
        self.restore_rows()
            .into_iter()
            .map(|(d, l)| self.restore_key_of(d, &l.id))
            .collect()
    }
    fn restore_at(&self, rows: &[Key]) -> usize {
        let selected = self.restores.selected.as_ref();
        rows.iter().position(|k| Some(k) == selected).unwrap_or(0)
    }
    /// Device `d` said what it can do: ask what its restart ended (each time, so one
    /// that restarts while cx is open is noticed).
    pub(super) fn restore_info(&mut self, d: usize) {
        let able = self
            .providers
            .get(&d)
            .is_some_and(|(caps, _)| caps.iter().any(|c| c == CAPABILITY));
        if able {
            self.send(d, Operation::RestoreList);
        }
    }
    pub(super) fn open_restores(&mut self) {
        for d in 0..self.devices.len() {
            self.restore_info(d);
        }
        if self.restores.count() == 0 && self.restores.dropped.is_empty() {
            self.set_notice("No sessions to restore".into());
            return;
        }
        self.restores.open = true;
        self.restores.opened = None;
        self.restores.selected = None;
        self.see_restores();
    }
    /// Those on the list that nothing was said about yet, with their names.
    fn unseen_restores(&self) -> Vec<(Seen, String)> {
        self.restore_rows()
            .into_iter()
            .map(|(d, l)| {
                let key = self.restore_key_of(d, &l.id);
                ((key, l.failed_at), safe_label(&l.name))
            })
            .filter(|(s, _)| !self.restores.seen.contains(s))
            .collect()
    }
    fn see_restores(&mut self) {
        let seen = self.unseen_restores();
        self.restores.seen.extend(seen.into_iter().map(|(s, _)| s));
    }
    /// Open for sessions not shown yet, unless something else has the keys.
    pub(super) fn poll_restores(&mut self) -> bool {
        if self.restores.open
            || self.restores.count() == 0
            || self.input.is_some()
            || self.pane_focused()
            || self.pending_attach.is_some()
            || self.context_menu.is_some()
            || self.edge.is_some()
            || self.invite.is_some()
            || self.peek
            || rendering::overlay_owns_input(self)
        {
            return false;
        }
        let unseen = self.unseen_restores();
        let new = !unseen.is_empty();
        let failed: Vec<&String> = unseen
            .iter()
            .filter(|((_, failed), _)| failed.is_some())
            .map(|(_, name)| name)
            .collect();
        if new {
            self.see_restores();
            let n = sessions_said(self.restores.count());
            if let Some(name) = failed.first() {
                let more = match failed.len() {
                    1 => String::new(),
                    n => format!(" and {} more", n - 1),
                };
                let z = if self.yazi_active() {
                    "Z on the hub"
                } else {
                    "Z"
                };
                self.set_notice_as(
                    NoticeKind::Error,
                    format!("{name}{more} {FAILED} · {z} shows it"),
                );
            } else if self.yazi_active() {
                self.set_notice(format!("{n} to restore · Z on the hub shows them"));
            } else if self.restores.greeted {
                self.set_notice(format!("{n} to restore · Z shows them"));
            } else {
                self.restores.greeted = true;
                self.restores.open = true;
                self.restores.opened = Some(Instant::now());
                self.restores.selected = None;
            }
        }
        new
    }
    pub(super) fn restores_key(&mut self, key: KeyEvent) {
        if key.code != KeyCode::Esc && self.restores.opened.is_some_and(|at| at.elapsed() < SETTLE)
        {
            self.restores.opened = Some(Instant::now());
            return;
        }
        self.restores.opened = None;
        let rows = self.restore_keys();
        let last = rows.len().saturating_sub(1);
        let at = self.restore_at(&rows);
        let one = rows.get(at).cloned().into_iter().collect::<Vec<_>>();
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let to = match key.code {
            KeyCode::Up => at.saturating_sub(1),
            KeyCode::Down => at + 1,
            KeyCode::PageUp => at.saturating_sub(8),
            KeyCode::PageDown => at + 8,
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Char('k') if plain => at.saturating_sub(1),
            KeyCode::Char('j') if plain => at + 1,
            KeyCode::Esc => return self.close_restores(),
            KeyCode::Enter => return self.restore_these(one),
            KeyCode::Char(c) if plain => {
                return match c {
                    'a' => self.restore_these(rows),
                    'x' => self.dismiss_these(one),
                    'X' => self.dismiss_these(rows),
                    'u' => self.undismiss(),
                    'Z' => self.close_restores(),
                    _ => {}
                }
            }
            _ => return,
        };
        self.restores.selected = rows.get(to.min(last)).cloned();
    }
    pub(super) fn close_restores(&mut self) {
        self.restores.open = false;
        let queued = self.restores.queue.len();
        let left = self.restores.count().saturating_sub(queued);
        if left > 0 {
            self.set_notice(format!("{} to restore · Z shows them", sessions_said(left)));
        }
    }
    fn restore_these(&mut self, keys: Vec<Key>) {
        for k in keys {
            if !self.restores.queue.contains(&k) {
                self.restores.failed.remove(&k);
                let first = !self.restores.queue.iter().any(|(d, _)| *d == k.0);
                self.restores.queue.push(k.clone());
                if first {
                    self.restore_next(&k.0);
                }
            }
        }
    }
    /// Send device `id`'s first queued restore.
    fn restore_next(&mut self, id: &str) {
        while let Some(k) = self.restores.queue.iter().find(|(d, _)| d == id).cloned() {
            let sent = self
                .devices
                .iter()
                .position(|d| d.id == id)
                .is_some_and(|d| self.send(d, Operation::RestoreSession { id: k.1.clone() }));
            if sent {
                return;
            }
            self.restores.queue.retain(|q| *q != k);
            self.restores
                .failed
                .insert(k, "request queue busy · retry shortly".into());
        }
    }
    /// Drop these from the list, except those already being restored.
    fn dismiss_these(&mut self, mut keys: Vec<Key>) {
        keys.retain(|k| !self.restores.queue.contains(k));
        let sent = self.send_dismiss(keys, false);
        if sent.is_empty() {
            return;
        }
        for (device, id) in &sent {
            self.drop_waiting(device, |l| l.id == *id);
        }
        let how = if self.restores.open { "u" } else { "Z then u" };
        self.set_notice(format!(
            "Dismissed {} · {how} brings back",
            sessions_said(sent.len())
        ));
        self.restores.dropped.push(sent);
    }
    /// Bring the last dismissed back.
    fn undismiss(&mut self) {
        let mut keys = self.restores.dropped.pop().unwrap_or_default();
        let sent = self.send_dismiss(keys.clone(), true);
        keys.retain(|k| !sent.contains(k));
        if !keys.is_empty() {
            self.restores.dropped.push(keys);
        }
    }
    /// Which of `keys` went out.
    fn send_dismiss(&mut self, keys: Vec<Key>, undo: bool) -> Vec<Key> {
        let mut by_device: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for k in keys {
            by_device.entry(k.0).or_default().push(k.1);
        }
        let mut sent = Vec::new();
        for (device, ids) in by_device {
            let Some(d) = self.devices.iter().position(|x| x.id == device) else {
                continue;
            };
            let op = Operation::RestoreDismiss {
                ids: ids.clone(),
                undo,
            };
            if self.send(d, op) {
                sent.extend(ids.into_iter().map(|id| (device.clone(), id)));
            } else {
                self.set_notice_as(
                    NoticeKind::Warning,
                    "Request queue busy · retry shortly".into(),
                );
            }
        }
        sent
    }
    fn drop_waiting(&mut self, device: &str, gone: impl Fn(&Lost) -> bool) {
        self.change_waiting(device, |l| l.retain(|l| !gone(l)));
    }
    /// Change a device's list. The selection stays on its session; when that one goes, it
    /// moves to the row that takes its place. The popup closes with its last row.
    fn change_waiting(&mut self, device: &str, change: impl FnOnce(&mut Vec<Lost>)) {
        let before = self.restore_keys();
        let at = self.restore_at(&before);
        change(self.restores.waiting.entry(device.to_owned()).or_default());
        let after = self.restore_keys();
        let kept = before.get(at).filter(|k| after.contains(k)).cloned();
        self.restores.selected =
            kept.or_else(|| after.get(at.min(after.len().saturating_sub(1))).cloned());
        if after.is_empty() && !before.is_empty() {
            self.restores.open = false;
        }
    }
    /// A device answered one of the restore operations.
    pub(super) fn restore_replied(&mut self, d: usize, op: &Operation, result: Result<Value>) {
        let device = self.devices[d].id.clone();
        match op {
            Operation::RestoreList => {
                // Best effort, asked again with the device's next capabilities.
                let Some(mut list) = result
                    .ok()
                    .and_then(|v| serde_json::from_value::<Vec<Lost>>(v).ok())
                else {
                    return;
                };
                list.truncate(256);
                self.change_waiting(&device, |l| *l = list);
            }
            Operation::RestoreSession { id } => {
                let key = (device.clone(), id.clone());
                self.restores.queue.retain(|k| *k != key);
                match result {
                    Ok(v) => {
                        let name = v["session"]["name"].as_str().map(safe_label);
                        if let Ok(s) = serde_json::from_value::<Session>(v["session"].clone()) {
                            let sessions = &mut self.work[d].sessions;
                            sessions.retain(|x| x.id != s.id);
                            sessions.push(s);
                        }
                        self.drop_waiting(&device, |l| l.id == *id);
                        let name = name.unwrap_or_default();
                        match v["note"].as_str() {
                            Some(n) => self.set_notice_as(
                                NoticeKind::Warning,
                                format!("{name}: {}", safe_label(n)),
                            ),
                            None if self.restores.queue.is_empty() => {
                                self.set_notice(format!("Restored {name}"))
                            }
                            None => {}
                        }
                    }
                    Err(e) => {
                        let why = safe_label(&format!("{e:#}"));
                        if !self.restores.open {
                            self.set_notice_as(
                                NoticeKind::Error,
                                format!("Not restored: {why} · Z shows it"),
                            );
                        }
                        self.restores.failed.insert(key, why);
                    }
                }
                self.restore_next(&device);
            }
            // Dismissed: already off the list. Brought back, or it failed: list them again.
            _ => {
                let undo = matches!(op, Operation::RestoreDismiss { undo: true, .. });
                let failed = result.is_err();
                if let Err(e) = result {
                    let what = if undo { "brought back" } else { "dismissed" };
                    self.set_notice_as(
                        NoticeKind::Error,
                        safe_label(&format!("Not {what}: {e:#}")),
                    );
                }
                if undo || failed {
                    self.send(d, Operation::RestoreList);
                }
            }
        }
    }
}
fn sessions_said(n: usize) -> String {
    format!("{n} session{}", if n == 1 { "" } else { "s" })
}

pub(super) fn render(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let state = &app.restores;
    if !state.open || area.width < 8 || area.height < 4 {
        return;
    }
    let rows = app.restore_rows();
    views::mission::dim_backdrop(&viewmodel::terminal_caps(), area, frame.buffer_mut());
    let w = area.width.saturating_sub(4).min(104);
    let h = (rows.len() as u16)
        .saturating_mul(2)
        .saturating_add(5)
        .min(area.height.saturating_sub(2));
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    frame.render_widget(Clear, rect);
    let block = overlay_block("Restore sessions".into());
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height < 3 || inner.width < 10 {
        return;
    }
    let width = inner.width as usize;
    let line = |y: u16| Rect::new(inner.x, inner.y + y, inner.width, 1);
    let dropped = state.dropped.last().map_or(0, Vec::len);
    let said = match rows.len() {
        0 => format!("Nothing left · u brings back {}", sessions_said(dropped)),
        n => format!("{} ended by a restart", sessions_said(n)),
    };
    frame.render_widget(
        Paragraph::new(Span::styled(history_view::fit(&said, width), muted())),
        line(0),
    );
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 2);
    let fits = (list.height as usize / 2).max(1);
    let selected = app.restore_at(&app.restore_keys());
    let first = (selected + 1).saturating_sub(fits);
    let now = transport::now() as i64;
    let mut lines: Vec<Line> = Vec::new();
    for (i, (d, l)) in rows.iter().enumerate().skip(first).take(fits) {
        let key = app.restore_key_of(*d, &l.id);
        let on = i == selected;
        let right = history_view::fit(
            &format!(
                "{} · {} · {}",
                safe_label(&l.provider),
                safe_label(&app.devices[*d].name),
                crate::history::ago(l.saved_at as i64, now)
            ),
            width.saturating_sub(12),
        );
        let title = history_view::fit(
            &safe_label(&l.name),
            width.saturating_sub(history_view::cols(&right) + 4),
        );
        let pad = width.saturating_sub(2 + history_view::cols(&title) + history_view::cols(&right));
        lines.push(Line::from(vec![
            Span::styled(if on { "› " } else { "  " }, accent()),
            Span::styled(
                title,
                if on {
                    accent().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                },
            ),
            Span::raw(" ".repeat(pad)),
            Span::styled(right, muted()),
        ]));
        let place = crate::history::short_folder(&l.directory);
        let (text, style) = if let Some(why) = state.failed.get(&key) {
            (format!("not restored: {why}"), tok(Tok::Warn))
        } else if state.queue.contains(&key) {
            ("restoring…".to_owned(), accent())
        } else if l.failed_at.is_some() {
            (format!("{FAILED} · {place}"), tok(Tok::Warn))
        } else {
            let mut said = place;
            if let Some(c) = &l.container {
                said.push_str(&format!(" · in {c}"));
            }
            if l.working {
                said.push_str(" · was working, will continue");
            } else if let Some(c) = &l.command {
                said.push_str(&format!(" · was running {c}"));
            }
            (said, muted())
        };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                history_view::fit(&safe_label(&text), width.saturating_sub(2)),
                style,
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), list);
    let keys = match (rows.is_empty(), dropped > 0) {
        (true, _) => ["u bring back · Esc close", "u bring back · Esc"],
        (_, true) => [
            "Enter restore · a all · x dismiss · X dismiss all · u undo · Esc later",
            "⏎ restore · a all · x drop · X all · u · Esc",
        ],
        _ => [
            "Enter restore · a all · x dismiss · X dismiss all · Esc later",
            "⏎ restore · a all · x drop · X all · Esc",
        ],
    };
    let keys = keys
        .iter()
        .find(|k| history_view::cols(k) <= width)
        .unwrap_or(&keys[1]);
    frame.render_widget(
        Paragraph::new(Span::styled(history_view::fit(keys, width), muted())),
        line(inner.height - 1),
    );
}
