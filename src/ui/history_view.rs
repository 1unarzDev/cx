//! The History panel (Ctrl+R from every screen): past agent sessions on every device,
//! searched as you type (`crate::history`, `Operation::History` per device), Enter
//! resumes the selected conversation in a cx session on its device, Esc goes back.
//! Devices whose cx predates `history-v1` are listed as needing a newer cx, never
//! silently left out.
use super::theme::{accent, faint, muted, overlay_block, tok, Tok};
use super::*;
use crate::history::Hit;

/// Rows asked of each device.
const LIMIT: usize = 30;
/// An index still filling in is asked again after this (never straight away: each ask
/// is an update pass and a ranking on that device).
const RETRY: Duration = Duration::from_millis(1500);
/// A device that could not be reached is not probed again for this long.
const UNREACHABLE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct HistoryPanel {
    pub(super) query: String,
    pub(super) selected: usize,
    /// The user moved the cursor since the query last changed. Until they do, every
    /// answer keeps it on row 0, the query's best match so far (a slower device or a
    /// finished index re-sorts the list; Enter after typing acts on the best match).
    moved: bool,
    /// Each device's latest answer: its hits, or what it said instead.
    answers: BTreeMap<usize, Answer>,
    /// The query each device was last sent, while it is in flight.
    inflight: BTreeMap<usize, String>,
    /// When a device whose index is still filling in is asked again.
    retry_at: BTreeMap<usize, Instant>,
    /// Devices whose Info failed, and when: not probed again until the backoff ends.
    unreachable: BTreeMap<usize, (String, Instant)>,
}
/// A row's identity: the selection follows it when answers re-sort the list.
type RowKey = (usize, String, String);
#[derive(Clone)]
enum Answer {
    Hits {
        query: String,
        hits: Vec<Hit>,
        indexed: usize,
        total: usize,
        complete: bool,
    },
    Checking,
    NeedsNewer,
    Failed(String),
}

impl HistoryPanel {
    /// Every device's hits for the current query (older answers while a newer one is
    /// on its way), best first.
    pub(super) fn rows(&self) -> Vec<(usize, &Hit)> {
        let mut rows: Vec<(usize, &Hit)> = self
            .answers
            .iter()
            .filter_map(|(d, a)| match a {
                Answer::Hits { hits, .. } => Some(hits.iter().map(move |h| (*d, h))),
                _ => None,
            })
            .flatten()
            .collect();
        rows.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
        rows
    }
    /// The selected row's identity when the user moved onto it and it answers the
    /// current query: a later answer re-sorts the same results, and the cursor stays on
    /// its conversation. An unmoved cursor, or a row of an older query, is not a choice
    /// (none: the answer puts the cursor on the best match).
    fn selected_key(&self) -> Option<RowKey> {
        if !self.moved {
            return None;
        }
        let rows = self.rows();
        let (d, h) = rows.get(self.selected)?;
        let current = matches!(self.answers.get(d),
            Some(Answer::Hits { query, .. }) if *query == self.query);
        current.then(|| (*d, h.provider.clone(), h.id.clone()))
    }
    /// Keep the cursor on `key`'s row; with none, it goes to the best match.
    fn reselect(&mut self, key: Option<RowKey>) {
        let rows = self.rows();
        let Some((kd, kp, ki)) = key else {
            self.selected = 0;
            return;
        };
        if let Some(i) = rows
            .iter()
            .position(|(d, h)| *d == kd && h.provider == kp && h.id == ki)
        {
            self.selected = i;
        } else if self.selected >= rows.len() {
            self.selected = rows.len().saturating_sub(1);
        }
    }
    /// The user moved the cursor: later answers keep it on that conversation.
    /// A key that leaves the cursor where it was (Up on the top row) is not a move.
    fn move_to(&mut self, i: usize) {
        if i != self.selected {
            self.selected = i;
            self.moved = true;
        }
    }
    /// The query changed: the cursor goes to the top until the user moves it.
    fn new_query(&mut self) {
        self.selected = 0;
        self.moved = false;
    }
}

impl App {
    pub(super) fn open_history(&mut self) {
        if self.history.is_none() {
            self.history = Some(HistoryPanel::default());
        }
        self.history_dispatch();
    }
    /// Whether device `d` can answer: this one always; another once its Info lists
    /// `history-v1` (asked for when unknown or stale).
    fn history_support(&mut self, d: usize) -> Option<Answer> {
        // This device always answers.
        self.devices[d].target.as_ref()?;
        if let Some((why, _)) = self
            .history
            .as_ref()
            .and_then(|p| p.unreachable.get(&d))
            .filter(|(_, at)| at.elapsed() < UNREACHABLE)
        {
            return Some(Answer::Failed(why.clone()));
        }
        match self
            .providers
            .get(&d)
            .filter(|(_, checked)| transport::now().saturating_sub(*checked) < 300)
        {
            Some((caps, _)) if caps.iter().any(|c| c == crate::history::CAPABILITY) => None,
            Some(_) => Some(Answer::NeedsNewer),
            None => {
                self.check_providers(d);
                Some(Answer::Checking)
            }
        }
    }
    /// Send the current query to every device that can answer and has not got it.
    pub(super) fn history_dispatch(&mut self) {
        let Some(query) = self.history.as_ref().map(|h| h.query.clone()) else {
            return;
        };
        for d in 0..self.devices.len() {
            let support = self.history_support(d);
            let Some(panel) = self.history.as_mut() else {
                return;
            };
            if let Some(other) = support {
                if !matches!(panel.answers.get(&d), Some(Answer::Hits { .. })) {
                    panel.answers.insert(d, other);
                }
                continue;
            }
            // One request per device at a time: its reply sends the newest query.
            if panel.inflight.contains_key(&d) {
                continue;
            }
            let (current, filling) = match panel.answers.get(&d) {
                Some(Answer::Hits {
                    query: q, complete, ..
                }) if *q == query => (*complete, !*complete),
                _ => (false, false),
            };
            // A first build fills in a slice per ask: the next ask waits a moment.
            if current || (filling && panel.retry_at.get(&d).is_some_and(|t| Instant::now() < *t)) {
                continue;
            }
            panel.inflight.insert(d, query.clone());
            if !matches!(panel.answers.get(&d), Some(Answer::Hits { .. })) {
                panel.answers.insert(d, Answer::Checking);
            }
            let op = Operation::History {
                query: query.clone(),
                limit: LIMIT,
                all: false,
            };
            if !self.send(d, op) {
                if let Some(p) = self.history.as_mut() {
                    p.inflight.remove(&d);
                }
            }
        }
    }
    /// A device answered (`Operation::History`).
    pub(super) fn history_replied(&mut self, d: usize, query: &str, result: Result<Value>) {
        let Some(panel) = self.history.as_mut() else {
            return;
        };
        panel.inflight.remove(&d);
        let answer =
            match result.and_then(|v| Ok(serde_json::from_value::<crate::history::Reply>(v)?)) {
                Ok(r) => Answer::Hits {
                    query: query.to_owned(),
                    hits: r
                        .results
                        .into_iter()
                        .take(LIMIT)
                        .filter_map(|mut h| crate::history::sanitize_hit(&mut h).then_some(h))
                        .collect(),
                    indexed: r.indexed,
                    total: r.total,
                    complete: r.complete,
                },
                Err(e) => Answer::Failed(safe_label(&crate::history::clean(&format!("{e:#}"), 80))),
            };
        if matches!(
            answer,
            Answer::Hits {
                complete: false,
                ..
            }
        ) {
            panel.retry_at.insert(d, Instant::now() + RETRY);
        }
        // An answer to an older query still shows until the newer one comes; the
        // cursor stays on the conversation it was on, wherever it moves to.
        let key = panel.selected_key();
        panel.answers.insert(d, answer);
        panel.reselect(key);
        // The newest query (the next slice of a first build waits for `poll_history`).
        self.history_dispatch();
    }
    /// A device's Info answered while History is open: a failure says it is
    /// unreachable, and it is not probed again until the backoff ends.
    pub(super) fn history_info(&mut self, d: usize, error: Option<String>) {
        let Some(panel) = self.history.as_mut() else {
            return;
        };
        match error {
            Some(e) => {
                let why = safe_label(&format!("unreachable: {}", crate::history::clean(&e, 60)));
                panel.unreachable.insert(d, (why.clone(), Instant::now()));
                let key = panel.selected_key();
                panel.answers.insert(d, Answer::Failed(why));
                panel.reselect(key);
            }
            // Reachable again: asked now, not after the backoff.
            None => {
                panel.unreachable.remove(&d);
            }
        }
        self.history_dispatch();
    }
    /// Due re-asks of devices whose index is still filling in (the UI loop's tick).
    pub(super) fn poll_history(&mut self) -> bool {
        let due = self.history.as_ref().is_some_and(|p| {
            p.retry_at
                .iter()
                .any(|(d, t)| Instant::now() >= *t && !p.inflight.contains_key(d))
        });
        if due {
            if let Some(p) = self.history.as_mut() {
                p.retry_at.retain(|_, t| Instant::now() < *t);
            }
            self.history_dispatch();
        }
        due
    }
    pub(super) fn history_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(panel) = self.history.as_mut() else {
            return;
        };
        let rows = panel.rows().len();
        match key.code {
            KeyCode::Esc => {
                self.history = None;
                return;
            }
            KeyCode::Enter => {
                let pick = panel
                    .rows()
                    .get(panel.selected)
                    .map(|(d, h)| (*d, (*h).clone()));
                if let Some((d, h)) = pick {
                    self.history_resume(d, &h);
                }
                return;
            }
            KeyCode::Up => panel.move_to(panel.selected.saturating_sub(1)),
            KeyCode::Char('p') if ctrl => panel.move_to(panel.selected.saturating_sub(1)),
            KeyCode::Down => panel.move_to((panel.selected + 1).min(rows.saturating_sub(1))),
            KeyCode::Char('n') if ctrl => {
                panel.move_to((panel.selected + 1).min(rows.saturating_sub(1)))
            }
            KeyCode::PageUp => panel.move_to(panel.selected.saturating_sub(8)),
            KeyCode::PageDown => panel.move_to((panel.selected + 8).min(rows.saturating_sub(1))),
            KeyCode::Backspace => {
                panel.query.pop();
                panel.new_query();
            }
            KeyCode::Char('u') if ctrl => {
                panel.query.clear();
                panel.new_query();
            }
            // Ctrl+R again: back out, as it came in.
            KeyCode::Char('r') if ctrl => {
                self.history = None;
                return;
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                if panel.query.len() + c.len_utf8() <= 256 && !c.is_control() {
                    panel.query.push(c);
                    panel.new_query();
                }
            }
            _ => return,
        }
        self.history_dispatch();
    }
    /// Enter: that exact conversation in a cx session on its device (an open one is
    /// attached instead of a second copy), in the mode it last ran in when recorded,
    /// else normal (never the device's last-used YOLO).
    fn history_resume(&mut self, d: usize, h: &Hit) {
        let exact = matches!(h.provider.as_str(), "claude" | "codex")
            && crate::sessions::valid_conversation_id(&h.id);
        if !exact {
            self.set_notice_as(
                NoticeKind::Warning,
                format!(
                    "{} can't resume a conversation by id · start it in {} and use /resume",
                    safe_label(&h.provider),
                    safe_label(&crate::history::short_folder(&h.folder))
                ),
            );
            return;
        }
        if self.devices[d].target.is_some()
            && !self
                .providers
                .get(&d)
                .is_some_and(|(caps, _)| caps.iter().any(|c| c == "resume-id-v1"))
        {
            self.set_notice_as(
                NoticeKind::Warning,
                format!(
                    "{} needs a newer cx to resume by id · update it, then retry",
                    safe_label(&self.devices[d].name)
                ),
            );
            return;
        }
        if self.creating {
            self.set_notice_as(
                NoticeKind::Warning,
                "Another session is starting · retry shortly".into(),
            );
            return;
        }
        if h.folder.is_empty() {
            self.set_notice_as(
                NoticeKind::Warning,
                "Its folder wasn't recorded · resume it from its folder with /resume".into(),
            );
            return;
        }
        let yolo = h.yolo;
        let spec = CreateSession {
            key: unique_key(),
            directory: h.folder.clone(),
            provider: h.provider.clone(),
            name: String::new(),
            resume: true,
            resume_pick: false,
            claude_account: None,
            model: None,
            effort: None,
            resume_id: Some(h.id.clone()),
        };
        self.creating = self.send(
            d,
            if yolo {
                Operation::CreateYolo(spec)
            } else {
                Operation::Create(spec)
            },
        );
        if self.creating {
            self.history = None;
            self.set_notice(format!(
                "Resuming {} on {}…",
                safe_label(&h.title),
                identity(&self.devices[d])
            ));
        } else {
            self.set_notice_as(
                NoticeKind::Warning,
                "Request queue busy · retry shortly".into(),
            );
        }
    }
}

/// The panel over the screen: query, devices' state, results, keys.
pub(super) fn render(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(panel) = app.history.as_ref() else {
        return;
    };
    views::mission::dim_backdrop(&viewmodel::terminal_caps(), area, frame.buffer_mut());
    let w = area.width.saturating_sub(4).min(120);
    let h = area.height.saturating_sub(2).min(40);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    frame.render_widget(Clear, rect);
    let block = overlay_block("History".into());
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height < 4 || inner.width < 20 {
        return;
    }
    let now = transport::now() as i64;
    let width = inner.width as usize;
    // The query line.
    let query = safe_label(&panel.query);
    let prompt = Line::from(vec![
        Span::styled("> ", accent()),
        Span::raw(query.clone()),
        Span::styled(
            if panel.query.is_empty() {
                "search sessions: words, a host, in:folder, has:question, 12-16"
            } else {
                ""
            },
            muted(),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(prompt),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let cursor_x = inner.x + 2 + Span::raw(query).width().min(width.saturating_sub(3)) as u16;
    frame.set_cursor_position((cursor_x, inner.y));
    // Devices: indexing, needing a newer cx, unreachable.
    let mut status: Vec<Span> = Vec::new();
    for (d, a) in &panel.answers {
        let name = safe_label(
            &app.devices
                .get(*d)
                .map(|x| x.name.clone())
                .unwrap_or_default(),
        );
        let text = match a {
            Answer::Hits { complete: true, .. } => continue,
            Answer::Hits { indexed, total, .. } => format!("{name} indexing {indexed}/{total}"),
            Answer::Checking => format!("{name} searching…"),
            Answer::NeedsNewer => format!("{name} needs newer cx"),
            Answer::Failed(e) => format!("{name}: {e}"),
        };
        if !status.is_empty() {
            status.push(Span::styled(" · ", faint()));
        }
        let style = if matches!(a, Answer::NeedsNewer | Answer::Failed(_)) {
            tok(Tok::Warn)
        } else {
            muted()
        };
        status.push(Span::styled(text, style));
    }
    let rows = panel.rows();
    let mut line = vec![Span::styled(
        format!(
            "{} match{}",
            rows.len(),
            if rows.len() == 1 { "" } else { "es" }
        ),
        muted(),
    )];
    if !status.is_empty() {
        line.push(Span::styled(" · ", faint()));
        line.extend(status);
    }
    let status = line;
    frame.render_widget(
        Paragraph::new(Line::from(status)),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );
    // Results: two lines each (title and where/when; the moment that matched).
    let list = Rect::new(
        inner.x,
        inner.y + 3,
        inner.width,
        inner.height.saturating_sub(4),
    );
    let per = 3usize;
    let fits = (list.height as usize / per).max(1);
    let first = panel.selected.saturating_sub(fits.saturating_sub(1));
    let mut lines: Vec<Line> = Vec::new();
    if rows.is_empty()
        && !panel
            .answers
            .values()
            .any(|a| matches!(a, Answer::Checking))
    {
        lines.push(Line::from(Span::styled("no sessions match", muted())));
    }
    for (i, (d, h)) in rows.iter().enumerate().skip(first).take(fits) {
        let selected = i == panel.selected;
        let mark = if selected { "› " } else { "  " };
        let device = app.devices.get(*d).map(|x| x.name.as_str()).unwrap_or("");
        let mut right = format!(
            "{} · {} · {}",
            safe_label(&h.provider),
            safe_label(device),
            crate::history::ago(h.end, now)
        );
        if h.repeats > 1 {
            right.push_str(&format!(" · ×{}", h.repeats));
        }
        if h.thread.len() > 1 {
            right.push_str(&format!(" · thread {}", h.thread.len()));
        }
        let title_w = width.saturating_sub(cols(&right) + 4);
        let title = fit(&safe_label(&h.title), title_w);
        let pad = width.saturating_sub(2 + cols(&title) + cols(&right));
        let title_style = if selected {
            accent().add_modifier(Modifier::BOLD)
        } else if h.automated {
            muted()
        } else {
            Style::default()
        };
        lines.push(Line::from(vec![
            Span::styled(mark, accent()),
            Span::styled(title, title_style),
            Span::raw(" ".repeat(pad)),
            Span::styled(right, muted()),
        ]));
        let mut place = crate::history::short_folder(&h.folder);
        if let Some(b) = &h.branch {
            place.push_str(&format!(" · {b}"));
        }
        let detail = match &h.moment {
            Some(m) => {
                let at = if m.at > 0 {
                    format!(" {}", crate::history::when(m.at, now))
                } else {
                    String::new()
                };
                format!("{place} · {}{at}  {}", m.kind, m.text)
            }
            None => match &h.summary {
                Some(s) => format!("{place} · {s}"),
                None => format!("{place} · {}", h.first_ask),
            },
        };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(fit(&safe_label(&detail), width.saturating_sub(2)), muted()),
        ]));
        lines.push(Line::default());
    }
    frame.render_widget(Paragraph::new(lines), list);
    let keys = "Enter resume · ↑↓ move · Ctrl+U clear · Esc back";
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(keys, muted()))),
        Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
    );
}
/// Display columns (a CJK character or an emoji takes two).
pub(super) fn cols(s: &str) -> usize {
    Span::raw(s).width()
}
/// At most `w` columns, a cut marked with `…`.
pub(super) fn fit(s: &str, w: usize) -> String {
    if cols(s) <= w {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = cols(c.encode_utf8(&mut [0; 4]));
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    out
}
