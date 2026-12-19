//! Screens: hub, device, session peek, files, preview, palette, keys, onboarding, join,
//! link policy and help. Each is a plain function over the shared `Cx`.
use super::{fit, fmt, inset, nebula, orbit, tiles, Cx, Size};
use crate::ui::views::{
    caps::Pane, Access, DeviceStatus, EdgeKind, FileKind, LabDevice, LabEdge, LabSession,
    LabTarget, LabView, PreviewKind, TileScroll, Tok,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

type Keys<'k> = Vec<(&'k str, &'k str, &'k str)>;

pub(super) fn draw(cx: &Cx, view: &LabView, buf: &mut Buffer) {
    let a = cx.area;
    // Phones keep a spacer row above the footer so its chips are two rows tall to a thumb.
    let spare = u16::from(cx.touch());
    let body = Rect::new(a.x, a.y + 1, a.width, a.height.saturating_sub(2 + spare));
    let foot = Rect::new(a.x, a.bottom() - 1, a.width, 1);
    match view {
        LabView::Hub => {
            top(cx, buf, &[], true);
            super::hub::hub(cx, buf, body);
            footer(cx, buf, foot, hub_keys(cx));
        }
        LabView::DeviceFocus(id) => {
            let d = cx.s.device(id).or(cx.s.devices.first());
            top(
                cx,
                buf,
                &d.map(Crumb::Dev).into_iter().collect::<Vec<_>>(),
                true,
            );
            if let Some(d) = d {
                cx.on_device.set(true);
                device(cx, buf, body, d);
                cx.on_device.set(false);
            }
            let n = d.map_or(0, |d| cx.s.sessions_on(&d.id).count());
            // `⏎` and the slot keys both attach, so both are on the one chip.
            // (The first slot alone on phones, so the chip reads the same at every size.)
            let k = if cx.touch() { 1 } else { n.clamp(1, 3) };
            let slots: String = std::iter::once(cx.ret().to_string())
                .chain(cx.slots().iter().take(k).map(|c| c.to_string()))
                .collect::<Vec<_>>()
                .join(" ");
            let mut items: Keys = Vec::new();
            // This device's screen is the top: Esc has nowhere to go back to.
            let home = d.is_some_and(|d| d.id == cx.s.viewer);
            // A device that is down or answering late offers its retry verb.
            let retry = d.is_some_and(|d| {
                matches!(
                    d.status,
                    DeviceStatus::Down | DeviceStatus::Stale | DeviceStatus::Unknown
                )
            });
            // No route: files and links are not offered (as nothing can start).
            let routed = !d.is_some_and(|d| d.status == DeviceStatus::Down && d.id != cx.s.viewer);
            let reach: &[(&str, &str, &str)] = if routed {
                &[("f", "files", "files"), ("e", "link", "links")]
            } else {
                &[]
            };
            if cx.touch() {
                // The primary verb first, then the way back; tiles also attach on a tap.
                if n > 0 {
                    items.push((slots.as_str(), "attach", "attach"));
                }
                if retry {
                    items.push(("R", "reload", "retry"));
                }
                if !home {
                    items.push(("esc", "back", "back"));
                }
                items.extend(reach.iter().copied());
                items.push(("H", "devices", "hub"));
                // The destructive verb goes last, never first on a row.
                if n > 0 {
                    items.push(("⌫", "stop", "stop"));
                }
            } else {
                // The way back and to the hub stay in view at 80 columns; peek (a tap
                // on the tile peeks too) and find give way first.
                if n > 0 {
                    items.push((slots.as_str(), "attach", "attach"));
                    if cx.size() >= Size::M {
                        items.push((cx.g("←↑↓→", "hjkl"), "move", ""));
                        items.push(("␣", "peek", "peek"));
                        // Another panel below (the arrows never leave the tiles).
                        if d.is_some_and(|d| d.outside > 0 || cx.s.edges_of(&d.id).next().is_some())
                        {
                            items.push(("ctrl+j/k", "panel", ""));
                        }
                    }
                }
                if retry {
                    items.push(("R", "reload", "retry"));
                }
                items.extend(reach.iter().copied());
                if n > 0 {
                    items.push(("⌫", "stop", "stop"));
                }
                if !home {
                    items.push(("esc", "back", "back"));
                }
                items.extend([
                    ("H", "devices", "hub"),
                    ("-", "last", "last"),
                    ("/", "find", "palette"),
                ]);
            }
            // `⌫` asks inline (`CX_LAB_FOCUS=stop`): a second `⌫` stops, anything else
            // keeps the session. Never `y`, which answers the agent's own approvals.
            if armed(cx) && n > 0 {
                items = STOP_KEYS.to_vec();
            }
            // OUTSIDE CX on show: `U` opens it (the tiles' keys stay as they are).
            if d.is_some_and(|d| d.outside > 0) && cx.c.focus.is_none() && n > 0 {
                let at = items
                    .iter()
                    .position(|(k, _, _)| *k == "H")
                    .unwrap_or(items.len());
                items.insert(at, ("U", "outside", ""));
            }
            let arrows = cx.g("←↑↓→", "hjkl");
            // The OUTSIDE CX popup: move one in, stop it, along the rows, close.
            if cx.c.focus == Some(Pane::Custom("outside")) {
                items = vec![
                    (cx.ret(), "move in", "attach"),
                    (cx.g("↑↓", "jk"), "move", ""),
                    ("⌫", "stop", "stop"),
                    ("esc", "close", "back"),
                ];
            }
            // Its LINKS focused: the link under the selection, how to move, the way back.
            if cx.c.focus == Some(Pane::Graph) {
                items = vec![
                    (cx.ret(), "open", "attach"),
                    (arrows, "move", ""),
                    ("ctrl+j/k", "panel", ""),
                    ("esc", "sessions", "back"),
                    ("H", "devices", "hub"),
                ];
            }
            footer(cx, buf, foot, items);
        }
        LabView::SessionPeek(id) if cx.c.focus != Some(Pane::Custom("peek")) => {
            if let Some(x) = cx.s.session(id).or(cx.s.sessions.first()) {
                attached(cx, buf, x);
            }
        }
        LabView::SessionPeek(id) => {
            let x = cx.s.session(id).or(cx.s.sessions.first());
            let d = x.and_then(|x| cx.s.device(&x.device));
            let mut crumbs: Vec<Crumb> = d.map(Crumb::Dev).into_iter().collect();
            if let Some(x) = x {
                crumbs.push(Crumb::Text(x.title.clone()));
            }
            top(cx, buf, &crumbs, true);
            if let Some(x) = x {
                peek(cx, buf, body, x);
            }
            footer(
                cx,
                buf,
                foot,
                if armed(cx) {
                    STOP_KEYS.to_vec()
                } else if cx.touch() {
                    // The filmstrip tiles are tap targets, so `tab next` is not needed.
                    vec![
                        ("⏎", "attach", "attach"),
                        ("esc", "back", "back"),
                        ("H", "devices", "hub"),
                        ("⌫", "stop", "stop"),
                    ]
                } else {
                    vec![
                        ("⏎", "attach", "attach"),
                        ("t d g q", "jump", ""),
                        ("tab", "next", "peek-next"),
                        ("⌫", "stop", "stop"),
                        ("esc", "back", "back"),
                        ("H", "devices", "hub"),
                    ]
                },
            );
        }
        LabView::Files => {
            // The yazi clone (src/ui/yazi), drawn from the fixture: the app draws the
            // same from its own state (rendering::render_yazi).
            let pv = yazi_files(cx, buf, a);
            if cx.c.focus == Some(Pane::Dialog) {
                send_to(cx, buf, body);
            } else if pv.width > 0 {
                file_preview(cx, buf, pv, false);
            }
        }
        LabView::FilePreview => {
            let d = cx.s.device(&cx.s.files.device);
            let mut crumbs: Vec<Crumb> = d.map(Crumb::Dev).into_iter().collect();
            crumbs.push(Crumb::Text(cx.s.files.cwd.clone()));
            crumbs.push(Crumb::Text(cx.s.files.preview_path.clone()));
            top(cx, buf, &crumbs, true);
            {
                file_preview(cx, buf, body, true);
                footer(
                    cx,
                    buf,
                    foot,
                    vec![
                        ("esc", "back", "back"),
                        ("/", "find", "find"),
                        ("y", "copy path", "copy-path"),
                        ("H", "devices", "hub"),
                    ],
                );
            }
        }
        #[cfg(test)]
        LabView::Palette(q) => {
            top(cx, buf, &[], true);
            super::hub::hub(cx, buf, body);
            footer(cx, buf, foot, hub_keys(cx));
            cx.dim(buf, a);
            palette(cx, buf, a, q, q.chars().count());
        }
        LabView::Secrets => {
            top(cx, buf, &[Crumb::Text("secrets".into())], true);
            secrets(cx, buf, body);
            let keys = match &cx.s.secret_entry {
                Some(e) => vec![
                    (
                        cx.ret(),
                        if e.naming && e.var.is_none() {
                            "next"
                        } else {
                            "save"
                        },
                        "go",
                    ),
                    ("esc", "cancel", "back"),
                ],
                None => vec![
                    // (The card keys there are cards for.)
                    (
                        ["s", "s d", "s d g"][cx.s.secrets.len().clamp(1, 3) - 1],
                        "set",
                        "edit",
                    ),
                    ("h", "new", "secret-new"),
                    ("e", "to sessions", "expose"),
                    ("v", "variable", "variable"),
                    ("esc", "back", "back"),
                ],
            };
            footer(cx, buf, foot, keys);
        }
        LabView::Onboarding => {
            top(cx, buf, &[Crumb::Text("welcome".into())], false);
            onboarding(cx, buf, body);
            footer(
                cx,
                buf,
                foot,
                vec![
                    ("⏎", "connect", "connect"),
                    ("+", "join code", "join"),
                    ("esc", "plain ssh", "skip"),
                ],
            );
        }
        LabView::JoinCode => {
            top(cx, buf, &[Crumb::Text("invite".into())], true);
            join(cx, buf, body);
            footer(
                cx,
                buf,
                foot,
                vec![
                    ("y", "code", "copy-code"),
                    ("Y", "command", "copy-cmd"),
                    ("esc", "done", "back"),
                    // Shifted: a new code revokes one that may already be shared.
                    ("R", "new code", "new-code"),
                ],
            );
        }
        LabView::EdgeEditor(id) => {
            // The opener first, as the sheet names them.
            let ends = edge_of(cx, id).and_then(|(e, flipped)| {
                let (a, b) = (cx.s.device(&e.from)?, cx.s.device(&e.to)?);
                Some(if flipped { (b, a) } else { (a, b) })
            });
            let crumbs: Vec<Crumb> = ends.map(|(a, b)| Crumb::Link(a, b)).into_iter().collect();
            top(cx, buf, &crumbs, true);
            edge_editor(cx, buf, body, id);
            // The lanes above name their keys; the footer keeps the rest.
            let mut items: Keys = vec![("u", "undo", "undo"), ("esc", "done", "back")];
            if cx.size() >= Size::M {
                items.insert(0, ("j k", "lane", "lane"));
            }
            footer(cx, buf, foot, items);
        }
        LabView::Help => {
            top(cx, buf, &[Crumb::Text("help".into())], true);
            help(cx, buf, body);
            footer(cx, buf, foot, vec![("esc", "close", "back")]);
        }
    }
}

enum Crumb<'a> {
    Dev(&'a LabDevice),
    /// A link: both ends' keycaps around `⇄`.
    Link(&'a LabDevice, &'a LabDevice),
    Text(String),
}

/// Top bar: wordmark, breadcrumb (every segment is a tap target), then global evidence.
fn top(cx: &Cx, buf: &mut Buffer, crumbs: &[Crumb], status: bool) {
    let a = cx.area;
    let y = a.y;
    let mut x = a.x + 1;
    x += cx.put(
        buf,
        x,
        y,
        2,
        "cx",
        cx.st(Tok::Accent).add_modifier(Modifier::BOLD),
    );
    cx.hit(Rect::new(a.x, y, 3, 1), "hub");
    let right_w = if status { right_status(cx, buf, y) } else { 0 };
    let limit = a.right().saturating_sub(right_w + 2);
    for (i, c) in crumbs.iter().enumerate() {
        if x + 4 >= limit {
            break;
        }
        x += cx.put(buf, x, y, 3, cx.g(" › ", " / "), cx.ink(Tok::Faint, 1.0));
        let x0 = x;
        match c {
            // On a phone a device crumb before the last one is its keycap alone.
            Crumb::Dev(d) if cx.size() == Size::Xs && i + 1 < crumbs.len() => {
                x += cx.dchip(buf, x, y, d, false);
                cx.hit(Rect::new(x0, y, x - x0, 1), format!("device:{}", d.id));
            }
            Crumb::Dev(d) => {
                x += cx.dchip(buf, x, y, d, false);
                x += 1;
                let room = limit.saturating_sub(x);
                x += cx.put(
                    buf,
                    x,
                    y,
                    room,
                    &fit(&d.name, room as usize, cx.uni()),
                    cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
                );
                cx.hit(Rect::new(x0, y, x - x0, 1), format!("device:{}", d.id));
            }
            Crumb::Link(p, q) => {
                x += cx.dchip(buf, x, y, p, false);
                x += cx.put(buf, x, y, 4, cx.g(" ⇄ ", " <> "), cx.ink(Tok::Fg, 0.8));
                x += cx.dchip(buf, x, y, q, false);
                if cx.size() >= Size::S {
                    x += cx.put(buf, x, y, 6, " link", cx.ink(Tok::Muted, 0.9));
                }
            }
            Crumb::Text(t) => {
                let room = limit.saturating_sub(x);
                x += cx.put(
                    buf,
                    x,
                    y,
                    room,
                    &fit(t, room as usize, cx.uni()),
                    cx.ink(Tok::Fg, 0.9),
                );
                if i + 1 < crumbs.len() {
                    cx.hit(Rect::new(x0, y, x - x0, 1), "back");
                }
            }
        }
    }
    if crumbs.is_empty() && cx.size() >= Size::S {
        // The hub's focused zone (Tab flips it).
        let zone = if cx.c.focus == Some(Pane::Sessions) {
            cx.g("› sessions", "/ sessions")
        } else {
            cx.g("› network", "/ network")
        };
        cx.put(
            buf,
            x + 1,
            y,
            limit.saturating_sub(x + 1),
            zone,
            cx.ink(Tok::Muted, 0.8),
        );
    }
}

/// Right side of the top bar; returns its width.
fn right_status(cx: &Cx, buf: &mut Buffer, y: u16) -> u16 {
    let s = cx.s;
    let a = cx.area;
    let up = s.devices.iter().filter(|d| cx.up(d)).count();
    let down = s.devices.len() - up;
    let mut parts: Vec<(String, Style, &str)> = Vec::new();
    // Parts are placed right to left; an alert outranks the transfer readout.
    if let Some(n) = s.notifications.iter().max_by_key(|n| n.kind as u8) {
        let tok = match n.kind {
            crate::ui::views::NoticeKind::Err => Tok::Err,
            crate::ui::views::NoticeKind::Warn => Tok::Warn,
        };
        // The ticker above the footer says what and how to fix it; here only the count.
        let text = format!("{} {}", cx.g("▲", "^"), s.notifications.len());
        parts.push((text, cx.st(tok), "notices"));
    }
    if let Some(t) = s.transfers.first().filter(|_| cx.size() >= Size::S) {
        let pct = t.done as f32 / t.total.max(1) as f32;
        let rate = t.rate_hist.last().copied().unwrap_or(0.0);
        let text = if cx.size() >= Size::M {
            format!(
                "{} {} {:.0}% {}/s",
                cx.g("⇣", "dl"),
                t.path.rsplit('/').next().unwrap_or(""),
                pct * 100.0,
                fmt::bytes(rate as u64)
            )
        } else {
            format!("{} {:.0}%", cx.g("⇣", "dl"), pct * 100.0)
        };
        parts.push((text, cx.st(Tok::Info), "transfers"));
    }
    let dot = if down == 0 {
        cx.st(Tok::Ok)
    } else {
        cx.st(Tok::Muted)
    };
    parts.push((
        if cx.uni() {
            format!("● {up}/{}", s.devices.len())
        } else {
            format!("{up}/{} up", s.devices.len())
        },
        dot,
        "devices",
    ));
    let mut x = a.right().saturating_sub(1);
    let mut used = 0u16;
    if cx.size() >= Size::S {
        let w = cx.keycap(buf, x.saturating_sub(3), y, 3, "?", cx.key_style());
        cx.hit(Rect::new(x - w, y, w, 1), "help");
        x = x.saturating_sub(w + 2);
        used += w + 2;
    }
    for (t, st, act) in parts {
        let w = super::width(&t, cx.uni());
        if used + w + 3 > a.width / 2 {
            break;
        }
        cx.put_r(buf, x, y, &t, st);
        cx.hit(Rect::new(x - w, y, w, 1), act);
        x = x.saturating_sub(w + 2);
        used += w + 2;
    }
    used + 1
}

/// Footer chips, most important first. Phones keep the row above the footer free, so a
/// footer that does not fit wraps its tail into it instead of dropping verbs; a single
/// row keeps two-row thumb targets.
fn footer(cx: &Cx, buf: &mut Buffer, r: Rect, items: Keys) {
    // One label per key: what the screen above already offers (`+ invite a device`,
    // `r retry`, a `/ +N more` chip) leaves the footer.
    let drawn = |a: &str| cx.hits.borrow().iter().any(|t| t.action == a);
    let chip = drawn("palette:sessions");
    let items: Keys = items
        .into_iter()
        .filter(|(k, _, a)| !(chip && *k == "/") && !(matches!(*a, "invite" | "retry") && drawn(a)))
        .map(|(k, l, a)| {
            // One label set everywhere (`␣ ⏎ ⌫`, words in ASCII).
            let k = cx.key_label(k);
            // Labels stay whole (a phone footer wraps to a second row instead), so a
            // chip never loses the word that gives it meaning (`esc plain ssh`).
            (k, l, a)
        })
        .collect();
    let (x0, mut right) = (r.x + 1, r.right().saturating_sub(1));
    // The corner satellite: while work runs somewhere and the ambient life plays, a
    // dot circles in the bottom-right cell (the chips keep clear of it).
    let mo = cx.c.motion;
    if mo.alive()
        && cx.uni()
        && cx
            .s
            .sessions
            .iter()
            .any(|x| x.state == crate::ui::views::SessionState::Working)
    {
        const ORBIT: [&str; 8] = ["⠁", "⠈", "⠐", "⠠", "⢀", "⡀", "⠄", "⠂"];
        let g = ORBIT[(mo.phase() % 8) as usize];
        cx.put(buf, right, r.y, 1, g, cx.st(Tok::Accent));
        right = right.saturating_sub(3);
    }
    // How many of `items` fit one row (as `chips` spaces them).
    let fits = |items: &[(&str, &str, &str)]| {
        let mut x = x0;
        let mut n = 0;
        for it in items {
            let need = cx.chips_w(std::slice::from_ref(it));
            if x + need - 1 - cx.chip_gap() > right {
                break;
            }
            x += need;
            n += 1;
        }
        n
    };
    // One row: what does not fit gives way from the end, but `? help` stays, so the
    // keys that did not fit are one key away.
    let mut items = items;
    if !cx.touch() {
        while fits(&items) < items.len() && items.len() > 1 {
            let help = items.iter().position(|(k, _, _)| *k == "?");
            let drop = match help {
                Some(h) if h + 1 == items.len() => h - 1,
                _ => items.len() - 1,
            };
            items.remove(drop);
        }
    }
    let fit_n = fits(&items);
    if cx.touch() && fit_n < items.len() && r.y > cx.area.y + 1 {
        // Read top to bottom in priority order: the primary verb leads the upper row.
        // The rows are balanced (no lone chip below) when the rest still fits.
        let half = items.len().div_ceil(2).min(fit_n);
        let fit_n = if fits(&items[half..]) == items.len() - half {
            half
        } else {
            fit_n
        };
        cx.chips_h(buf, x0, r.y - 1, right, &items[..fit_n], 1);
        cx.chips_h(buf, x0, r.y, right, &items[fit_n..], 1);
    } else {
        let th = if cx.touch() { 2 } else { 1 };
        cx.chips_h(buf, x0, r.y, right, &items, th);
    }
}

/// Hub footer. Device letters are printed on every node, so they get no chip; `⏎` says
/// what it does to the focused zone (a device opens, a session attaches).
fn hub_keys(cx: &Cx) -> Keys<'static> {
    if armed(cx) {
        return STOP_KEYS.to_vec();
    }
    // The picker: a letter (or `⏎` on the selected node) opens a device, `esc` goes
    // back to the one it was opened from (`-` re-attaches the last detached session).
    let mut v: Keys = vec![
        ("⏎", "open", "open"),
        ("e", "link", "links"),
        ("esc", "back", "back"),
        ("-", "last", "last"),
    ];
    if cx.touch() {
        // Phones tap nodes and rows directly; `e` stays keyboard-only. `-` stays: it is
        // the cheapest re-attach.
        v.retain(|(k, _, _)| *k != "e");
    }
    v.extend([
        ("/", "find", "palette"),
        ("+", "invite", "invite"),
        ("K", "secrets", "secrets"),
        ("?", "help", "help"),
    ]);
    v
}

// ------------------------------------------------------------------------------ hub

/// A zone header: the spaced label, then a faint rule up to `right`. Returns the x after
/// the label so callers can put a legend on the rule.
pub(super) fn zone(
    cx: &Cx,
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    text: &str,
    focused: bool,
) -> u16 {
    let w = cx.label(buf, x, y, right.saturating_sub(x), text, focused);
    cx.rule(buf, x + w + 1, right, y);
    x + w
}

/// `/ +9 more` ending at `right`: sessions without a tile (or past the key pool) are a
/// find away, by key or tap. Returns its width (0 when nothing is hidden).
pub(super) fn more_chip(cx: &Cx, buf: &mut Buffer, right: u16, y: u16, hidden: usize) -> u16 {
    if hidden == 0 {
        return 0;
    }
    // `›` (goes on) in Unicode; ASCII keeps the words (`>` is selection).
    let text = format!("+{hidden} more{}", cx.g(" ›", ""));
    let (kw, tw) = (cx.key_w("/"), super::width(&text, cx.uni()));
    let x = right.saturating_sub(kw + 1 + tw);
    cx.fill(
        buf,
        Rect::new(x.saturating_sub(1), y, right - x + 1, 1),
        Style::default(),
    );
    cx.keycap(buf, x, y, kw, "/", cx.key_style());
    cx.put(buf, x + kw + 1, y, tw, &text, cx.st(Tok::Muted));
    cx.hit(Rect::new(x, y, right - x, 1), "palette:sessions");
    right - x + 1
}

// --------------------------------------------------------------------------- device

/// A session tile's least height: its header, seven lines of its screen, its caption.
const TILE_MIN: u16 = 9;
/// The LINKS map's least rows when sessions need the room: its rule and a small map.
const LINKS_MIN: u16 = 8;

fn device(cx: &Cx, buf: &mut Buffer, r: Rect, d: &LabDevice) {
    let s = cx.s;
    let sz = cx.size();
    // The header's own rows (identity, then the cpu chart and gauges beside it).
    let head_h: u16 = match sz {
        Size::Xs => 3,
        _ => 4,
    };
    let head = Rect::new(r.x + 1, r.y + 1, r.width.saturating_sub(2), head_h);
    device_header(cx, buf, head, d);
    let right = r.right().saturating_sub(1);
    let main = Rect::new(
        r.x + 1,
        head.bottom() + 2,
        r.width.saturating_sub(2),
        r.bottom().saturating_sub(head.bottom() + 2),
    );
    // Its tiles, then (OUTSIDE CX open) its outside terminals' rows: `selected` counts
    // both, in that order.
    let all: Vec<&LabSession> = s.sessions_on(&d.id).collect();
    let list: Vec<&LabSession> = all.iter().copied().filter(|x| !x.outside_row).collect();
    let rows: Vec<&LabSession> = all.iter().copied().filter(|x| x.outside_row).collect();
    let links_n = s.edges_of(&d.id).count() as u16;
    // LINKS as the last frame drew it here: the list, it stays until the map has room
    // to spare (`nebula::whole`).
    let dev = TileScroll::id(&d.id);
    let was_list = matches!(cx.c.motion.links, Some(l) if l.device == dev && l.list);
    // The device's own neighbourhood (same schematic, one hop) under its sessions.
    // The fan is a star (links on both sides), so it needs half the rows of its links.
    let fan_want = if links_n == 0 {
        0
    } else if cx.touch() {
        // Phones list one row per link.
        links_n
    } else {
        // The hub's map seen from this device, in up to a third of the screen, with
        // two rows of air either side for its orbit rings (as the hub keeps).
        // (Large screens give the map two fifths: it is the screen's picture.)
        let most = if sz == Size::L {
            r.height * 2 / 5
        } else {
            r.height / 3
        }
        .max(5);
        let gh = nebula::height(cx, Rect::new(r.x, r.y, r.width, most), &d.id, 0);
        let band = Rect::new(r.x, r.y, r.width, gh.min(most));
        if nebula::whole(cx, band, &d.id, 0, was_list) {
            (gh + 4).min(most)
        } else {
            // No room for the map whole: its list, a row per link (as the reserves
            // below add its rule and air, four rows, to this).
            nebula::roster_rows(cx, &d.id, r.width.saturating_sub(4)).max(1)
        }
    };
    // Its LINKS focused (Tab, or down from the bottom tiles): `selected` is the link,
    // and no tile is picked.
    let links_focus = cx.c.focus == Some(Pane::Graph);
    let link_sel = links_focus
        .then(|| s.link_at(&d.id, cx.c.selected))
        .flatten();
    // The panel with the focus: LINKS, an OUTSIDE CX row, else SESSIONS (its tile).
    let on_rows = !links_focus && (list.len()..all.len()).contains(&cx.c.selected);
    let sel = if links_focus || on_rows {
        usize::MAX
    } else {
        cx.c.selected
    };
    let row_sel = on_rows.then(|| cx.c.selected - list.len());
    let sessions_focus = !links_focus && !on_rows;
    // OUTSIDE CX: a quiet `U N outside` chip at the SESSIONS rule's end (no row of
    // its own); `U` opens it as a popup over the screen (`outside_popup`).
    let outside_open = d.outside > 0 && d.outside_open && !rows.is_empty();
    // (Phones keep a folded rule: their tap target, with no `U` to press.)
    let outside_h: u16 = if d.outside > 0 && cx.touch() { 2 } else { 0 };
    // The start row is one row under the tiles (`start c claude x codex s shell n new…`), so the
    // sessions take the full width; with none, the launch panel (no card) takes their
    // place, one row under the header, and the links take every row it leaves.
    let mut shown = 0;
    // Tile rows scrolled past above (the selection's row stays in view).
    let mut above = 0usize;
    let used = if list.is_empty() {
        // Nothing runs: the launch panel, then the links right under it.
        let reserve = outside_h + if fan_want > 0 { fan_want + 4 } else { 0 };
        let room = main.height.saturating_sub(reserve).max(3.min(main.height));
        let pr = Rect::new(main.x - 1, main.y, main.width + 1, room);
        launch_panel(cx, buf, pr, d) + 1
    } else if sz == Size::Xs {
        // The links keep a row each plus their zone rule; the rest goes to the tiles.
        let reserve = outside_h + if links_n > 0 { links_n + 1 } else { 0 };
        cx.tile_cols.set(1);
        // Rows in view follow the selection, else (another panel focused) stay on
        // the tile they last showed.
        let sc = cx.c.scroll;
        let dev = TileScroll::id(&d.id);
        let anchor = if sel < list.len() {
            sel
        } else {
            list.iter()
                .position(|x| sc.device == dev && TileScroll::id(&x.id) == sc.seen)
                .unwrap_or(0)
        };
        cx.scroll.set(Some(TileScroll {
            device: dev,
            seen: list.get(anchor).map_or(0, |x| TileScroll::id(&x.id)),
            glide: sc.glide,
            ..TileScroll::default()
        }));
        let (used, n, first) = device_sessions_rows(cx, buf, main, &list, sel, anchor, reserve, d);
        shown = n;
        above = first;
        used
    } else {
        let tiles_n = list.len() as u16;
        // Two wide columns keep an agent's lines readable; three only from 160 columns
        // (each still over 50 wide).
        let cols = if sz == Size::L { 3 } else { 2 }.min(tiles_n);
        cx.tile_cols.set(usize::from(cols));
        let gap = 2u16;
        let sw = (main.width + gap) / cols - gap;
        let rows_n = tiles_n.div_ceil(cols);
        // The rows under the rule, less the start row and OUTSIDE CX, less the LINKS map.
        let free = main.height.saturating_sub(2 + outside_h);
        let room_less = |links: u16| free.saturating_sub(if fan_want > 0 { links } else { 0 });
        // A tile never shrinks below TILE_MIN rows (seven lines of its screen: an
        // agent's last step, its result and its prompt). Tiles that do not fit beside
        // the full map take its rows down to LINKS_MIN (its rule and a small map), then
        // scroll by whole rows; a screen too short for even that gives tiles every row.
        let fits = |room: u16| (room + 1) / (TILE_MIN + 1);
        let mut room = room_less(fan_want + 4);
        if fits(room) < rows_n {
            room = room_less(LINKS_MIN.min(fan_want + 4));
        }
        // Still no tile: LINKS keeps its rule and a row (its strip; with the tiles' gap
        // row, three), else every row goes to the tiles.
        if fits(room) == 0 && fan_want > 0 {
            room = free.saturating_sub(3);
        }
        if fits(room) == 0 {
            room = free;
        }
        // Up to a calm height (rows past it go to the map below).
        let th = ((room + 1) / fits(room).clamp(1, rows_n))
            .saturating_sub(1)
            .clamp(5, 16);
        let fit = ((room + 1) / (th + 1)).max(1);
        // The tiles scroll by lines through a window of the rows that fit (always a
        // row left for the launch keys: a full screen still starts one).
        let stride = th + 1;
        let view_h = (rows_n.min(fit) * stride)
            .saturating_sub(1)
            .min(main.height.saturating_sub(2 + outside_h));
        let content = (rows_n * stride).saturating_sub(1);
        let sel_top = (sel < list.len()).then(|| (sel as u16 / cols) * stride);
        let sel_id = list.get(sel).map(|x| x.id.as_str());
        let sc = scrolled(cx, &d.id, sel_id, sel_top, th, stride, view_h, content);
        let view = Rect::new(main.x, main.y, main.width, view_h);
        let mut bottom = main.y;
        let mut drawn_any = false;
        for (i, x) in list.iter().enumerate() {
            let (ci, row) = (i as u16 % cols, i as u16 / cols);
            let top = i32::from(row * stride) - i32::from(sc.shown);
            if top + i32::from(th) <= 0 {
                above += 1;
                continue;
            }
            if top >= i32::from(view_h) {
                break;
            }
            drawn_any = true;
            shown += 1;
            let x0 = main.x + ci * (sw + gap);
            clipped(cx, buf, view, x0, sw, top, th, |buf, tr| {
                tiles::thumb(cx, buf, tr, x, (i == sel).then_some(true));
                if i == sel && armed(cx) {
                    stop_confirm(cx, buf, tr, x);
                }
                // A stale tile sits back (the selected one stays clear to read).
                cx.fade(
                    buf,
                    tr,
                    x.leaving.max(if (x.stale || x.handed_off) && i != sel {
                        330
                    } else {
                        0
                    }),
                );
            });
            if ci + 1 < cols && i + 1 < tiles_n as usize {
                let y0 = top.max(0) as u16;
                let y1 = (top + i32::from(th)).min(i32::from(view_h)) as u16;
                cx.vsep(buf, x0 + sw, view.y + y0, y1.saturating_sub(y0));
            }
        }
        if drawn_any {
            bottom = view.bottom() + 1;
        }
        if bottom < main.bottom() {
            new_row(cx, buf, main.x, bottom, main.right(), d);
            bottom += 2;
        }
        bottom - main.y
    };
    // Sessions without a key: `/ +9 more` (the rest scroll into view).
    let keyless = list.iter().filter(|x| x.key.is_none()).count();
    let mut hw = more_chip(cx, buf, right, main.y.saturating_sub(1), keyless);
    // Terminals outside cx, folded: tucked at the rule's end, `U` (or a tap) opens them.
    if d.outside > 0 && !cx.touch() {
        let act = format!("outside:{}", d.id);
        let label = format!("{} outside", d.outside);
        let chip = [("U", label.as_str(), act.as_str())];
        let cw = cx.chips_w(&chip);
        let x0 = right.saturating_sub(hw + cw + 1);
        if x0 > main.x + 24 {
            let y = main.y.saturating_sub(1);
            cx.fill(
                buf,
                Rect::new(x0.saturating_sub(1), y, cw + 2, 1),
                Style::default(),
            );
            cx.chips(buf, x0, y, right.saturating_sub(hw), &chip);
            hw += cw + 2;
        }
    }
    let below = list.len().saturating_sub(above + shown);
    let label = if list.is_empty() {
        "SESSIONS".to_string()
    } else {
        format!("SESSIONS {}", list.len())
    };
    let lx = zone(
        cx,
        buf,
        main.x,
        main.y.saturating_sub(1),
        right.saturating_sub(hw),
        &label,
        sessions_focus,
    );
    // Scrolled: how many tiles lie above and below the ones in view, on the rule.
    let mut lx = lx;
    if above + below > 0 {
        let t = match (above, below) {
            (0, b) => format!(" {} {b} more ", cx.g("↓", "v")),
            (a, 0) => format!(" {} {a} more ", cx.g("↑", "^")),
            (a, b) => format!(" {} {a}  {} {b} ", cx.g("↑", "^"), cx.g("↓", "v")),
        };
        lx += 1 + cx.put(buf, lx + 1, main.y - 1, 20, &t, cx.ink(Tok::Muted, 0.9));
    }
    // Sessions idle for days: how many, on the rule (`⌫ *` on one stops them all).
    let stale = list.iter().filter(|x| x.stale).count();
    if stale > 0 {
        let t = format!(" {} {stale} stale ", cx.g("◇", "-"));
        lx += 1 + cx.put(buf, lx + 1, main.y - 1, 16, &t, cx.ink(Tok::Warn, 0.7));
    }
    // Said on the rule, not as a row of its own.
    let quiet = list.is_empty() && (d.status != DeviceStatus::Down || d.id == s.viewer);
    if quiet {
        let t = " nothing running ";
        cx.put(buf, lx + 1, main.y - 1, 17, t, cx.ink(Tok::Muted, 0.8));
    }
    // Other devices' sessions waiting on you, at the rule's end: `H` picks the device.
    let from = if quiet { lx + 19 } else { lx + 2 };
    elsewhere(
        cx,
        buf,
        from,
        main.y.saturating_sub(1),
        right.saturating_sub(hw + 1),
        d,
    );
    let mut fy = main.y + used;
    if d.outside > 0 && cx.touch() && fy < r.bottom() {
        fy += outside_panel(cx, buf, main.x, fy, right, r.bottom(), d, &[], None);
    }
    let edges: Vec<&LabEdge> = s.edges_of(&d.id).collect();
    if cx.touch() && links_n > 0 && fy + 2 <= r.bottom() {
        // Phones: one plain row per link (a star of bare letters would read as keys).
        zone(cx, buf, main.x, fy, right, "LINKS", false);
        cx.hit(Rect::new(main.x, fy, 12, 1), "links");
        let rows = Rect::new(
            main.x,
            fy + 1,
            main.width,
            r.bottom().saturating_sub(fy + 1),
        );
        link_list(cx, buf, rows, d, &edges);
    } else if links_n > 0 && fy + 2 <= r.bottom() {
        // The map is the screen's picture under its `LINKS` rule (dim until Tab gives
        // it the keys: a panel you can reach is named); the rule is its tap target.
        zone(cx, buf, main.x, fy, right, "LINKS", links_focus);
        cx.hit(Rect::new(main.x, fy, 12, 1), "links");
        // The map seen from this device, in the rows left under its rule: its device
        // letters work here too, so a node is a tap target (that device's screen); each
        // link's numbers are one `e` and its letter away (the edge editor).
        let band = Rect::new(r.x, fy + 2, r.width, r.bottom().saturating_sub(fy + 3));
        // The map grows into the rows it has (its rings are capped), so no void opens
        // between the sessions and the picture.
        let tall = if sz >= Size::M { band.height } else { 0 };
        let sel = link_sel.unwrap_or(d.id.as_str());
        let list = !nebula::whole(cx, band, &d.id, tall, was_list);
        // Changing form (a session started, the screen resized, another device's
        // screen), the new form comes in: from nothing on the frame that first draws
        // it, then as far as the app's clock says.
        cx.links.set(Some((dev, list)));
        let come = match cx.c.motion.links {
            Some(l) if l.device == dev && l.list == list => l.t,
            Some(l) if l.list != list => 0,
            _ => 1000,
        };
        if !list {
            nebula::draw(cx, buf, band, &d.id, sel, links_focus, tall);
            // The map fades up into its place.
            let e = super::ease_out(f32::from(come) / 1000.0);
            cx.fade(buf, band, ((1.0 - e) * 1000.0) as u16);
        } else {
            // Too few rows for the map whole: its links as a list, with a row of air
            // above where there is room for it.
            let below = r.bottom().saturating_sub(fy + 1);
            let n = nebula::roster_rows(cx, &d.id, main.width).min(below);
            let top = if below >= n + 2 { fy + 2 } else { fy + 1 };
            let h = r.bottom().saturating_sub(top + u16::from(below >= n + 2));
            let rows_r = Rect::new(main.x, top, main.width, h.max(1));
            nebula::roster(cx, buf, rows_r, &d.id, sel, links_focus, come);
        }
    } else if links_n == 0 && s.devices.len() == 1 && fy + 2 <= r.bottom() {
        // The only device: its network is itself, at the middle of its quiet orbits
        // (the welcome page's picture; the panel above offers `+ invite`), so the
        // screen is not a panel over a void.
        let lx = zone(cx, buf, main.x, fy, right, "LINKS", false);
        cx.put(buf, lx + 1, fy, 10, " none yet ", cx.ink(Tok::Muted, 0.8));
        let h = r.bottom().saturating_sub(fy + 3);
        if !cx.touch() && h >= 5 {
            nebula::welcome(cx, buf, Rect::new(r.x, fy + 2, r.width, h), d);
        }
    }
    if outside_open {
        outside_popup(cx, buf, r, d, &rows, row_sel);
    }
}

/// OUTSIDE CX, open (`U`): a card over the dimmed screen listing the device's
/// terminals outside cx that it could move in, newest first: what runs there, where,
/// and how long ago it was busy; whether `⏎` can move one in (or why not); its keys.
/// It rises into place as it opens, its rows unrolling (`Motion::pop`). A tap beside
/// it closes it; a tap on a row selects it, on the selected one moves it in.
fn outside_popup(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    d: &LabDevice,
    rows: &[&LabSession],
    sel: Option<usize>,
) {
    let act = format!("outside:{}", d.id);
    cx.dim(buf, r);
    cx.clear_hits();
    cx.hit(r, act.clone());
    let cap = usize::from(r.height.saturating_sub(8)).clamp(1, 8);
    let shown = rows.len().min(cap);
    let w = r.width.saturating_sub(4).min(84);
    let h = (shown as u16 + 6).min(r.height);
    if w < 24 || h < 5 {
        return;
    }
    // Rising: a couple of rows below its place, coming up as it fades in.
    let k = cx.c.motion.pop.map_or(1.0, |t| f32::from(t) / 1000.0);
    let e = super::ease_out(k);
    let lift = ((1.0 - e) * 2.0).round() as u16;
    let top = r.y + r.height.saturating_sub(h) * 2 / 5;
    let card = Rect::new(
        r.x + (r.width - w) / 2,
        (top + lift).min(r.bottom().saturating_sub(h)),
        w,
        h,
    );
    panel(cx, buf, card);
    let (x, right) = (card.x + 2, card.right().saturating_sub(2));
    // Title: what this is and where, then (right) how many.
    let y = card.y + 1;
    let tx = x + cx.put(
        buf,
        x,
        y,
        12,
        "outside cx",
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    );
    let on = format!(" on {}", d.name);
    cx.put(
        buf,
        tx,
        y,
        right.saturating_sub(tx),
        &on,
        cx.ink(Tok::Muted, 0.9),
    );
    let n = if rows.len() == 1 {
        "1 terminal".to_string()
    } else {
        format!("{} terminals", rows.len())
    };
    cx.put_r(buf, right, y, &n, cx.ink(Tok::Muted, 0.8));
    // The rows, the selection kept in view.
    let at = sel.unwrap_or(0);
    let first = (at + 1).saturating_sub(shown).min(rows.len() - shown);
    let pw = rows
        .iter()
        .map(|r| r.provider.id().len())
        .max()
        .unwrap_or(5) as u16;
    for (k, (i, row)) in rows.iter().enumerate().skip(first).take(shown).enumerate() {
        let yy = card.y + 3 + k as u16;
        let line = Rect::new(card.x + 1, yy, card.width.saturating_sub(2), 1);
        let picked = sel == Some(i);
        let ink = if picked {
            cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD)
        } else {
            cx.ink(Tok::Muted, 0.95)
        };
        // The picked row: a faint accent wash where colours blend, else a `›` mark.
        if picked && cx.tc() {
            cx.fill(
                buf,
                line,
                cx.rgb_bg(super::mix(cx.bg0(), cx.rgb(Tok::Accent), 0.16)),
            );
        } else if picked {
            cx.put(buf, line.x, yy, 1, cx.g("›", ">"), cx.st(Tok::Accent));
        }
        let (p, tok) = cx.prov(row);
        let pst = if picked {
            cx.st(tok).add_modifier(Modifier::BOLD)
        } else {
            cx.st(tok)
        };
        cx.put(buf, x, yy, pw, p, pst);
        // The age at the right; the stop question there while `⌫` arms.
        let tail = if picked && armed(cx) {
            format!("stop it?  {} again, any key keeps it", cx.g("⌫", "bksp"))
        } else {
            fmt::age(row.last_activity_secs)
        };
        let tw = super::width(&tail, cx.uni());
        let tst = if picked && armed(cx) {
            cx.st(Tok::Warn)
        } else {
            cx.ink(Tok::Muted, 0.8)
        };
        let tx = right.saturating_sub(tw);
        cx.put(buf, tx, yy, tw, &tail, tst);
        let fx = x + pw + 2;
        let room = tx.saturating_sub(fx + 2);
        let cwd = super::fit_left(&row.cwd, usize::from(room), cx.uni());
        cx.put(buf, fx, yy, room, &cwd, ink);
        cx.fade(
            buf,
            line,
            row.leaving.max(nebula::unroll(
                cx.c.motion.pop.unwrap_or(1000),
                k as u16,
                shown as u16,
            )),
        );
        cx.hit(line, format!("outside-row:{}:{}", d.id, row.id));
    }
    if rows.len() > shown {
        let t = format!("+{} more", rows.len() - shown);
        cx.put_r(buf, right, card.y + 2, &t, cx.ink(Tok::Muted, 0.7));
    }
    // Why `⏎` can't simply move them in (the same for every row of a device), then
    // keys; a plain `⏎ adopt` says no more than the chip beside it.
    let fy = card.bottom().saturating_sub(2);
    let how = rows
        .first()
        .and_then(|r| r.note.as_deref())
        .and_then(|n| n.lines().next())
        .map(|n| n.trim_start_matches("outside cx · "))
        .filter(|n| !n.starts_with('⏎') || n.contains("install"))
        .unwrap_or_default()
        .to_string();
    let chips = [
        (cx.ret(), "move in", ""),
        ("⌫", "stop", ""),
        ("esc", "close", act.as_str()),
    ];
    let cw = cx.chips_w(&chips);
    let kx = right.saturating_sub(cw);
    cx.chips(buf, kx, fy, right, &chips);
    let room = kx.saturating_sub(x + 2);
    let how = super::fit(&how, usize::from(room), cx.uni());
    cx.put(buf, x, fy, room, &how, cx.ink(Tok::Muted, 0.75));
    // Fading in as it rises (the dimmed screen under it is there at once).
    cx.fade(buf, card, ((1.0 - e) * 700.0) as u16);
}

/// Phone links: the far end's name, its policy seen from `d` and the rtt (or why not),
/// on fixed columns sized to the longest name; the loss goes first when rows are short.
/// Rows, not options: a link opens with `e` (no letter per link).
fn link_list(cx: &Cx, buf: &mut Buffer, r: Rect, d: &LabDevice, edges: &[&LabEdge]) {
    let other = |e: &LabEdge| {
        let id = if e.from == d.id { &e.to } else { &e.from };
        cx.s.device(id)
    };
    let name_w = edges
        .iter()
        .filter_map(|e| other(e))
        .map(|o| super::width(&o.name, cx.uni()))
        .max()
        .unwrap_or(0);
    // A link closed both ways already says `off` in its policy column: its tail is just
    // the last value seen, so the names keep their room.
    let tail = |e: &LabEdge, loss: bool| {
        let t = link_tail(cx, e, loss);
        match t.split_once("last ") {
            Some((_, ms)) => format!("last {ms}"),
            None => t,
        }
    };
    let tail_w = |loss: bool| {
        edges
            .iter()
            .map(|e| super::width(&tail(e, loss), cx.uni()))
            .max()
            .unwrap_or(0)
    };
    // name, policy (up to 7), then the evidence right-aligned.
    let loss = name_w + 1 + 7 + 2 + tail_w(true) < r.width;
    let room = r.width.saturating_sub(tail_w(loss) + 11).min(name_w);
    for (i, e) in edges.iter().enumerate() {
        let y = r.y + i as u16;
        if y >= r.bottom() {
            break;
        }
        let Some(o) = other(e) else {
            continue;
        };
        let pol = orbit::policy(cx, e, e.from == d.id, false);
        let x = r.x + 1;
        cx.put(
            buf,
            x,
            y,
            room,
            &fit(&o.name, room as usize, cx.uni()),
            cx.ink(Tok::Fg, 0.9),
        );
        cx.put(buf, x + room + 1, y, 7, &pol, cx.st(Tok::Muted));
        cx.put_r(buf, r.right(), y, &tail(e, loss), cx.st(Tok::Muted));
    }
}

/// A link's evidence: its rtt and loss, why there is none (closed, no reply), or the
/// last value seen.
fn link_tail(cx: &Cx, e: &LabEdge, loss: bool) -> String {
    let last = e.rtt_hist.iter().rev().flatten().next().copied();
    let closed = e.forward == Access::Denied && e.reverse == Access::Denied;
    match (e.up, closed, e.rtt_ms) {
        (true, true, _) => match last {
            Some(ms) => format!("closed {} last {}", cx.g("·", "-"), super::ms_text(ms)),
            None => "closed".into(),
        },
        (true, false, Some(ms)) if loss => {
            format!("{}  loss {:.0}%", super::ms_text(ms), e.loss * 100.0)
        }
        (true, false, Some(ms)) => super::ms_text(ms),
        (true, false, None) => "not measured".into(),
        _ => "no reply".into(),
    }
}

fn device_header(cx: &Cx, buf: &mut Buffer, r: Rect, d: &LabDevice) {
    let (g, gst) = cx.status(d.status);
    // (No os word when it is not known.)
    let info = format!("{} · {}@{}", d.os, d.account, d.host);
    let info = info.trim_start_matches(" · ").to_string();
    // The identity block takes the width it needs; metrics get the rest.
    let left_w = if cx.size() >= Size::M {
        (super::width(&info, cx.uni()) + 1)
            .min(r.width * 11 / 20)
            .max(32.min(r.width))
    } else {
        r.width
    };
    let mut x = r.x;
    // (This device's own letter opens nothing here: the top bar says it once.)
    // (Its name then starts on the identity lines' column.)
    if d.id != cx.s.viewer {
        x += cx.dchip(buf, x, r.y, d, false);
    }
    x += 1;
    x += cx.put(
        buf,
        x,
        r.y,
        left_w.saturating_sub(x - r.x),
        &d.name,
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    );
    x += 2;
    x += cx.put(buf, x, r.y, 1, g, gst);
    x += 1;
    let ev = if d.id == cx.s.viewer {
        "this device".to_string()
    } else if d.status == DeviceStatus::Down {
        // (Why, and since when, is said once: beside `r retry` under SESSIONS.)
        "unreachable".to_string()
    } else {
        d.evidence.clone()
    };
    let room = (r.x + left_w).saturating_sub(x);
    cx.put(
        buf,
        x,
        r.y,
        room,
        &fit(&ev, room as usize, cx.uni()),
        cx.st(Tok::Muted),
    );
    // The rows below line up with the name's key letter (the chip's own padding).
    let ix = (r.x + 1).min(r.right());
    let iw = left_w.saturating_sub(1);
    let mut y = r.y + 1;
    cx.put(
        buf,
        ix,
        y,
        iw,
        &fit(&info, iw as usize, cx.uni()),
        cx.ink(Tok::Fg, 0.75),
    );
    y += 1;
    if y < r.bottom() {
        let mut mx = ix;
        for (i, m) in
            cx.s.meshes
                .iter()
                .enumerate()
                .filter(|(_, m)| d.meshes.contains(&m.id))
        {
            let tok = orbit::mesh_tok_at(i);
            mx += cx.put(
                buf,
                mx,
                y,
                iw.saturating_sub(mx - ix),
                &format!("{}{}  ", tiles::mesh_glyph(cx), m.name),
                cx.st(tok),
            );
        }
        if let Some(j) = &d.joined_via {
            cx.put(
                buf,
                mx,
                y,
                iw.saturating_sub(mx - ix),
                &format!("joined via {j}"),
                cx.st(Tok::Muted),
            );
        } else if d.meshes.is_empty() {
            let t = match &d.via {
                Some(v) => format!("no mesh · ssh via {v}"),
                None => "no mesh · direct ssh".into(),
            };
            cx.put(
                buf,
                mx,
                y,
                iw,
                &fit(&t, iw as usize, cx.uni()),
                cx.st(Tok::Muted),
            );
        } else if let Some(v) = &d.via {
            cx.put(
                buf,
                mx,
                y,
                iw.saturating_sub(mx - ix),
                &format!("via {v}"),
                cx.st(Tok::Muted),
            );
        }
    }
    // Metrics block.
    let Some(m) = d.metrics.as_ref().filter(|_| cx.up(d)) else {
        // No live figures: this device says how it is known (a down one says why under
        // SESSIONS; an unchecked one already says so, muted, in its header).
        if r.height > 3 && d.id == cx.s.viewer {
            cx.put(
                buf,
                ix,
                r.y + 3,
                r.width.saturating_sub(1),
                &d.evidence,
                cx.st(Tok::Muted),
            );
        }
        return;
    };
    let (mx, my, mw, mh) = if cx.size() >= Size::M {
        let mx = r.x + left_w + 3;
        (mx, r.y, r.right().saturating_sub(mx), r.height)
    } else {
        (
            ix,
            r.y + 3,
            r.right().saturating_sub(ix),
            r.height.saturating_sub(3),
        )
    };
    if mh == 0 || mw < 20 {
        return;
    }
    if cx.size() >= Size::M {
        // cpu chart on the left of the block, gauges to its right.
        let gw = 24.min(mw / 2);
        // The chart stops at 72 columns (a wider one only stretches its bars); the
        // block then hugs the right edge.
        let cw = mw.saturating_sub(gw + 3).min(72);
        let mx = mx + mw.saturating_sub(cw + gw + 3);
        let ch = mh.min(4);
        cx.put(
            buf,
            mx,
            my,
            12,
            &format!("cpu {:.0}%", m.cpu * 100.0),
            cx.heat(m.cpu).add_modifier(Modifier::BOLD),
        );
        let load = format!("load {:.1} · {} cores", m.load[0], m.cores);
        if super::width(&load, cx.uni()) + 10 < cw {
            cx.put_r(buf, mx + cw, my, &load, cx.st(Tok::Muted));
        }
        tiles::chart(
            cx,
            buf,
            Rect::new(mx, my + 1, cw, ch.saturating_sub(1).max(1)),
            &m.cpu_hist,
        );
        let gx = mx + cw + 3;
        let mut rows: Vec<(String, f32, Style)> = vec![(
            format!("mem {:.0}/{:.0}G", m.mem * m.mem_total_gb, m.mem_total_gb),
            m.mem,
            cx.st(Tok::Info),
        )];
        if let Some(t) = m.temp_c {
            let hv = ((t - 35.0) / 50.0).clamp(0.0, 1.0);
            rows.push((format!("temp {t:.0}{}", cx.g("°", "C")), hv, cx.heat(hv)));
        }
        if let Some(gp) = m.gpu {
            rows.push((format!("gpu {:.0}%", gp * 100.0), gp, cx.heat(gp)));
        }
        if let Some(b) = m.battery {
            rows.push((format!("batt {:.0}%", b * 100.0), b, cx.st(Tok::Ok)));
        }
        rows.push((
            format!("disk {:.0}%", m.disk * 100.0),
            m.disk,
            cx.heat(m.disk),
        ));
        for (i, (label, v, st)) in rows.iter().take(mh as usize).enumerate() {
            let y = my + i as u16;
            cx.put(buf, gx, y, 12, label, cx.ink(Tok::Fg, 0.8));
            tiles::gauge(cx, buf, gx + 13, y, gw.saturating_sub(13), *v, *st);
        }
    } else {
        let label = format!("cpu {:.0}%", m.cpu * 100.0);
        cx.put(buf, mx, my, 9, &label, cx.heat(m.cpu));
        // A short trend, not a run across the row.
        let w = mw.saturating_sub(9 + 3 + 8).min(24);
        let v: Vec<Option<f32>> = m.cpu_hist.iter().map(|v| Some(*v)).collect();
        tiles::spark(cx, buf, mx + 9, my, w, &v, cx.spark_heat(m.cpu));
        let rest = format!("mem {:.0}%", m.mem * 100.0);
        cx.put(buf, mx + 9 + w + 3, my, 10, &rest, cx.st(Tok::Info));
    }
}

/// What a device offers where no session tile is: no card, no frame, top-aligned, one
/// grammar on every row (a quiet label column, then the key, then what it does). The
/// launch row (the agents its helper reported, in their colours, on `c x s`, and `n new…`), `+ invite`
/// while this is the only device, then the newest session that ended (resume) and
/// recent folders on the session keys `d g q ...` (free while nothing runs). An
/// unreachable device says why, and keeps its
/// last session and folders as a quiet history without keys. Phones drop the label
/// column. A blank row between groups where they all fit (on a device screen from
/// 120x40 up, so devices of one size keep one rhythm). Returns the rows used.
pub(super) fn launch_panel(cx: &Cx, buf: &mut Buffer, r: Rect, d: &LabDevice) -> u16 {
    if r.width < 12 || r.height == 0 {
        return 0;
    }
    cx.fill(buf, r, Style::default());
    let s = cx.s;
    let idle = s.sessions_on(&d.id).next().is_none();
    let down = d.status == DeviceStatus::Down && d.id != s.viewer;
    let sep = cx.g(" · ", " - ");
    let own = s.ended.iter().find(|e| e.device == d.id).filter(|_| idle);
    // Resume row: this device's newest ended session.
    let resumes: Vec<&LabSession> = own.into_iter().collect();
    let folders: Vec<&String> = d
        .recent
        .iter()
        .filter(|f| idle && own.is_none_or(|e| e.cwd != **f))
        .take(5)
        .collect();
    let invite = s.devices.len() == 1 && !down;
    // Groups of rows: the reason (down), launch, invite, resume, folders.
    // (Phones: a muted `earlier` row heads a history without keys.)
    let nl = 1;
    let ni = u16::from(invite);
    let nr = resumes.len() as u16;
    let mut nf = folders.len() as u16;
    let groups = [nl, ni, nr, nf].iter().filter(|n| **n > 0).count() as u16;
    let gap = cx.size() >= Size::M && r.height >= nl + ni + nr + nf + groups.saturating_sub(1);
    nf = nf.min(r.height.saturating_sub(nl + ni + nr));
    let x0 = r.x + 2;
    let right = r.right().saturating_sub(1);
    // The label column (`start`, `resume`, `recent`), phones without.
    let lw: u16 = if r.width >= 56 { 10 } else { 0 };
    let label = |buf: &mut Buffer, y: u16, t: &str| {
        if lw > 0 {
            cx.put(buf, x0, y, lw, t, cx.ink(Tok::Muted, 0.8));
        }
    };
    let cx0 = x0 + lw;
    let mut y = r.y;
    // A blank row before each group after the first, where they fit.
    let started = std::cell::Cell::new(false);
    let group = |y: &mut u16| {
        if started.get() && gap {
            *y += 1;
        }
        started.set(true);
    };
    if down {
        group(&mut y);
        // The reason once, muted; only the mark is red.
        let mut x = x0 + cx.put(buf, x0, y, 2, cx.g("✕ ", "! "), cx.st(Tok::Err));
        let room = right.saturating_sub(x + 10);
        let t = format!("can't start anything{sep}{}", d.evidence);
        // (Narrow: the reason alone.)
        let t = if super::width(&t, cx.uni()) <= room {
            t
        } else {
            d.evidence.clone()
        };
        x += cx.put(
            buf,
            x,
            y,
            room,
            &fit(&t, room as usize, cx.uni()),
            cx.st(Tok::Muted),
        );
        cx.chips(buf, x + 3, y, right, &[("R", "reload", "retry")]);
        y += 1;
    } else if y < r.bottom() {
        group(&mut y);
        // Nothing runs and there is room: the launch keys as cards (each agent in its
        // own colour, its key on the frame), where they start under them.
        let rest = ni + nr + nf + groups;
        let cards = (idle && !cx.touch() && r.height >= 4 + rest)
            .then(|| launch_cards(cx, buf, cx0, y, right, d))
            .flatten();
        // (Shift held: the same keys resume, and the label says so.)
        let verb = if cx.c.shift { "resume" } else { "start" };
        if let Some(h) = cards {
            label(buf, y + 1, verb);
            y += h;
            if start_hint(cx, buf, cx0.saturating_sub(1), y, right, d) > 0 {
                y += 1;
            }
        } else {
            label(buf, y, verb);
            let x = launch_keys(cx, buf, cx0, y, r.right(), d, cx.key_style());
            // Where its keys start.
            start_hint(cx, buf, x, y, right, d);
            y += 1;
        }
    }
    // Only this device so far: the way to a second one, its own group.
    if invite && y + u16::from(started.get() && gap) < r.bottom() {
        group(&mut y);
        label(buf, y, "add");
        let kw = cx.keycap(buf, cx0, y, 3, "+", cx.key_style());
        let w = cx.put(
            buf,
            cx0 + kw + 1,
            y,
            16,
            "invite a device",
            cx.ink(Tok::Fg, 0.85),
        );
        cx.hit(Rect::new(cx0, y, kw + 1 + w, 1), "invite");
        y += 1;
    }
    // Keys: none while unreachable, and then no key column either (a quiet history,
    // not options without keys).
    let key = |buf: &mut Buffer, x: u16, y: u16, k: char| -> u16 {
        if down {
            return 0;
        }
        cx.keycap(buf, x, y, 3, &k.to_string(), cx.key_style()) + 1
    };
    let ink = |t: Tok, a: f32| {
        if down {
            cx.st(Tok::Muted)
        } else {
            cx.ink(t, a)
        }
    };
    // Resume: the newest session that ended, in its folder.
    for (i, e) in resumes.iter().enumerate() {
        if i == 0 {
            if y + u16::from(started.get() && gap) >= r.bottom() {
                break;
            }
            group(&mut y);
            label(buf, y, if down { "earlier" } else { "resume" });
            // (Phones have no label column: a history without keys gets its word.)
            if lw == 0 && down && y + 1 < r.bottom() {
                cx.put(buf, x0, y, 8, "earlier", cx.ink(Tok::Muted, 0.8));
                y += 1;
            }
        }
        if y >= r.bottom() {
            break;
        }
        let mut x = cx0 + key(buf, cx0, y, cx.slots()[0]);
        // (Phones: `↻` tells a resume from a start, the label column being gone.)
        if lw == 0 && !down {
            x += cx.put(buf, x, y, 2, cx.g("↻ ", "^ "), cx.st(Tok::Muted));
        }
        let (p, tok) = cx.prov(e);
        x += cx.put(
            buf,
            x,
            y,
            8,
            p,
            if down { cx.st(Tok::Muted) } else { cx.st(tok) },
        ) + 2;
        // Title, folder, age: the age goes first, then the folder, then the title is cut.
        let age = format!("{sep}{} ago", fmt::age(e.last_activity_secs));
        let cwd = format!("{sep}{}", e.cwd);
        let room = right.saturating_sub(x);
        let w = |t: &str| super::width(t, cx.uni());
        let tw = cx.put(
            buf,
            x,
            y,
            room,
            &fit(&e.title, room as usize, cx.uni()),
            ink(Tok::Fg, 0.95),
        );
        let mut x = x + tw;
        for t in [&cwd, &age] {
            if tw < w(&e.title) || x + w(t) > right {
                break;
            }
            x += cx.put(buf, x, y, w(t), t, cx.st(Tok::Muted));
        }
        if !down {
            cx.hit(
                Rect::new(cx0, y, right - cx0, 1),
                format!("launch:{}:{}", d.id, cx.slots()[0]),
            );
        }
        y += 1;
    }
    // Recent folders: each opens the launch chooser there.
    let skip = usize::from(own.is_some());
    for (i, f) in folders.iter().take(nf as usize).enumerate() {
        let Some(&k) = cx.slots().get(skip + i) else {
            break;
        };
        if i == 0 {
            if y + u16::from(started.get() && gap) >= r.bottom() {
                break;
            }
            group(&mut y);
            label(buf, y, "recent");
        }
        if y >= r.bottom() {
            break;
        }
        let mut x = cx0 + key(buf, cx0, y, k);
        if lw == 0 {
            x += cx.put(buf, x, y, 2, cx.g("▸ ", "> "), cx.st(Tok::Muted));
        }
        let room = right.saturating_sub(x);
        cx.put(
            buf,
            x,
            y,
            room,
            &fit(f, room as usize, cx.uni()),
            ink(Tok::Fg, 0.85),
        );
        if !down {
            cx.hit(
                Rect::new(cx0, y, right - cx0, 1),
                format!("launch:{}:{k}", d.id),
            );
        }
        y += 1;
    }
    (y - r.y).min(r.height)
}

/// What a device's launch keys show: each agent `d` offers, a shell (`s`) and the New
/// card (`n`), as (key, id, word, colour, tap verb). While Shift is held (kitty keyboard
/// protocol) the resume look: each agent's capital in the resume hue, as Shift+letter
/// resumes; the shell, with nothing to resume, faint. (Each agent's word is its name as
/// people say it: `antigravity`, not `agy`.)
fn launch_items(cx: &Cx, d: &LabDevice) -> Vec<(String, &'static str, String, Tok, &'static str)> {
    let shift = cx.c.shift;
    super::offered(d)
        .map(|a| {
            let tok = super::provider_tok(crate::ui::views::Provider::of(a.id));
            if shift {
                (
                    a.resume_key.to_string(),
                    a.id,
                    a.label.to_lowercase(),
                    Tok::Mesh,
                    "resume",
                )
            } else {
                (a.key.to_string(), a.id, a.label.to_lowercase(), tok, "new")
            }
        })
        .chain([
            (
                "s".to_string(),
                "shell",
                "shell".to_string(),
                if shift { Tok::Faint } else { Tok::Shell },
                "new",
            ),
            (
                "n".to_string(),
                "card",
                "new…".to_string(),
                Tok::Muted,
                "new",
            ),
        ])
        .collect()
}

/// `c claude  x codex  a agy  o opencode  s shell  n new…` from `x`: the agents `d` offers
/// (`offered`) and a shell, each word in its provider's colour, keys in `kst`. Where the
/// words do not all fit (phones, narrow panes), every key stays, its letter in its
/// provider's colour. One component wherever a session can start (the empty panel and
/// under the tiles).
/// The launch keys as a row of cards, three rows tall: a rounded frame tinted with
/// the agent's colour, its key set in the top edge, its name centred in its colour.
/// Each card is its launch's tap target. None (nothing drawn) when they do not fit.
fn launch_cards(
    cx: &Cx,
    buf: &mut Buffer,
    x0: u16,
    y: u16,
    right: u16,
    d: &LabDevice,
) -> Option<u16> {
    if y + 3 > buf.area.bottom() {
        return None;
    }
    let items = launch_items(cx, d);
    // One width for every card (the longest name and its margins), a cell apart.
    let inner = items
        .iter()
        .map(|(_, _, w, _, _)| super::width(w, cx.uni()))
        .max()
        .unwrap_or(5)
        + 4;
    let cw = inner + 2;
    let n = items.len() as u16;
    if x0 + n * (cw + 1) > right + 1 {
        return None;
    }
    let [tl, tr, bl, br, h, v] = if cx.uni() {
        ["╭", "╮", "╰", "╯", "─", "│"]
    } else {
        ["+", "+", "+", "+", "-", "|"]
    };
    let mut x = x0;
    for (k, id, word, tok, verb) in items {
        let edge = cx.ink(tok, 0.45);
        let rule = h.repeat(usize::from(inner));
        cx.put(buf, x, y, cw, &format!("{tl}{rule}{tr}"), edge);
        cx.put(buf, x, y + 2, cw, &format!("{bl}{rule}{br}"), edge);
        cx.put(buf, x, y + 1, 1, v, edge);
        cx.put(buf, x + cw - 1, y + 1, 1, v, edge);
        // The key on the top edge, a cell in.
        cx.keycap(buf, x + 2, y, 3, &k, cx.key_style());
        let ww = super::width(&word, cx.uni());
        let pad = (inner - ww) / 2;
        cx.put(
            buf,
            x + 1 + pad,
            y + 1,
            ww,
            &word,
            cx.st(tok).add_modifier(Modifier::BOLD),
        );
        cx.hit(Rect::new(x, y, cw, 3), format!("{verb}:{}:{id}", d.id));
        x += cw + 1;
    }
    Some(3)
}

fn launch_keys(
    cx: &Cx,
    buf: &mut Buffer,
    mut x: u16,
    y: u16,
    right: u16,
    d: &LabDevice,
    kst: Style,
) -> u16 {
    let items = launch_items(cx, d);
    let full: u16 = items
        .iter()
        .map(|(_, _, w, _, _)| 6 + super::width(w, cx.uni()))
        .sum::<u16>()
        .saturating_sub(2);
    let words = x + full <= right;
    for (k, id, word, tok, verb) in items {
        let k = k.as_str();
        let ww = super::width(&word, cx.uni());
        if x + if words { 9 } else { 3 } > right {
            break;
        }
        let x1 = x;
        if words {
            x += cx.keycap(buf, x, y, 3, k, kst) + 1;
            x += cx.put(buf, x, y, ww, &word, cx.st(tok));
        } else {
            x += cx.keycap(buf, x, y, 3, k, kst.patch(cx.st(tok)));
        }
        cx.hit(Rect::new(x1, y, x - x1, 1), format!("{verb}:{}:{id}", d.id));
        x += if words { 2 } else { 1 };
    }
    x
}

/// Phone device view: two rows per session, then the provider buttons; returns the rows
/// used, how many sessions it showed and how many it scrolled past.
fn device_sessions_rows(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    list: &[&LabSession],
    sel: usize,
    anchor: usize,
    reserve: u16,
    d: &LabDevice,
) -> (u16, usize, usize) {
    let mut shown = 0;
    let mut y = r.y;
    // Rows the two-row entries, the ghost row and the links leave go to the selected
    // session as a thumbnail (up to its screen tail), so a prompt is recognisable.
    let spare = r.height.saturating_sub(list.len() as u16 * 3 + 1 + reserve);
    // Past the screen the entries scroll so the selected one stays in view.
    let cap = usize::from((r.height.saturating_sub(reserve + 1) / 3).max(1));
    let first = (anchor.min(list.len().saturating_sub(1)) + 1).saturating_sub(cap);
    for (i, x) in list.iter().enumerate().skip(first) {
        // (A row stays for the launch keys.)
        if y + 3 > r.bottom() {
            break;
        }
        let h = if i == sel && spare >= 2 {
            (2 + spare).min(16)
        } else {
            2
        };
        let row = Rect::new(r.x, y, r.width, h);
        if h > 2 {
            tiles::thumb(cx, buf, row, x, Some(true));
        } else {
            tiles::session_row(cx, buf, row, x, (i == sel).then_some(true));
        }
        if i == sel && armed(cx) {
            stop_confirm(cx, buf, row, x);
        }
        cx.fade(
            buf,
            row,
            x.leaving.max(if (x.stale || x.handed_off) && i != sel {
                330
            } else {
                0
            }),
        );
        shown += 1;
        y += h + 1;
    }
    // (Into the last entry's gap when the screen is full.)
    y = y.min(r.bottom().saturating_sub(1)).max(r.y);
    if y < r.bottom() {
        new_row(cx, buf, r.x, y, r.right(), d);
        // A blank row keeps the links' zone off the buttons, unless it would cost a link.
        y += 1 + u16::from(r.bottom().saturating_sub(y + 1) > reserve);
    }
    (y - r.y, shown, first)
}

/// SESSIONS' scroll for this frame (see `TileScroll`), kept for the next: the wheel's
/// lines first, then (the selection moved, or the layout) the selected tile brought
/// just into sight, then a glide of a third of the way (at least a line) toward it.
#[allow(clippy::too_many_arguments)]
fn scrolled(
    cx: &Cx,
    device: &str,
    sel_id: Option<&str>,
    sel_top: Option<u16>,
    th: u16,
    stride: u16,
    view_h: u16,
    content: u16,
) -> TileScroll {
    let mut sc = cx.c.scroll;
    let dev = TileScroll::id(device);
    let fresh = sc.device != dev;
    if fresh {
        sc = TileScroll {
            device: dev,
            glide: sc.glide,
            ..TileScroll::default()
        };
    }
    let max = content.saturating_sub(view_h);
    let mut target = (i32::from(sc.target) + i32::from(sc.wheel)).clamp(0, i32::from(max)) as u16;
    sc.wheel = 0;
    if let (Some(id), Some(top)) = (sel_id, sel_top) {
        let id = TileScroll::id(id);
        if id != sc.seen || stride != sc.stride {
            if top < target {
                target = top;
            } else if top + th > target + view_h {
                target = (top + th).saturating_sub(view_h);
            }
            sc.seen = id;
        }
    } else if sel_top.is_none()
        && sc.view != 0
        && sc.stride != 0
        && (sc.view != view_h || sc.stride != stride)
    {
        // Another panel has the keys and opened or closed under the tiles (their rows
        // may change height): the tile row at the window's foot stays in sight.
        let top = ((sc.target + sc.view).saturating_sub(1) / sc.stride) * stride;
        if top < target {
            target = top;
        } else if top + th > target + view_h {
            target = (top + th).saturating_sub(view_h);
        }
        target = target.min(max);
    }
    sc.view = view_h;
    sc.stride = stride;
    sc.target = target.min(max);
    let from = sc.shown.min(max);
    sc.shown = if fresh || !sc.glide {
        sc.target
    } else {
        let diff = i32::from(sc.target) - i32::from(from);
        let step = (diff.abs() + 2) / 3;
        (i32::from(from) + diff.signum() * step) as u16
    };
    cx.scroll.set(Some(sc));
    sc
}

/// Draw an `h`-row item whose top sits `top` rows into `view`, where part of it may lie
/// above or below the window: whole where it fits, else drawn off screen and copied in
/// row by row, its tap and arrow targets cut to the rows that show.
#[allow(clippy::too_many_arguments)]
fn clipped(
    cx: &Cx,
    buf: &mut Buffer,
    view: Rect,
    x0: u16,
    w: u16,
    top: i32,
    h: u16,
    draw: impl FnOnce(&mut Buffer, Rect),
) {
    let vh = i32::from(view.height);
    if top >= 0 && top + i32::from(h) <= vh {
        draw(buf, Rect::new(x0, view.y + top as u16, w, h));
        return;
    }
    let area = Rect::new(x0, cx.area.y, w, h.min(cx.area.height));
    let mut off = Buffer::empty(area);
    let marks = (cx.hits.borrow().len(), cx.nav.borrow().len());
    draw(&mut off, area);
    let (lo, hi) = (top.max(0), (top + i32::from(area.height)).min(vh));
    for vy in lo..hi {
        let (to, from) = (view.y + vy as u16, area.y + (vy - top) as u16);
        for x in area.left()..area.right().min(buf.area.right()) {
            buf[(x, to)] = off[(x, from)].clone();
        }
    }
    // Targets: moved from the off-screen rows to where they show, cut to them.
    let (keep0, keep1) = (i32::from(view.y) + lo, i32::from(view.y) + hi);
    let place = |t: LabTarget| -> Option<LabTarget> {
        let y0 = i32::from(t.area.y) - i32::from(area.y) + top + i32::from(view.y);
        let y1 = y0 + i32::from(t.area.height);
        let (a, b) = (y0.max(keep0), y1.min(keep1));
        (b > a).then(|| LabTarget {
            area: Rect::new(t.area.x, a as u16, t.area.width, (b - a) as u16),
            action: t.action,
        })
    };
    for (list, mark) in [(&cx.hits, marks.0), (&cx.nav, marks.1)] {
        let mut v = list.borrow_mut();
        let at = mark.min(v.len());
        let tail = v.split_off(at);
        v.extend(tail.into_iter().filter_map(place));
    }
}

/// The footer while `⌫` asks: a second `⌫` stops, anything else keeps the session.
pub(super) const STOP_KEYS: [(&str, &str, &str); 2] =
    [("⌫", "stop it", "stop"), ("esc", "keep", "back")];
/// `⌫` asked (`CX_LAB_FOCUS=stop` in a device capture).
pub(super) fn armed(cx: &Cx) -> bool {
    cx.c.stop || cx.c.focus == Some(Pane::Custom("stop"))
}
/// The inline stop confirm over a tile's last row: `stop refactor transport?  ⌫ stop
/// any other key keeps it`, warn-tinted. The default is no.
pub(super) fn stop_confirm(cx: &Cx, buf: &mut Buffer, tr: Rect, x: &LabSession) {
    let y = tr.bottom().saturating_sub(1);
    let row = Rect::new(tr.x + 1, y, tr.width.saturating_sub(1), 1);
    cx.fill(buf, row, Style::default());
    let keys = "⌫";
    // A stale one also offers every stale session on its device: `* all N stale`.
    let stale = if x.stale {
        cx.s.sessions_on(&x.device).filter(|s| s.stale).count()
    } else {
        0
    };
    let all = format!("all {stale} stale");
    let tail = if stale > 1 {
        "stop"
    } else {
        "again to stop, any key keeps it"
    };
    let kw = cx.key_w(keys);
    let extra = if stale > 1 {
        cx.key_w("*") + 1 + super::width(&all, cx.uni()) + 2
    } else {
        0
    };
    let mut xx = row.x + 1;
    // Name the target: provider (unless the title says it) and folder, the folder
    // cut from the left so its last parts stay.
    let p = cx.prov(x).0;
    let name = if x.title.contains(p) {
        x.title.clone()
    } else {
        format!("{p} {}", x.title)
    };
    let n = x.cwd.chars().count();
    let dir = if n > 24 {
        format!("…{}", x.cwd.chars().skip(n - 23).collect::<String>())
    } else {
        x.cwd.clone()
    };
    let q = if dir.is_empty() || x.title.contains(&x.cwd) {
        format!("stop {name}? ")
    } else {
        format!("stop {name} · {dir}? ")
    };
    let room = row
        .width
        .saturating_sub(kw + 3 + super::width(tail, cx.uni()).min(16) + extra);
    xx += cx.put(
        buf,
        xx,
        y,
        room,
        &fit(&q, room as usize, cx.uni()),
        cx.st(Tok::Err).add_modifier(Modifier::BOLD),
    );
    let k0 = xx;
    xx += cx.keycap(buf, xx, y, kw, keys, cx.key_style()) + 1;
    cx.hit(Rect::new(k0, y, kw, 1), "stop");
    let tw = row
        .right()
        .saturating_sub(xx + 1 + extra)
        .min(super::width(tail, cx.uni()));
    xx += cx.put(
        buf,
        xx,
        y,
        tw,
        &fit(tail, tw as usize, cx.uni()),
        cx.ink(Tok::Fg, 0.85),
    );
    if stale > 1 {
        xx += 2;
        xx += cx.keycap(buf, xx, y, cx.key_w("*"), "*", cx.key_style()) + 1;
        let w = row.right().saturating_sub(xx + 1);
        cx.put(
            buf,
            xx,
            y,
            w,
            &fit(&all, w as usize, cx.uni()),
            cx.ink(Tok::Warn, 0.85),
        );
    }
}

/// The launch row under a device's tiles: `start  c claude  x codex  s shell  n new…`, the same
/// component, label column and colours as the empty panel's.
/// `◆ 2 need you · ironbridge, concerto  H devices`, ending at `right`: the other devices
/// with a session waiting on you (the names go first when they do not fit; nothing when
/// none waits or not even the count fits).
fn elsewhere(cx: &Cx, buf: &mut Buffer, x0: u16, y: u16, right: u16, d: &LabDevice) {
    let mut names: Vec<&str> = Vec::new();
    let mut n = 0;
    for x in
        cx.s.sessions.iter().filter(|x| {
            x.device != d.id && x.state == crate::ui::views::SessionState::AwaitingInput
        })
    {
        n += 1;
        if let Some(o) = cx.s.device(&x.device) {
            if !names.contains(&o.name.as_str()) {
                names.push(&o.name);
            }
        }
    }
    if n == 0 {
        return;
    }
    // One device: its two keys (`H t`), else the picker.
    let one = (names.len() == 1)
        .then(|| cx.s.devices.iter().find(|o| o.name == names[0]))
        .flatten();
    let keys = one.map_or("H".to_string(), |o| format!("H {}", o.hotkey));
    // (A tap opens the picker: a device screen's taps never open another device.)
    let act = "hub".to_string();
    let verb = if one.is_some() { "go" } else { "devices" };
    let chip = [(keys.as_str(), verb, act.as_str())];
    let kw = cx.chips_w(&chip);
    let head = format!(
        "{} {n} need{} you",
        cx.g("◆", "^"),
        if n == 1 { "s" } else { "" }
    );
    let full = format!("{head}{}{}", cx.g(" · ", " - "), names.join(", "));
    let room = right.saturating_sub(x0 + kw + 2);
    let text = if super::width(&full, cx.uni()) <= room {
        full
    } else if super::width(&head, cx.uni()) <= room {
        head
    } else {
        return;
    };
    let tw = super::width(&text, cx.uni());
    // (Two columns in from the edge, so it never stacks on a tile's status.)
    let right = right.saturating_sub(2);
    let x = right.saturating_sub(tw + 2 + kw);
    let x0 = x.saturating_sub(1);
    cx.fill(buf, Rect::new(x0, y, right + 1 - x0, 1), Style::default());
    cx.put(buf, x, y, tw, &text, cx.st(Tok::Warn));
    cx.chips(buf, x + tw + 2, y, right + 1, &chip);
    cx.hit(Rect::new(x, y, tw, 1), act.clone());
}

/// OUTSIDE CX from `y`: its rule (`OUTSIDE CX 3 · no preview`, `U show` at its end
/// while folded) and, open, one row per terminal: its agent, folder and age, the
/// selected one barred (and asking there while `⌫` arms). Terminals cx did not start:
/// no tiles, no keys, no peek; `⏎` moves one into cx. Returns the rows used.
#[allow(clippy::too_many_arguments)]
fn outside_panel(
    cx: &Cx,
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    bottom: u16,
    d: &LabDevice,
    rows: &[&LabSession],
    sel: Option<usize>,
) -> u16 {
    let act = format!("outside:{}", d.id);
    // (One-row entries: no bar beside the title or the picked row, only their ink.)
    let lw = cx.label_by(
        buf,
        x,
        y,
        right.saturating_sub(x),
        "OUTSIDE CX",
        sel.is_some(),
        false,
    );
    cx.rule(buf, x + lw + 1, right, y);
    let lx = x + lw;
    let open = d.outside_open && !rows.is_empty();
    let chips: Vec<(&str, &str, &str)> = if open {
        vec![(cx.ret(), "move in", ""), ("U", "hide", act.as_str())]
    } else {
        vec![("U", "show", act.as_str())]
    };
    let cw = cx.chips_w(&chips);
    let cx0 = right.saturating_sub(cw + 1);
    cx.fill(
        buf,
        Rect::new(cx0.saturating_sub(1), y, cw + 2, 1),
        Style::default(),
    );
    cx.chips(buf, cx0, y, right, &chips);
    // The count, then (open) whether `⏎` can move one in or exactly why not, the same
    // for every row of the device; a plain terminal's screen is never shown.
    let how = rows
        .first()
        .and_then(|r| r.note.as_deref())
        .and_then(|n| n.lines().next())
        .map(|n| n.trim_start_matches("outside cx · "))
        .filter(|_| open);
    let note = match how {
        Some(how) => format!(" {} · {how} · no preview ", d.outside),
        None => format!(" {} · no preview ", d.outside),
    };
    let room = cx0.saturating_sub(lx + 3);
    let note = super::fit(&note, usize::from(room), cx.uni());
    cx.put(buf, lx + 1, y, room, &note, cx.ink(Tok::Muted, 0.85));
    cx.hit(Rect::new(x, y, lx.saturating_sub(x) + 1, 1), act.clone());
    if !open {
        return 2;
    }
    let cap = (bottom.saturating_sub(y + 1) as usize).min(6);
    let at = sel.unwrap_or(0);
    let first = (at + 1)
        .saturating_sub(cap.max(1))
        .min(rows.len().saturating_sub(cap));
    let mut yy = y + 1;
    let pw = rows
        .iter()
        .map(|r| r.provider.id().len())
        .max()
        .unwrap_or(5) as u16;
    for (i, r) in rows.iter().enumerate().skip(first).take(cap) {
        let picked = sel == Some(i);
        let ink = if picked {
            cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD)
        } else {
            cx.ink(Tok::Muted, 0.95)
        };
        // The picked row: a faint accent wash where colours blend, else a `›` mark.
        let wash = if picked && cx.tc() {
            cx.rgb_bg(super::mix(cx.bg0(), cx.rgb(Tok::Accent), 0.16))
        } else {
            Style::default()
        };
        cx.fill(buf, Rect::new(x, yy, right.saturating_sub(x), 1), wash);
        if picked && !cx.tc() {
            cx.put(buf, x, yy, 1, cx.g("›", ">"), cx.st(Tok::Accent));
        }
        let (p, tok) = cx.prov(r);
        let pst = if picked {
            cx.st(tok).add_modifier(Modifier::BOLD)
        } else {
            cx.st(tok)
        };
        cx.put(buf, x + 2, yy, pw, p, pst);
        // The age at the right edge; the stop question there while `⌫` arms.
        let tail = if picked && armed(cx) {
            format!("stop it?  {} again, any key keeps it", cx.g("⌫", "bksp"))
        } else {
            fmt::age(r.last_activity_secs)
        };
        let tw = super::width(&tail, cx.uni());
        let tx = right.saturating_sub(tw + 1);
        let tst = if picked && armed(cx) {
            cx.st(Tok::Warn)
        } else {
            cx.ink(Tok::Muted, 0.8)
        };
        cx.put(buf, tx, yy, tw, &tail, tst);
        let fx = x + 4 + pw;
        let room = tx.saturating_sub(fx + 2);
        let cwd = super::fit_left(&r.cwd, usize::from(room), cx.uni());
        cx.put(buf, fx, yy, room, &cwd, ink);
        cx.fade(buf, Rect::new(x, yy, right.saturating_sub(x), 1), r.leaving);
        cx.hit(
            Rect::new(x, yy, right.saturating_sub(x), 1),
            format!("outside-row:{}:{}", d.id, r.id),
        );
        yy += 1;
    }
    yy - y + 1
}

fn new_row(cx: &Cx, buf: &mut Buffer, x: u16, y: u16, right: u16, d: &LabDevice) {
    // `start` reads as the keys' label: one space (and the keycap's own) before them;
    // its width fits `resume` too (Shift held), so the keys never move.
    let lw = if right.saturating_sub(x) >= 53 { 7 } else { 0 };
    if lw > 0 {
        let verb = if cx.c.shift { "resume" } else { "start" };
        cx.put(buf, x + 1, y, lw, verb, cx.ink(Tok::Muted, 0.8));
    }
    let x = launch_keys(cx, buf, x + 1 + lw, y, right, d, cx.key_style());
    start_hint(cx, buf, x, y, right, d);
}

/// `here ~/proj/foo` from `x`, quiet: where `d`'s launch keys start, left-cut to the
/// room before `right` (nothing for the home, or under ten columns). Returns its width.
fn start_hint(cx: &Cx, buf: &mut Buffer, x: u16, y: u16, right: u16, d: &LabDevice) -> u16 {
    if d.start == "~" {
        return 0;
    }
    let room = right.saturating_sub(x + 1);
    if room < 10 {
        return 0;
    }
    let w = cx.put(buf, x + 1, y, 5, "here ", cx.ink(Tok::Muted, 0.7));
    let path = super::fit_left(&d.start, usize::from(room - w), cx.uni());
    1 + w + cx.put(buf, x + 1 + w, y, room - w, &path, cx.ink(Tok::Muted, 0.95))
}

fn edge_kind(cx: &Cx, e: &LabEdge) -> (String, Tok) {
    match &e.kind {
        EdgeKind::Mesh(m) => {
            let i = cx.s.meshes.iter().position(|x| &x.id == m).unwrap_or(0);
            (
                format!("{}{m}", tiles::mesh_glyph(cx)),
                orbit::mesh_tok_at(i),
            )
        }
        EdgeKind::Lan => ("lan".into(), Tok::Muted),
        EdgeKind::Direct => ("direct ssh".into(), Tok::Muted),
        EdgeKind::Jump(v) => {
            let via = cx.s.device(v).map_or(v.as_str(), |d| d.name.as_str());
            (format!("{} via {via}", cx.g("↳", "->")), Tok::Muted)
        }
    }
}

// ----------------------------------------------------------------------------- peek

fn peek(cx: &Cx, buf: &mut Buffer, r: Rect, x: &LabSession) {
    let sz = cx.size();
    let main = Rect::new(r.x + 1, r.y, r.width.saturating_sub(2), r.height);
    // Meta line: address, state, provider, folder, uptime, clients, activity trend.
    let (g, word, sst) = cx.sstate(x);
    let (p, ptok) = cx.prov(x);
    let mut mx = main.x;
    mx += tiles::addr(cx, buf, mx, main.y, x) + 1;
    mx += cx.put(buf, mx, main.y, 20, &format!("{g} {word}"), sst);
    mx += 2;
    mx += cx.put(buf, mx, main.y, 8, p, cx.st(ptok));
    mx += 2;
    // (Uptime and clients only when known: an unobserved session says nothing.)
    let meta = if x.age_secs == 0 && x.clients == 0 {
        x.cwd.clone()
    } else {
        format!(
            "{} · up {} · {} client{}",
            x.cwd,
            fmt::age(x.age_secs),
            x.clients,
            if x.clients == 1 { "" } else { "s" }
        )
    };
    // Phones keep the identity (address, state, provider); the detail would truncate.
    let meta = if sz == Size::Xs { String::new() } else { meta };
    let spark_w = if sz >= Size::S { 12 } else { 0 };
    let room = main.right().saturating_sub(mx + spark_w + 2);
    let meta = fit(&meta, room as usize, cx.uni());
    mx += cx.put(buf, mx, main.y, room, &meta, cx.st(Tok::Muted));
    if spark_w > 0 {
        // The activity trend rides on the meta line, right after it.
        let v: Vec<Option<f32>> = x.activity.iter().map(|v| Some(*v)).collect();
        tiles::spark(
            cx,
            buf,
            mx + 2,
            main.y,
            spark_w,
            &v,
            cx.ink(Tok::Accent, 0.8),
        );
    }
    // The screen, 1:1, on a deeper surface as tall as its content. At M+ the other
    // sessions fill the rows below it as a filmstrip of live tiles (tap or `t a` to jump,
    // `tab` to step), so the screen never sits over a void.
    let lines = crate::ui::views::ansi_lines(&x.screen, x.screen_cols);
    let used = lines
        .iter()
        .rposition(|l| l.spans.iter().any(|s| !s.content.trim().is_empty()))
        .map_or(1, |i| i + 1) as u16;
    let avail = main.height.saturating_sub(2);
    let strip_min = 9;
    let scr_h = if sz >= Size::M && avail >= used + 2 + strip_min {
        used + 2
    } else {
        avail
    };
    let scr = Rect::new(main.x, main.y + 2, main.width, scr_h);
    let inner = inset(scr, 2, 1);
    // The screen itself: the app scrolls it and types into it on a tap.
    cx.hit(inner, "peek-screen");
    // Bottom-anchored like a live terminal: a short pane shows the newest lines.
    let skip = usize::from(used.saturating_sub(inner.height));
    for (i, l) in lines
        .iter()
        .skip(skip)
        .take(inner.height as usize)
        .enumerate()
    {
        let mut xx = inner.x;
        for sp in &l.spans {
            if xx >= inner.right() {
                break;
            }
            let st = tiles::degrade(cx, sp.style);
            xx += cx.put(
                buf,
                xx,
                inner.y + i as u16,
                inner.right() - xx,
                &sp.content,
                st,
            );
        }
    }
    cx.hit(scr, "attach");
    if armed(cx) {
        stop_confirm(cx, buf, scr, x);
    }
    let strip = Rect::new(
        main.x,
        scr.bottom() + 1,
        main.width,
        main.bottom().saturating_sub(scr.bottom() + 2),
    );
    if strip.height < strip_min {
        return;
    }
    let others: Vec<_> = cx
        .by_attention()
        .into_iter()
        .filter(|o| o.id != x.id)
        .collect();
    let hint = format!(
        "{} other{}  tab next",
        others.len(),
        if others.len() == 1 { "" } else { "s" }
    );
    let hw = super::width(&hint, cx.uni());
    zone(
        cx,
        buf,
        strip.x,
        strip.y,
        strip.right().saturating_sub(hw + 1),
        "OTHERS",
        false,
    );
    cx.put_r(buf, strip.right(), strip.y, &hint, cx.st(Tok::Muted));
    let tiles_r = Rect::new(
        strip.x,
        strip.y + 1,
        strip.width,
        strip.height.saturating_sub(1),
    );
    let gap = 2;
    let n = (others.len() as u16)
        .min((tiles_r.width + gap) / (28 + gap))
        .max(1);
    let tw = (tiles_r.width + gap) / n - gap;
    for (i, o) in others.iter().take(usize::from(n)).enumerate() {
        let tr = Rect::new(
            tiles_r.x + i as u16 * (tw + gap),
            tiles_r.y,
            tw,
            tiles_r.height,
        );
        tiles::thumb(cx, buf, tr, o, None);
        if i + 1 < usize::from(n) {
            cx.vsep(buf, tr.right(), tr.y, tr.height);
        }
    }
}

/// Attached (capture: `CX_LAB_FOCUS=attached`): the pane owns the whole terminal; cx
/// adds only tmux's status row, whose left chip names the session and whose `⏏ detach`
/// chip is the touch path for `Ctrl+\` (a double `Ctrl+\` sends one through to the pane,
/// for nvim's terminal escape and emacs). Detaching lands on the hub with this tile
/// selected, so `⏎` or `-` re-attaches.
/// An attached session owns the whole terminal under a one-row breadcrumb whose right end
/// is the tappable detach chip (`Ctrl+\\` does the same from the keyboard).
pub(super) fn attached(cx: &Cx, buf: &mut Buffer, x: &LabSession) {
    let a = cx.area;
    let lines = crate::ui::views::ansi_lines(&x.screen, x.screen_cols);
    let h = a.height.saturating_sub(1);
    let used = lines
        .iter()
        .rposition(|l| l.spans.iter().any(|s| !s.content.trim().is_empty()))
        .map_or(1, |i| i + 1) as u16;
    // The pane is as wide as the screen: text reflows at word boundaries as it would
    // in a pane that size, and a drawn box (an agent's composer) is redrawn at the
    // pane's width, its right edge kept.
    let w = usize::from(a.width.max(1));
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    for l in lines.iter().take(usize::from(used)) {
        let mut cells: Vec<(char, Style)> = Vec::new();
        for sp in &l.spans {
            let st = tiles::degrade(cx, sp.style);
            cells.extend(sp.content.chars().map(|c| (c, st)));
        }
        // Trailing padding wraps into blank rows; a tinted run (a diff row) keeps it
        // while it fits.
        let long = cells.len() > w;
        while cells
            .last()
            .is_some_and(|(c, st)| *c == ' ' && (long || st.bg.is_none()))
        {
            cells.pop();
        }
        let boxed = cells.len() > w
            && cells.first().is_some_and(|c| "╭╰│".contains(c.0))
            && cells.last().is_some_and(|c| "╮╯│".contains(c.0));
        if boxed {
            let last = cells[cells.len() - 1];
            cells.truncate(w - 1);
            cells.push(last);
        }
        // Continuation rows hang at the line's content column (after its indent and a
        // `⎿` / `+` / `●` marker), as the agent wraps them, the indent keeping the
        // first row's tint so a diff gutter stays put.
        let indent = cells
            .iter()
            .position(|(c, _)| !(c.is_whitespace() || "⎿●+-*>✻•".contains(*c)))
            .unwrap_or(0)
            .min(w / 2);
        // ASCII after the box is redrawn, so the box keeps the pane's width.
        if !cx.uni() {
            cells = cells
                .into_iter()
                .flat_map(|(c, st)| {
                    let a = super::asciify(&c.to_string());
                    a.chars().map(move |c| (c, st)).collect::<Vec<_>>()
                })
                .collect();
            if boxed {
                cells.truncate(w);
            }
        }
        let pad: Vec<(char, Style)> = cells[..indent.min(cells.len())]
            .iter()
            .map(|&(_, st)| (' ', st))
            .collect();
        while cells.len() > w {
            // Break at the last space in the row (a word longer than the row is cut).
            let at = cells[..=w]
                .iter()
                .rposition(|c| c.0 == ' ')
                .filter(|&i| i > indent + (w - indent) / 3)
                .unwrap_or(w);
            let rest = cells.split_off(at);
            rows.push(cells);
            cells = pad
                .iter()
                .copied()
                .chain(rest.into_iter().skip_while(|c| c.0 == ' '))
                .collect();
        }
        rows.push(cells);
    }
    let skip = rows.len().saturating_sub(usize::from(h));
    for (i, row) in rows.iter().skip(skip).enumerate() {
        for (j, (c, st)) in row.iter().enumerate() {
            cx.put(
                buf,
                a.x + j as u16,
                a.y + 1 + i as u16,
                1,
                &c.to_string(),
                *st,
            );
        }
    }
    let y = a.y;
    cx.fill(buf, Rect::new(a.x, y, a.width, 1), Style::default());
    // On phones (touch, under 70 columns) `⏏` is dropped (phone fonts draw it as a
    // wide emoji) and the chord shortens, so the title keeps its room.
    let chip = if cx.touch() {
        " ctrl+\\ "
    } else if cx.uni() {
        " ⏏ ctrl+\\ detach "
    } else {
        " ctrl+\\ detach "
    };
    let cw = super::width(chip, cx.uni());
    let dx = a.right().saturating_sub(cw);
    let mut bx = a.x + 1;
    bx += cx.put(
        buf,
        bx,
        y,
        2,
        "cx",
        cx.st(Tok::Accent).add_modifier(Modifier::BOLD),
    );
    cx.hit(Rect::new(a.x, y, 3, 1), "hub");
    let sep = cx.g(" › ", " / ");
    bx += cx.put(buf, bx, y, 3, sep, cx.ink(Tok::Faint, 1.0));
    // `cx › ironbridge › i a refactor transport`: the session's address sits before
    // its title exactly as on its tile (one address everywhere); phones drop the name.
    if let Some(d) = cx.s.device(&x.device).filter(|_| a.width >= 60) {
        let x0 = bx;
        bx += cx.put(buf, bx, y, 20, &d.name, cx.ink(Tok::Fg, 0.9));
        cx.hit(Rect::new(x0, y, bx - x0, 1), format!("device:{}", d.id));
        bx += cx.put(buf, bx, y, 3, sep, cx.ink(Tok::Faint, 1.0));
    }
    bx += tiles::addr(cx, buf, bx, y, x) + 1;
    let (g, word, sst) = cx.sstate(x);
    let state = if a.width >= 80 {
        format!("{g} {word}")
    } else {
        g.to_string()
    };
    let sw = super::width(&state, cx.uni());
    let room = dx.saturating_sub(bx + sw + 3);
    bx += cx.put(
        buf,
        bx,
        y,
        room,
        &fit(&x.title, room as usize, cx.uni()),
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    ) + 2;
    bx += cx.put(buf, bx, y, sw, &state, sst);
    // Wide screens keep one live fact on the bar: how long it has run, who else is in.
    if a.width >= 120 && (x.age_secs > 0 || x.clients > 0) {
        let fact = format!(
            "up {} {} {} client{}",
            fmt::age(x.age_secs),
            cx.g("·", "-"),
            x.clients,
            if x.clients == 1 { "" } else { "s" }
        );
        let fw = super::width(&fact, cx.uni());
        if bx + fw + 4 < dx {
            cx.put_r(buf, dx - 2, y, &fact, cx.st(Tok::Muted));
        }
    }
    cx.put(buf, dx, y, cw, chip, cx.key_style());
    cx.hit(Rect::new(dx, y, cw, 1), "detach");
}

// ---------------------------------------------------------------------------- files

/// The lab's Files view: the yazi renderer over the fixture's listing. Returns the
/// preview column (the lab draws the fixture's preview there).
fn yazi_files(cx: &Cx, buf: &mut Buffer, a: Rect) -> Rect {
    use crate::ui::yazi::render;
    let f = &cx.s.files;
    let now = 1_794_484_800i64;
    let rows = a.height.saturating_sub(2) as usize;
    let first = f.selected.saturating_sub(rows.saturating_sub(6));
    let to_row = |e: &crate::ui::views::FileNode| render::Row {
        name: e.name.clone(),
        dir: e.kind == FileKind::Dir,
        link: e.kind == FileKind::Symlink,
        size: e.size,
        modified: Some(now - i64::from(e.modified_secs)),
        ..render::Row::default()
    };
    let view = render::View {
        cwd: f.cwd.clone(),
        current: render::Column {
            rows: f
                .entries
                .iter()
                .skip(first)
                .take(rows)
                .map(to_row)
                .collect(),
            hovered: (!f.entries.is_empty()).then(|| f.selected - first),
            empty: f.entries.is_empty().then(|| "No items".into()),
            size_max: f.entries.iter().map(|e| e.size).max().unwrap_or(0),
        },
        preview: Some(render::Preview::Body),
        status: render::Status {
            name: f
                .entries
                .get(f.selected)
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            size: f.entries.get(f.selected).map(|e| e.size),
            cursor: f.offset + f.selected,
            len: f.total,
            ..render::Status::default()
        },
        now,
        ..render::View::default()
    };
    let look = render::Look {
        unicode: cx.uni(),
        icons: false,
        pills: cx.pills(),
        color: cx.c.has_color(),
    };
    let t = crate::ui::yazi::theme();
    let d = render::render(&view, t, look, a, buf);
    for (r, k) in &d.keys {
        cx.hit(*r, format!("yazi:{k}"));
    }
    for (i, row) in view.current.rows.iter().enumerate() {
        cx.hit(
            Rect::new(d.current.x, d.current.y + i as u16, d.current.width, 1),
            format!("file:{}", row.name),
        );
    }
    d.preview
}

fn file_preview(cx: &Cx, buf: &mut Buffer, r: Rect, full: bool) {
    let Some(p) = cx.s.preview() else { return };
    let r = if full { inset(r, 1, 0) } else { r };
    let lang = match p.kind {
        PreviewKind::Markdown => "markdown",
        PreviewKind::Source(l) => l,
    };
    cx.label(buf, r.x, r.y, r.width, "PREVIEW", false);
    let mut meta = format!("{} · {} · {} lines", p.path, lang, p.lines);
    if let Some(note) = &p.note {
        meta = format!("{meta} · {note}");
    }
    cx.put_r(
        buf,
        r.right(),
        r.y,
        &fit(&meta, r.width.saturating_sub(12) as usize, cx.uni()),
        cx.st(Tok::Muted),
    );
    // The surface is as tall as the file (a short file leaves no tinted void).
    let body = Rect::new(
        r.x,
        r.y + 1,
        r.width,
        r.height
            .saturating_sub(1)
            .min(p.lines.min(u16::MAX as usize - 1) as u16 + 1),
    );
    // The preview surface: a tap target, and where the app draws its real preview.
    cx.hit(body, "preview-body");
    let gw = 5u16;
    let mut in_code = false;
    for (i, l) in p.text.lines().take(body.height as usize).enumerate() {
        let y = body.y + i as u16;
        cx.put(
            buf,
            body.x,
            y,
            gw,
            &format!("{:>3}  ", i + 1),
            cx.ink(Tok::Faint, 1.0),
        );
        let x = body.x + gw;
        let room = body.right().saturating_sub(x + 1);
        match p.kind {
            PreviewKind::Markdown => {
                let t = l.trim_start();
                let st = if t.starts_with("```") {
                    in_code = !in_code;
                    cx.ink(Tok::Faint, 1.0)
                } else if in_code {
                    cx.st(Tok::Lan)
                } else if t.starts_with('#') {
                    cx.st(Tok::Accent).add_modifier(Modifier::BOLD)
                } else {
                    cx.ink(Tok::Fg, 0.95)
                };
                cx.put(buf, x, y, room, l, st);
            }
            PreviewKind::Source(_) => rust_line(cx, buf, x, y, room, l),
        }
        // A line cut at the edge says so in the last column.
        if super::width(l, cx.uni()) > room {
            cx.put(buf, x + room, y, 1, cx.g("›", "$"), cx.st(Tok::Accent));
        }
    }
}

/// Tiny Rust tinting: comments, strings, keywords, types.
fn rust_line(cx: &Cx, buf: &mut Buffer, x: u16, y: u16, room: u16, l: &str) {
    let t = l.trim_start();
    if t.starts_with("//") {
        cx.put(
            buf,
            x,
            y,
            room,
            l,
            cx.st(Tok::Muted).add_modifier(Modifier::ITALIC),
        );
        return;
    }
    const KW: [&str; 16] = [
        "use", "pub", "fn", "let", "mut", "const", "struct", "impl", "match", "if", "else",
        "return", "for", "in", "mod", "while",
    ];
    let mut xx = x;
    let mut word = String::new();
    let mut in_str = false;
    let flush = |w: &mut String, xx: &mut u16, buf: &mut Buffer| {
        if w.is_empty() {
            return;
        }
        let st = if KW.contains(&w.as_str()) {
            cx.st(Tok::Mesh)
        } else if w.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            cx.st(Tok::Claude)
        } else if w.chars().all(|c| c.is_ascii_digit() || c == '_') {
            cx.st(Tok::Warn)
        } else {
            cx.ink(Tok::Fg, 0.95)
        };
        *xx += cx.put(buf, *xx, y, (x + room).saturating_sub(*xx), w, st);
        w.clear();
    };
    for ch in l.chars() {
        if in_str {
            xx += cx.put(
                buf,
                xx,
                y,
                (x + room).saturating_sub(xx),
                &ch.to_string(),
                cx.st(Tok::Ok),
            );
            if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch.is_alphanumeric() || ch == '_' {
            word.push(ch);
            continue;
        }
        flush(&mut word, &mut xx, buf);
        if ch == '"' {
            in_str = true;
            xx += cx.put(
                buf,
                xx,
                y,
                (x + room).saturating_sub(xx),
                "\"",
                cx.st(Tok::Ok),
            );
        } else {
            xx += cx.put(
                buf,
                xx,
                y,
                (x + room).saturating_sub(xx),
                &ch.to_string(),
                cx.ink(Tok::Fg, 0.7),
            );
        }
    }
    flush(&mut word, &mut xx, buf);
}

// -------------------------------------------------------------------------- palette

/// Send-to picker over the files view: a bottom sheet holding the schematic seen from
/// the files' device, where pressing (or tapping) a device sends the file there; the
/// transfer then shows as the packet on that link.
pub(super) fn send_to(cx: &Cx, buf: &mut Buffer, a: Rect) {
    cx.dim(buf, a);
    // As tall as its map (up to two thirds of the screen, all but the crumb and footer
    // on a phone): a title row, a blank row,
    // the map and a blank row inside its edges.
    let f = &cx.s.files;
    let fit_h = if cx.touch() {
        a.height.saturating_sub(7)
    } else {
        (a.height * 2 / 3).saturating_sub(4)
    };
    let gh = nebula::height(cx, Rect::new(a.x, a.y, a.width, fit_h), &f.device, 0);
    let h = (gh + 5).min(a.height);
    let r = Rect::new(a.x, a.bottom().saturating_sub(h), a.width, h);
    cx.clear_hits();
    cx.hit(
        Rect::new(a.x, a.y, a.width, r.y.saturating_sub(a.y)),
        "back",
    );
    panel(cx, buf, r);
    let mut x = r.x + 2;
    let y = r.y + 1;
    x += cx.put(buf, x, y, 6, "send ", cx.ink(Tok::Fg, 0.9));
    let room = r.right().saturating_sub(x + 30);
    x += cx.put(
        buf,
        x,
        y,
        room,
        &fit(&f.preview_path, room as usize, cx.uni()),
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    );
    cx.put(buf, x, y, 4, " to", cx.ink(Tok::Fg, 0.9));
    if cx.size() >= Size::S {
        cx.put_r(
            buf,
            r.right() - 2,
            y,
            "press a device letter",
            cx.st(Tok::Muted),
        );
    }
    let band = Rect::new(r.x, y + 2, r.width, gh);
    nebula::draw(cx, buf, band, &f.device, &f.device, false, 0);
}

fn panel(cx: &Cx, buf: &mut Buffer, r: Rect) {
    cx.fill(buf, r, Style::default());
    let st = cx.st(Tok::Accent);
    let w = r.width.saturating_sub(2) as usize;
    let (tl, tr, bl, br, h, v) = if cx.uni() {
        ("╭", "╮", "╰", "╯", "─", "│")
    } else {
        // ASCII sides are blank: `|` is only the focus bar's continuation.
        ("-", "-", "-", "-", "-", " ")
    };
    cx.put(
        buf,
        r.x,
        r.y,
        r.width,
        &format!("{tl}{}{tr}", h.repeat(w)),
        st,
    );
    cx.put(
        buf,
        r.x,
        r.bottom() - 1,
        r.width,
        &format!("{bl}{}{br}", h.repeat(w)),
        st,
    );
    for y in r.y + 1..r.bottom() - 1 {
        cx.put(buf, r.x, y, 1, v, st);
        cx.put(buf, r.right() - 1, y, 1, v, st);
    }
}

pub(super) fn palette(cx: &Cx, buf: &mut Buffer, a: Rect, q: &str, cursor: usize) {
    let ql = q.to_lowercase();
    // (group, description spans, the keys from the hub, action, the row's device).
    type Row<'r> = (
        String,
        Vec<(String, Style)>,
        String,
        String,
        Option<&'r LabDevice>,
    );
    let mut rows: Vec<Row> = Vec::new();
    for d in cx.s.devices.iter().filter(|d| d.name.contains(&ql)) {
        let (g, gst) = cx.status(d.status);
        rows.push((
            "device".into(),
            vec![
                (format!("{g} "), gst),
                (
                    d.name.clone(),
                    cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
                ),
                (format!("  {}", cx.meta(d)), cx.st(Tok::Muted)),
            ],
            d.hotkey.to_string(),
            format!("device:{}", d.id),
            Some(d),
        ));
        for x in cx.s.sessions_on(&d.id) {
            let (g, _, st) = cx.sstate(x);
            let slot = cx.slot(x).unwrap_or(' ');
            rows.push((
                "session".into(),
                vec![
                    (format!("{g} "), st),
                    (x.title.clone(), cx.ink(Tok::Fg, 0.95)),
                    (format!("  on {}", d.name), cx.st(Tok::Muted)),
                ],
                format!("{} {slot}", d.hotkey),
                format!("session:{}", x.id),
                Some(d),
            ));
        }
        // Every row shows the complete key sequence from the hub.
        let mut verbs = vec![
            ("new claude session on ", format!("{} c", d.hotkey)),
            ("new codex session on ", format!("{} x", d.hotkey)),
            ("new shell on ", format!("{} n", d.hotkey)),
            ("files on ", format!("{} f", d.hotkey)),
        ];
        if d.id != cx.s.viewer {
            verbs.push(("edit link to ", format!("e {}", d.hotkey)));
        }
        for (v, k) in verbs {
            rows.push((
                "action".into(),
                vec![
                    ("  ".into(), Style::default()),
                    (format!("{v}{}", d.name), cx.ink(Tok::Fg, 0.95)),
                ],
                k,
                format!("cmd:{v}{}", d.id),
                Some(d),
            ));
        }
    }
    for (name, k) in [
        ("invite a device (join code)", "+"),
        ("keys and secrets", "K"),
    ] {
        if name.contains(&ql) || ql.is_empty() {
            rows.push((
                "action".into(),
                vec![
                    ("  ".into(), Style::default()),
                    (name.into(), cx.ink(Tok::Fg, 0.95)),
                ],
                k.into(),
                format!("cmd:{name}"),
                None,
            ));
        }
    }
    // Rows the app supplies (ranked by it) replace the fixture's.
    if let Some(given) = &cx.s.palette {
        rows = given
            .iter()
            .map(|p| {
                // A pinned row leads with the pin mark (its tile's), in the indent.
                let lead = if p.group == "pinned" {
                    let (g, st) = tiles::pin_mark(cx);
                    (format!("{g} "), st)
                } else {
                    ("  ".into(), Style::default())
                };
                let mut spans = vec![lead, (p.label.clone(), cx.ink(Tok::Fg, 0.95))];
                if !p.detail.is_empty() {
                    spans.push((format!("  {}", p.detail), cx.st(Tok::Muted)));
                }
                let dev = p.device.as_deref().and_then(|id| cx.s.device(id));
                (
                    p.group.clone(),
                    spans,
                    p.keys.clone(),
                    p.action.clone(),
                    dev,
                )
            })
            .collect();
    }
    // Sized to its results (query, a gap, rows and group labels, the key hint), at most
    // 60 % of the screen, giving way up to 75 % rather than cutting results.
    let groups = {
        let mut g: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        g.dedup();
        g.len() as u16
    };
    // (A breathing row between sections when every row still fits.)
    let want = rows.len() as u16 + groups + 6 + groups.saturating_sub(1);
    let w = 64.min(a.width.saturating_sub(4));
    // (Nothing found: the query, `no matches`, `esc close`, a breathing row between.)
    let h = want
        .min(a.height * 3 / 4)
        .max(if rows.is_empty() { 7 } else { 8 })
        .min(a.height.saturating_sub(2));
    let r = if cx.touch() {
        // Phones: a full sheet under the top bar on a cleared backdrop (a faded hub in
        // the margins would read as stray glyphs at this size).
        cx.fill(
            buf,
            Rect::new(a.x, a.y + 1, a.width, a.height.saturating_sub(1)),
            Style::default(),
        );
        // The sheet ends a row above the screen's last, where its chips sit as on
        // every phone footer (never inside the sheet's border). Nothing found: it is
        // as tall as what it says.
        if rows.is_empty() {
            Rect::new(a.x, a.y + 1, a.width, h)
        } else {
            Rect::new(a.x, a.y + 1, a.width, a.height.saturating_sub(2))
        }
    } else {
        Rect::new(
            a.x + a.width.saturating_sub(w) / 2,
            a.y + 1 + (a.height.saturating_sub(h + 2)) / 3,
            w,
            h,
        )
    };
    // Only the sheet is live; a tap beside it closes the palette.
    cx.clear_hits();
    let sheet = cx.touch() && !rows.is_empty();
    let below = if sheet {
        0
    } else {
        a.bottom().saturating_sub(r.bottom())
    };
    for band in [
        Rect::new(a.x, a.y, a.width, r.y.saturating_sub(a.y)),
        Rect::new(a.x, r.bottom(), a.width, below),
    ] {
        cx.hit(band, "back");
    }
    panel(cx, buf, r);
    let inner = inset(r, 2, 1);
    let y = inner.y;
    let mut x = inner.x;
    // `/ ` finds anything; where an agent starts, its words (`claude in `).
    let prompt =
        cx.s.palette_prompt
            .as_ref()
            .map_or("/ ".to_string(), |p| format!("{p} "));
    let pw = super::width(&prompt, cx.uni());
    x += cx.put(
        buf,
        x,
        y,
        pw,
        &prompt,
        cx.st(Tok::Accent).add_modifier(Modifier::BOLD),
    );
    // A query longer than the field shows its end, where the typing is (or as much
    // before the cursor as fits, when the cursor is further left).
    let room = usize::from(inner.width.saturating_sub(pw + 2));
    let n = q.chars().count();
    let cursor = cursor.min(n);
    let start = if n > room && room > 1 {
        (n + 1 - room).min(cursor)
    } else {
        0
    };
    let mark = if start > 0 { "…" } else { "" };
    let before: String = q.chars().skip(start).take(cursor - start).collect();
    let after: String = q.chars().skip(cursor).collect();
    let qst = cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD);
    let end = inner.right().saturating_sub(1);
    x += cx.put(
        buf,
        x,
        y,
        end.saturating_sub(x),
        &format!("{mark}{before}"),
        qst,
    );
    x += cx.put(buf, x, y, 1, cx.g("▏", "_"), cx.st(Tok::Accent));
    cx.put(buf, x, y, end.saturating_sub(x), &after, qst);
    // The last row teaches the palette's own keys.
    // (Phones pin it to the screen's last row, like every phone footer.)
    let hint_y = if sheet {
        a.bottom().saturating_sub(1)
    } else {
        inner.bottom().saturating_sub(1)
    };
    let mv = "↑↓";
    // (Phones tap a row, so their row keeps `esc close` in place of the arrows.)
    // (Nothing found: go and move would do nothing.)
    // (Where an agent starts: `⏎` starts it there, Tab browses the folder instead, or
    // completes a typed path.)
    let start = cx.s.palette_prompt.is_some();
    let go = if start { "start" } else { "go" };
    let mut chips: Vec<(&str, &str, &str)> = if rows.is_empty() {
        vec![("esc", "close", "back")]
    } else if cx.touch() {
        vec![(cx.ret(), go, "go"), ("esc", "close", "back")]
    } else {
        vec![
            (cx.ret(), go, "go"),
            (mv, "move", ""),
            ("esc", "close", "back"),
        ]
    };
    if start && !rows.is_empty() && !cx.touch() {
        // (A typed path: Tab completes the selected folder, as a shell does.)
        let path = crate::ui::launch::where_path_query(q, "~").is_some()
            || !crate::ui::launch::where_word_dirs(q, "~").is_empty();
        chips.insert(2, ("tab", if path { "complete" } else { "files" }, ""));
        if cx.s.palette_pick {
            chips.insert(2, ("^R", "pick", ""));
        }
        if cx.s.palette_account {
            chips.insert(2, ("^A", "account", ""));
        }
    }
    cx.chips(buf, inner.x, hint_y, inner.right(), &chips);
    // One breathing row between the last result and the hint chips.
    let inner = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(2),
    );
    let mut yy = y + 2;
    // A search that finds nothing says so (the hint row already says `esc close`).
    if rows.is_empty() && !q.is_empty() && yy < inner.bottom() {
        let t = format!("no matches for {}", cx.g("“", "\"")) + q + cx.g("”", "\"");
        let room = inner.width.saturating_sub(2);
        cx.put(
            buf,
            inner.x + 1,
            yy,
            room,
            &fit(&t, room as usize, cx.uni()),
            cx.st(Tok::Muted),
        );
    }
    let airy = inner.height + 2 >= want - 2;
    let mut last_group = String::new();
    let sel = cx.c.selected % rows.len().max(1);
    // The rows scroll with the selection: the first shown row is the earliest one from
    // which the selection still fits above the `+N more` line (its group label first).
    let lines = |from: usize, to: usize| -> u16 {
        let mut n = 0u16;
        for i in from..=to {
            let head = i == from || rows[i].0 != rows[i - 1].0;
            n += 1 + u16::from(head) + u16::from(head && i > from && airy);
        }
        n
    };
    let cap = inner.bottom().saturating_sub(yy + 1);
    let first = (0..=sel)
        .find(|&f| rows.is_empty() || lines(f, sel) <= cap)
        .unwrap_or(sel);
    for (i, (group, spans, key, act, dev)) in rows.iter().enumerate().skip(first) {
        let head = u16::from(*group != last_group);
        let rest = rows.len() - i;
        // Rows cut by the height cap say so on the last line, never silently.
        if yy + head >= inner.bottom() || (yy + head + 1 == inner.bottom() && rest > 1) {
            if yy < inner.bottom() {
                let t = format!("+{rest} more{}", cx.g(" ↓", ""));
                cx.put(buf, inner.x + 1, yy, inner.width, &t, cx.st(Tok::Muted));
            }
            break;
        }
        if head > 0 && i > first && airy {
            yy += 1;
        }
        if head > 0 {
            // The pins' section in their hue, with their mark: what you chose to keep
            // at hand reads first.
            let (label, st) = if group == "pinned" {
                let (g, st) = tiles::pin_mark(cx);
                (format!("{g} {}", group.to_uppercase()), st)
            } else {
                (
                    group.to_uppercase(),
                    cx.ink(Tok::Muted, 0.8).add_modifier(Modifier::BOLD),
                )
            };
            cx.put(buf, inner.x, yy, inner.width, &label, st);
            yy += 1;
            last_group = group.clone();
        }
        let row = Rect::new(inner.x.saturating_sub(1), yy, inner.width + 2, 1);
        if i == sel {
            cx.fill(buf, row, Style::default());
            cx.put(buf, row.x, yy, 1, cx.g("▌", ">"), cx.st(Tok::Accent));
        }
        // The keys are keycaps, as everywhere (the row's device letter in its hue), so
        // the palette teaches the shortcuts by sight.
        let caps: Vec<&str> = key.split(' ').filter(|k| !k.is_empty()).collect();
        let kw = caps.len() as u16 * 3;
        let mut x = inner.x + 1;
        // The description is cut (with an ellipsis) before the key column.
        for (j, (t, st)) in spans.iter().enumerate() {
            let room = inner.right().saturating_sub(x + kw + 2);
            if room == 0 {
                break;
            }
            // The selected row's name is bold accent (the bar and tint do the rest).
            let st = if i == sel && j == 1 {
                st.patch(cx.st(Tok::Accent)).add_modifier(Modifier::BOLD)
            } else {
                *st
            };
            x += cx.put(buf, x, yy, room, &fit(t, room as usize, cx.uni()), st);
        }
        let mut kx = inner.right().saturating_sub(kw);
        for k in caps {
            kx += match dev {
                Some(d) if k.len() == 1 && k.starts_with(d.hotkey) => {
                    cx.dchip(buf, kx, yy, d, false)
                }
                _ => cx.keycap(buf, kx, yy, 3, k, cx.key_style()),
            };
        }
        cx.hit(row, act.clone());
        yy += 1;
    }
}

// -------------------------------------------------------------------------- secrets

fn secrets(cx: &Cx, buf: &mut Buffer, r: Rect) {
    // The zone label and cards sit on the same column as every other screen's zones;
    // one breathing row keeps the label's bar apart from the selected card's.
    let w = r.width.saturating_sub(2);
    let x0 = r.x + 1;
    let mut top = r.y + 2;
    cx.label(buf, x0, r.y, w, "SECRETS", true);
    let note = if w >= 60 {
        "keyring or 0600 file · shown only on reveal"
    } else {
        "shown only on reveal"
    };
    cx.put_r(buf, x0 + w, r.y, note, cx.st(Tok::Muted));
    let compact = cx.size() <= Size::S;
    let card_h = if compact { 3 } else { 4 };
    for (i, s) in cx.s.secrets.iter().enumerate() {
        if top + card_h > r.bottom() {
            break;
        }
        let card = Rect::new(x0, top, w, card_h);
        let y = top + u16::from(!compact);
        let picked = i == cx.c.selected % cx.s.secrets.len().max(1);
        let missing = s.masked.is_none();
        cx.fill(buf, card, Style::default());
        if picked {
            cx.bar(buf, card.x, card.y, card.height, cx.st(Tok::Accent));
        }
        let ix = card.x + 2;
        let (g, gst) = if missing {
            (cx.g("○", "-"), cx.st(Tok::Muted))
        } else {
            (cx.g("●", "o"), cx.st(Tok::Ok))
        };
        let right = card.right().saturating_sub(2);
        // Each card has a home-row key, like session slots.
        let mut x = ix;
        if let Some(k) = super::HOME.get(i) {
            x += cx.keycap(buf, x, y, 3, &k.to_string(), cx.key_style()) + 1;
        }
        x += cx.put(buf, x, y, 1, g, gst) + 1;
        // A missing card's button names the key that acts on it: `⏎` on the selected
        // card, its slot key on the others (`g add`).
        let button = missing.then(|| {
            let label = if s.key.starts_with("cloudflare") {
                "connect"
            } else {
                "add"
            };
            let key = match super::HOME.get(i) {
                Some(k) if !picked => k.to_string(),
                _ => cx.ret().to_string(),
            };
            format!(" {key} {label} ")
        });
        // The name is cut against the room really left (the button only on its row).
        let bw = button.as_ref().map_or(0, |t| super::width(t, cx.uni()) + 1);
        let lw = right.saturating_sub(x + bw);
        let lw = if compact { lw } else { lw.min(w / 2) };
        x += cx.put(
            buf,
            x,
            y,
            lw,
            &fit(&s.label, lw as usize, cx.uni()),
            cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
        );
        if !compact {
            cx.put(buf, x + 2, y, w / 3, &s.key, cx.ink(Tok::Muted, 0.8));
        }
        let vx = ix + 4;
        if let Some(t) = button {
            // The one call to action: bold, underlined accent ink (no cell behind it).
            let st = cx
                .st(Tok::Accent)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            let n = cx.put_r(buf, right, y, &t, st);
            cx.hit(
                Rect::new(right - n, y, n, 1),
                format!("secret-add:{}", s.key),
            );
            cx.put(
                buf,
                vx,
                y + 1,
                w.saturating_sub(6),
                "not set",
                cx.st(Tok::Muted),
            );
        } else {
            let v = s.masked.clone().unwrap_or_default();
            let age = s.updated_secs.map(fmt::age).unwrap_or_default();
            let src = format!("{} · {age} ago", s.source);
            let sw = super::width(&src, cx.uni());
            // Value and source share a row only when both fit with a clear gap.
            let vw = super::width(&v, cx.uni());
            if compact && vx + vw + 3 + sw > right {
                cx.put(
                    buf,
                    vx,
                    y + 1,
                    right.saturating_sub(vx),
                    &v,
                    cx.ink(Tok::Fg, 0.9),
                );
                if card_h >= 3 {
                    cx.put(
                        buf,
                        vx,
                        y + 2,
                        right.saturating_sub(vx),
                        &fit(&src, right.saturating_sub(vx) as usize, cx.uni()),
                        cx.st(Tok::Muted),
                    );
                }
            } else {
                cx.put(buf, vx, y + 1, 30, &v, cx.ink(Tok::Fg, 0.9));
                let sy = if compact { y + 1 } else { y };
                cx.put_r(buf, right, sy, &src, cx.st(Tok::Muted));
                if !s.used_by.is_empty() && card_h >= 3 {
                    let used = format!("used by {}", s.used_by.join(", "));
                    let ux = if compact { vx } else { ix + 36 };
                    let uy = if compact { y + 2 } else { y + 1 };
                    cx.put(
                        buf,
                        ux,
                        uy,
                        right.saturating_sub(ux),
                        &fit(&used, right.saturating_sub(ux) as usize, cx.uni()),
                        cx.ink(Tok::Muted, 0.85),
                    );
                }
            }
        }
        // The card opens its editor; a missing one's button (recorded above) keeps its
        // own tap, so the card's target stops short of it.
        let card_hit = if missing {
            Rect::new(card.x, card.y, card.width.saturating_sub(14), card.height)
        } else {
            card
        };
        cx.hit(card_hit, format!("secret:{}", s.key));
        top += card_h + 1;
    }
    // The open entry, where the `new secret` row goes (the screen's last rows when the
    // cards fill it): the name as typed, the value only as a count of dots.
    if let Some(e) = &cx.s.secret_entry {
        let y = top.min(r.bottom().saturating_sub(2));
        let rect = Rect::new(x0, y, w, r.bottom().saturating_sub(y).min(2));
        cx.fill(buf, rect, Style::default());
        cx.bar(buf, rect.x, rect.y, rect.height, cx.st(Tok::Accent));
        let (label, shown) = if let Some(var) = &e.var {
            (e.name.as_str(), format!("${var}"))
        } else if e.naming {
            ("name", e.name.clone())
        } else {
            let dot = cx.g("•", "*");
            (e.name.as_str(), dot.repeat(e.typed.min(24)))
        };
        let mut x = x0 + 2;
        x += cx.put(buf, x, y, w / 2, label, cx.st(Tok::Muted)) + 2;
        x += cx.put(
            buf,
            x,
            y,
            w.saturating_sub(x - x0),
            &shown,
            cx.ink(Tok::Fg, 1.0),
        );
        cx.put(buf, x, y, 1, cx.g("▏", "_"), cx.st(Tok::Accent));
        if rect.height > 1 {
            let hint = match (e.naming, e.typed) {
                _ if e.var.is_some() => {
                    "the variable new sessions here get it in; empty for the default".to_string()
                }
                (true, _) => "the secret's name, then its value".to_string(),
                (false, 0) => "type or paste the value; it is never shown".into(),
                (false, n) => format!("{n} characters · ctrl+u clears"),
            };
            cx.put(
                buf,
                x0 + 2,
                y + 1,
                w.saturating_sub(2),
                &hint,
                cx.st(Tok::Muted),
            );
        }
        return;
    }
    // A new secret: `h`, as the footer says (the slot keys set the ones listed).
    if top < r.bottom() {
        let x = x0 + 2;
        let kw = cx.keycap(buf, x, top, 3, "h", cx.key_style());
        let t = cx.put(
            buf,
            x + kw + 1,
            top,
            w.saturating_sub(kw + 3),
            "new secret",
            cx.ink(Tok::Fg, 0.9),
        );
        cx.hit(Rect::new(x0, top, kw + t + 3, 1), "secret-new");
        top += 1;
    }
    // Nothing stored yet: what secrets are for, once, in one muted line with its key.
    if cx.s.secrets.iter().all(|s| s.masked.is_none()) && top + 1 < r.bottom() {
        let (x, y) = (x0 + 2, top + 1);
        let end = x0 + w;
        let mut xx = x + cx.put(
            buf,
            x,
            y,
            end.saturating_sub(x),
            "new sessions here get the ones you expose ",
            cx.st(Tok::Muted),
        );
        if xx + 3 + 4 <= end {
            xx += cx.keycap(buf, xx, y, 3, "e", cx.key_style());
            cx.put(
                buf,
                xx,
                y,
                end.saturating_sub(xx),
                " as env vars",
                cx.st(Tok::Muted),
            );
        }
        top += 2;
    }
    // Connected: the mesh it serves (not connected, the row above says `⏎ connect`).
    let cf =
        cx.s.secrets
            .iter()
            .find(|s| s.key.starts_with("cloudflare"));
    if cf.is_some_and(|s| s.masked.is_some()) && top + 3 < r.bottom() {
        let text = "Cloudflare connected · mesh cloudflare-warp healthy · join codes enabled";
        cx.put(
            buf,
            x0 + 2,
            top + 1,
            w,
            &fit_segs(text, usize::from(w.saturating_sub(2)), cx.uni()),
            cx.st(Tok::Ok),
        );
    }
}

// ----------------------------------------------------------------------- onboarding

fn onboarding(cx: &Cx, buf: &mut Buffer, r: Rect) {
    let w = r.width.saturating_sub(4).min(72);
    let x0 = r.x + r.width.saturating_sub(w) / 2;
    let small = r.height < 24 || cx.size() == Size::Xs;
    let mut y = r.y
        + if small {
            1
        } else {
            2 + r.height.saturating_sub(34) / 4
        };
    cx.put(
        buf,
        x0,
        y,
        w,
        "Connect your machines",
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    );
    y += 1;
    let sub = "cx sees this device. Add a mesh to reach the others from anywhere.";
    // The only explanatory sentence on a first run: wrapped, never cut.
    for line in wrap(sub, w as usize).iter().take(3) {
        cx.put(buf, x0, y, w, line, cx.st(Tok::Muted));
        y += 1;
    }
    y += 1;
    // Illustration: this device alone at the middle of its quiet orbits (the hub's
    // root, before anything joins it).
    let ill_h: u16 = if small { 5 } else { 9 };
    let ill = Rect::new(x0, y, w, ill_h);
    if let Some(d) = cx.s.device(&cx.s.viewer) {
        super::nebula::welcome(cx, buf, ill, d);
    }
    y += ill_h + 1;
    // Primary action.
    let btn = format!("  {}  Connect Cloudflare  ", cx.ret());
    let bw = super::width(&btn, cx.uni());
    // The primary action: bold accent ink, no cell behind it, only the label
    // underlined (not the key glyph or the air around it).
    let key = format!("  {}  ", cx.ret());
    let kw = super::width(&key, cx.uni());
    let bst = cx.st(Tok::Accent).add_modifier(Modifier::BOLD);
    cx.put(buf, x0, y, kw, &key, bst);
    let label = "Connect Cloudflare";
    cx.put(
        buf,
        x0 + kw,
        y,
        bw.saturating_sub(kw),
        label,
        bst.add_modifier(Modifier::UNDERLINED),
    );
    cx.hit(Rect::new(x0, y, bw, 1), "connect-cloudflare");
    // The button's note sits beside it when it fits whole, else on a muted row under
    // it (never cut).
    let note = "opens the token's masked entry";
    let nw = super::width(note, cx.uni());
    if bw + 2 + nw <= w {
        cx.put(buf, x0 + bw + 2, y, nw, note, cx.st(Tok::Muted));
    } else if !small && nw <= w {
        y += 1;
        cx.put(buf, x0, y, nw, note, cx.st(Tok::Muted));
    }
    y += 2;
    let steps = [
        (
            "1",
            "Create a token",
            "scopes: Zero Trust edit, Access edit",
        ),
        (
            "2",
            "Paste it here",
            "kept in your keyring or a 0600 file; cx never prints it",
        ),
        (
            "3",
            "Invite devices",
            "a short code, a one-liner or a QR on the phone",
        ),
    ];
    for (n, t, d) in steps {
        if y + 1 >= r.bottom() {
            break;
        }
        // Step numbers are plain text, not keycaps: they are not keys.
        let mut x = x0 + 1;
        x += cx.put(buf, x, y, 2, &format!("{n}."), cx.st(Tok::Muted));
        x += 2;
        cx.put(
            buf,
            x,
            y,
            18,
            t,
            cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
        );
        // The note in a side column when it fits whole there; otherwise (below about
        // 90 columns) wrapped on muted rows under its step. Never cut.
        let dw = super::width(d, cx.uni());
        if dw + 24 <= w {
            cx.put(buf, x0 + 24, y, dw, d, cx.st(Tok::Muted));
        } else if !small {
            for line in wrap(d, usize::from(w.saturating_sub(x - x0))) {
                y += 1;
                cx.put(buf, x, y, w, &line, cx.st(Tok::Muted));
            }
        }
        y += if small { 1 } else { 2 };
    }
    // Secondary ways in, one per row, after a breathing row.
    y += 1;
    for (k, t, act) in [
        ("+", "I have a join code", "join"),
        ("esc", "plain SSH for now", "skip"),
    ] {
        if y >= r.bottom() {
            break;
        }
        let mut x = x0;
        x += cx.keycap(buf, x, y, 5, k, cx.key_style());
        x += 1;
        x += cx.put(buf, x, y, 24, t, cx.ink(Tok::Fg, 0.9));
        cx.hit(Rect::new(x0, y, x - x0, 1), act);
        y += 1;
    }
}

// ----------------------------------------------------------------------------- join

fn join(cx: &Cx, buf: &mut Buffer, r: Rect) {
    let Some(inv) = cx.s.invite.as_ref() else {
        cx.put(
            buf,
            r.x + 2,
            r.y + 1,
            r.width,
            "Opening an invite…",
            cx.st(Tok::Muted),
        );
        return;
    };
    let n = inv.qr.len() as u16;
    // A four-module quiet zone (the standard) wherever it fits beside or above the
    // text, two only when the alternative is no QR.
    let q: u16 = if r.height >= (n + 8).div_ceil(2) + 4 && r.width >= n + 8 {
        4
    } else {
        2
    };
    let qw = n + 2 * q;
    let qh = (n + 2 * q).div_ceil(2);
    let side_by_side = cx.uni() && r.width >= qw + 44 && r.height >= qh;
    let (qx, qy, tx, ty, tw) = if side_by_side {
        // The QR and the text column centre as one group, the column as wide as its
        // longest line (the one-liner).
        let col = (inv.oneliner.chars().count() as u16 + 2).clamp(40, 62);
        let total = qw + 4 + col.min(r.width.saturating_sub(qw + 6));
        let x0 = r.x + (r.width.saturating_sub(total)) / 2;
        let qy = r.y + (r.height.saturating_sub(qh)) / 2;
        (x0, qy, x0 + qw + 4, qy + 1, total - qw - 4)
    } else {
        // Stacked, or no QR: the text column centres on its own, as wide as the
        // one-liner so the command stays unbroken where it can.
        let x0 = r.x + (r.width.saturating_sub(qw)) / 2;
        let col = (inv.oneliner.chars().count() as u16 + 2)
            .max(40)
            .min(r.width.saturating_sub(4));
        let tx = r.x + r.width.saturating_sub(col) / 2;
        (x0, r.y, tx, r.y + qh + 1, col)
    };
    // QR in half blocks with a light quiet zone, always dark-on-light.
    let room_h = r.bottom().saturating_sub(qy);
    let show_qr = n > 0 && (room_h >= qh && cx.uni() && r.height >= qh + 4 || side_by_side);
    if show_qr && cx.uni() {
        let (light, dark) = ((0xf4, 0xf4, 0xf2), (0x12, 0x15, 0x19));
        let module = |r_: i32, c: i32| -> bool {
            if r_ < 0 || c < 0 || r_ >= n as i32 || c >= n as i32 {
                return false;
            }
            inv.qr[r_ as usize][c as usize]
        };
        for row in 0..qh {
            for col in 0..qw {
                let (t, b) = (
                    module(row as i32 * 2 - q as i32, col as i32 - q as i32),
                    module(row as i32 * 2 + 1 - q as i32, col as i32 - q as i32),
                );
                let (f, bg) = (if t { dark } else { light }, if b { dark } else { light });
                // 16 colours on a light theme: bright white is often a gray there, so the
                // light modules are the terminal's own background and the dark ones black
                // ink drawn with the NO_COLOR glyphs.
                let light16 = cx.c.color == crate::ui::views::ColorLevel::C16 && !cx.dark();
                let st = match cx.c.color {
                    _ if light16 => Style::default().fg(ratatui::style::Color::Black),
                    crate::ui::views::ColorLevel::None => Style::default(),
                    crate::ui::views::ColorLevel::C16 => Style::default()
                        .fg(if t {
                            ratatui::style::Color::Black
                        } else {
                            ratatui::style::Color::White
                        })
                        .bg(if b {
                            ratatui::style::Color::Black
                        } else {
                            ratatui::style::Color::White
                        }),
                    _ => cx.rgb_fg(f).patch(cx.rgb_bg(bg)),
                };
                let sym = if cx.c.has_color() && !light16 {
                    "▀"
                } else {
                    // NO_COLOR draws light modules in the default ink; light16 draws the
                    // dark ones in black.
                    match (t != light16, b != light16) {
                        (true, true) => " ",
                        (true, false) => "▄",
                        (false, true) => "▀",
                        (false, false) => "█",
                    }
                };
                cx.put(buf, qx + col, qy + row, 1, sym, st);
            }
        }
        cx.hit(Rect::new(qx, qy, qw, qh), "copy-cmd");
    }
    let ty = if show_qr { ty } else { r.y + 1 };
    let mut y = ty;
    cx.put(
        buf,
        tx,
        y,
        tw,
        "Invite a device",
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    );
    y += 1;
    cx.put(
        buf,
        tx,
        y,
        tw,
        &format!("joins over {}, single use", inv.mesh),
        cx.st(Tok::Muted),
    );
    if !show_qr && cx.uni() && y + 1 < r.bottom() {
        y += 1;
        cx.put(buf, tx, y, tw, "QR on a wider screen", cx.st(Tok::Faint));
    }
    y += 2;
    // At M and up with room, the code is drawn in three-row half-block letters on a
    // five-row tint: the page's hero, readable across a room.
    // A half-block pixel is square (half a cell tall, one cell wide).
    let gw: u16 = inv.code.chars().map(|c| if c == '-' { 2 } else { 4 }).sum();
    let big =
        cx.size() >= Size::M && cx.uni() && gw + 3 <= tw && r.bottom().saturating_sub(y) >= 16;
    if big {
        let st = cx.ink(Tok::Accent, 1.0);
        let tint = Rect::new(tx, y, gw + 3, 5);
        big_text(cx, buf, tx + 2, y + 1, &inv.code, st);
        cx.hit(tint, "copy-code");
        y += 6;
    }
    // Otherwise the code as mono text on one tinted surface (not keycaps: its letters
    // are not cx keys), letters spaced so it reads aloud in pairs and triples.
    let spaced: String = inv
        .code
        .chars()
        .map(|c| {
            if c == '-' {
                " ".to_string()
            } else {
                c.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let text = format!("  {spaced}  ");
    let cw = super::width(&text, cx.uni());
    let st = cx.ink(Tok::Accent, 1.0).add_modifier(Modifier::BOLD);
    if !big {
        let x = tx + cx.put(buf, tx, y, cw, &text, st);
        cx.hit(Rect::new(tx, y, x - tx, 1), "copy-code");
        y += 2;
    }
    if y < r.bottom() {
        cx.put(
            buf,
            tx,
            y,
            tw,
            "or run on the new device",
            cx.st(Tok::Muted),
        );
        y += 1;
    }
    if y < r.bottom() {
        // The command wraps (up to three rows) so it can be read and retyped where
        // clipboard escapes do not reach (Termux without permission, tmux without
        // `set-clipboard on`); `y` / `Y` copy, and say they cannot confirm it.
        let cw = tw.saturating_sub(2).max(1) as usize;
        let mut parts = break_cmd(&inv.oneliner, cw);
        if parts.len() > 3 {
            parts.truncate(3);
            parts[2] = fit(&format!("{}{}", parts[2], "…"), cw, cx.uni());
        }
        let block = Rect::new(tx, y, tw, parts.len() as u16);
        for (i, part) in parts.iter().enumerate() {
            cx.put(buf, tx + 1, y + i as u16, cw as u16, part, cx.st(Tok::Lan));
        }
        cx.hit(block, "copy-cmd");
        y += block.height;
        // A device that cannot reach the one-liner's address (off-site, on the tailnet) may reach these.
        if !inv.also.is_empty() && y < r.bottom() {
            let also = format!("also listening on {}", inv.also.join(" "));
            cx.put(buf, tx, y, tw, &also, cx.st(Tok::Muted));
            y += 1;
        }
        y += 1;
    }
    if y < r.bottom() {
        let left = inv.expires_secs as f32 / crate::ui::screens::INVITE_TTL.as_secs_f32();
        let t = format!("expires in {}m", inv.expires_secs / 60);
        cx.put(buf, tx, y, 16, &t, cx.st(Tok::Muted));
        tiles::gauge(
            cx,
            buf,
            tx + 17,
            y,
            tw.saturating_sub(17).min(20),
            left,
            cx.st(Tok::Accent),
        );
    }
}

/// Cut a command into rows of at most `w`, breaking after a space or `/` where one
/// falls in the row (never inside the code), else hard.
fn break_cmd(s: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = s.chars().collect();
    while rest.len() > w {
        let cut = (w / 2..w)
            .rev()
            .find(|&i| rest[i - 1] == ' ' || rest[i - 1] == '/')
            .unwrap_or(w);
        out.push(rest.drain(..cut).collect());
    }
    out.push(rest.into_iter().collect());
    out
}

/// A 3x5 pixel font for join codes (digits and capitals), one `u16` per glyph, rows top
/// to bottom, three bits per row (left bit first).
fn glyph_bits(c: char) -> u16 {
    const G: [&str; 36] = [
        "111101101101111",
        "010110010010111",
        "111001111100111",
        "111001011001111",
        "101101111001001",
        "111100111001111",
        "111100111101111",
        "111001001010010",
        "111101111101111",
        "111101111001111",
        "010101111101101",
        "110101110101110",
        "011100100100011",
        "110101101101110",
        "111100110100111",
        "111100110100100",
        "011100101101011",
        "101101111101101",
        "111010010010111",
        "001001001101010",
        "101110100110101",
        "100100100100111",
        "101111111101101",
        "110101101101101",
        "010101101101010",
        "110101110100100",
        "111101101111011",
        "110101110101101",
        "011100010001110",
        "111010010010010",
        "101101101101111",
        "101101101101010",
        "101101111111101",
        "101101010101101",
        "101101010010010",
        "111001010100111",
    ];
    let i = match c.to_ascii_uppercase() {
        d @ '0'..='9' => d as usize - '0' as usize,
        l @ 'A'..='Z' => 10 + l as usize - 'A' as usize,
        _ => return 0,
    };
    u16::from_str_radix(G[i], 2).unwrap_or(0)
}

/// Draw `code` three rows tall in half blocks: 3 columns per letter, one blank between
/// letters, two at a `-`.
fn big_text(cx: &Cx, buf: &mut Buffer, x: u16, y: u16, code: &str, st: Style) {
    let mut x = x;
    for c in code.chars() {
        if c == '-' {
            x += 2;
            continue;
        }
        let bits = glyph_bits(c);
        // Pixel rows -1..5 (a blank row on top centres five rows in three cells).
        let px = |row: i32, col: u16| row >= 0 && bits >> (14 - row * 3 - i32::from(col)) & 1 == 1;
        for row in 0..3u16 {
            for col in 0..3u16 {
                let (t, b) = (px(row as i32 * 2 - 1, col), px(row as i32 * 2, col));
                let g = match (t, b) {
                    (true, true) => "█",
                    (true, false) => "▀",
                    (false, true) => "▄",
                    (false, false) => " ",
                };
                cx.put(buf, x + col, y + row, 1, g, st);
            }
        }
        x += 4;
    }
}

// ------------------------------------------------------------------------ edge edit

/// The link `id` names, in either order, and whether it is stored the other way round.
/// Never another link: the editor's keys change exactly this one.
fn edge_of<'a>(cx: &Cx<'a>, id: &str) -> Option<(&'a LabEdge, bool)> {
    let rev = id.split_once('-').map(|(a, b)| format!("{b}-{a}"))?;
    cx.s.edge(id)
        .map(|e| (e, false))
        .or_else(|| cx.s.edge(&rev).map(|e| (e, true)))
}

fn edge_editor(cx: &Cx, buf: &mut Buffer, r: Rect, id: &str) {
    // The id names the opener first (`i e t` opens `ironbridge-thistledown`), so the
    // opener's outbound direction is the first lane and takes the lowercase keys.
    let Some((e, flipped)) = edge_of(cx, id) else {
        return;
    };
    // Map and sheet are one block: the map at the hub's spacing, two blank rows, then
    // the sheet (at most 110 wide, the screen's two-column gutter either side); the block
    // sits in the middle of the rows between the crumb and the footer, a row clear of
    // each.
    // Larger screens draw the rtt history as a taller chart and, at the largest, the
    // first session that crosses the link (what a change would cut).
    let crossing: Vec<&LabSession> = cx
        .s
        .sessions
        .iter()
        .filter(|x| {
            x.device == e.to && e.from == cx.s.viewer || x.device == e.from && e.to == cx.s.viewer
        })
        .collect();
    let users = crossing.len();
    let mut rtt_h: u16 = match cx.size() {
        Size::L => 5,
        Size::M => 3,
        _ => 1,
    };
    let tile_h: u16 = if cx.size() == Size::L && users > 0 {
        9
    } else {
        0
    };
    let mut sheet_h: u16 = if cx.size() == Size::Xs {
        9
    } else {
        10 + rtt_h + tile_h
    }
    .min(r.height);
    let col = r.width.saturating_sub(4).min(110);
    let cx0 = r.x + r.width.saturating_sub(col) / 2;
    let avail = r.height.saturating_sub(sheet_h + 4);
    let gh = if cx.touch() || avail < 3 {
        avail.min(3)
    } else {
        nebula::height(cx, Rect::new(r.x, r.y, r.width, avail), &cx.s.viewer, 0)
    };
    let mut spare = avail.saturating_sub(gh);
    // Rows the map leaves go to the rtt chart (up to twice its height, a row of
    // air kept either side) before any air
    // opens around the block.
    if rtt_h > 1 {
        let more = spare.saturating_sub(2).min(rtt_h);
        rtt_h += more;
        sheet_h += more;
        spare -= more;
    }
    let band = Rect::new(r.x, r.y + 1 + spare / 2, r.width, gh);
    let sheet_y = band.bottom() + 2;
    if !cx.touch() && band.height >= 1 && avail >= 3 {
        // (A row more either side where there is air, for the mesh wash's margin.)
        let band = if spare >= 2 {
            Rect::new(band.x, band.y - 1, band.width, band.height + 2)
        } else {
            band
        };
        // The edited link lit: the device it brings into the map selected.
        let tree = orbit::tree(cx, &cx.s.viewer, 3);
        let far = tree
            .iter()
            .find(|n| n.up.is_some_and(|u| u.id == e.id))
            .map_or(e.to.as_str(), |n| n.d.id.as_str());
        nebula::draw(cx, buf, band, &cx.s.viewer, far, false, 0);
    } else if let (Some(a), Some(b)) = (cx.s.device(&e.from), cx.s.device(&e.to)) {
        // Phones draw no map (it only crowded at that size): the link alone, its two
        // keycaps around the policy, in the accent like the map's edited link.
        let mid = format!(" {} ", orbit::policy(cx, e, true, false));
        let line = cx.g("───", "---");
        let w = 6 + 2 * super::width(line, cx.uni()) + super::width(&mid, cx.uni());
        let mut x = r.x + r.width.saturating_sub(w) / 2;
        let y = band.y + band.height.max(1) / 2;
        let ink = cx.st(Tok::Accent);
        x += cx.dchip(buf, x, y, a, false);
        x += cx.put(buf, x, y, 3, line, ink);
        x += cx.put(buf, x, y, 20, &mid, ink.add_modifier(Modifier::BOLD));
        x += cx.put(buf, x, y, 3, line, ink);
        cx.dchip(buf, x, y, b, false);
    }
    let sheet = Rect::new(cx0, sheet_y, col, sheet_h);
    panel(cx, buf, sheet);
    let inner = inset(sheet, 2, 1);
    let (Some(a), Some(b)) = (cx.s.device(&e.from), cx.s.device(&e.to)) else {
        return;
    };
    let (a, b) = if flipped { (b, a) } else { (a, b) };
    let arrow = cx.g("→", "->");
    let dirs = (
        format!("{}{arrow}{}", a.hotkey, b.hotkey),
        format!("{}{arrow}{}", b.hotkey, a.hotkey),
    );
    let mut x = inner.x;
    let y = inner.y;
    x += cx.dchip(buf, x, y, a, false);
    x += 1;
    let bold = cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD);
    x += cx.put(buf, x, y, 20, &a.name, bold);
    x += cx.put(buf, x, y, 6, cx.g("  ⇄  ", "  <>  "), cx.st(Tok::Muted));
    x += cx.dchip(buf, x, y, b, false);
    x += 1;
    x += cx.put(buf, x, y, 20, &b.name, bold);
    let (kind, tok) = edge_kind(cx, e);
    if cx.size() >= Size::S {
        // (A link nobody measured says so; loss only from samples.)
        let rtt = match (e.rtt_ms, e.up) {
            (Some(v), _) => super::ms_text(v),
            (None, true) => "rtt not measured".into(),
            (None, false) => "down".into(),
        };
        let sep = cx.g(" · ", " - ");
        let loss = if e.rtt_hist.is_empty() {
            String::new()
        } else {
            format!("{sep}loss {:.0}%", e.loss * 100.0)
        };
        let t = format!("{kind}{sep}{rtt}{loss}");
        let tw = super::width(&t, cx.uni());
        if x + tw + 4 < inner.right() {
            cx.put_r(buf, inner.right(), y, &t, cx.ink(tok, 0.95));
        }
    }
    // Two lanes, one per direction, each a segmented control: `a p o` for the opener's
    // way out, `A P O` for the way back (`j k` move between them, as in every list).
    let (out, inb) = if flipped {
        (e.reverse, e.forward)
    } else {
        (e.forward, e.reverse)
    };
    let lanes = [(a, b, out), (b, a, inb)];
    let sel_lane = cx.c.selected % 2;
    for (i, (f, t, acc)) in lanes.iter().enumerate() {
        let ly = inner.y + 2 + i as u16 * 2;
        if ly >= inner.bottom() {
            break;
        }
        // ASCII keeps a blank cell after the `>` bar (`> t->i`, never `>t->i`).
        let mut lx = inner.x + u16::from(!cx.uni());
        let picked = i == sel_lane;
        if picked {
            cx.put(
                buf,
                inner.x.saturating_sub(1),
                ly,
                1,
                cx.g("▌", ">"),
                cx.st(Tok::Accent),
            );
        }
        let dst = if picked {
            cx.st(Tok::Accent).add_modifier(Modifier::BOLD)
        } else {
            cx.ink(Tok::Fg, 0.8)
        };
        lx += cx.put(buf, lx, ly, 5, if i == 0 { &dirs.0 } else { &dirs.1 }, dst);
        lx += 2;
        // Phones say `pass`, so all three segments keep their shape on one row.
        let opts = [
            (Access::Key, "a", "key"),
            (
                Access::Password,
                "p",
                if inner.width < 44 { "pass" } else { "password" },
            ),
            (Access::Denied, "o", "off"),
        ];
        for (val, k, label) in opts {
            let on = *acc == val;
            let k = if i == 1 {
                k.to_uppercase()
            } else {
                k.to_string()
            };
            // Every segment has one shape: keycap, a blank cell, the word; the chosen one
            // is in its colour and bold (as a selected tile is), the others dim.
            let text = format!(" {k}  {label} ");
            let st = if on {
                let tok = match val {
                    Access::Key => Tok::Ok,
                    Access::Password => Tok::Warn,
                    Access::Denied => Tok::Err,
                };
                cx.st(tok).add_modifier(Modifier::BOLD)
            } else {
                cx.ink(Tok::Fg, 0.6)
            };
            let n = cx.put(buf, lx, ly, inner.right().saturating_sub(lx), &text, st);
            if !on && n >= 3 {
                // An unselected segment's key still reads as pressable: its keycap.
                cx.paint(buf, Rect::new(lx, ly, 3, 1), cx.key_style());
            }
            cx.hit(
                Rect::new(lx, ly, n, 1),
                format!(
                    "policy:{}:{}:{}",
                    f.id,
                    t.id,
                    if k.eq_ignore_ascii_case("p") {
                        "password"
                    } else {
                        label
                    }
                ),
            );
            lx += n + 1;
        }
        if cx.size() >= Size::M {
            let what = match acc {
                Access::Key => {
                    format!("{} opens sessions on {} with a managed key", f.name, t.name)
                }
                Access::Password => format!("{} asks for {}'s password each time", f.name, t.name),
                Access::Denied => format!("{} cannot reach {}", f.name, t.name),
            };
            cx.put(
                buf,
                lx + 2,
                ly,
                inner.right().saturating_sub(lx + 2),
                &what,
                cx.st(Tok::Muted),
            );
        }
    }
    // What a change does: policies apply on the key press (u undoes), so the line states
    // the live effect, wrapped rather than cut.
    // One row, so the rtt row keeps its blank row above: where the whole sentence does
    // not fit, only the count (the footer says `u undo`).
    let count = format!(
        "{users} open session{} cross{} this link.",
        if users == 1 { "" } else { "s" },
        if users == 1 { "es" } else { "" },
    );
    let msg = format!("Each press applies at once; u undoes. {count}");
    let msg = if super::width(&msg, cx.uni()) <= inner.width {
        msg
    } else {
        count
    };
    cx.put(
        buf,
        inner.x,
        inner.y + 6,
        inner.width,
        &msg,
        cx.st(Tok::Muted),
    );
    let ry = inner.y + 8;
    if ry < inner.bottom() && cx.size() >= Size::S {
        // The rtt history and its figures as quiet text after it, on its baseline.
        let base = (ry + rtt_h - 1).min(inner.bottom().saturating_sub(1));
        let ch = base + 1 - ry;
        cx.put(buf, inner.x, base, 4, "rtt", cx.st(Tok::Muted));
        // At most half the row, so the figures after it keep their words.
        let sw = (inner.width.saturating_sub(5) / 2).min(40);
        let v: Vec<f32> = e.rtt_hist.iter().flatten().copied().collect();
        if ch > 1 {
            let hi = v.iter().copied().fold(1.0f32, f32::max);
            let vals: Vec<f32> = e
                .rtt_hist
                .iter()
                .map(|x| x.map_or(0.0, |x| x / hi))
                .collect();
            tiles::chart_in(
                cx,
                buf,
                Rect::new(inner.x + 5, ry, sw, ch),
                &vals,
                Some(cx.ink(Tok::Muted, 0.6)),
            );
        } else {
            tiles::spark(
                cx,
                buf,
                inner.x + 5,
                ry,
                sw,
                &e.rtt_hist,
                cx.ink(Tok::Muted, 0.6),
            );
        }
        let mut t = if e.rtt_hist.is_empty() {
            "no samples yet".to_string()
        } else {
            format!("{} samples", e.rtt_hist.len())
        };
        if !v.is_empty() {
            let ms = super::ms_text;
            let lo = v.iter().copied().fold(f32::MAX, f32::min);
            let hi = v.iter().copied().fold(f32::MIN, f32::max);
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            let jit = v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>()
                / (v.len().max(2) - 1) as f32;
            t = format!(
                "{t} · min {} · mean {} · max {} · jitter {}",
                ms(lo),
                ms(mean),
                ms(hi),
                ms(jit)
            );
        }
        let tx = inner.x + 7 + sw;
        let room = inner.right().saturating_sub(tx) as usize;
        let t = fit_segs(&t, room, cx.uni());
        let t = if cx.uni() {
            t
        } else {
            t.replace(" · ", " - ")
        };
        cx.put(buf, tx, base, room as u16, &t, cx.st(Tok::Muted));
        if tile_h > 0 && base + tile_h < inner.bottom() + 1 {
            let tr = Rect::new(inner.x, base + 2, inner.width, tile_h.saturating_sub(1));
            tiles::thumb_with(cx, buf, tr, crossing[0], None, false);
        }
    }
}

/// Cut a `a · b · c` line at a segment boundary so no word is clipped mid-way (one long
/// segment falls back to an ellipsis).
fn fit_segs(s: &str, w: usize, unicode: bool) -> String {
    let mut out = String::new();
    for seg in s.split(" · ") {
        let next = if out.is_empty() {
            seg.to_string()
        } else {
            format!("{out} · {seg}")
        };
        if next.chars().count() > w {
            break;
        }
        out = next;
    }
    if out.is_empty() {
        fit(s, w, unicode)
    } else {
        out
    }
}

/// Greedy word wrap.
fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in s.split(' ') {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > w {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

// ----------------------------------------------------------------------------- help

/// One of four texts by which of agy and opencode `$ags` (agents) holds: neither, agy,
/// opencode, both. (Help's rows are static text; four variants keep them so.)
macro_rules! said {
    ($ags:expr, $none:literal, $agy:literal, $opencode:literal, $both:literal) => {
        match (
            $ags.iter().any(|a| a.id == "agy"),
            $ags.iter().any(|a| a.id == "opencode"),
        ) {
            (false, false) => $none,
            (true, false) => $agy,
            (false, true) => $opencode,
            (true, true) => $both,
        }
    };
}

/// Help for the view it was opened from (`CX_LAB_FOCUS=device|edge|files`, else the
/// hub): the keys that matter there, grouped by intent, one row of keys that work
/// everywhere and, where links are drawn, the line grammar. On the hub the two steps
/// are said apart: the device row shows real names with their letter underlined, as on
/// the map, and the `then` keys come after it, so `c` the device and `c` claude never
/// read as one key. A calm list, a third of the way down, at every size.
fn help(cx: &Cx, buf: &mut Buffer, r: Rect) {
    let key = |k: &'static str| -> &'static str { cx.key_label(k) };
    let wide = r.width >= 60;
    let ctx = match cx.c.focus {
        Some(Pane::Custom("device")) => "IN A DEVICE",
        Some(Pane::Custom("edge")) => "ON A LINK",
        Some(Pane::Files) => "IN FILES",
        _ => "DEVICES",
    };
    let hub = ctx == "DEVICES";
    type Group = (&'static str, Vec<(String, &'static str)>);
    let k = |s: &str| s.to_string();
    // The agents that start on a device (on its screen, or after its letter): a device
    // without agy or opencode drops their keys.
    let anywhere: Vec<&crate::model::Agent> = crate::model::AGENTS
        .iter()
        .filter(|a| {
            matches!(a.id, "claude" | "codex")
                || cx
                    .s
                    .devices
                    .iter()
                    .any(|d| super::offered(d).any(|o| o.id == a.id))
        })
        .collect();
    let new_keys = |ags: &[&crate::model::Agent]| -> String {
        ags.iter()
            .map(|a| a.key.to_string())
            .chain(["s".to_string()])
            .collect::<Vec<_>>()
            .join(" ")
    };
    // This screen's session keys (the letters devices leave), the first `n` of them.
    let slot_keys = |n: usize| -> String {
        let mut v: Vec<String> = cx.slots().iter().take(n).map(|c| c.to_string()).collect();
        v.push("…".into());
        v.join(" ")
    };
    let resume_keys = |ags: &[&crate::model::Agent]| -> String {
        ags.iter()
            .map(|a| a.resume_key.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let resumes = |ags: &[&crate::model::Agent], wide: bool| -> &'static str {
        if !wide && ags.len() > 2 {
            return "resume that agent";
        }
        said!(
            ags,
            "resume claude / codex",
            "resume claude / codex / antigravity",
            "resume claude / codex / opencode",
            "resume claude/codex/antigravity/opencode"
        )
    };
    let mut groups: Vec<Group> = match ctx {
        "IN A DEVICE" => vec![
            (
                "session",
                vec![
                    (
                        slot_keys(4),
                        if wide {
                            "attach the session showing that key"
                        } else {
                            "attach that session"
                        },
                    ),
                    (
                        slot_keys(3),
                        if wide {
                            "nothing running: resume / a recent folder"
                        } else {
                            "resume / recent folder"
                        },
                    ),
                    (
                        k(key("⏎")),
                        if wide {
                            "attach; on an OUTSIDE CX row: move it into cx"
                        } else {
                            "attach / move in"
                        },
                    ),
                    (
                        k("ctrl+j ctrl+k"),
                        if wide {
                            "next / previous panel: sessions, outside cx, links (also ctrl+↓ ctrl+↑, tab; esc: sessions)"
                        } else {
                            "next / previous panel"
                        },
                    ),
                    (
                        k("U"),
                        if wide {
                            "show terminals outside cx that can move in (again: hide)"
                        } else {
                            "outside cx"
                        },
                    ),
                    (k("Home End"), "first / last tile"),
                    (k(key("␣")), "peek"),
                    (k("r"), "rename"),
                    (k(key("⌫")), "stop (press twice)"),
                    (k("W P S"), "watch / pin / subagents"),
                ],
            ),
            (
                "start",
                vec![
                    (
                        new_keys(&anywhere),
                        if wide {
                            said!(
                                anywhere,
                                "claude / codex / shell, attached, last mode",
                                "claude / codex / antigravity / shell, attached",
                                "claude / codex / opencode / shell, attached",
                                "claude/codex/antigravity/opencode/shell, attached"
                            )
                        } else {
                            said!(
                                anywhere,
                                "claude/codex/shell",
                                "new agent / shell",
                                "new agent / shell",
                                "new agent / shell"
                            )
                        },
                    ),
                    (resume_keys(&anywhere), resumes(&anywhere, wide)),
                    (
                        k("n"),
                        if wide {
                            "the New card: every type, this folder's sessions (a letter starts, shift+letter resumes)"
                        } else {
                            "new card: pick visually"
                        },
                    ),
                    (
                        k("c ⏎"),
                        if wide {
                            "where its keys start (type to pick a folder)"
                        } else {
                            "in the default folder"
                        },
                    ),
                ],
            ),
            (
                "device",
                vec![
                    (
                        String::new(),
                        if wide {
                            "another device's letter opens it"
                        } else {
                            "a letter: that device"
                        },
                    ),
                    (k("f"), "files"),
                    (
                        k("e"),
                        if wide {
                            "then a letter: edit that link"
                        } else {
                            "then a letter: link"
                        },
                    ),
                    (k("R"), "reload"),
                    (
                        k("B E D"),
                        if wide {
                            "access / edit address / remove"
                        } else {
                            "access/address/remove"
                        },
                    ),
                ],
            ),
            (
                "move",
                vec![
                    (
                        k("h j k l"),
                        if wide {
                            "within a panel: the tiles as a grid, scrolling (or the arrows)"
                        } else {
                            "within a panel"
                        },
                    ),
                    (k("ctrl+j ctrl+k"), "change panel"),
                    (k("esc"), "back to this device"),
                    (k("-"), "last session"),
                ],
            ),
        ],
        "ON A LINK" => vec![
            ("way out", vec![(k("a p o"), "key / password / off")]),
            ("way back", vec![(k("A P O"), "key / password / off")]),
            (
                "move",
                vec![(k("j k"), "lane"), (k("u"), "undo"), (k("esc"), "done")],
            ),
        ],
        "IN FILES" => vec![
            (
                "move",
                vec![
                    (k("j k"), "step"),
                    (k("h l"), "up a folder / into it"),
                    (k(key("⏎")), "open"),
                ],
            ),
            (
                "file",
                vec![
                    (k(key("␣")), "select"),
                    (
                        k("s"),
                        if wide {
                            "then a letter: send to that device"
                        } else {
                            "then a letter: send"
                        },
                    ),
                    (k("y"), "copy the path"),
                ],
            ),
            ("back", vec![(k("esc"), "up a level")]),
        ],
        _ => vec![
            ("device", vec![(String::new(), "its letter opens it")]),
            // The second step, indented under the first: these keys follow a letter.
            (
                "  then",
                vec![
                    (
                        k("d g q w …"),
                        if wide {
                            "attach the session showing that key"
                        } else {
                            "attach that session"
                        },
                    ),
                    (
                        new_keys(&anywhere),
                        if wide {
                            said!(
                                anywhere,
                                "new claude / codex / shell there",
                                "new claude / codex / antigravity / shell there",
                                "new claude / codex / opencode / shell there",
                                "new claude/codex/antigravity/opencode/shell there"
                            )
                        } else {
                            said!(
                                anywhere,
                                "new claude/codex/shell",
                                "new agent / shell",
                                "new agent / shell",
                                "new agent / shell"
                            )
                        },
                    ),
                    (k("f"), "its files"),
                ],
            ),
            (
                "move",
                vec![
                    (
                        k("h j k l"),
                        if wide {
                            "between devices, by place (or the arrows)"
                        } else {
                            "between devices"
                        },
                    ),
                    (k(key("⏎")), "open"),
                    (k("esc"), "back"),
                    (k("-"), "last session"),
                ],
            ),
            (
                "act",
                vec![(
                    k("e"),
                    if wide {
                        "then a letter: edit that link"
                    } else {
                        "then a letter: link"
                    },
                )],
            ),
        ],
    };
    // Keys that work everywhere, one per row like every other block (`esc` is on the
    // footer, where it closes this).
    groups.push((
        "global",
        vec![
            (k("/"), "find"),
            (k("H"), "devices"),
            (k("+"), "invite"),
            (k("K"), "secrets"),
            (k("ctrl+\\"), "detach"),
            (k("ctrl+l"), "redraw"),
        ],
    ));
    // The map's marks, where a map is drawn: strokes, then the device states (and, in
    // ASCII, the cursor a selection takes there).
    // (The strokes as the map draws a curve: braille, dashed for a password, the
    // arrowhead where access goes one way, `⊘` mid-run when closed.)
    let mut marks: Vec<(&str, &str)> = vec![
        (cx.g("⠒⠒", "--"), "key"),
        (cx.g("⠒⠂", ".."), "password"),
        (cx.g("⠒▶", "->"), "one way"),
        (cx.g("⠒⊘", "- "), "closed"),
    ];
    if ctx == "ON A LINK" {
        marks.push((cx.g("⠒⠒", "##"), "this link"));
    }
    if cx.uni() {
        marks.push(("●", "online"));
    }
    marks.extend([(cx.g("○", "o"), "late"), (cx.g("✕", "!"), "down")]);
    if !cx.uni() {
        marks.push(("[ ]", "selected"));
    }
    // (Wide enough for three device names and what their letter does.)
    let w = r
        .width
        .saturating_sub(if wide { 4 } else { 2 })
        .min(if cx.size() >= Size::M { 78 } else { 68 });
    let x0 = r.x + r.width.saturating_sub(w) / 2;
    let right = x0 + w;
    let ix = x0 + u16::from(wide);
    // The intent column as wide as its longest word and a gap.
    let iw = groups
        .iter()
        .map(|(n, _)| super::width(n, cx.uni()))
        .chain([5])
        .max()
        .unwrap_or(6)
        + if wide { 3 } else { 1 };
    let kx = ix + iw;
    // One key column for every block, marks included, so every row keeps two columns.
    let kw = groups
        .iter()
        .flat_map(|(_, ks)| ks.iter().map(|(k, _)| k.as_str()))
        .chain(marks.iter().map(|(k, _)| *k))
        .map(|k| super::width(k, cx.uni()))
        .max()
        .unwrap_or(3);
    let dx = kx + kw + if wide { 2 } else { 1 };
    // The marks as a grid whose every cell has the rows' key column.
    let tw = marks
        .iter()
        .map(|(_, t)| super::width(t, cx.uni()))
        .max()
        .unwrap_or(0);
    let cw = (dx - kx) + tw + 3;
    let per_row = ((right + 3).saturating_sub(kx) / cw).max(1);
    let mark_rows = (marks.len() as u16).div_ceil(per_row);
    let body0 = groups.iter().map(|(_, k)| k.len() as u16).sum::<u16>();
    // The marks where a map is drawn, when the screen holds them with their air.
    let strokes = !cx.touch()
        && matches!(ctx, "ON THE HUB" | "ON A LINK" | "IN A DEVICE")
        && body0 + mark_rows + groups.len() as u16 + 3 <= r.height;
    let body = body0 + if strokes { mark_rows } else { 0 };
    let blocks = groups.len() as u16 + u16::from(strokes);
    // A blank row between blocks, except between a step and its `then`; the label and
    // the air under it. Short screens give up the air between blocks, then the label.
    let gaps = blocks - 1 - u16::from(hub);
    let air = body + gaps + 2 <= r.height;
    let label = body + 1 + if air { gaps } else { 0 } <= r.height;
    let under = label && air && body + gaps + 3 <= r.height;
    let total = body + if air { gaps } else { 0 } + u16::from(label) + u16::from(under);
    // A third of the way down the rows between the crumb and the footer.
    let spare = r.height.saturating_sub(total);
    let mut y = r.y + spare / 3;
    if label {
        zone(cx, buf, x0, y, right, ctx, true);
        y += 1 + u16::from(under);
    }
    let intent = |buf: &mut Buffer, y: u16, t: &str| {
        cx.put(buf, ix, y, iw, t, cx.ink(Tok::Muted, 0.8));
    };
    let bold = cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD);
    let what = cx.ink(Tok::Fg, 0.85);
    for (gi, (name, ks)) in groups.iter().enumerate() {
        if gi > 0 && air && !(hub && name.trim() == "then") {
            y += 1;
        }
        for (i, (k, v)) in ks.iter().enumerate() {
            if y >= r.bottom() {
                return;
            }
            if i == 0 {
                intent(buf, y, name);
            }
            if k.is_empty() {
                // The first step: devices by name, their letter underlined as on the map.
                let desc = super::width(v, cx.uni()) + 3;
                let room = right.saturating_sub(kx);
                let mut x = kx;
                let mut shown = 0;
                for d in &cx.s.devices {
                    let nw = super::width(&d.name, cx.uni()) + if cx.uni() { 0 } else { 2 };
                    let left = cx.s.devices.len() - shown - 1;
                    let tail = if left == 0 {
                        0
                    } else if cx.uni() {
                        3
                    } else {
                        8
                    };
                    // Wide, the names leave room for what the letter does.
                    let keep = if wide { desc } else { 0 };
                    if x + nw + tail + keep > kx + room && shown > 0 {
                        break;
                    }
                    x += orbit::name(cx, buf, x, y, d, 16, what, true) + 2;
                    shown += 1;
                }
                if shown < cx.s.devices.len() {
                    let more = if cx.uni() {
                        "…".to_string()
                    } else {
                        format!("{} more", cx.s.devices.len() - shown)
                    };
                    x += cx.put(buf, x, y, 8, &more, cx.st(Tok::Muted)) + 2;
                }
                if x + desc <= right {
                    cx.put(buf, x + 1, y, desc, v, cx.st(Tok::Muted));
                }
                y += 1;
                continue;
            }
            // Keys one by one, a space between them.
            let mut x = kx;
            for part in k.split(' ') {
                x += cx.put(buf, x, y, kw, part, bold) + 1;
            }
            let room = right.saturating_sub(dx);
            cx.put(buf, dx, y, room, &fit(v, usize::from(room), cx.uni()), what);
            if name.trim() == "global" {
                let act = match k.as_str() {
                    "/" => "palette",
                    "H" => "hub",
                    "+" => "invite",
                    "K" => "secrets",
                    _ => "detach",
                };
                cx.hit(
                    Rect::new(kx, y, dx - kx + super::width(v, cx.uni()), 1),
                    act,
                );
            }
            y += 1;
        }
    }
    if strokes {
        if air {
            y += 1;
        }
        for (i, (k, t)) in marks.iter().enumerate() {
            let (col, row) = (i as u16 % per_row, i as u16 / per_row);
            let yy = y + row;
            if yy >= r.bottom() {
                break;
            }
            if i == 0 {
                intent(buf, yy, "marks");
            }
            let x = kx + col * cw;
            cx.put(buf, x, yy, dx - kx, k, cx.ink(Tok::Muted, 0.75));
            cx.put(buf, x + dx - kx, yy, tw, t, cx.ink(Tok::Muted, 0.95));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{LabCaps, LabState, LabView, Motion};
    use ratatui::{buffer::Buffer, layout::Rect};

    fn popup_frame(pop: Option<u16>) -> Vec<String> {
        let s = LabState::fixture("outside-open").unwrap();
        let caps = LabCaps {
            focus: Some(crate::ui::views::Pane::Custom("outside")),
            motion: Motion {
                pop,
                ..Motion::default()
            },
            ..LabCaps::default()
        };
        let (w, h) = (100, 30);
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let view = LabView::DeviceFocus(s.viewer.clone());
        super::super::render(&view, &s, &caps, area, &mut buf);
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn the_outside_popup_rises_in_and_settles_in_place() {
        let title = |f: &[String]| f.iter().position(|l| l.contains("outside cx on"));
        let rows = |f: &[String]| f.iter().filter(|l| l.contains("~/work/robot")).count();
        let settled = popup_frame(None);
        let at = title(&settled).expect("no popup");
        assert_eq!(rows(&settled), 1, "{}", settled.join("\n"));
        // (`⏎ moves it in` would only repeat the `⏎ move in` key beside it.)
        assert!(!settled.join("\n").contains("moves it in"));
        let first = popup_frame(Some(0));
        assert_eq!(title(&first), Some(at + 2), "{}", first.join("\n"));
        assert_eq!(rows(&first), 0, "rows flashed in:\n{}", first.join("\n"));
        assert_eq!(
            popup_frame(Some(1000)),
            settled,
            "the end differs from rest"
        );
    }
}
