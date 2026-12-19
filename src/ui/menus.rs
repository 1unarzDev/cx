//! Session menu definitions are shared by dispatch, shortcut lookup and rendering.
use super::{
    accent, ascii, border_set, faint, muted, overlay_block, popup, App, Block, Borders, Clear,
    Dialog, Frame, Modifier, Paragraph, Rect, Wrap,
};

pub(super) struct SessionChoice {
    pub label: String,
    pub provider: &'static str,
    pub key: char,
}
fn choice(key: char, name: &str, provider: &'static str) -> SessionChoice {
    SessionChoice {
        label: format!("[{key}] {name}"),
        provider,
        key,
    }
}
/// The New card: every agent, then a shell and a devcontainer (the device screen's keys:
/// `c x a o s`, and `d`).
pub(super) static HOST: std::sync::LazyLock<Vec<SessionChoice>> = std::sync::LazyLock::new(|| {
    crate::model::AGENTS
        .iter()
        .map(|a| choice(a.key, a.label, a.id))
        .chain([
            choice('s', "Shell", "shell"),
            choice('d', "Devcontainer", "container"),
        ])
        .collect()
});
/// A container's chooser: a shell, then the agents offered inside containers.
pub(super) static CONTAINER: std::sync::LazyLock<Vec<SessionChoice>> =
    std::sync::LazyLock::new(|| {
        std::iter::once(choice('n', "Shell", "shell"))
            .chain(
                crate::model::AGENTS
                    .iter()
                    .filter(|a| a.container)
                    .map(|a| choice(a.key, a.label, a.id)),
            )
            .collect()
    });
pub(super) fn session_choices(dialog: &Dialog) -> Option<&'static [SessionChoice]> {
    match dialog {
        Dialog::SessionChooser(..) => Some(HOST.as_slice()),
        Dialog::ContainerProvider(..) => Some(CONTAINER.as_slice()),
        _ => None,
    }
}

pub(super) fn container_action_labels(c: &crate::containers::Container) -> Vec<&'static str> {
    if !c.devcontainer && !c.allowed {
        return vec!["Enable access"];
    }
    let mut actions = if c.state == "running" {
        vec![
            if c.devcontainer {
                "Devcontainer terminal"
            } else {
                "Shell"
            },
            "Files",
            "Stop",
        ]
    } else {
        vec!["Start"]
    };
    if c.devcontainer && c.workspace.is_some() && c.config.is_some() {
        actions.push("Rebuild");
    }
    if !c.devcontainer {
        actions.push("Disable access");
    }
    actions
}
pub(super) fn render_session_chooser(
    frame: &mut Frame<'_>,
    app: &App,
    area: Rect,
    dialog: &Dialog,
    title: &str,
    detail: &str,
) {
    let host = matches!(dialog, Dialog::SessionChooser(..));
    let choices = match dialog {
        Dialog::SessionChooser(d, _) => app.host_session_choices(*d),
        Dialog::ContainerProvider(d, scope) => app.container_session_choices(*d, scope),
        _ => session_choices(dialog)
            .expect("session chooser dialog")
            .iter()
            .collect(),
    };
    // One row of up to four; five or six (every agent, a shell, a devcontainer) in two.
    let columns = if area.width < 68 {
        2
    } else if choices.len() > 4 {
        choices.len().div_ceil(2)
    } else {
        choices.len()
    }
    .max(1);
    let rows = choices.len().div_ceil(columns);
    let rect = popup(area, 78, (7 + rows * 3) as u16);
    frame.render_widget(Clear, rect);
    frame.render_widget(overlay_block(title.into()), rect);
    let inner = Rect::new(
        rect.x + 2,
        rect.y + 1,
        rect.width.saturating_sub(4),
        rect.height.saturating_sub(2),
    );
    frame.render_widget(
        Paragraph::new(detail).wrap(Wrap { trim: false }),
        Rect::new(inner.x, inner.y, inner.width, 3).intersection(inner),
    );
    for (i, choice) in choices.iter().enumerate() {
        let column = (i % columns) as u16;
        let start = inner.width * column / columns as u16;
        let end = inner.width * (column + 1) / columns as u16;
        let cell = Rect::new(
            inner.x + start,
            inner.y + 3 + (i / columns) as u16 * 3,
            (end - start).saturating_sub(1),
            3,
        )
        .intersection(inner);
        let available = match dialog {
            Dialog::SessionChooser(d, _) => app.provider_choices(*d).contains(&choice.provider),
            _ => true,
        };
        let active = app.dialog_selected == i;
        let style = if active {
            accent().add_modifier(Modifier::BOLD)
        } else if available {
            accent()
        } else {
            muted()
        };
        let label = match dialog {
            Dialog::ContainerProvider(device, scope) if choice.provider == "shell" => {
                format!("[{}] {}", choice.key, container_label(app, *device, scope))
            }
            _ => choice.label.clone(),
        };
        frame.render_widget(
            Paragraph::new(label)
                .alignment(ratatui::layout::Alignment::Center)
                .style(style)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(if active {
                            if ascii() {
                                " > "
                            } else {
                                " › "
                            }
                        } else {
                            ""
                        })
                        .border_set(border_set(active))
                        .border_style(if active { style } else { faint() }),
                ),
            cell,
        );
    }
    // The quick keys of the choices shown, so a device without an agent drops its key.
    let keys = choices
        .iter()
        .map(|c| c.key.to_string())
        .collect::<Vec<_>>()
        .join("/");
    let help = if !host {
        format!("{keys} choose · Enter · Esc cancel")
    } else if columns == 2 {
        "h/l choose · Enter start · Esc cancel".to_string()
    } else {
        format!("{keys} quick pick · h/l choose · Enter · Esc")
    };
    frame.render_widget(
        Paragraph::new(help).style(muted()),
        Rect::new(inner.x, inner.y + 3 + (rows as u16) * 3, inner.width, 1).intersection(inner),
    );
}

/// Container labels use discovery evidence, never a container's name or the agent provider field.
pub(super) fn container_label(
    app: &App,
    device: usize,
    scope: &super::ContainerScope,
) -> &'static str {
    match app.containers.get(&device).and_then(|items| {
        items.iter().find(|c| {
            c.engine == scope.engine && c.id == scope.id && c.started_at == scope.started_at
        })
    }) {
        Some(c) if c.devcontainer => "Devcontainer",
        Some(_) => "Docker",
        None => "Container",
    }
}
pub(super) fn session_label<'a>(app: &App, device: usize, session: &'a super::Session) -> &'a str {
    if session.provider == "shell" {
        if let Some(scope) = &session.container {
            return match container_label(app, device, scope) {
                "Devcontainer" => "devcontainer",
                "Container" => "container",
                other => other,
            };
        }
    }
    &session.provider
}

/// One card's words: its name, its mode badge and what its other letter does, in the
/// look Shift picks (`resume`: Shift held, kitty keyboard protocol).
struct CardText {
    name: String,
    badge: String,
    other: String,
    /// Nothing this look can do (a shell or devcontainer while Shift is held).
    idle: bool,
}
fn card_text(choice: &SessionChoice, mode: Option<bool>, resume: bool) -> CardText {
    let agent = crate::model::agent(choice.provider);
    let mode = match mode {
        Some(true) => "yolo",
        Some(false) => "ask",
        None => "ask or yolo?",
    };
    // (In the new look the mode alone: the letter on the edge is the card's "new".)
    let name = match choice.provider {
        "shell" => "Shell".to_string(),
        "container" => "Devcontainer".to_string(),
        _ => agent.map_or(choice.provider, |a| a.label).to_string(),
    };
    match (agent, resume) {
        (Some(a), false) => CardText {
            name,
            badge: mode.to_string(),
            other: format!("{} resume", a.resume_key),
            idle: false,
        },
        (Some(a), true) => CardText {
            name,
            // (Short: a card's inner line can be 14 cells. A mode not yet known is
            // asked for as it starts.)
            badge: if mode.ends_with('?') {
                "resume".into()
            } else {
                format!("resume · {mode}")
            },
            other: format!("{} new", a.key),
            idle: false,
        },
        (None, false) if choice.provider == "shell" => CardText {
            name,
            badge: "at once".into(),
            other: "no resume".into(),
            idle: false,
        },
        (None, false) => CardText {
            name,
            badge: "containers".into(),
            other: String::new(),
            idle: false,
        },
        (None, true) => CardText {
            name,
            badge: "no resume".into(),
            other: String::new(),
            idle: true,
        },
    }
}

/// The New card (`Dialog::SessionChooser`), the same on a device's screen (`n`) and in
/// Files (`n`): the device and folder on top (Tab changes it), the folder's running
/// sessions (Up reaches them, Enter attaches), then a card per type the device starts
/// (its letter on the top edge, its mode badge, what the other case of its letter does).
/// Holding Shift (kitty keyboard protocol) turns every card to the resume look.
pub(super) fn render_new_card(frame: &mut Frame<'_>, app: &App, area: Rect, d: usize, path: &str) {
    use super::views::Tok;
    use ratatui::style::Style;
    let caps = super::viewmodel::terminal_caps();
    let uni = !ascii();
    let width = |s: &str| ratatui::text::Line::raw(s).width() as u16;
    let resume = app.shift_held;
    let choices = app.host_session_choices(d);
    let sessions = app.card_sessions(d, path);
    let device = &app.devices[d];
    let yolo = crate::store::launch_yolo().unwrap_or_default();
    let known = crate::store::launch_modes_known().unwrap_or_default();
    let mode = |provider: &str| -> Option<bool> {
        let key = (device.id.clone(), provider.to_string());
        let y = yolo.contains(&key);
        (y || known.contains(&key)).then_some(y)
    };
    // Cards: as many to a row as fit at 15 columns or more, rows balanced.
    let n = choices.len().max(1) as u16;
    let rect_w = (n * 19 + 3)
        .clamp(44, 120)
        .min(area.width.saturating_sub(2));
    let inner_w = rect_w.saturating_sub(4);
    let mut columns = ((inner_w + 1) / 17).clamp(1, n);
    let rows = n.div_ceil(columns);
    columns = n.div_ceil(rows);
    app.card_columns.set(columns as usize);
    let card_w = (inner_w + 1) / columns - 1;
    let lead = 2 + if sessions.is_empty() { 0 } else { 3 };
    // Tall cards (name, badge, other letter) where they fit, else one line each.
    let room = area.height.saturating_sub(2 + 2 + lead + 2);
    let card_h: u16 = if rows * 5 <= room { 5 } else { 3 };
    let rect = popup(area, rect_w, 2 + lead + rows * card_h + 2);
    frame.render_widget(Clear, rect);
    let name = super::safe_label(&device.name);
    let title = if resume {
        format!("{} · {name}", if uni { "↻ Resume" } else { "Resume" })
    } else {
        format!("New · {name}")
    };
    frame.render_widget(overlay_block(title), rect);
    let inner = Rect::new(
        rect.x + 2,
        rect.y + 1,
        rect.width.saturating_sub(4),
        rect.height.saturating_sub(2),
    );
    let buf = frame.buffer_mut();
    let put = |buf: &mut ratatui::buffer::Buffer, x: u16, y: u16, max: u16, s: &str, st: Style| {
        if y < inner.bottom() && x < inner.right() {
            let max = max.min(inner.right() - x);
            buf.set_stringn(x, y, s, usize::from(max), st);
        }
    };
    let hue = |t: Tok| caps.tok(t);
    // The folder line: where it starts, and how to change it. A device's card decides
    // no folder: its types ask next, this default on top.
    let lead = if app.card_open {
        "folder next · default "
    } else {
        "in "
    };
    let plain = if path == "~" {
        path.to_string()
    } else {
        crate::files::decode_path(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let folder = super::safe_label(&super::viewmodel::tilde(
        &plain,
        &device.account,
        device.target.is_none(),
    ));
    let change = if app.provider_loading.contains(&d) {
        "checking agents… · tab folder"
    } else {
        "tab folder"
    };
    let cw = width(change);
    let mut x = inner.x;
    let lw = width(lead);
    x += lw;
    put(buf, inner.x, inner.y, lw, lead, muted());
    let fw = inner.width.saturating_sub(lw + cw + 2);
    let shown = if width(&folder) > fw {
        let keep: String = folder
            .chars()
            .rev()
            .take(usize::from(fw.saturating_sub(1)))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("{}{keep}", if uni { "…" } else { "~" })
    } else {
        folder
    };
    put(
        buf,
        x,
        inner.y,
        fw,
        &shown,
        Style::default().add_modifier(Modifier::BOLD),
    );
    put(
        buf,
        inner.right().saturating_sub(cw),
        inner.y,
        cw,
        change,
        faint(),
    );
    // The folder's running sessions: Up reaches them, Enter attaches.
    let mut y = inner.y + 2;
    if !sessions.is_empty() {
        let on_row = app.card_session.is_some();
        put(
            buf,
            inner.x,
            y,
            inner.width,
            "running here",
            if on_row { accent() } else { muted() },
        );
        let mut x = inner.x;
        let selected = app.card_session.unwrap_or(usize::MAX);
        let first = selected
            .saturating_sub(3)
            .min(sessions.len().saturating_sub(1));
        for (i, s) in sessions
            .iter()
            .enumerate()
            .skip(if on_row { first } else { 0 })
        {
            let tok = super::views::mission::provider_tok(super::views::Provider::of(&s.provider));
            let label = super::session_preview::label(s);
            let dot = if uni { "●" } else { "*" };
            let chip = format!(" {dot} {label} ");
            let w = width(&chip);
            if x + w > inner.right() {
                let more = format!("+{}", sessions.len() - i);
                put(
                    buf,
                    x,
                    y + 1,
                    inner.right().saturating_sub(x),
                    &more,
                    muted(),
                );
                break;
            }
            let st = if i == selected {
                accent().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                hue(tok)
            };
            put(buf, x, y + 1, w, &chip, st);
            x += w + 1;
        }
        y += 3;
    }
    // The cards.
    let [tl, tr, bl, br, h, v] = if uni {
        ["╭", "╮", "╰", "╯", "─", "│"]
    } else {
        ["+", "+", "+", "+", "-", "|"]
    };
    let [stl, str_, sbl, sbr, sh, sv] = if uni {
        ["┏", "┓", "┗", "┛", "━", "┃"]
    } else {
        ["#", "#", "#", "#", "=", "#"]
    };
    for (i, choice) in choices.iter().enumerate() {
        let col = i as u16 % columns;
        let row = i as u16 / columns;
        let cx0 = inner.x + col * (card_w + 1);
        let cy = y + row * card_h;
        let text = card_text(choice, mode(choice.provider), resume);
        let tok = match choice.provider {
            "container" => Tok::Info,
            p => super::views::mission::provider_tok(super::views::Provider::of(p)),
        };
        let active = app.card_session.is_none() && app.dialog_selected == i;
        // The agent's hue is its ink (letter and name) only; the edges are the one
        // focus colour on the selected card and quiet on the rest, as in every chooser.
        let ink = if text.idle { hue(Tok::Faint) } else { hue(tok) };
        let edge = if active {
            accent().add_modifier(Modifier::BOLD)
        } else {
            faint()
        };
        let (a, b, c, e, hh, vv) = if active {
            (stl, str_, sbl, sbr, sh, sv)
        } else {
            (tl, tr, bl, br, h, v)
        };
        let rule = hh.repeat(usize::from(card_w.saturating_sub(2)));
        put(buf, cx0, cy, card_w, &format!("{a}{rule}{b}"), edge);
        put(
            buf,
            cx0,
            cy + card_h - 1,
            card_w,
            &format!("{c}{rule}{e}"),
            edge,
        );
        for r in 1..card_h - 1 {
            put(buf, cx0, cy + r, 1, vv, edge);
            put(buf, cx0 + card_w - 1, cy + r, 1, vv, edge);
        }
        // The letter this look starts it with, set in the top edge.
        let letter = if resume && crate::model::agent(choice.provider).is_some() {
            choice.key.to_ascii_uppercase()
        } else {
            choice.key
        };
        let cap = format!(" {letter} ");
        put(
            buf,
            cx0 + 2,
            cy,
            3,
            &cap,
            if text.idle {
                hue(Tok::Faint)
            } else {
                ink.add_modifier(Modifier::BOLD)
            },
        );
        let body = card_w.saturating_sub(4);
        let name = if resume && !text.idle && crate::model::agent(choice.provider).is_some() {
            format!("{}{}", if uni { "↻ " } else { "<- " }, text.name)
        } else {
            text.name.clone()
        };
        let name_st = if text.idle {
            hue(Tok::Faint)
        } else {
            ink.add_modifier(Modifier::BOLD)
        };
        if card_h == 5 {
            put(buf, cx0 + 2, cy + 1, body, &name, name_st);
            let badge_st = if text.idle {
                hue(Tok::Faint)
            } else if text.badge.ends_with("yolo") {
                super::warn()
            } else {
                muted()
            };
            put(buf, cx0 + 2, cy + 2, body, &text.badge, badge_st);
            put(buf, cx0 + 2, cy + 3, body, &text.other, faint());
        } else {
            put(buf, cx0 + 2, cy + 1, body, &name, name_st);
            let nw = width(&name) + 1;
            let short = text.badge.rsplit(" · ").next().unwrap_or("").to_string();
            if nw + width(&short) < body && !text.idle {
                put(
                    buf,
                    cx0 + 2 + body - width(&short),
                    cy + 1,
                    body,
                    &short,
                    muted(),
                );
            }
        }
    }
    // The keys, as they stand now.
    let letters: Vec<String> = choices.iter().map(|c| c.key.to_string()).collect();
    let capitals: Vec<String> = choices
        .iter()
        .filter(|c| crate::model::agent(c.provider).is_some())
        .map(|c| c.key.to_ascii_uppercase().to_string())
        .collect();
    let shift = if uni { "⇧" } else { "shift+" };
    let help = if app.card_session.is_some() {
        format!(
            "{} attach · {} move · {} cards · esc",
            if uni { "⏎" } else { "enter" },
            if uni { "←→" } else { "h/l" },
            if uni { "↓" } else { "j" }
        )
    } else if resume {
        format!(
            "{} resume · let go of {shift} for new · esc",
            capitals.join(" ")
        )
    } else {
        let up = if sessions.is_empty() {
            String::new()
        } else {
            format!(" · {} running", if uni { "↑" } else { "k" })
        };
        // (Tab's folder change is on the header line, by the folder.)
        let verb = if app.card_open {
            "start · folder next"
        } else {
            "start"
        };
        format!(
            "{} {verb} · {shift}letter resume{up} · esc",
            letters.join(" ")
        )
    };
    let fy = inner.bottom().saturating_sub(1);
    put(
        buf,
        inner.x,
        fy,
        inner.width,
        &help,
        if resume { accent() } else { muted() },
    );
}
