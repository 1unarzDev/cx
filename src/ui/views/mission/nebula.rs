//! The hub's map: a modular nebula in the round-67 style. This device sits in the
//! middle (`◉` and its name, bold, inside a faint dotted halo); the devices it reaches
//! sit on quiet dotted orbit rings around it, one ring per hop. Devices group into
//! clusters by the network of their first hop (a mesh, the viewer's lan, a relay's
//! site, or plain direct links). Each cluster owns an arc of the orbit; when the whole
//! network does not fit, every cluster but the selection's folds into one node with a
//! count and its members' letters, and blooms open when the selection enters it.
//! Links are bowed dotted braille curves; a cluster's links leave the root as one
//! bundle. Beside each device: a small activity sparkline and its latency in plain dim
//! text. Nothing paints a cell background.
//!
//! The two halves are one code path: every position is computed for the right half
//! and the left half is its mirror (cells, braille dots and labels), so a symmetric
//! network draws as an exact mirror image.
use super::{fit, orbit, spatial, tiles, Cx, Size};
use crate::ui::views::{
    Access, DeviceStatus, EdgeKind, LabDevice, LabEdge, PingTone, SessionState, Tok,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use std::f32::consts::PI;

type P = (f32, f32);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Name, then a row of evidence (sparkline, cpu, latency).
    Full,
    /// Name with its evidence after it, on one row.
    Line,
    /// Status dot and name.
    Name,
    /// The letter alone.
    Key,
}

/// A cell rectangle in signed coordinates (a layout may try positions off screen).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct R {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl R {
    fn hits(&self, o: &R) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    fn pad(&self, dx: i32) -> R {
        R {
            x: self.x - dx,
            w: self.w + 2 * dx,
            ..*self
        }
    }
    fn rect(&self) -> Rect {
        Rect::new(
            self.x.max(0) as u16,
            self.y.max(0) as u16,
            self.w.max(0) as u16,
            self.h.max(0) as u16,
        )
    }
}

/// A cluster: a mesh, the viewer's lan, a relay's site, or the direct links.
struct Cl {
    key: String,
    name: String,
    tok: Tok,
    /// Its devices (node indexes), first hops first.
    members: Vec<usize>,
    side: i32,
    open: bool,
    phi: f32,
    /// The folded node's dot and label (right-half coordinates).
    dot: (i32, i32),
    lab: R,
}

struct N<'a> {
    d: &'a LabDevice,
    hop: u8,
    up: Option<&'a LabEdge>,
    parent: Option<usize>,
    cl: usize,
    phi: f32,
    /// Dot and label in right-half coordinates (the left half mirrors them).
    dot: (i32, i32),
    lab: R,
}

struct Plan<'a> {
    nodes: Vec<N<'a>>,
    cls: Vec<Cl>,
    mode: Mode,
    nmax: usize,
    /// The mirror axis in half cells: cell `x` mirrors to `a - 1 - x`.
    a: i32,
    root: R,
    rx: f32,
    ry: f32,
    /// Half the root label's width plus the air before the first ring.
    r0: f32,
    hops: u8,
    /// How much the rings are flattened (1 = not at all) so the outer one passes just
    /// beyond the furthest label instead of claiming rows of its own.
    ring_k: f32,
    /// Devices that could not be placed at all (none unless the band is tiny).
    hidden: usize,
}

/// Ring radius factors by hop.
const RING: [f32; 3] = [1.0, 1.6, 2.15];

fn ring(hop: u8) -> f32 {
    RING[usize::from(hop.clamp(1, 3)) - 1]
}

impl Plan<'_> {
    fn ax(&self) -> f32 {
        self.a as f32 / 2.0
    }
    fn cy(&self) -> f32 {
        self.root.y as f32 + 0.5
    }
    /// A right-half point as drawn on `side` (and back: the mirror is its own inverse).
    fn mirror(&self, side: i32, p: P) -> P {
        if side < 0 {
            (self.a as f32 - p.0, p.1)
        } else {
            p
        }
    }
    fn open(&self, i: usize) -> bool {
        self.cls[self.nodes[i].cl].open
    }
    fn side(&self, i: usize) -> i32 {
        self.cls[self.nodes[i].cl].side
    }
}

// ------------------------------------------------------------------------ layout

fn leaves(kids: &[Vec<usize>], i: usize) -> f32 {
    kids[i]
        .iter()
        .map(|&k| leaves(kids, k))
        .sum::<f32>()
        .max(1.0)
}

/// Group the spanning tree into clusters by the network of each first hop.
fn cluster<'a>(cx: &Cx<'a>, nodes: &mut [N<'a>]) -> Vec<Cl> {
    let n = nodes.len();
    let kids: Vec<Vec<usize>> = (0..n)
        .map(|i| (0..n).filter(|&k| nodes[k].parent == Some(i)).collect())
        .collect();
    let mut cls: Vec<Cl> = Vec::new();
    for i in 0..n {
        let top = {
            let mut t = i;
            while let Some(p) = nodes[t].parent {
                t = p;
            }
            t
        };
        let key = match nodes[top].up.map(|e| &e.kind) {
            Some(EdgeKind::Mesh(m)) => m.clone(),
            Some(EdgeKind::Lan) => "lan".into(),
            Some(_) if leaves(&kids, top) >= 2.0 => format!("site:{}", nodes[top].d.id),
            _ => "direct".into(),
        };
        let at = match cls.iter().position(|c| c.key == key) {
            Some(at) => at,
            None => {
                let (name, tok) = if let Some(m) = cx.s.meshes.iter().find(|m| m.id == key) {
                    (m.name.clone(), orbit::mesh_tok(cx, &m.id))
                } else if key == "lan" {
                    ("lan".into(), Tok::Lan)
                } else if key.starts_with("site:") {
                    (format!("via {}", nodes[top].d.name), Tok::Muted)
                } else if let Some(EdgeKind::Mesh(m)) = nodes[top].up.map(|e| &e.kind) {
                    (m.clone(), orbit::mesh_tok(cx, m))
                } else {
                    ("direct".into(), Tok::Muted)
                };
                cls.push(Cl {
                    key,
                    name,
                    tok,
                    members: Vec::new(),
                    side: 1,
                    open: true,
                    phi: 0.0,
                    dot: (0, 0),
                    lab: R::default(),
                });
                cls.len() - 1
            }
        };
        nodes[i].cl = at;
        cls[at].members.push(i);
    }
    // A cluster heavier than all the others together splits in two (its first hops
    // halved, each with its own devices), so the orbit stays balanced either side.
    let total: usize = cls.iter().map(|c| c.members.len()).sum();
    if let Some(big) = (0..cls.len()).max_by_key(|&c| cls[c].members.len()) {
        let top_of = |mut t: usize| {
            while let Some(p) = nodes[t].parent {
                t = p;
            }
            t
        };
        let tops: Vec<usize> = cls[big]
            .members
            .iter()
            .copied()
            .filter(|&m| nodes[m].parent.is_none())
            .collect();
        let size = cls[big].members.len();
        if tops.len() >= 3 && size > total - size + 1 {
            let moved: Vec<usize> = tops[tops.len().div_ceil(2)..].to_vec();
            let (go, stay): (Vec<usize>, Vec<usize>) = cls[big]
                .members
                .iter()
                .partition(|&&m| moved.contains(&top_of(m)));
            cls[big].members = stay;
            let at = cls.len();
            for &m in &go {
                nodes[m].cl = at;
            }
            cls.push(Cl {
                key: format!("{}~2", cls[big].key),
                name: cls[big].name.clone(),
                tok: cls[big].tok,
                members: go,
                side: 1,
                open: true,
                phi: 0.0,
                dot: (0, 0),
                lab: R::default(),
            });
        }
    }
    // Sides by size (stable whatever is selected): the heaviest cluster right, each
    // next one on the lighter side.
    let mut by: Vec<usize> = (0..cls.len()).collect();
    by.sort_by_key(|&c| std::cmp::Reverse(cls[c].members.len()));
    let (mut wr, mut wl) = (0, 0);
    for c in by {
        let w = cls[c].members.len();
        if wr <= wl {
            wr += w;
            cls[c].side = 1;
        } else {
            wl += w;
            cls[c].side = -1;
        }
    }
    cls
}

#[derive(Clone, Copy)]
struct Try {
    mode: Mode,
    nmax: usize,
    ry: f32,
    rx: f32,
}

thread_local! {
    /// Where a glide's old map landed, by what it was laid out for: its later frames
    /// put the old map's nodes there again instead of searching the layouts each frame.
    static WAS: std::cell::RefCell<Option<Laid>> = const { std::cell::RefCell::new(None) };
}

/// A plan's landed positions (node and cluster ids, then what layout gave them).
#[allow(clippy::type_complexity)]
struct Laid {
    key: String,
    nodes: Vec<(String, f32, (i32, i32), R)>,
    cls: Vec<(String, i32, bool, f32, (i32, i32), R)>,
    placed: Placed,
}

/// The map a glide leaves (`root` with `sel`), as [`plan`] lays it out: the search
/// runs on the glide's first frame, later frames reuse where it put everything.
fn plan_was<'a>(cx: &Cx<'a>, band: Rect, root: &str, sel: &str, tall: u16) -> Plan<'a> {
    let key = format!(
        "{root}\u{0}{sel}\u{0}{band:?}\u{0}{tall}\u{0}{:?}\u{0}{}\u{0}{}",
        cx.area,
        cx.s.devices.len(),
        cx.s.edges.len()
    );
    let again = WAS.with(|w| {
        let w = w.borrow();
        let laid = w.as_ref().filter(|l| l.key == key)?;
        let mut nodes = nodes_of(orbit::tree(cx, root, 3));
        let mut cls = cluster(cx, &mut nodes);
        let same = nodes.len() == laid.nodes.len()
            && cls.len() == laid.cls.len()
            && nodes.iter().zip(&laid.nodes).all(|(n, l)| n.d.id == l.0)
            && cls.iter().zip(&laid.cls).all(|(c, l)| c.key == l.0);
        if !same {
            return None;
        }
        for (n, l) in nodes.iter_mut().zip(&laid.nodes) {
            (n.phi, n.dot, n.lab) = (l.1, l.2, l.3);
        }
        for (c, l) in cls.iter_mut().zip(&laid.cls) {
            (c.side, c.open, c.phi, c.dot, c.lab) = (l.1, l.2, l.3, l.4, l.5);
        }
        Some(finish(nodes, cls, laid.placed))
    });
    if let Some(p) = again {
        return p;
    }
    let p = plan(cx, band, root, sel, tall);
    let laid = Laid {
        key,
        nodes: p
            .nodes
            .iter()
            .map(|n| (n.d.id.clone(), n.phi, n.dot, n.lab))
            .collect(),
        cls: p
            .cls
            .iter()
            .map(|c| (c.key.clone(), c.side, c.open, c.phi, c.dot, c.lab))
            .collect(),
        placed: Placed {
            mode: p.mode,
            nmax: p.nmax,
            a: p.a,
            root: p.root,
            rx: p.rx,
            ry: p.ry,
            r0: p.r0,
            hops: p.hops,
            ring_k: p.ring_k,
            hidden: p.hidden,
        },
    };
    WAS.with(|w| *w.borrow_mut() = Some(laid));
    p
}

/// Lay the map out in `band` (only its width and at most its height are used, so a
/// band of the drawing's own height lays out the same).
/// `tall`: rows the map may grow into (a screen with nothing running), else 0.
fn plan<'a>(cx: &Cx<'a>, band: Rect, root: &str, sel: &str, tall: u16) -> Plan<'a> {
    let mut nodes = nodes_of(orbit::tree(cx, root, 3));
    let mut cls = cluster(cx, &mut nodes);
    let focus = nodes.iter().find(|n| n.d.id == sel).map(|n| n.cl);
    let foldable = cls
        .iter()
        .enumerate()
        .any(|(c, cl)| Some(c) != focus && cl.members.len() > 1);
    let cap: f32 = match cx.size() {
        Size::L => 6.0,
        Size::M => 5.0,
        Size::S => 4.0,
        Size::Xs => 3.0,
    };
    // A narrow but tall screen (95x50) has the rows for a taller orbit.
    let cap = if cx.area.height >= 45 {
        cap.max(6.0)
    } else {
        cap
    };
    // A screen with nothing running grows the orbits into its free rows instead of
    // leaving them empty around a small map. (Given apart from the band, so a band of
    // the drawing's own height still lays out the same.)
    let cap = cap.max(((f32::from(tall) - 2.0) / (2.0 * RING[1])).min(14.0));
    let mut ladder: Vec<(Mode, usize)> = Vec::new();
    if !cx.touch() {
        // Narrow but tall (95x50) still has room for folded clusters' letter rows.
        if cx.size() >= Size::M || cx.area.height >= 45 {
            ladder.extend([(Mode::Full, 16), (Mode::Full, 12)]);
        }
        ladder.extend([
            (Mode::Line, 16),
            (Mode::Line, 12),
            (Mode::Name, 16),
            (Mode::Name, 12),
            (Mode::Name, 9),
        ]);
    }
    ladder.push((Mode::Key, 0));
    let mut last = None;
    // A small network shows whole when it fits; a larger one is a nebula: every
    // cluster but the selection's folded.
    let folds: &[bool] = match (foldable, nodes.len() > 9) {
        (false, _) => &[false],
        (true, true) => &[true],
        (true, false) => &[false, true],
    };
    for &(mode, nmax) in &ladder {
        for &fold in folds {
            let mut ry = cap;
            while ry >= 1.0 {
                for k in [3.0, 2.4] {
                    let t = Try {
                        mode,
                        nmax,
                        ry,
                        rx: ry * k,
                    };
                    for (c, cl) in cls.iter_mut().enumerate() {
                        cl.open = !fold || Some(c) == focus || cl.members.len() < 2;
                    }
                    if let Some(p) = place(cx, band, root, &mut nodes, &mut cls, t) {
                        return finish(nodes, cls, p);
                    }
                    last = Some(t);
                }
                ry -= 0.5;
            }
        }
    }
    // Nothing fits (a tiny band): the smallest try, devices outside the band hidden.
    let t = last.expect("a try");
    let p = place_any(cx, band, root, &mut nodes, &mut cls, t);
    finish(nodes, cls, p)
}

#[derive(Clone, Copy)]
struct Placed {
    mode: Mode,
    nmax: usize,
    a: i32,
    root: R,
    rx: f32,
    ry: f32,
    r0: f32,
    hops: u8,
    ring_k: f32,
    hidden: usize,
}

fn finish<'a>(nodes: Vec<N<'a>>, cls: Vec<Cl>, p: Placed) -> Plan<'a> {
    Plan {
        nodes,
        cls,
        mode: p.mode,
        nmax: p.nmax,
        a: p.a,
        root: p.root,
        rx: p.rx,
        ry: p.ry,
        r0: p.r0,
        hops: p.hops,
        ring_k: p.ring_k,
        hidden: p.hidden,
    }
}

fn place<'a>(
    cx: &Cx<'a>,
    band: Rect,
    root: &str,
    nodes: &mut [N<'a>],
    cls: &mut [Cl],
    t: Try,
) -> Option<Placed> {
    let p = layout(cx, band, root, nodes, cls, t, false);
    (p.hidden == 0).then_some(p)
}

fn place_any<'a>(
    cx: &Cx<'a>,
    band: Rect,
    root: &str,
    nodes: &mut [N<'a>],
    cls: &mut [Cl],
    t: Try,
) -> Placed {
    layout(cx, band, root, nodes, cls, t, true)
}

/// One try: angles, then positions on the rings, labels pushed apart along their side,
/// then the drawing centred in the band. `hidden` counts labels left outside it.
fn layout<'a>(
    cx: &Cx<'a>,
    band: Rect,
    root: &str,
    nodes: &mut [N<'a>],
    cls: &mut [Cl],
    t: Try,
    force: bool,
) -> Placed {
    let n = nodes.len();
    let kids: Vec<Vec<usize>> = (0..n)
        .map(|i| (0..n).filter(|&k| nodes[k].parent == Some(i)).collect())
        .collect();
    // Angles, per side, from the top (0) to the bottom (π); clusters keep air between.
    for side in [1, -1] {
        let on: Vec<usize> = (0..cls.len()).filter(|&c| cls[c].side == side).collect();
        let weights: Vec<f32> = (0..cls.len())
            .map(|c| {
                if cls[c].open {
                    cls[c]
                        .members
                        .iter()
                        .filter(|&&i| nodes[i].parent.is_none())
                        .map(|&i| leaves(&kids, i))
                        .sum::<f32>()
                        .max(1.0)
                } else {
                    1.0
                }
            })
            .collect();
        let weight = |c: usize| weights[c];
        let gap = 0.6;
        let total: f32 =
            on.iter().map(|&c| weight(c)).sum::<f32>() + gap * on.len().saturating_sub(1) as f32;
        let unit = PI / (total + 0.5).max(1.0);
        let mut at = 0.25 * unit;
        for &c in &on {
            let w = weight(c);
            cls[c].phi = at + w * unit / 2.0;
            if cls[c].open {
                fn spread(i: usize, a: f32, unit: f32, kids: &[Vec<usize>], nodes: &mut [N]) {
                    let l = leaves(kids, i);
                    nodes[i].phi = a + l * unit / 2.0;
                    let mut b = a;
                    for &k in &kids[i] {
                        spread(k, b, unit, kids, nodes);
                        b += leaves(kids, k) * unit;
                    }
                }
                let mut a = at;
                let tops: Vec<usize> = cls[c]
                    .members
                    .iter()
                    .copied()
                    .filter(|&i| nodes[i].parent.is_none())
                    .collect();
                for i in tops {
                    spread(i, a, unit, &kids, nodes);
                    a += leaves(&kids, i) * unit;
                }
            }
            at += (w + gap) * unit;
        }
    }
    let rows = if t.mode == Mode::Full { 2 } else { 1 };
    let rootd = cx.s.device(root);
    let rw = rootd.map_or(1, |d| root_w(cx, d, t.mode));
    let root_r = R {
        x: i32::from(band.x) + (i32::from(band.width) - rw) / 2,
        y: 0,
        w: rw,
        h: if t.mode == Mode::Full { 2 } else { 1 },
    };
    let a = 2 * root_r.x + root_r.w;
    let ax = a as f32 / 2.0;
    let r0 = rw as f32 / 2.0 + 3.0;
    let xmin = (a + 1) / 2 + 1;
    let hops = nodes.iter().map(|n| n.hop).max().unwrap_or(1);
    let pos = |phi: f32, hop: u8| -> (i32, i32) {
        let m = ring(hop);
        let x = ax + phi.sin() * (r0 + t.rx * m);
        let y = 0.5 - phi.cos() * t.ry * m;
        (
            ((x - 0.5).round() as i32).max(xmin),
            (y - 0.5).round() as i32,
        )
    };
    for i in 0..n {
        let open = cls[nodes[i].cl].open;
        if !open {
            continue;
        }
        let dot = pos(nodes[i].phi, nodes[i].hop);
        let w = dev_w(cx, nodes[i].d, nodes[i].up, t.mode, t.nmax);
        nodes[i].dot = dot;
        nodes[i].lab = R {
            x: dot.0,
            y: dot.1,
            w,
            h: rows,
        };
    }
    for cl in cls.iter_mut().filter(|c| !c.open) {
        let dot = pos(cl.phi, 1);
        cl.dot = dot;
        cl.lab = R {
            x: dot.0,
            y: dot.1,
            w: cl_w(cx, cl, nodes, t.mode),
            h: rows,
        };
    }
    // Push labels apart along their side: outward (up above the root's row, down
    // below it), inner rings first. Each side alone, so the halves stay mirrors.
    let halo = R {
        x: root_r.x - 2,
        y: root_r.y - u8::from(t.mode != Mode::Key) as i32,
        w: root_r.w + 4,
        h: root_r.h + 2 * u8::from(t.mode != Mode::Key) as i32,
    };
    for side in [1, -1] {
        // (index, folded cluster?)
        let mut items: Vec<(usize, bool)> = (0..n)
            .filter(|&i| cls[nodes[i].cl].open && cls[nodes[i].cl].side == side)
            .map(|i| (i, false))
            .chain(
                (0..cls.len())
                    .filter(|&c| !cls[c].open && cls[c].side == side)
                    .map(|c| (c, true)),
            )
            .collect();
        let key = |&(i, f): &(usize, bool)| -> (u8, i32) {
            if f {
                (1, (cls[i].dot.1).abs())
            } else {
                (nodes[i].hop, nodes[i].dot.1.abs())
            }
        };
        items.sort_by_key(key);
        let mut taken: Vec<R> = vec![halo];
        for (i, f) in items {
            let mut lab = if f { cls[i].lab } else { nodes[i].lab };
            let dir = if lab.y < 0 { -1 } else { 1 };
            let mut tries = 0;
            while taken.iter().any(|r| r.hits(&lab.pad(2))) && tries < 60 {
                lab.y += dir;
                tries += 1;
            }
            taken.push(lab);
            if f {
                cls[i].lab = lab;
                cls[i].dot.1 = lab.y;
            } else {
                nodes[i].lab = lab;
                nodes[i].dot.1 = lab.y;
            }
        }
    }
    // Vertical extent, then centre it in the band (the root's row moves with it).
    let labs: Vec<(R, i32)> = (0..n)
        .filter(|&i| cls[nodes[i].cl].open)
        .map(|i| (nodes[i].lab, cls[nodes[i].cl].side))
        .chain(cls.iter().filter(|c| !c.open).map(|c| (c.lab, c.side)))
        .collect();
    let top = labs
        .iter()
        .map(|(r, _)| r.y)
        .chain([halo.y])
        .min()
        .unwrap_or(0);
    let bot = labs
        .iter()
        .map(|(r, _)| r.y + r.h)
        .chain([halo.y + halo.h])
        .max()
        .unwrap_or(1);
    let dy = i32::from(band.y) + (i32::from(band.height) - (bot - top)).max(0) / 2 - top;
    for nd in nodes.iter_mut() {
        nd.dot.1 += dy;
        nd.lab.y += dy;
    }
    for cl in cls.iter_mut() {
        cl.dot.1 += dy;
        cl.lab.y += dy;
    }
    let root_r = R {
        y: root_r.y + dy,
        ..root_r
    };
    // The rings pass a row past the furthest label at most, inside the band (its
    // spare rows): flattened to stay there, left out where that leaves too little.
    let outer = if ringed(cx, t.mode) {
        t.ry * ring(hops.min(2))
    } else {
        0.0
    };
    let cy = root_r.y as f32 + 0.5;
    let reach = ((0.5 - top as f32).max(bot as f32 - 0.5) + 1.0)
        .min(cy - f32::from(band.y))
        .min(f32::from(band.bottom()) - cy - 0.01);
    let ring_k = if outer <= 0.0 || reach < 1.5 {
        0.0
    } else {
        (reach / outer).min(1.0)
    };
    let inside = |r: R| {
        r.x >= i32::from(band.x)
            && r.x + r.w <= i32::from(band.right())
            && r.y >= i32::from(band.y)
            && r.y + r.h <= i32::from(band.bottom())
    };
    let mirror = |side: i32, r: R| {
        if side < 0 {
            R {
                x: a - r.x - r.w,
                ..r
            }
        } else {
            r
        }
    };
    let tall = bot - top > i32::from(band.height);
    let mut hidden = labs
        .iter()
        .filter(|(r, s)| !inside(mirror(*s, R { y: r.y + dy, ..*r })))
        .count();
    if tall && !force {
        hidden = hidden.max(1);
    }
    Placed {
        mode: t.mode,
        nmax: t.nmax,
        a,
        root: root_r,
        rx: t.rx,
        ry: t.ry,
        r0,
        hops,
        ring_k,
        hidden,
    }
}

// ------------------------------------------------------------------------ labels

fn root_w(cx: &Cx, d: &LabDevice, mode: Mode) -> i32 {
    match mode {
        Mode::Key => 3,
        _ => i32::from(2 + orbit::name_w(cx, d, 16, true)),
    }
}

fn ev_w(cx: &Cx, v: &[(String, Style)]) -> i32 {
    v.iter()
        .map(|(t, _)| i32::from(super::width(t, cx.uni())) + 1)
        .sum::<i32>()
        .saturating_sub(1)
        // (No evidence at all is no width, not -1: a live device before its first vitals.)
        .max(0)
}

/// The quiet row under a device: activity sparkline, cpu and the latency of its link
/// (what is wrong instead when it is down). `linked` is false for a device the map
/// knows no link to, which says so instead of drawing one.
fn evidence(cx: &Cx, d: &LabDevice, up: Option<&LabEdge>, linked: bool) -> Vec<(String, Style)> {
    let mut v = Vec::new();
    if !cx.up(d) {
        let mut t = if d.status == DeviceStatus::Unknown {
            "not probed".to_string()
        } else if d.observed_secs == crate::ui::views::NEVER_SEEN {
            "never seen".to_string()
        } else {
            format!("seen {}", super::fmt::age(d.observed_secs))
        };
        // Why, in a word, before when.
        if !d.why.is_empty() {
            t = format!("{} {} {t}", d.why, cx.g("·", "-"));
        }
        v.push((t, cx.ink(Tok::Err, 0.8)));
        return v;
    }
    if let Some(m) = &d.metrics {
        let h: Vec<Option<f32>> = m.cpu_hist.iter().map(|v| Some(*v)).collect();
        v.push((tiles::spark_str(cx, &h, 5), cx.spark_heat(m.cpu)));
        v.push((format!("{:.0}%", m.cpu * 100.0), cx.ink(Tok::Muted, 0.9)));
    }
    if let Some(ms) = up.and_then(|e| e.rtt_ms) {
        v.push((super::ms_text(ms), cx.ink(Tok::Muted, 0.75)));
    }
    if !linked {
        v.push(("no route".into(), cx.ink(Tok::Muted, 0.75)));
    }
    v
}

fn dev_w(cx: &Cx, d: &LabDevice, up: Option<&LabEdge>, mode: Mode, nmax: usize) -> i32 {
    match mode {
        Mode::Key => 1 + i32::from(!cx.up(d)),
        Mode::Name => 2 + i32::from(orbit::name_w(cx, d, nmax, true)),
        Mode::Line => {
            let ev = evidence(cx, d, up, up.is_some());
            2 + i32::from(orbit::name_w(cx, d, nmax, true))
                + if ev.is_empty() { 0 } else { 2 + ev_w(cx, &ev) }
        }
        Mode::Full => (2 + i32::from(orbit::name_w(cx, d, nmax, true)))
            .max(2 + ev_w(cx, &evidence(cx, d, up, up.is_some()))),
    }
}

/// The one tone of a cluster's member letters: its mesh colour, or the plain
/// foreground for an uncoloured (muted) cluster, so down members still read dimmer.
fn letter_tok(cl: &Cl) -> Tok {
    if matches!(cl.tok, Tok::Muted) {
        Tok::Fg
    } else {
        cl.tok
    }
}

/// Each device's letter hue as the map draws it (its cluster's tone), by device id;
/// this device is absent (the plain foreground, as for an ungrouped one).
pub(super) fn letter_toks(cx: &Cx) -> Vec<(String, Tok)> {
    let mut nodes = nodes_of(orbit::tree(cx, &cx.s.viewer, 3));
    let cls = cluster(cx, &mut nodes);
    nodes
        .iter()
        .map(|n| (n.d.id.clone(), letter_tok(&cls[n.cl])))
        .collect()
}

/// The most member letters a folded cluster shows, on either half; the rest are in
/// its `+N` count (and a step away once it blooms).
const ROW_MAX: usize = 8;

/// A folded cluster's member letters, up ones first, then down and never-seen ones,
/// each part alphabetical (so a row reads the same at every size and arrows walk it
/// in a stated order), at most `ROW_MAX`: each paired with whether it is up.
fn row_members(cx: &Cx, cl: &Cl, nodes: &[N]) -> Vec<(usize, bool)> {
    let mut v: Vec<(usize, bool)> = cl.members.iter().map(|&m| (m, cx.up(nodes[m].d))).collect();
    v.sort_by_key(|&(m, up)| (!up, nodes[m].d.hotkey));
    v.truncate(ROW_MAX);
    v
}

/// The letter row's cells left to right, one apart: the up letters in the cluster's
/// hue, then the down and never-seen ones in the neutral dim ink of an offline
/// device. The left half mirrors the block, not the order: every part still reads
/// alphabetically left to right, and the dim part sits outermost on both halves.
/// Each letter carries the member it names.
fn letter_segs(cx: &Cx, cl: &Cl, nodes: &[N], a: f32, left: bool) -> Vec<(String, Style, usize)> {
    let v = row_members(cx, cl, nodes);
    let ups = v.iter().filter(|&&(_, up)| up).count();
    let cell = |i: usize, (m, up): (usize, bool)| {
        let t = if up && ups > 1 {
            i as f32 / (ups - 1) as f32
        } else {
            0.0
        };
        (
            nodes[m].d.hotkey.to_string(),
            letter_ink(cx, cl, up, t, a),
            m,
        )
    };
    let up: Vec<_> = v[..ups]
        .iter()
        .enumerate()
        .map(|(i, &c)| cell(i, c))
        .collect();
    let down: Vec<_> = v[ups..]
        .iter()
        .enumerate()
        .map(|(i, &c)| cell(i, c))
        .collect();
    if left {
        down.into_iter().chain(up).collect()
    } else {
        up.into_iter().chain(down).collect()
    }
}

/// The letter row's width in cells.
fn letter_w(cx: &Cx, cl: &Cl, nodes: &[N]) -> u16 {
    letter_segs(cx, cl, nodes, 1.0, false)
        .iter()
        .map(|(t, ..)| super::width(t, cx.uni()) + 1)
        .sum::<u16>()
        .saturating_sub(1)
}

/// A member letter's ink. Up members in the cluster's tone (in truecolor drifting a
/// few percent lighter along the row, `t` from 0 to 1); down and never-seen ones in
/// the neutral dim grey an offline device's name has, with no hue.
fn letter_ink(cx: &Cx, cl: &Cl, up: bool, t: f32, a: f32) -> Style {
    if !up {
        return off_ink(cx, a);
    }
    let tok = letter_tok(cl);
    if cx.tc() {
        let c = super::mix(cx.rgb(tok), cx.fg0(), 0.06 * t);
        cx.rgb_fg(super::mix(cx.bg0(), c, a))
    } else {
        cx.ink(tok, a)
    }
}

/// An offline device's ink: its name on the map, its letter in a folded row.
fn off_ink(cx: &Cx, a: f32) -> Style {
    cx.ink(Tok::Muted, 0.75 * a)
}

fn cl_count(cl: &Cl) -> String {
    format!("+{}", cl.members.len())
}

fn cl_w(cx: &Cx, cl: &Cl, nodes: &[N], mode: Mode) -> i32 {
    let count = cl_count(cl).len() as i32;
    match mode {
        Mode::Key => 1 + count,
        _ => {
            let nm = i32::from(super::width(&fit(&cl.name, 16, cx.uni()), cx.uni()));
            let row0 = 2 + nm + 1 + count;
            if mode == Mode::Full {
                row0.max(2 + i32::from(letter_w(cx, cl, nodes)))
            } else {
                row0
            }
        }
    }
}

// ------------------------------------------------------------------------ canvas

#[derive(Clone, Copy, PartialEq)]
enum Pat {
    /// Key links (and the welcome page's inner orbit): the closest dots.
    Dots,
    /// Password links.
    Sparse,
    /// Nothing crosses (closed or down).
    Quiet,
}

impl Pat {
    fn on(self, i: usize) -> bool {
        match self {
            Pat::Dots => i % 2 == 0,
            Pat::Sparse => i % 4 == 0,
            Pat::Quiet => i % 6 == 0,
        }
    }
}

impl Pat {
    /// A link's distance between dots along its curve, in sub-cell dots (as wide as
    /// they are tall on screen): dots fall evenly whatever the slope, about a cell
    /// apart (as the approved mockup), each with a clear dot of gap: never a
    /// continuous braille line.
    fn gap(self) -> f32 {
        match self {
            Pat::Dots => 2.0,
            Pat::Sparse => 3.0,
            Pat::Quiet => 6.0,
        }
    }
}

fn pattern(e: &LabEdge) -> Pat {
    if !e.up || orbit::closed(e) {
        Pat::Quiet
    } else if e.forward == Access::Key || e.reverse == Access::Key {
        Pat::Dots
    } else {
        Pat::Sparse
    }
}

/// Braille sub-cell canvas (2x4 dots per cell), one style per cell from its
/// highest-priority stroke; ASCII keeps one character per cell. Strokes are given in
/// right-half coordinates with the side they are drawn on: the left half's dots are the
/// mirror of what the same stroke draws on the right.
struct Canvas {
    r: Rect,
    a: i32,
    bits: Vec<u8>,
    st: Vec<(u8, Style)>,
    asc: Vec<char>,
    mask: Vec<bool>,
}

impl Canvas {
    fn new(r: Rect, a: i32) -> Self {
        let n = usize::from(r.width) * usize::from(r.height);
        Self {
            r,
            a,
            bits: vec![0; n],
            st: vec![(0, Style::default()); n],
            asc: vec![' '; n],
            mask: vec![false; n],
        }
    }
    fn cell(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (x - i32::from(self.r.x), y - i32::from(self.r.y));
        (x >= 0 && y >= 0 && x < i32::from(self.r.width) && y < i32::from(self.r.height))
            .then(|| (y * i32::from(self.r.width) + x) as usize)
    }
    fn block(&mut self, r: R) {
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                if let Some(i) = self.cell(x, y) {
                    self.mask[i] = true;
                }
            }
        }
    }
    fn free(&self, x: i32, y: i32) -> bool {
        self.cell(x, y).is_some_and(|i| !self.mask[i])
    }
    fn dot(&mut self, sx: i32, sy: i32, st: Style, pri: u8) {
        let Some(i) = self.cell(sx.div_euclid(2), sy.div_euclid(4)) else {
            return;
        };
        if self.mask[i] {
            return;
        }
        const B: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        self.bits[i] |= B[sx.rem_euclid(2) as usize][sy.rem_euclid(4) as usize];
        if pri >= self.st[i].0 {
            self.st[i] = (pri, st);
        }
    }
    /// The sub-cell dots a polyline (cell coordinates) passes, in order.
    fn raster(pts: &[P]) -> Vec<(i32, i32)> {
        let mut out: Vec<(i32, i32)> = Vec::new();
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (dx, dy) = ((b.0 - a.0) * 2.0, (b.1 - a.1) * 4.0);
            let n = (dx.abs().max(dy.abs()) * 1.5).ceil().max(1.0) as i32;
            for k in 0..n {
                let t = k as f32 / n as f32;
                let q = (
                    (a.0 * 2.0 + dx * t).floor() as i32,
                    (a.1 * 4.0 + dy * t).floor() as i32,
                );
                if out.last() != Some(&q) {
                    out.push(q);
                }
            }
        }
        out
    }
    /// Whether sub-cell dot (`sx`, `sy`) can show: on the canvas and not under a label.
    fn open(&self, sx: i32, sy: i32) -> bool {
        self.free(sx.div_euclid(2), sy.div_euclid(4))
    }
    /// Whether a dot already lies within `r` sub-cell dots of (`sx`, `sy`).
    fn near_dot(&self, sx: i32, sy: i32, r: f32) -> bool {
        const B: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        let k = r.ceil() as i32;
        (-k..=k).any(|dy| {
            (-k..=k).any(|dx| {
                let (x, y) = (sx + dx, sy + dy);
                ((dx * dx + dy * dy) as f32).sqrt() <= r
                    && self
                        .cell(x.div_euclid(2), y.div_euclid(4))
                        .is_some_and(|i| {
                            self.bits[i] & B[x.rem_euclid(2) as usize][y.rem_euclid(4) as usize]
                                != 0
                        })
            })
        })
    }
    /// A link's dots (canvas sub-cell coordinates, after `flip`): each the first point
    /// of the line a gap (straight, not along the staircase) from the last, so they
    /// never touch whatever the slope. The count restarts where a label hides the line
    /// (a link between close labels keeps its dots), and a dot is left out where
    /// another link already has one close by (bundled links share one trunk of dots,
    /// not a pile of them).
    fn spaced(&self, pts: &[P], gap: f32, flip: impl Fn(i32) -> i32) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        let mut last: Option<(i32, i32)> = None;
        for (sx, sy) in Self::raster(pts) {
            let q = (flip(sx), sy);
            if !self.open(q.0, q.1) {
                last = None;
                continue;
            }
            let due = last.is_none_or(|(px, py)| {
                (((q.0 - px).pow(2) + (q.1 - py).pow(2)) as f32).sqrt() >= gap
            });
            if !due {
                continue;
            }
            last = Some(q);
            if !self.near_dot(q.0, q.1, gap - 0.5) {
                out.push(q);
            }
        }
        out
    }
    /// Stroke `pts` (right-half coordinates) on `side`, stepping by dot (the welcome
    /// page's orbits).
    fn stroke(&mut self, pts: &[P], side: i32, pat: Pat, st: Style, pri: u8) {
        self.stroke_by(pts, side, pat, st, pri, false)
    }
    /// A link: its dots evenly spaced along the curve (see [`Pat::gap`]).
    fn link(&mut self, pts: &[P], side: i32, pat: Pat, st: Style, pri: u8) {
        self.stroke_by(pts, side, pat, st, pri, true)
    }
    fn stroke_by(&mut self, pts: &[P], side: i32, pat: Pat, st: Style, pri: u8, even: bool) {
        let a2 = 2 * self.a - 1;
        let flip = |sx: i32| if side < 0 { a2 - sx } else { sx };
        if even {
            for (sx, sy) in self.spaced(pts, pat.gap(), flip) {
                self.dot(sx, sy, st, pri);
            }
        } else {
            for (i, (sx, sy)) in Self::raster(pts).into_iter().enumerate() {
                if pat.on(i) {
                    self.dot(flip(sx), sy, st, pri);
                }
            }
        }
        for (ci, (x, y)) in ascii_path(pts).into_iter().enumerate() {
            let x = if side < 0 { self.a - 1 - x } else { x };
            let ch = ascii_for(pat, ci);
            let Some(j) = self.cell(x, y) else { continue };
            if ch == ' ' || self.mask[j] || (self.asc[j] != ' ' && pri < self.st[j].0) {
                continue;
            }
            self.asc[j] = ch;
            if pri >= self.st[j].0 {
                self.st[j] = (pri, st);
            }
        }
    }
    /// One ripple ring round `c` (cell coordinates): `r` cells across, half as tall
    /// (a cell is about twice as tall as wide), dots evenly spaced.
    fn ripple(&mut self, c: P, r: f32, st: Style) {
        let (rx, ry) = (r * 2.0, r * 1.8);
        let n = ((rx.max(ry) * 2.0 * PI) / 3.0).round().max(8.0) as usize;
        for k in 0..n {
            let a = 2.0 * PI * k as f32 / n as f32;
            let (sx, sy) = (
                (c.0 * 2.0 + 1.0 + rx * a.cos()).floor() as i32,
                (c.1 * 4.0 + 2.0 + ry * a.sin()).floor() as i32,
            );
            if self.open(sx, sy) {
                self.dot(sx, sy, st, 2);
            }
        }
    }
    /// Copy `o`'s dots into cells with nothing drawn here.
    fn fill_empty(&mut self, o: &Canvas) {
        for i in 0..self.bits.len() {
            if o.bits[i] != 0 && self.bits[i] == 0 {
                self.bits[i] = o.bits[i];
                self.st[i] = o.st[i];
            }
        }
    }
    fn flush(&self, cx: &Cx, buf: &mut Buffer) {
        for y in 0..self.r.height {
            for x in 0..self.r.width {
                let i = usize::from(y) * usize::from(self.r.width) + usize::from(x);
                if self.mask[i] {
                    continue;
                }
                let (bx, by) = (self.r.x + x, self.r.y + y);
                if cx.uni() {
                    if self.bits[i] == 0 {
                        continue;
                    }
                    let ch = char::from_u32(0x2800 + u32::from(self.bits[i])).unwrap_or(' ');
                    buf[(bx, by)].set_char(ch).set_style(self.st[i].1);
                } else if self.asc[i] != ' ' {
                    buf[(bx, by)].set_char(self.asc[i]).set_style(self.st[i].1);
                }
            }
        }
    }
}

/// The cells an ASCII line visits (one per column where it runs sideways, one per row
/// where it runs up or down).
fn ascii_path(pts: &[P]) -> Vec<(i32, i32)> {
    let (Some(&f), Some(&l)) = (pts.first(), pts.last()) else {
        return Vec::new();
    };
    let wide = (l.0 - f.0).abs() >= (l.1 - f.1).abs() * 2.0;
    let mut cells: Vec<(i32, i32)> = Vec::new();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (a0, b0, d) = if wide { (a.0, b.0, dx) } else { (a.1, b.1, dy) };
        if d == 0.0 {
            continue;
        }
        let mut c = (a0.min(b0) - 0.5).ceil();
        let mut seg = Vec::new();
        while c + 0.5 <= a0.max(b0) {
            let t = (c + 0.5 - a0) / d;
            seg.push(if wide {
                (c as i32, (a.1 + dy * t).floor() as i32)
            } else {
                ((a.0 + dx * t).floor() as i32, c as i32)
            });
            c += 1.0;
        }
        if d < 0.0 {
            seg.reverse();
        }
        for cell in seg {
            if cells.last() != Some(&cell) {
                cells.push(cell);
            }
        }
    }
    cells
}

fn ascii_for(pat: Pat, i: usize) -> char {
    match pat {
        Pat::Dots | Pat::Sparse => '.',
        Pat::Quiet => {
            if i % 2 == 0 {
                '.'
            } else {
                ' '
            }
        }
    }
}

fn bez(a: P, c: P, b: P, t: f32) -> P {
    let u = 1.0 - t;
    (
        u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
        u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
    )
}

/// A gentle bow: the control point sits off the chord's middle by `k` of its length
/// (on screen, where a cell is twice as tall as wide).
fn bow(a: P, b: P, k: f32) -> P {
    let (dx, dy) = (b.0 - a.0, (b.1 - a.1) * 2.0);
    let m = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    (m.0 - dy * k, m.1 + dx * k / 2.0)
}

fn curve(a: P, c: P, b: P) -> Vec<P> {
    (0..=40).map(|i| bez(a, c, b, i as f32 / 40.0)).collect()
}

/// The right half of an ellipse, top to bottom.
fn half_ellipse(c: P, rx: f32, ry: f32) -> Vec<P> {
    let n = ((rx.max(ry * 2.0)) * 4.0).ceil().max(12.0) as usize;
    (0..=n)
        .map(|i| {
            let a = PI * i as f32 / n as f32;
            (c.0 + rx * a.sin(), c.1 - ry * a.cos())
        })
        .collect()
}

fn arrow(cx: &Cx, dx: f32, dy: f32) -> &'static str {
    let a = (dy * 2.0).atan2(dx);
    let k = ((a / (PI / 4.0)).round() as i32).rem_euclid(8);
    if cx.uni() {
        ["→", "↘", "↓", "↙", "←", "↖", "↑", "↗"][k as usize]
    } else if dx >= 0.0 {
        ">"
    } else {
        "<"
    }
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    // Ease in-out (cubic).
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

fn lerp(a: P, b: P, t: f32) -> P {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

// ------------------------------------------------------------------------- scene

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Root,
    Dev(usize),
    Fold(usize),
}

/// One thing drawn: the root, a device or a folded cluster, at its dot (screen).
#[derive(Clone)]
struct It<'a> {
    key: String,
    kind: Kind,
    d: Option<&'a LabDevice>,
    side: i32,
    dot: P,
    w: i32,
    h: i32,
    /// The item its link comes from, the link, and the cluster angle when the link
    /// is part of a bundle leaving the root.
    from: Option<usize>,
    edge: Option<&'a LabEdge>,
    bundle: Option<f32>,
    /// How far its link is drawn toward its cluster's fork (0: not at all), by how far
    /// its angle is from the cluster's: a cluster's outer links fan, its middle one and
    /// a lone device's run straight.
    pull: f32,
    /// Its link's control point on screen (see [`settle`]): the midpoint draws it
    /// straight. A glide moves it with the ends, so a link never changes shape mid-way.
    ctrl: P,
    alpha: f32,
    ghost: bool,
    /// Coming or going (drawn as its dot and letter until it lands).
    moving: bool,
    group: usize,
}

fn scene<'a>(p: &Plan<'a>, root: Option<&'a LabDevice>) -> Vec<It<'a>> {
    let mut v: Vec<It> = vec![It {
        key: root.map_or(String::new(), |d| d.id.clone()),
        kind: Kind::Root,
        d: root,
        side: 1,
        dot: (p.ax(), p.cy()),
        w: p.root.w,
        h: p.root.h,
        from: None,
        edge: None,
        bundle: None,
        pull: 0.0,
        ctrl: (p.ax(), p.cy()),
        alpha: 1.0,
        ghost: false,
        moving: false,
        group: usize::MAX,
    }];
    let cell = |side: i32, d: (i32, i32)| p.mirror(side, (d.0 as f32 + 0.5, d.1 as f32 + 0.5));
    let mut at: Vec<Option<usize>> = vec![None; p.nodes.len()];
    // Parents come before their devices in the tree.
    for (i, n) in p.nodes.iter().enumerate() {
        if !p.open(i) {
            continue;
        }
        let cl = &p.cls[n.cl];
        let firsts: Vec<f32> = cl
            .members
            .iter()
            .filter(|&&m| p.nodes[m].parent.is_none() && p.nodes[m].up.is_some())
            .map(|&m| (p.nodes[m].phi - cl.phi).abs())
            .collect();
        let tops = firsts.len();
        let spread = firsts.iter().copied().fold(0.0, f32::max);
        let pull = if tops >= 2 && spread > 1e-3 && n.parent.is_none() {
            0.7 * ((n.phi - cl.phi).abs() / spread).min(1.0)
        } else {
            0.0
        };
        let side = p.side(i);
        at[i] = Some(v.len());
        v.push(It {
            key: n.d.id.clone(),
            kind: Kind::Dev(i),
            d: Some(n.d),
            side,
            dot: cell(side, n.dot),
            w: n.lab.w,
            h: n.lab.h,
            from: if n.up.is_some() {
                Some(n.parent.and_then(|q| at[q]).unwrap_or(0))
            } else {
                None
            },
            edge: n.up,
            // A first hop wears its cluster's hue; its curve heads for the cluster's
            // fork by `pull`.
            bundle: (n.parent.is_none() && tops >= 1).then_some(cl.phi),
            pull,
            ctrl: (0.0, 0.0),
            alpha: 1.0,
            ghost: false,
            moving: false,
            group: n.cl,
        });
    }
    for (c, cl) in p.cls.iter().enumerate().filter(|(_, c)| !c.open) {
        let first = cl.members.first().map(|&m| &p.nodes[m]);
        v.push(It {
            key: format!("cl:{}", cl.key),
            kind: Kind::Fold(c),
            d: None,
            side: cl.side,
            dot: cell(cl.side, cl.dot),
            w: cl.lab.w,
            h: cl.lab.h,
            from: first.and_then(|n| n.up).map(|_| 0),
            edge: first.and_then(|n| n.up),
            bundle: None,
            pull: 0.0,
            ctrl: (0.0, 0.0),
            alpha: 1.0,
            ghost: false,
            moving: false,
            group: c,
        });
    }
    settle(p, &mut v);
    v
}

/// Bows tried, away from the root, when a straight link would cross a label.
const BOWS: [f32; 2] = [0.12, 0.24];

/// Whether a link from `a` to `b` reads best straight whatever is around it: nearly
/// level or upright on screen (within 10°), or short.
fn plainly_straight(a: P, b: P) -> bool {
    let (dx, dy) = ((b.0 - a.0).abs(), (b.1 - a.1).abs() * 2.0);
    let deg = dy.atan2(dx).to_degrees();
    dx.hypot(dy) < 6.0 || !(10.0..=80.0).contains(&deg)
}

/// A link's control point (right-half coordinates): straight (the chord's midpoint)
/// when that reads well, drawn toward `fork` by its weight when it is part of a fanning
/// bundle, and bowed (away from `away`, the root) only around a label in the way.
/// Depends on the ends and the labels alone: the same ends always draw the same link.
fn ctrl(a: P, b: P, away: P, fork: Option<(P, f32)>, blocked: impl Fn(&[P]) -> bool) -> P {
    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    if plainly_straight(a, b) {
        return mid;
    }
    if let Some((f, w)) = fork.filter(|(_, w)| *w > 0.0) {
        let c = lerp(mid, f, w);
        // (A pull too slight to see draws straight, not as a sliver of a bend.)
        let len = (b.0 - a.0).hypot((b.1 - a.1) * 2.0);
        if (c.0 - mid.0).hypot((c.1 - mid.1) * 2.0) >= 0.05 * len && !blocked(&curve(a, c, b)) {
            return c;
        }
    }
    if !blocked(&[a, b]) {
        return mid;
    }
    let far = |c: P| (c.0 - away.0).hypot((c.1 - away.1) * 2.0);
    let bowed = |k: f32| {
        let (p, n) = (bow(a, b, k), bow(a, b, -k));
        if far(n) > far(p) {
            n
        } else {
            p
        }
    };
    BOWS.iter()
        .map(|&k| bowed(k))
        .find(|&c| !blocked(&curve(a, c, b)))
        .unwrap_or_else(|| bowed(BOWS[0]))
}

/// Give every link its control point from where its ends land (see [`ctrl`]): the
/// labels it would cross are every other item's.
fn settle(p: &Plan, items: &mut [It]) {
    let rects: Vec<R> = items.iter().map(label_rect).collect();
    let away = (p.ax(), p.cy());
    for i in 0..items.len() {
        let Some(f) = items[i].from else { continue };
        let side = items[i].side;
        let a = p.mirror(side, items[f].dot);
        let b = p.mirror(side, items[i].dot);
        let fork = items[i].bundle.map(|phi| {
            let at = (
                p.ax() + phi.sin() * (p.r0 * 0.6 + p.rx * 0.45),
                p.cy() - phi.cos() * p.ry * 0.45,
            );
            (at, items[i].pull)
        });
        let blocked = |pts: &[P]| {
            let screen: Vec<P> = pts.iter().map(|&q| p.mirror(side, q)).collect();
            Canvas::raster(&screen).into_iter().any(|(sx, sy)| {
                let (x, y) = (sx.div_euclid(2), sy.div_euclid(4));
                rects.iter().enumerate().any(|(j, r)| {
                    j != i && j != f && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
                })
            })
        };
        let c = ctrl(a, b, away, fork, blocked);
        items[i].ctrl = p.mirror(side, c);
    }
}

/// The scene part-way from `prev` to `cur`: shared items glide, new ones grow out of
/// the folded node they were in and fade in, gone ones shrink into theirs and fade out.
fn tween<'a>(prev: &[It<'a>], cur: Vec<It<'a>>, t: f32, pcls: &Plan, ccls: &Plan) -> Vec<It<'a>> {
    let fold_of = |p: &Plan, id: &str| -> Option<String> {
        let n = p.nodes.iter().find(|n| n.d.id == id)?;
        let cl = &p.cls[n.cl];
        (!cl.open).then(|| format!("cl:{}", cl.key))
    };
    let find = |v: &[It], key: &str| v.iter().position(|x| x.key == key);
    let mut out = cur.clone();
    // Links new to the scene: their bend grows in with them (below).
    let mut fresh: Vec<String> = Vec::new();
    for it in out.iter_mut() {
        let start = find(prev, &it.key)
            .or_else(|| fold_of(pcls, &it.key).and_then(|k| find(prev, &k)))
            .or_else(|| match it.kind {
                // A cluster folding: from its members' midpoint.
                Kind::Fold(c) => ccls.cls[c]
                    .members
                    .iter()
                    .find_map(|m| find(prev, &ccls.nodes[*m].d.id)),
                _ => None,
            });
        match start {
            Some(s) => {
                let shared = prev[s].key == it.key;
                it.dot = lerp(prev[s].dot, it.dot, t);
                // The link's bend glides between its landed shapes at both ends, so it
                // never changes shape part-way.
                if shared && prev[s].from.is_some() {
                    it.ctrl = lerp(prev[s].ctrl, it.ctrl, t);
                } else {
                    fresh.push(it.key.clone());
                }
                if !shared {
                    it.alpha = t;
                }
            }
            None => {
                it.alpha = t;
                fresh.push(it.key.clone());
            }
        }
        // (A node that only shifts keeps its label; one coming or going is brief.)
        it.moving = it.kind != Kind::Root && it.alpha < 1.0;
    }
    let mid = |a: P, b: P| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    for i in 0..out.len() {
        let Some(f) = out[i].from.filter(|_| fresh.contains(&out[i].key)) else {
            continue;
        };
        let off = {
            let m = mid(cur[f].dot, cur[i].dot);
            (cur[i].ctrl.0 - m.0, cur[i].ctrl.1 - m.1)
        };
        let m = mid(out[f].dot, out[i].dot);
        out[i].ctrl = (m.0 + off.0 * t, m.1 + off.1 * t);
    }
    for g in prev.iter().filter(|g| find(&cur, &g.key).is_none()) {
        let to = fold_of(ccls, &g.key)
            .and_then(|k| find(&cur, &k))
            .map_or(g.dot, |j| cur[j].dot);
        let mut g = g.clone();
        g.dot = lerp(g.dot, to, t);
        g.alpha = 1.0 - t;
        g.ghost = true;
        g.moving = true;
        g.from = None;
        out.push(g);
    }
    out
}

/// A link's ends and control point (right-half coordinates, on the device's side):
/// from item `f` to item `i`.
fn link_geom(p: &Plan, items: &[It], i: usize, f: usize) -> (P, P, P) {
    let it = &items[i];
    let a = p.mirror(it.side, items[f].dot);
    let b = p.mirror(it.side, it.dot);
    (a, p.mirror(it.side, it.ctrl), b)
}

/// A label's cells on screen from its dot: right of it on the right half, left of it on
/// the left (the root is centred on its dot).
fn label_rect(it: &It) -> R {
    let (x, y) = (it.dot.0.floor() as i32, it.dot.1.floor() as i32);
    match it.kind {
        Kind::Root => R {
            x: (it.dot.0 - it.w as f32 / 2.0).round() as i32,
            y,
            w: it.w,
            h: it.h,
        },
        _ if it.side < 0 => R {
            x: x + 1 - it.w,
            y,
            w: it.w,
            h: it.h,
        },
        _ => R {
            x,
            y,
            w: it.w,
            h: it.h,
        },
    }
}

// ------------------------------------------------------------------------- draw

/// Rows the map's drawing takes in `band`: the most any selection needs (a cluster
/// blooming never moves the rows under the map).
pub(super) fn height(cx: &Cx, band: Rect, root: &str, tall: u16) -> u16 {
    let mut ids = vec![root.to_string()];
    let tree = orbit::tree(cx, root, 3);
    let mut nodes = nodes_of(tree);
    for cl in cluster(cx, &mut nodes) {
        ids.extend(cl.members.first().map(|&m| nodes[m].d.id.clone()));
    }
    ids.iter()
        .map(|sel| rows_of(&plan(cx, band, root, sel, tall)))
        .max()
        .unwrap_or(1) as u16
}

fn nodes_of(tree: Vec<orbit::Node>) -> Vec<N> {
    tree.into_iter()
        .map(|t| N {
            d: t.d,
            hop: t.hop,
            up: t.up,
            parent: t.parent,
            cl: 0,
            phi: 0.0,
            dot: (0, 0),
            lab: R::default(),
        })
        .collect()
}

/// Whether this screen and mode draw orbit rings at all.
fn ringed(cx: &Cx, mode: Mode) -> bool {
    cx.uni() && mode != Mode::Key && (cx.size() >= Size::M || cx.area.height >= 45)
}

fn rows_of(p: &Plan) -> i32 {
    let labs = p
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, _)| p.open(*i))
        .map(|(_, n)| n.lab)
        .chain(p.cls.iter().filter(|c| !c.open).map(|c| c.lab));
    let halo = i32::from(p.mode != Mode::Key);
    let (lo, hi) = labs.fold(
        (p.root.y - halo, p.root.y + p.root.h + halo),
        |(lo, hi), r| (lo.min(r.y), hi.max(r.y + r.h)),
    );
    hi - lo
}

/// Device ids in a stable order, whatever is selected or folded: the root, then the
/// right half top to bottom, then the left half top to bottom, cluster by cluster.
pub(super) fn order(cx: &Cx, _band: Rect) -> Vec<String> {
    order_ids(cx)
}

fn order_ids(cx: &Cx) -> Vec<String> {
    let root = cx.s.viewer.as_str();
    let mut nodes = nodes_of(orbit::tree(cx, root, 3));
    let cls = cluster(cx, &mut nodes);
    let mut out = vec![root.to_string()];
    for side in [1, -1] {
        for cl in cls.iter().filter(|c| c.side == side) {
            out.extend(cl.members.iter().map(|&m| nodes[m].d.id.clone()));
        }
    }
    out
}

/// Whether the map shows whole in `band`: every device placed with its name and its
/// evidence, and no cluster folded into a row of letters for want of room (a large
/// network folds by design: the nebula). When it does not, a device's LINKS lists
/// its links instead (`roster`).
///
/// The list stays until the map fits with columns to spare (`was_list`): a label's
/// figures change width with every probe, and near the edge the screen would flip
/// between the two.
pub(super) fn whole(cx: &Cx, band: Rect, root: &str, tall: u16, was_list: bool) -> bool {
    let band = band.intersection(cx.area);
    let band = if was_list {
        Rect {
            width: band.width.saturating_sub(4),
            ..band
        }
    } else {
        band
    };
    if band.width < 12 || band.height < 3 {
        return false;
    }
    let p = plan(cx, band, root, root, tall);
    matches!(p.mode, Mode::Full | Mode::Line)
        && p.hidden == 0
        && (p.nodes.len() > 9 || p.cls.iter().all(|c| c.open))
        && rows_of(&p) <= i32::from(band.height)
}

/// The rows LINKS' list takes for `root` at `width`: a row per device the map would
/// show, in a column per 60 cells.
pub(super) fn roster_rows(cx: &Cx, root: &str, width: u16) -> u16 {
    let n = orbit::tree_rows(cx, root).len().saturating_sub(1) as u16;
    let cols = (width / 60).clamp(1, n.max(1));
    n.div_ceil(cols)
}

/// How faded row `k` of `n` still is (thousandths) while a list comes in `come`
/// (thousandths) of the way: each row fades up over a little over half the time,
/// starting a step after the row above, so the list unrolls top to bottom.
pub(super) fn unroll(come: u16, k: u16, n: u16) -> u16 {
    if come >= 1000 {
        return 0;
    }
    let span = 0.55;
    let step = (1.0 - span) / f32::from(n.saturating_sub(1).max(1));
    let p = ((f32::from(come) / 1000.0 - f32::from(k) * step) / span).clamp(0.0, 1.0);
    ((1.0 - super::ease_out(p)) * 1000.0) as u16
}

/// Between a list's columns.
const ROSTER_GAP: u16 = 4;

/// A device's network as a list, where the map has no room to show whole: the devices
/// the map would show, as a tree (each reached through the one above it), a row each
/// with what the map says of it: its link in its network's hue (dashed: a password),
/// its status, name and letter, who may reach whom, the network, and its activity,
/// cpu and round trip (or why it does not answer). Columns as the rows need; the
/// detail steps down with the width, never the names. A row is that device's node
/// (arrows, a tap, `⏎`); a tap on its policy opens the link.
///
/// `come` (thousandths) is how far the list has come in: its rows unroll top to
/// bottom, each fading up a little after the one above.
#[allow(clippy::too_many_arguments)]
pub(super) fn roster(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    root: &str,
    sel: &str,
    focus: bool,
    come: u16,
) {
    let r = r.intersection(cx.area);
    if r.width < 12 || r.height == 0 {
        return;
    }
    let s = cx.s;
    let rows: Vec<orbit::TreeRow> = orbit::tree_rows(cx, root).into_iter().skip(1).collect();
    if rows.is_empty() {
        return;
    }
    // The far end of a row's link (the device it is reached through).
    fn parent<'a>(t: &orbit::TreeRow<'a>) -> Option<&'a str> {
        let (e, d) = (t.edge?, t.d);
        Some(if e.from == d.id {
            e.to.as_str()
        } else {
            e.from.as_str()
        })
    }
    let net = |e: &LabEdge| -> String {
        match &e.kind {
            EdgeKind::Mesh(m) => s
                .meshes
                .iter()
                .find(|x| x.id == *m)
                .map_or_else(|| m.clone(), |x| x.name.clone()),
            EdgeKind::Lan => "lan".into(),
            EdgeKind::Direct => "direct".into(),
            EdgeKind::Jump(j) => {
                let via = s.device(j).map_or(j.as_str(), |d| d.name.as_str());
                format!("via {via}")
            }
        }
    };
    let nmax = 18usize;
    // Guides and connector, then the status dot, then the name.
    let lead = |t: &orbit::TreeRow| 2 * t.guides.len() as u16 + 3;
    let nw = rows
        .iter()
        .map(|t| lead(t) + 2 + orbit::name_w(cx, t.d, nmax, true))
        .max()
        .unwrap_or(0);
    let pols: Vec<String> = rows
        .iter()
        .map(|t| {
            t.edge.map_or_else(String::new, |e| {
                orbit::policy(cx, e, parent(t) == Some(e.from.as_str()), false)
            })
        })
        .collect();
    let pw = pols
        .iter()
        .map(|p| super::width(p, cx.uni()))
        .max()
        .unwrap_or(0);
    let nets: Vec<String> = rows
        .iter()
        .map(|t| {
            t.edge
                .map_or_else(String::new, |e| fit(&net(e), 16, cx.uni()))
        })
        .collect();
    let netw = nets
        .iter()
        .map(|n| super::width(n, cx.uni()))
        .max()
        .unwrap_or(0);
    let evs: Vec<Vec<(String, Style)>> = rows
        .iter()
        .map(|t| evidence(cx, t.d, t.edge, t.edge.is_some()))
        .collect();
    // The round trip alone (or why there is none): the last of the evidence.
    let short = |v: &[(String, Style)]| v.last().cloned().into_iter().collect::<Vec<_>>();
    // The evidence aligned in columns: each part as wide as the widest of its kind.
    let ev_columns = |full: bool| {
        let mut cols: Vec<u16> = Vec::new();
        for v in evs.iter().filter(|v| v.len() > 1) {
            let v = if full { v.clone() } else { short(v) };
            for (k, (t, _)) in v.iter().rev().enumerate() {
                let tw = super::width(t, cx.uni());
                match cols.get_mut(k) {
                    Some(c) => *c = (*c).max(tw),
                    None => cols.push(tw),
                }
            }
        }
        cols
    };
    let evw = |full: bool| {
        let cols = ev_columns(full);
        let table = cols.iter().sum::<u16>() + (cols.len() as u16).saturating_sub(1);
        let alone = evs
            .iter()
            .filter(|v| v.len() == 1)
            .map(|v| super::width(&v[0].0, cx.uni()))
            .max()
            .unwrap_or(0);
        table.max(alone)
    };
    // A cell: the selection's bar, the tree, the status dot and the name; then the
    // policy, the network and the evidence, as the width allows.
    let base = 1 + nw + 2;
    let tiers = [
        (true, true, true),
        (true, false, true),
        (true, false, false),
        (false, false, false),
    ];
    let need = |(pol, netc, full): (bool, bool, bool)| {
        base + if pol { pw + 2 } else { 0 } + if netc { netw + 2 } else { 0 } + evw(full)
    };
    let least = need((false, false, false));
    let n = rows.len() as u16;
    // A row or two for many: the devices side by side instead (`strip`).
    if r.height <= 2 && n > r.height {
        let col = (r.width.saturating_sub(ROSTER_GAP)) / least.max(1);
        if col * r.height < n {
            return strip(cx, buf, r, &rows, sel, focus, come);
        }
    }
    // The fewest columns whose rows fit; else as many as stay readable, and the rest
    // behind a `+N more`.
    let col_w = |cols: u16| (r.width.saturating_sub(ROSTER_GAP * (cols - 1))) / cols;
    let most = (1..=n)
        .take_while(|&c| col_w(c) >= least)
        .last()
        .unwrap_or(1);
    let cols = (1..=most)
        .find(|&c| n.div_ceil(c) <= r.height)
        .unwrap_or(most);
    let per = n.div_ceil(cols).min(r.height);
    let room = per * cols;
    let cw = col_w(cols);
    let tier = tiers
        .into_iter()
        .find(|&t| need(t) <= cw)
        .unwrap_or((false, false, false));
    let cw = cw.min(need(tier) + 6);
    // Past what fits: the selection stays in view, the last cell says how many more.
    let sel_i = rows.iter().position(|t| t.d.id == sel && focus);
    let more = n > room;
    let shown = if more { room - 1 } else { room };
    let first = sel_i.map_or(0, |i| (i as u16 + 1).saturating_sub(shown)) as usize;
    let faint = cx.ink(Tok::Faint, 0.85);
    // Each evidence column's width, counted from the right (a row of one part, the
    // reason it does not answer, takes its own).
    let ev_cols = ev_columns(tier.2);
    for (k, i) in (first..rows.len()).take(usize::from(shown)).enumerate() {
        let t = &rows[i];
        let d = t.d;
        let k = k as u16;
        let (x, y) = (r.x + (k / per) * (cw + ROSTER_GAP), r.y + k % per);
        let pick = sel_i == Some(i);
        let up = t.edge.is_some_and(|e| e.up) && cx.up(d);
        if pick {
            cx.put(buf, x, y, 1, cx.g("▌", ">"), cx.st(Tok::Accent));
        }
        let mut gx = x + 2;
        for &more in &t.guides {
            cx.put(
                buf,
                gx,
                y,
                1,
                if more { cx.g("│", "|") } else { " " },
                faint,
            );
            gx += 2;
        }
        if let Some(e) = t.edge {
            // The link in its network's hue, dashed where it takes a password; a
            // down one faint (the device's `✕` is its one red mark).
            let tok = if e.up {
                orbit::edge_tok(cx, e)
            } else {
                Tok::Faint
            };
            let pass = e.up && e.forward != Access::Key && e.reverse != Access::Key;
            let g = match (t.last, pass) {
                (false, false) => cx.g("├─", "|-"),
                (true, false) => cx.g("└─", "`-"),
                (false, true) => cx.g("├┄", "|."),
                (true, true) => cx.g("└┄", "`."),
            };
            cx.put(buf, gx, y, 2, g, cx.ink(tok, 0.85));
        }
        let (g, gst) = cx.status(d.status);
        cx.put(buf, gx + 3, y, 1, g, gst);
        let base_ink = if up {
            (Tok::Fg, 1.0)
        } else {
            (Tok::Muted, 0.75)
        };
        let mut nst = faded(cx, base_ink.0, base_ink.1, if pick { 1.0 } else { 0.0 });
        if up || pick {
            nst = nst.add_modifier(Modifier::BOLD);
        }
        orbit::name(cx, buf, gx + 5, y, d, nmax, nst, true);
        // The row is the device's node; its policy, drawn next, is the link's (the
        // later target wins).
        let row = Rect::new(x, y, cw, 1);
        cx.nav(row, format!("device:{}", d.id));
        cx.hit(row, format!("device:{}", d.id));
        let mut xx = x + base;
        if tier.0 {
            let pwid = cx.put(buf, xx, y, pw, &pols[i], cx.ink(Tok::Muted, 0.9));
            if let Some(e) = t.edge.filter(|_| pwid > 0 && !cx.touch()) {
                cx.hit(Rect::new(xx, y, pwid, 1), format!("edge:{}", e.id));
            }
            xx += pw + 2;
        }
        if tier.1 {
            let tok = t.edge.map_or(Tok::Muted, |e| orbit::edge_tok(cx, e));
            cx.put(buf, xx, y, netw, &nets[i], cx.ink(tok, 0.7));
        }
        // The evidence in columns from the right (round trip, cpu, activity), each
        // right-aligned in the widest of its kind, so the rows read as a table.
        let ev = if tier.2 {
            evs[i].clone()
        } else {
            short(&evs[i])
        };
        let mut ex = x + cw;
        for (k, (t, st)) in ev.iter().rev().enumerate() {
            let tw = super::width(t, cx.uni());
            let colw = if ev.len() == 1 {
                tw
            } else {
                ev_cols.get(k).copied().unwrap_or(tw).max(tw)
            };
            ex = ex.saturating_sub(colw);
            cx.put(buf, ex + colw - tw, y, tw, t, *st);
            ex = ex.saturating_sub(1);
        }
        cx.fade(buf, Rect::new(x, y, cw, 1), unroll(come, k, shown));
    }
    if more {
        let k = shown;
        let (x, y) = (r.x + (k / per) * (cw + ROSTER_GAP), r.y + k % per);
        let t = format!("+{} more", n - shown);
        let w = cx.put(buf, x + 2, y, cw.saturating_sub(2), &t, cx.st(Tok::Muted));
        cx.hit(Rect::new(x + 2, y, w, 1), "palette:devices");
    }
}

/// The network on a row or two: each device as its status dot, name (its letter
/// underlined) and round trip, side by side, in the map's order; past the room, how
/// many more. Each is that device's node (arrows, a tap, `⏎`).
fn strip(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    rows: &[orbit::TreeRow],
    sel: &str,
    focus: bool,
    come: u16,
) {
    let item = |t: &orbit::TreeRow| {
        let ev = evidence(cx, t.d, t.edge, t.edge.is_some());
        let tail = ev.last().cloned();
        let w = 2
            + orbit::name_w(cx, t.d, 14, true)
            + tail
                .as_ref()
                .map_or(0, |(t, _)| 1 + super::width(t, cx.uni()));
        (w, tail)
    };
    let more_w = |k: usize| super::width(&format!("+{k} more"), cx.uni());
    let (mut x, mut y) = (r.x + 1, r.y);
    for (i, t) in rows.iter().enumerate() {
        let (w, tail) = item(t);
        let left = rows.len() - i - 1;
        // (Room for this one, and for `+N more` after it unless it is the last.)
        let need = w + if left > 0 { 3 + more_w(left) } else { 0 };
        if x + need > r.right() {
            if y + 1 < r.bottom() {
                (x, y) = (r.x + 1, y + 1);
            } else {
                let t = format!("+{} more", rows.len() - i);
                let mw = cx.put(buf, x, y, more_w(rows.len() - i), &t, cx.st(Tok::Muted));
                cx.hit(Rect::new(x, y, mw, 1), "palette:devices");
                return;
            }
        }
        let d = t.d;
        let pick = focus && d.id == sel;
        let up = t.edge.is_some_and(|e| e.up) && cx.up(d);
        let (g, gst) = cx.status(d.status);
        cx.put(buf, x, y, 1, g, gst);
        let base_ink = if up {
            (Tok::Fg, 1.0)
        } else {
            (Tok::Muted, 0.75)
        };
        let mut nst = faded(cx, base_ink.0, base_ink.1, if pick { 1.0 } else { 0.0 });
        if up || pick {
            nst = nst.add_modifier(Modifier::BOLD);
        }
        let nw = orbit::name(cx, buf, x + 2, y, d, 14, nst, true);
        if let Some((t, st)) = tail {
            cx.put(buf, x + 3 + nw, y, w, &t, st);
        }
        let cell = Rect::new(x, y, w, 1);
        cx.nav(cell, format!("device:{}", d.id));
        cx.hit(cell, format!("device:{}", d.id));
        cx.fade(buf, cell, unroll(come, i as u16, rows.len() as u16));
        x += w + 3;
    }
}

/// Draw the map seen from `root` (the hub's: the viewer; a device's LINKS: that
/// device) in `band`, `sel` selected (`focus`: the map has the keys).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    cx: &Cx,
    buf: &mut Buffer,
    band: Rect,
    root: &str,
    sel: &str,
    focus: bool,
    tall: u16,
) {
    // (A picker's band on a tiny screen can reach past it.)
    let band = band.intersection(cx.area);
    if band.width < 12 || band.height < 1 {
        return;
    }
    let s = cx.s;
    let rootd = s.device(root);
    let p = plan(cx, band, root, sel, tall);
    let mo = cx.c.motion;
    // Between devices (a letter, the picker, Esc): the old map's centre slides out as
    // this device's node slides into it.
    let from_root = mo
        .from_root
        .and_then(|i| s.devices.get(usize::from(i)))
        .map(|d| d.id.as_str())
        .filter(|f| *f != root && mo.root_moving());
    // (The highlight's glide: the selection moving between the nodes of this map, the
    // picker's or a device's LINKS.)
    let from = mo
        .from
        .and_then(|i| s.devices.get(usize::from(i)))
        .map(|d| d.id.as_str())
        .filter(|f| *f != sel && mo.moving() && from_root.is_none());
    let t = ease(if from_root.is_some() {
        mo.root_at()
    } else {
        mo.at()
    });
    let mut items = scene(&p, rootd);
    if let Some(r) = from_root {
        // (The old map as it would show this device: its node opened.)
        let q = plan_was(cx, band, r, root, tall);
        let prev = scene(&q, s.device(r));
        items = tween(&prev, items, t, &q, &p);
        // Nearly every node travels: each shows as its dot and letter until it lands,
        // so labels never pile up on the way (the new centre keeps its name).
        for it in items.iter_mut().filter(|x| x.kind != Kind::Root) {
            it.moving = true;
        }
    } else if let Some(f) = from {
        let q = plan_was(cx, band, root, f, tall);
        let prev = scene(&q, rootd);
        if prev.iter().map(|x| &x.key).ne(items.iter().map(|x| &x.key))
            || prev.iter().zip(&items).any(|(a, b)| a.dot != b.dot)
        {
            items = tween(&prev, items, t, &q, &p);
        }
    }
    let mark = cx.hit_mark();
    let sel_item = items.iter().position(|x| !x.ghost && x.key == sel);
    // The selection's route to the root lights up.
    let mut lit: Vec<usize> = Vec::new();
    let mut cur = sel_item;
    while let Some(i) = cur {
        lit.push(i);
        cur = items[i].from.filter(|&f| f != i);
        if cur == Some(0) {
            break;
        }
    }

    let mut cv = Canvas::new(band, p.a);
    for it in &items {
        let r = label_rect(it);
        let pad = if it.kind == Kind::Root { 2 } else { 1 };
        if it.alpha > 0.3 {
            cv.block(r.pad(pad));
        }
    }
    let mut arrows: Vec<(Vec<P>, &'static str, Style)> = Vec::new();
    let mut taps: Vec<(P, &LabEdge)> = Vec::new();
    // (A busy link's dots, its packet's style, and its index: links start apart.)
    let mut packets: Vec<Packet> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let (Some(f), Some(e)) = (it.from, it.edge) else {
            continue;
        };
        if it.ghost {
            continue;
        }
        let on = lit.contains(&i);
        let (a, c, b) = link_geom(&p, &items, i, f);
        let pts = curve(a, c, b);
        // A bundle's branches wear their cluster's hue until lit; a down one keeps its
        // own colour (its sparse dots alone would read as a thin link, not a down one).
        let tok = if it.bundle.is_some() && !on && e.up {
            p.cls[it.group].tok
        } else {
            orbit::edge_tok(cx, e)
        };
        // (A grey link needs more ink than a hued one to read as present.)
        let rest = if tok == Tok::Muted { 0.8 } else { 0.55 };
        let alpha = if on { 1.0 } else { rest } * it.alpha.max(0.2);
        let mut st = cx.ink(tok, alpha);
        if on {
            st = st.add_modifier(Modifier::BOLD);
        }
        // A device at work sends a packet home along its link while the ambient life
        // plays (the link's own dots, found before they are drawn).
        let busy = it.d.is_some_and(|d| {
            s.sessions_on(&d.id)
                .any(|x| x.state == SessionState::Working)
        });
        if busy && e.up && mo.alive() && cx.uni() {
            let a2 = 2 * p.a - 1;
            let side = it.side;
            let flip = |sx: i32| if side < 0 { a2 - sx } else { sx };
            let dots = cv.spaced(&pts, pattern(e).gap(), flip);
            packets.push((dots, cx.ink(tok, 1.0).add_modifier(Modifier::BOLD), i));
        }
        // Lit or not, a link keeps its dotted pattern (brighter and bold when lit).
        cv.link(&pts, it.side, pattern(e), st, if on { 6 } else { 4 });
        let screen = |q: P| p.mirror(it.side, q);
        if e.up && e.one_way() && (on || it.bundle.is_none()) {
            // Access flows from the parent's end toward this device, or back.
            let parent_id = items[f].d.map(|d| d.id.as_str()).unwrap_or(root);
            let fwd = (e.forward != Access::Denied) == (parent_id == e.from);
            let (t0, t1) = if fwd { (0.62, 0.68) } else { (0.38, 0.32) };
            let (p0, p1) = (screen(bez(a, c, b, t0)), screen(bez(a, c, b, t1)));
            let spots = [t0, 0.5, (t0 + 0.5) / 2.0]
                .map(|t| screen(bez(a, c, b, t)))
                .to_vec();
            arrows.push((spots, arrow(cx, p1.0 - p0.0, p1.1 - p0.1), st));
        }
        taps.push((screen(bez(a, c, b, 0.5)), e));
    }
    // Packets: along each busy link's own dots, from the device toward its parent.
    for (dots, st, i) in &packets {
        let n = dots.len();
        if n < 3 {
            continue;
        }
        // (Links start a lap apart, so they never pulse in step.)
        let at = (mo.phase() as usize + i * 7) % (n + 4);
        if let Some(&(x, y)) = dots.get(n.saturating_sub(1 + at)) {
            cv.dot(x, y, *st, 8);
        }
    }
    // Pings: a ripple leaves a device where something just happened (a session asks
    // for you or finishes its work; it comes back or drops), with a fainter echo
    // behind it, and fades. Only in empty sky: it never smudges a link or a label.
    if cx.uni() {
        let mut rc = Canvas::new(band, p.a);
        rc.mask.clone_from(&cv.mask);
        for ping in mo.pings.iter().flatten() {
            let Some(dev) = s.devices.get(usize::from(ping.dev)) else {
                continue;
            };
            let Some(c) = items
                .iter()
                .find(|x| x.d.is_some_and(|d| d.id == dev.id))
                .or_else(|| {
                    let n = p.nodes.iter().find(|n| n.d.id == dev.id)?;
                    let k = format!("cl:{}", p.cls[n.cl].key);
                    items.iter().find(|x| x.key == k)
                })
                .map(|x| x.dot)
            else {
                continue;
            };
            let tok = match ping.tone {
                PingTone::Calls => Tok::Warn,
                PingTone::Done | PingTone::Back => Tok::Ok,
                PingTone::Lost => Tok::Err,
            };
            let t = f32::from(ping.t) / 1000.0;
            let r = 1.5 + 8.5 * super::ease_out(t);
            let fade = (1.0 - t).powf(1.4);
            rc.ripple(c, r, cx.ink(tok, fade.max(0.15)));
            if t > 0.18 {
                rc.ripple(c, r * 0.62, cx.ink(tok, (fade * 0.5).max(0.12)));
            }
        }
        cv.fill_empty(&rc);
    }
    // The highlight's glide: a short bright run along the way between the two.
    if let (Some(f), true) = (from, t < 1.0) {
        let a = items
            .iter()
            .find(|x| x.key == f)
            .or_else(|| {
                let n = p.nodes.iter().find(|n| n.d.id == f)?;
                let k = format!("cl:{}", p.cls[n.cl].key);
                items.iter().find(|x| x.key == k)
            })
            .map(|x| x.dot);
        let b = sel_item.map(|i| items[i].dot);
        if let (Some(a), Some(b)) = (a, b) {
            let c = lerp(lerp(a, b, 0.5), (p.ax(), p.cy()), 0.35);
            let pts = curve(a, c, b);
            let dots = Canvas::raster(&pts);
            let head = (t * dots.len() as f32) as usize;
            let st = cx.st(Tok::Accent).add_modifier(Modifier::BOLD);
            for &(sx, sy) in dots.iter().take(head + 1).skip(head.saturating_sub(5)) {
                cv.dot(sx, sy, st, 9);
            }
        }
    }
    cv.flush(cx, buf);
    for (spots, g, st) in arrows {
        let gw = i32::from(super::width(g, cx.uni()));
        if let Some(q) = spots.iter().find(|q| {
            let (x, y) = (q.0.floor() as i32, q.1.floor() as i32);
            (x..x + gw).all(|xx| cv.free(xx, y))
        }) {
            cx.put(buf, q.0 as u16, q.1 as u16, gw as u16, g, st);
        }
    }
    if !cx.touch() {
        for (q, e) in taps {
            let r = Rect::new((q.0 as u16).saturating_sub(1), q.1 as u16, 3, 1);
            if cv.free(i32::from(r.x) + 1, i32::from(r.y)) {
                cx.hit(r, format!("edge:{}", e.id));
            }
        }
    }
    // Labels.
    for it in &items {
        let r = label_rect(it);
        let pick = (Some(it.key.as_str()) == Some(sel) && !it.ghost).then_some(focus);
        let was = from == Some(it.key.as_str()) && !it.ghost;
        let fade = if pick.is_some() {
            t
        } else if was {
            1.0 - t
        } else {
            0.0
        };
        if it.moving && t < 0.85 {
            brief(cx, buf, &p, it);
            continue;
        }
        label(cx, buf, &p, it, r, pick, fade);
    }
    let mut nav: Vec<(String, Rect, usize, P)> = Vec::new();
    // Targets and moves from where everything lands: a key mid-glide acts on the
    // final frame (input never waits for the animation).
    for it in scene(&p, rootd) {
        let r = label_rect(&it);
        let target = match it.kind {
            Kind::Root | Kind::Dev(_) => it.key.clone(),
            // A folded cluster opens on its first device.
            Kind::Fold(c) => p.cls[c]
                .members
                .first()
                .map(|&m| p.nodes[m].d.id.clone())
                .unwrap_or_default(),
        };
        let rr = r.rect().intersection(cx.area);
        let rr =
            Rect::new(rr.x.saturating_sub(1), rr.y, rr.width + 2, rr.height).intersection(cx.area);
        cx.nav(rr, format!("device:{target}"));
        cx.hit(rr, format!("device:{target}"));
        let mid = (
            f32::from(rr.x) + f32::from(rr.width) / 2.0,
            f32::from(rr.y) + f32::from(rr.height) / 2.0,
        );
        nav.push((target, rr, it.group, mid));
    }
    if p.hidden > 0 {
        let t = format!("+{} more", p.hidden);
        let w = super::width(&t, cx.uni());
        let x = band.right().saturating_sub(w + 1);
        let y = band.bottom() - 1;
        cx.put(buf, x, y, w, &t, cx.st(Tok::Muted));
        cx.hit(Rect::new(x, y, w, 1), "palette:devices");
    }
    let spots: Vec<spatial::Item> = nav
        .iter()
        .map(|(_, _, g, at)| spatial::Item { at: *at, group: *g })
        .collect();
    let mv = spatial::moves(&spots);
    cx.set_moves(
        nav.iter()
            .zip(mv)
            .map(|((id, ..), m)| {
                (
                    format!("device:{id}"),
                    m.map(|t| t.map(|j| format!("device:{}", nav[j].0))),
                )
            })
            .collect(),
    );
    cx.unclash(mark, true);
}

type Packet = (Vec<(i32, i32)>, Style, usize);

/// `base` toward `to` by `k` (0..1): a blend in truecolor, else a switch past half.
fn faded_to(cx: &Cx, base: Style, to: Tok, k: f32) -> Style {
    if cx.tc() {
        if let Some(Color::Rgb(r, g, b)) = base.fg {
            return cx.rgb_fg(super::mix((r, g, b), cx.rgb(to), k));
        }
    }
    if k >= 0.5 {
        cx.st(to)
    } else {
        base
    }
}

/// Mix the accent in by `k` (the focus fade), else the plain style.
fn faded(cx: &Cx, base: Tok, base_a: f32, k: f32) -> Style {
    if k <= 0.0 {
        return cx.ink(base, base_a);
    }
    if cx.tc() {
        let c = super::mix(
            super::mix(cx.bg0(), cx.rgb(base), base_a),
            cx.rgb(Tok::Accent),
            k,
        );
        cx.rgb_fg(c)
    } else if k >= 0.5 {
        cx.st(Tok::Accent)
    } else {
        cx.ink(base, base_a)
    }
}

fn label(cx: &Cx, buf: &mut Buffer, p: &Plan, it: &It, r: R, pick: Option<bool>, fade: f32) {
    let area = cx.area;
    if r.x < i32::from(area.x)
        || r.y < i32::from(area.y)
        || r.x + r.w > i32::from(area.right())
        || r.y + r.h > i32::from(area.bottom())
    {
        return;
    }
    let (x, y, w) = (r.x as u16, r.y as u16, r.w as u16);
    let left = it.side < 0 && it.kind != Kind::Root;
    let a = it.alpha.clamp(0.0, 1.0);
    let sel_k = match pick {
        Some(true) => fade,
        Some(false) => fade * 0.7,
        None => fade,
    };
    // Brackets where colour cannot show the selection.
    if pick.is_some() && (!cx.uni() || !cx.c.has_color()) {
        let st = cx.st(Tok::Accent);
        cx.put(buf, x.saturating_sub(1), y, 1, "[", st);
        cx.put(buf, x + w, y, 1, "]", st);
    }
    match it.kind {
        Kind::Root => {
            let Some(d) = it.d else { return };
            if p.mode == Mode::Key {
                cx.put(buf, x, y, 1, cx.g("◉", "@"), cx.st(Tok::Accent));
                let st = faded(cx, Tok::Fg, 1.0, sel_k)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                cx.put(buf, x + 2, y, 1, &d.hotkey.to_string(), st);
                return;
            }
            let (g, gst) = cx.status(d.status);
            let g = if matches!(d.status, DeviceStatus::Online | DeviceStatus::Local) {
                cx.g("◉", "@")
            } else {
                g
            };
            // Something needs you (on any device): this device's mark breathes in the
            // alert's colour while the ambient life plays.
            let mo = cx.c.motion;
            let calls = mo.alive()
                && cx
                    .s
                    .sessions
                    .iter()
                    .any(|x| x.state == SessionState::AwaitingInput);
            let gst = if calls {
                let k = (mo.phase() % 16) as f32 / 16.0;
                let wave = 0.5 - 0.5 * (k * 2.0 * PI).cos();
                faded_to(cx, gst, Tok::Warn, wave)
            } else {
                gst
            };
            cx.put(buf, x, y, 1, g, gst);
            let st = faded(cx, Tok::Fg, 1.0, sel_k).add_modifier(Modifier::BOLD);
            orbit::name(cx, buf, x + 2, y, d, 16, st, true);
            if p.mode == Mode::Full {
                let mut ev = Vec::new();
                if d.id == cx.s.viewer {
                    ev.push(("you".to_string(), cx.st(Tok::Accent)));
                }
                ev.extend(evidence(cx, d, None, true));
                let ew = ev_w(cx, &ev);
                let mut xx = (it.dot.0 - ew as f32 / 2.0).round().max(0.0) as u16;
                for (t, st) in ev {
                    xx += cx.put(buf, xx, y + 1, ew as u16, &t, st) + 1;
                }
            }
        }
        Kind::Dev(i) => {
            let Some(d) = it.d else { return };
            let up = cx.up(d);
            let status = if d.status == DeviceStatus::Local {
                DeviceStatus::Online
            } else {
                d.status
            };
            let (g, gst) = cx.status(status);
            let gst = if a < 1.0 {
                gst.patch(cx.ink(Tok::Faint, 1.0))
            } else {
                gst
            };
            if p.mode == Mode::Key {
                // The same ink its letter has in its folded cluster's row.
                let tok = p.cls.get(p.nodes[i].cl).map_or(Tok::Fg, letter_tok);
                let (tok, ta) = if up { (tok, a) } else { (Tok::Muted, 0.75 * a) };
                let st =
                    faded(cx, tok, ta, sel_k).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                let (lx, gx) = if left { (x + w - 1, x) } else { (x, x + 1) };
                cx.put(buf, lx, y, 1, &d.hotkey.to_string(), st);
                if !up {
                    cx.put(buf, gx, y, 1, g, gst);
                }
                return;
            }
            let base = if up {
                (Tok::Fg, a)
            } else {
                (Tok::Muted, 0.75 * a)
            };
            let mut nst = faded(cx, base.0, base.1, sel_k);
            if up || pick.is_some() {
                nst = nst.add_modifier(Modifier::BOLD);
            }
            let nw = orbit::name_w(cx, d, p.nmax, true);
            let (gx, nx) = if left {
                (x + w - 1, (x + w).saturating_sub(2 + nw))
            } else {
                (x, x + 2)
            };
            cx.put(buf, gx, y, 1, g, gst);
            orbit::name(cx, buf, nx, y, d, p.nmax, nst, true);
            if (p.mode == Mode::Full && r.h > 1) || p.mode == Mode::Line {
                let ev = evidence(cx, d, p.nodes[i].up, p.nodes[i].up.is_some());
                let ew = ev_w(cx, &ev) as u16;
                let (mut xx, y) = match (p.mode, left) {
                    (Mode::Line, true) => (x, y),
                    (Mode::Line, false) => (x + w - ew, y),
                    (_, true) => ((x + w).saturating_sub(2 + ew), y + 1),
                    (_, false) => (x + 2, y + 1),
                };
                for (t, st) in ev {
                    let st = if a < 1.0 { cx.ink(Tok::Faint, 1.0) } else { st };
                    xx += cx.put(buf, xx, y, ew, &t, st) + 1;
                }
            }
        }
        Kind::Fold(c) => {
            let cl = &p.cls[c];
            let gl = cx.g("◍", "*");
            let gst = cx.ink(cl.tok, a);
            let count = cl_count(cl);
            let cst = cx.ink(Tok::Fg, a).add_modifier(Modifier::BOLD);
            if p.mode == Mode::Key {
                let (gx, nx) = if left { (x + w - 1, x) } else { (x, x + 1) };
                cx.put(buf, gx, y, 1, gl, gst);
                cx.put(buf, nx, y, w - 1, &count, cst);
                return;
            }
            let nm = fit(&cl.name, 16, cx.uni());
            // The name in the plain foreground; the hue stays on the dot and letters.
            let nst = cx.ink(Tok::Fg, 0.9 * a);
            // The letter row, laid out first so a pointed-at letter can name its device.
            let mut cells = Vec::new();
            if p.mode == Mode::Full && r.h > 1 {
                let ew = letter_w(cx, cl, &p.nodes);
                let mut xx = if left {
                    (x + w).saturating_sub(2 + ew)
                } else {
                    x + 2
                };
                for (t, st, m) in letter_segs(cx, cl, &p.nodes, a, left) {
                    let tw = super::width(&t, cx.uni());
                    cells.push((xx, t, st, m));
                    xx += tw + 1;
                }
            }
            let hover = cells
                .iter()
                .find(|(xx, ..)| cx.c.hover == Some((*xx, y + 1)))
                .map(|c| c.3);
            let nw = super::width(&nm, cx.uni());
            let cw = super::width(&count, cx.uni());
            // The title stays put; a pointed-at member's name (and its rtt or age where
            // it fits) trails it outward, dim, past the count.
            let tail = hover.map(|m| {
                let d = p.nodes[m].d;
                (format!("{}  {}", d.name, cx.meta(d)), d.name.clone())
            });
            let tst = cx.ink(Tok::Muted, a);
            if left {
                cx.put(buf, x + w - 1, y, 1, gl, gst);
                let nx = (x + w).saturating_sub(2 + nw);
                cx.put(buf, nx, y, nw, &nm, nst);
                let cx0 = nx.saturating_sub(cw + 1);
                cx.put(buf, cx0, y, cw, &count, cst);
                if let Some((long, short)) = tail {
                    let room = usize::from(cx0.saturating_sub(cx.area.x + 2));
                    let t = if super::width(&long, cx.uni()) as usize <= room {
                        long
                    } else {
                        fit(&short, room, cx.uni())
                    };
                    let tw = super::width(&t, cx.uni());
                    if tw > 0 {
                        cx.put(buf, cx0 - 2 - tw, y, tw, &t, tst);
                    }
                }
            } else {
                cx.put(buf, x, y, 1, gl, gst);
                cx.put(buf, x + 2, y, nw, &nm, nst);
                cx.put(buf, x + 3 + nw, y, cw, &count, cst);
                if let Some((long, short)) = tail {
                    let tx = x + 5 + nw + cw;
                    let room = usize::from(cx.area.right().saturating_sub(tx + 1));
                    let t = if super::width(&long, cx.uni()) as usize <= room {
                        long
                    } else {
                        fit(&short, room, cx.uni())
                    };
                    let tw = super::width(&t, cx.uni());
                    cx.put(buf, tx, y, tw, &t, tst);
                }
            }
            // Its members' letters (keys that open it on them): one hue at two
            // strengths, the pointed-at one bold and underlined in the accent.
            for (xx, t, mut st, m) in cells {
                if Some(m) == hover {
                    st = cx
                        .st(Tok::Accent)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                }
                cx.put(buf, xx, y + 1, 2, &t, st);
            }
        }
    }
}

/// The welcome page's picture: this device alone in the middle of two quiet dotted
/// orbits, a few empty seats on the outer one waiting for the devices it will reach.
/// Nothing touches its name; ASCII keeps the name alone.
pub(super) fn welcome(cx: &Cx, buf: &mut Buffer, r: Rect, d: &LabDevice) {
    let r = r.intersection(cx.area).intersection(buf.area);
    let nw = super::width(&d.name, cx.uni()) + 2;
    if r.width < nw + 4 || r.height == 0 {
        return;
    }
    let x = r.x + (r.width - nw) / 2;
    let y = r.y + r.height / 2;
    cx.put(buf, x, y, 1, cx.g("◉", "@"), cx.st(Tok::Accent));
    cx.put(
        buf,
        x + 2,
        y,
        nw - 2,
        &d.name,
        cx.ink(Tok::Fg, 1.0).add_modifier(Modifier::BOLD),
    );
    if !cx.uni() || r.height < 3 {
        return;
    }
    let a = 2 * i32::from(x) + i32::from(nw);
    let mut cv = Canvas::new(r, a);
    cv.block(R {
        x: i32::from(x) - 2,
        y: i32::from(y),
        w: i32::from(nw) + 4,
        h: 1,
    });
    let c = (a as f32 / 2.0, f32::from(y) + 0.5);
    let ry = (f32::from(r.height) / 2.0 - 0.6).max(1.0);
    let half = f32::from(nw) / 2.0;
    let rx = (f32::from(r.width) / 2.0 - 2.0).min(30.0).max(half + 4.0);
    let faint = cx.ink(Tok::Faint, if cx.dark() { 0.9 } else { 1.0 });
    // A short picture keeps the inner orbit alone.
    let tall = r.height >= 7;
    let inner = ((rx * 0.5).max(half + 3.0), (ry * 0.42).max(1.1));
    let rings: Vec<((f32, f32), Pat)> = if tall {
        vec![(inner, Pat::Dots), ((rx, ry), Pat::Sparse)]
    } else {
        vec![((half + 4.0, 1.2), Pat::Sparse)]
    };
    for ((ex, ey), pat) in rings {
        let pts = half_ellipse(c, ex, ey);
        for side in [1, -1] {
            cv.stroke(&pts, side, pat, faint, 1);
        }
    }
    cv.flush(cx, buf);
    if !tall {
        return;
    }
    // Empty seats on the outer orbit, mirrored.
    for phi in [0.95f32, 2.2] {
        let p = (c.0 + rx * phi.sin(), c.1 - ry * phi.cos());
        for side in [1, -1] {
            let q = if side < 0 { (a as f32 - p.0, p.1) } else { p };
            let (sx, sy) = (q.0.floor() as i32, q.1.floor() as i32);
            if cv.free(sx, sy) {
                cx.put(buf, sx as u16, sy as u16, 1, "○", cx.ink(Tok::Muted, 0.6));
            }
        }
    }
}

/// A node on its way: its dot and its letter only (a folding cluster: its mark), faded
/// by how far it has come, so labels never smear across each other mid-flight.
fn brief(cx: &Cx, buf: &mut Buffer, p: &Plan, it: &It) {
    let (x, y) = (it.dot.0.floor(), it.dot.1.floor());
    if x < f32::from(cx.area.x) + 1.0
        || y < f32::from(cx.area.y)
        || x + 2.0 >= f32::from(cx.area.right())
        || y >= f32::from(cx.area.bottom())
    {
        return;
    }
    let (x, y) = (x as u16, y as u16);
    let a = it.alpha.clamp(0.15, 1.0);
    match it.kind {
        Kind::Dev(_) => {
            let Some(d) = it.d else { return };
            // A blooming or folding member keeps its cluster's one tone.
            let tok = p.cls.get(it.group).map_or(Tok::Fg, letter_tok);
            let st = cx.ink(tok, a).add_modifier(Modifier::BOLD);
            let (g, _) = cx.status(d.status);
            let lx = if it.side < 0 { x - 1 } else { x + 1 };
            cx.put(buf, x, y, 1, g, cx.ink(Tok::Muted, a));
            cx.put(buf, lx, y, 1, &d.hotkey.to_string(), st);
        }
        Kind::Fold(c) => {
            cx.put(buf, x, y, 1, cx.g("◍", "*"), cx.ink(p.cls[c].tok, a));
        }
        Kind::Root => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every dot on `cv`, in sub-cell coordinates.
    fn dots_of(cv: &Canvas) -> Vec<(i32, i32)> {
        let w = i32::from(cv.r.width);
        const B: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        let mut out = Vec::new();
        for (i, &bits) in cv.bits.iter().enumerate() {
            let (cx, cy) = (i as i32 % w, i as i32 / w);
            for (dx, col) in B.iter().enumerate() {
                for (dy, m) in col.iter().enumerate() {
                    if bits & m != 0 {
                        out.push((cx * 2 + dx as i32, cy * 4 + dy as i32));
                    }
                }
            }
        }
        out
    }

    fn nearest(dots: &[(i32, i32)], (x, y): (i32, i32)) -> f32 {
        dots.iter()
            .filter(|&&q| q != (x, y))
            .map(|&(qx, qy)| (((qx - x).pow(2) + (qy - y).pow(2)) as f32).sqrt())
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn bundled_links_share_one_trunk_of_dots() {
        // Three branches leave one root through a shared fork (as an expanded cluster
        // draws them): where they run together, the trunk is as dense as one link.
        let mut cv = Canvas::new(Rect::new(0, 0, 60, 24), 0);
        let (a, fork) = ((1.0, 2.0), (30.0, 10.0));
        for b in [(55.0, 4.0), (56.0, 12.0), (52.0, 21.0)] {
            let c = lerp(bow(a, b, 0.12), fork, 0.7);
            cv.link(&curve(a, c, b), 1, Pat::Dots, Style::default(), 4);
        }
        let dots = dots_of(&cv);
        for &d in &dots {
            let near = nearest(&dots, d);
            assert!(near >= 1.5, "dots pile up: {near} at {d:?}");
        }
    }

    #[test]
    fn a_link_keeps_its_dots_after_a_label() {
        let mut cv = Canvas::new(Rect::new(0, 0, 40, 6), 0);
        cv.block(R {
            x: 4,
            y: 0,
            w: 6,
            h: 6,
        });
        cv.link(
            &curve((1.0, 2.0), (6.0, 2.0), (12.0, 2.0)),
            1,
            Pat::Dots,
            Style::default(),
            4,
        );
        // The first dot past the label sits at its edge, not up to a gap later.
        let past: Vec<i32> = dots_of(&cv)
            .iter()
            .map(|d| d.0)
            .filter(|&x| x >= 20)
            .collect();
        assert_eq!(past.first(), Some(&20), "{past:?}");
    }

    #[test]
    fn a_link_dots_evenly_along_any_slope() {
        for b in [(40.0, 2.0), (40.0, 12.0), (8.0, 14.0)] {
            let mut cv = Canvas::new(Rect::new(0, 0, 60, 20), 0);
            let a = (1.0, 1.0);
            cv.link(
                &curve(a, bow(a, b, 0.12), b),
                1,
                Pat::Dots,
                Style::default(),
                4,
            );
            let dots = dots_of(&cv);
            assert!(dots.len() >= 4, "{b:?}");
            // Every dot's nearest neighbour sits 2 to 3 sub-cell dots away: about a
            // cell apart, never touching.
            for &(x, y) in &dots {
                let near = nearest(&dots, (x, y));
                assert!((1.9..=3.0).contains(&near), "{b:?}: {near} at {x},{y}");
            }
        }
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;
    use crate::ui::views::{LabCaps, LabState, LabView, Motion, Ping};

    /// How far a link's control point sits off its chord's middle, by the chord's length
    /// (on screen): 0 is straight.
    fn bend((a, c, b): (P, P, P)) -> f32 {
        let m = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let len = (b.0 - a.0).hypot((b.1 - a.1) * 2.0).max(0.01);
        (c.0 - m.0).hypot((c.1 - m.1) * 2.0) / len
    }

    const FIXTURES: [&str; 7] = [
        "small",
        "typical",
        "large",
        "mirror",
        "nebula-6",
        "nebula-12",
        "nebula-20",
    ];
    const SIZES: [(u16, u16, u16); 5] = [
        (80, 24, 0),
        (100, 30, 0),
        (120, 40, 0),
        (120, 40, 30),
        (200, 60, 0),
    ];

    /// Every drawn link (key, ends and control point, whether its device is a lone first
    /// hop) of every fixture's map from every root, at every size, for every selection.
    fn each_link(mut f: impl FnMut(&str, &str, (u16, u16, u16), &str, &str, (P, P, P), bool)) {
        let caps = LabCaps::default();
        for fx in FIXTURES {
            let s = LabState::fixture(fx).unwrap();
            for &(w, h, tall) in &SIZES {
                let cx = Cx::new(&s, &caps, Rect::new(0, 0, w, h));
                let band = Rect::new(0, 2, w, h - 4);
                for root in s.devices.iter().map(|d| d.id.as_str()) {
                    for sel in s.devices.iter().map(|d| d.id.as_str()) {
                        let p = plan(&cx, band, root, sel, tall);
                        let items = scene(&p, s.device(root));
                        for (i, it) in items.iter().enumerate() {
                            let (Some(from), Some(_)) = (it.from, it.edge) else {
                                continue;
                            };
                            let lone = match it.kind {
                                Kind::Dev(n) if p.nodes[n].parent.is_none() => {
                                    let cl = &p.cls[p.nodes[n].cl];
                                    cl.members
                                        .iter()
                                        .filter(|&&m| {
                                            p.nodes[m].parent.is_none() && p.nodes[m].up.is_some()
                                        })
                                        .count()
                                        == 1
                                }
                                _ => false,
                            };
                            let g = link_geom(&p, &items, i, from);
                            f(fx, root, (w, h, tall), sel, &it.key, g, lone);
                        }
                    }
                }
            }
        }
    }

    /// A link between nearly level or upright nodes (or a short one) is a straight line,
    /// never a curve (it used to bow by an eighth of its length whatever its slope).
    #[test]
    fn aligned_links_are_straight() {
        let mut bad = Vec::new();
        each_link(|fx, root, size, sel, key, g, _| {
            if plainly_straight(g.0, g.2) && bend(g) > 1e-4 {
                bad.push(format!(
                    "{fx} {root} {size:?} sel {sel}: {key} bends {:.3}",
                    bend(g)
                ));
            }
        });
        assert!(
            bad.is_empty(),
            "{} curved: {:?}",
            bad.len(),
            &bad[..bad.len().min(8)]
        );
    }

    /// A device alone in its cluster has nothing to fan with: its link is straight (or
    /// bowed clearly around a label), the same at every selection and fold. It used to
    /// head for its own cluster's fork, which sits on its chord, so it drew as a sliver
    /// of a bend that looked straight at one size and curved at another.
    #[test]
    fn lone_device_link_is_stable_across_selection_and_fold() {
        let mut bad = Vec::new();
        let mut seen = 0;
        each_link(|fx, root, size, sel, key, g, lone| {
            if !lone {
                return;
            }
            seen += 1;
            let b = bend(g);
            if b > 1e-4 && b < 0.1 {
                bad.push(format!(
                    "{fx} {root} {size:?} sel {sel}: {key} bends {b:.3}"
                ));
            }
        });
        assert!(seen > 100, "{seen}");
        assert!(
            bad.is_empty(),
            "{} slivers: {:?}",
            bad.len(),
            &bad[..bad.len().min(8)]
        );
    }

    /// At one size, a link whose ends stay put keeps its shape whatever is selected
    /// (selection folds and opens other clusters around it), and is either straight or
    /// clearly bent: never a sliver.
    #[test]
    fn link_shape_constant_for_every_sel_at_fixed_size() {
        let mut shapes: std::collections::HashMap<String, (P, P, P)> = Default::default();
        let mut bad = Vec::new();
        each_link(|fx, root, size, sel, key, g, _| {
            let b = bend(g);
            if b > 1e-4 && b < 0.05 {
                bad.push(format!(
                    "{fx} {root} {size:?} sel {sel}: {key} sliver {b:.3}"
                ));
            }
            let k = format!("{fx} {root} {size:?} {key} {:?} {:?}", g.0, g.2);
            let was = *shapes.entry(k).or_insert(g);
            if (was.1 .0 - g.1 .0).abs() > 1e-3 || (was.1 .1 - g.1 .1).abs() > 1e-3 {
                bad.push(format!(
                    "{fx} {root} {size:?} sel {sel}: {key} changed shape"
                ));
            }
        });
        assert!(
            bad.is_empty(),
            "{} unstable: {:?}",
            bad.len(),
            &bad[..bad.len().min(8)]
        );
    }

    /// A slanted link with a label in its straight way bows around it, away from the
    /// root; with nothing in the way it stays straight.
    #[test]
    fn blocked_link_bows_away_from_root() {
        let (a, b) = ((10.0, 10.0), (40.0, 22.0));
        let root = (10.0, 10.0);
        let mid = (25.0, 16.0);
        assert_eq!(ctrl(a, b, root, None, |_| false), mid);
        // Only the straight line is blocked: the first bow clears it.
        let c = ctrl(a, b, (25.0, 0.0), None, |pts| pts.len() == 2);
        assert!((bend((a, c, b)) - 0.12).abs() < 0.01, "{c:?}");
        let far = |q: P| (q.0 - 25.0).hypot(q.1 * 2.0);
        assert!(far(c) > far(mid), "bows away from the root: {c:?}");
        // The other side's root: the other way.
        let d = ctrl(a, b, (25.0, 40.0), None, |pts| pts.len() == 2);
        assert!((d.1 - mid.1) * (c.1 - mid.1) < 0.0, "{c:?} {d:?}");
        // Everything blocked: the first bow, deterministically.
        assert_eq!(ctrl(a, b, (25.0, 0.0), None, |_| true), c);
        // A level link stays straight even through a label (its ends are on its row).
        assert_eq!(
            ctrl((0.0, 5.0), (30.0, 5.5), root, None, |_| true),
            (15.0, 5.25)
        );
    }

    /// Mid-glide a shared link's control point is part-way between its landed ones
    /// (never recomputed from moving dots, which flipped its shape part-way).
    #[test]
    fn glide_interpolates_control_point() {
        let s = LabState::fixture("nebula-12").unwrap();
        let caps = LabCaps::default();
        let cx = Cx::new(&s, &caps, Rect::new(0, 0, 160, 50));
        let band = Rect::new(0, 2, 160, 46);
        let root = s.viewer.as_str();
        let mut checked = 0;
        for a in s.devices.iter().map(|d| d.id.as_str()) {
            for b in s.devices.iter().map(|d| d.id.as_str()) {
                let (q, p) = (plan(&cx, band, root, a, 0), plan(&cx, band, root, b, 0));
                let (prev, cur) = (scene(&q, s.device(root)), scene(&p, s.device(root)));
                let mid = tween(&prev, cur.clone(), 0.5, &q, &p);
                for it in mid.iter().filter(|x| !x.ghost && x.from.is_some()) {
                    let (Some(was), Some(now)) = (
                        prev.iter().find(|x| x.key == it.key && x.from.is_some()),
                        cur.iter().find(|x| x.key == it.key),
                    ) else {
                        continue;
                    };
                    let want = lerp(was.ctrl, now.ctrl, 0.5);
                    assert!(
                        (it.ctrl.0 - want.0).abs() < 1e-3 && (it.ctrl.1 - want.1).abs() < 1e-3,
                        "{a}->{b} {}: {:?} != {want:?}",
                        it.key,
                        it.ctrl
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 50, "{checked}");
    }

    /// The old map of a glide, put back from where its first frame landed it, is the
    /// map the search lays out (its frames do not search again).
    #[test]
    fn cached_old_plan_lays_out_the_same() {
        let caps = LabCaps::default();
        for fx in FIXTURES {
            let s = LabState::fixture(fx).unwrap();
            for &(w, h, tall) in &SIZES {
                let cx = Cx::new(&s, &caps, Rect::new(0, 0, w, h));
                let band = Rect::new(0, 2, w, h - 4);
                for root in s.devices.iter().map(|d| d.id.as_str()).take(4) {
                    let sel = s.devices.last().map_or(root, |d| d.id.as_str());
                    let p = plan(&cx, band, root, sel, tall);
                    let first = plan_was(&cx, band, root, sel, tall);
                    let again = plan_was(&cx, band, root, sel, tall);
                    for q in [&first, &again] {
                        let (a, b) = (scene(&p, s.device(root)), scene(q, s.device(root)));
                        let dots = |v: &[It]| -> Vec<(String, P, P)> {
                            v.iter().map(|x| (x.key.clone(), x.dot, x.ctrl)).collect()
                        };
                        assert_eq!(dots(&a), dots(&b), "{fx} {root} {w}x{h}");
                    }
                }
            }
        }
    }

    fn device_targets(t: &[crate::ui::views::LabTarget]) -> Vec<String> {
        let mut v: Vec<String> = t
            .iter()
            .filter(|t| t.action.starts_with("device:"))
            .map(|t| format!("{} {:?}", t.action, t.area))
            .collect();
        v.sort();
        v
    }

    /// A device's screen as text, its LINKS focused on `sel` when given.
    fn links_text(
        s: &LabState,
        dev: &str,
        sel: Option<&str>,
        w: u16,
        h: u16,
    ) -> (String, Vec<String>) {
        let (t, ids, _) = links_frame(s, dev, sel, w, h, Motion::default());
        (t, ids)
    }

    fn links_frame(
        s: &LabState,
        dev: &str,
        sel: Option<&str>,
        w: u16,
        h: u16,
        motion: Motion,
    ) -> (String, Vec<String>, Option<bool>) {
        let caps = LabCaps {
            focus: sel.map(|_| crate::ui::views::Pane::Graph),
            selected: sel.map_or(0, |to| s.link_index(dev, to)),
            motion,
            ..LabCaps::default()
        };
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let view = LabView::DeviceFocus(dev.to_string());
        let drawn = super::super::render(&view, s, &caps, area, &mut buf);
        let text = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let ids = drawn
            .nav
            .iter()
            .filter_map(|t| t.action.strip_prefix("device:").map(str::to_string))
            .collect();
        (text, ids, drawn.links.map(|l| l.1))
    }

    /// The devices a device's map shows (itself aside): everything its LINKS names.
    fn network_of(s: &LabState, dev: &str) -> Vec<String> {
        let caps = LabCaps::default();
        let cx = Cx::new(s, &caps, Rect::new(0, 0, 140, 42));
        orbit::tree_rows(&cx, dev)
            .iter()
            .skip(1)
            .map(|t| t.d.id.clone())
            .collect()
    }

    /// Where the map has no room to show whole (a cluster folded into letters), a
    /// device's LINKS lists its network instead: every device the map would show, a
    /// target each, as a tree, nothing folded. With room, the map itself; with a row,
    /// a strip and how many more.
    #[test]
    fn links_list_the_network_where_the_map_has_no_room() {
        let s = LabState::fixture("typical").unwrap();
        let dev = s
            .devices
            .iter()
            .find(|d| d.name == "ironbridge")
            .unwrap()
            .id
            .clone();
        let net = network_of(&s, &dev);
        assert!(net.len() >= 5, "a network to list: {net:?}");
        for (w, h) in [(100, 30), (120, 34)] {
            let (t, ids) = links_text(&s, &dev, None, w, h);
            assert!(t.contains("LINKS"), "{w}x{h}:\n{t}");
            assert!(!t.contains('◍'), "{w}x{h}: a folded cluster:\n{t}");
            assert!(
                t.contains("├─") && t.contains("└"),
                "{w}x{h}: no tree:\n{t}"
            );
            for id in &net {
                assert!(ids.contains(id), "{w}x{h}: {id} is no target:\n{t}");
                let name = &s.device(id).unwrap().name;
                assert!(t.contains(name.as_str()), "{w}x{h}: {name} missing:\n{t}");
            }
        }
        let (t, ids) = links_text(&s, &dev, None, 140, 42);
        assert!(!t.contains("├─"), "room for the map, a list instead:\n{t}");
        assert!(net.iter().all(|id| ids.contains(id)), "{t}");
        let (t, ids) = links_text(&s, &dev, None, 80, 24);
        assert!(
            t.contains("LINKS") && t.contains("more"),
            "no strip at 80x24:\n{t}"
        );
        assert!(ids.iter().any(|id| net.contains(id)), "{t}");
    }

    /// LINKS changing form comes in: on the frame that first draws the list (the map
    /// was there), nothing of it shows; part-way, its top rows are up before its last;
    /// settled, it is the plain frame. Targets are final from the first frame.
    #[test]
    fn the_list_unrolls_in_where_the_map_was() {
        let s = LabState::fixture("typical").unwrap();
        let dev = s
            .devices
            .iter()
            .find(|d| d.name == "ironbridge")
            .unwrap()
            .id
            .clone();
        let id = crate::ui::views::TileScroll::id(&dev);
        let at = |list: bool, t: u16| Motion {
            links: Some(crate::ui::views::LinksShown {
                device: id,
                list,
                t,
            }),
            ..Motion::default()
        };
        let (settled, ids, _) = links_frame(&s, &dev, None, 100, 30, Motion::default());
        let tree = |t: &str| {
            t.lines()
                .filter(|l| l.contains("├─") || l.contains("└"))
                .count()
        };
        assert!(tree(&settled) >= 5, "{settled}");
        // (The map was drawn last frame: the list starts from nothing.)
        let (first, first_ids, _) = links_frame(&s, &dev, None, 100, 30, at(false, 1000));
        assert_eq!(tree(&first), 0, "the list flashed in:\n{first}");
        assert_eq!(first_ids, ids, "targets wait for the fade");
        let (mid, _, _) = links_frame(&s, &dev, None, 100, 30, at(true, 450));
        let shown = tree(&mid);
        assert!(
            shown > 0 && shown < tree(&settled),
            "not unrolling ({shown}):\n{mid}"
        );
        let lines: Vec<&str> = mid.lines().collect();
        let first_row = lines.iter().position(|l| l.contains("├─")).unwrap();
        assert!(
            lines[first_row].contains("thistledown"),
            "top first:\n{mid}"
        );
        let (done, _, _) = links_frame(&s, &dev, None, 100, 30, at(true, 1000));
        assert_eq!(done, settled);
    }

    /// Near the edge the list stays: at the narrowest width the map fits, a screen
    /// that showed the list keeps it (a probe's figures would flip it back and forth);
    /// with room to spare the map returns.
    #[test]
    fn the_list_stays_until_the_map_has_room_to_spare() {
        let s = LabState::fixture("typical").unwrap();
        let dev = s
            .devices
            .iter()
            .find(|d| d.name == "ironbridge")
            .unwrap()
            .id
            .clone();
        let id = crate::ui::views::TileScroll::id(&dev);
        let was = |list: bool| Motion {
            links: Some(crate::ui::views::LinksShown {
                device: id,
                list,
                t: 1000,
            }),
            ..Motion::default()
        };
        let form = |w: u16, h: u16, list: bool| links_frame(&s, &dev, None, w, h, was(list)).2;
        // (A height where the width decides: the list when narrow, the map when wide.)
        let (edge, h) = [30u16, 34, 38]
            .into_iter()
            .find_map(|h| {
                let w = (80..=240).find(|&w| form(w, h, false) == Some(false))?;
                (form(80, h, false) == Some(true)).then_some((w, h))
            })
            .expect("a width where the map starts to fit");
        assert_eq!(
            form(edge, h, true),
            Some(true),
            "{edge}x{h}: no room to spare"
        );
        assert_eq!(
            form(edge + 4, h, false),
            Some(false),
            "the map holds past its edge"
        );
        assert_eq!(form(edge + 4, h, true), Some(false), "{}x{h}", edge + 4);
    }

    /// LINKS' selection survives the trip through the view model for every device it
    /// shows, a device reached through another too (it used to fall back to the first
    /// link), and the list marks the selected row.
    #[test]
    fn links_select_devices_reached_through_another() {
        let s = LabState::fixture("typical").unwrap();
        let dev = s
            .devices
            .iter()
            .find(|d| d.name == "ironbridge")
            .unwrap()
            .id
            .clone();
        let net = network_of(&s, &dev);
        let direct: Vec<&str> = s
            .edges_of(&dev)
            .map(|e| {
                if e.from == dev {
                    e.to.as_str()
                } else {
                    e.from.as_str()
                }
            })
            .collect();
        let far: Vec<&String> = net
            .iter()
            .filter(|id| !direct.contains(&id.as_str()))
            .collect();
        assert!(
            !far.is_empty(),
            "the fixture reaches a device through another"
        );
        for id in &net {
            assert_eq!(s.link_at(&dev, s.link_index(&dev, id)), Some(id.as_str()));
        }
        for id in far {
            let name = &s.device(id).unwrap().name;
            let (t, _) = links_text(&s, &dev, Some(id), 100, 30);
            let row = t
                .lines()
                .find(|l| l.contains(&format!(" {name} ")) || l.ends_with(name.as_str()))
                .unwrap_or_else(|| panic!("{name} missing:\n{t}"));
            assert!(row.contains('▌'), "{name} not marked:\n{t}");
            let marked = t
                .lines()
                .filter(|l| (l.contains("├") || l.contains("└")) && l.contains('▌'))
                .count();
            assert_eq!(marked, 1, "one row marked:\n{t}");
        }
    }

    fn frame(
        view: &LabView,
        s: &LabState,
        motion: Motion,
        w: u16,
        h: u16,
    ) -> (Buffer, Vec<String>) {
        let caps = LabCaps {
            motion,
            ..LabCaps::default()
        };
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let drawn = super::super::render(view, s, &caps, area, &mut buf);
        (buf, device_targets(&drawn.nav))
    }

    /// A device switch glides its map (the frame part-way differs from the landed
    /// one), lands exactly on the settled frame, and a key mid-glide acts on where
    /// everything lands: the map's device targets are the settled ones all the way.
    #[test]
    fn key_during_glide_acts_on_end_state() {
        let s = LabState::fixture("typical").unwrap();
        let views = [LabView::DeviceFocus(s.viewer.clone()), LabView::Hub];
        let mut glided = 0;
        for view in &views {
            for from in 0..s.devices.len() {
                if s.devices[from].id == s.viewer {
                    continue;
                }
                for (w, h) in [(120, 40), (200, 60)] {
                    let (settled, targets) = frame(view, &s, Motion::default(), w, h);
                    let at = |root_t| Motion {
                        from_root: Some(from as u16),
                        root_t,
                        ..Motion::default()
                    };
                    let (mid, mid_targets) = frame(view, &s, at(400), w, h);
                    assert_eq!(mid_targets, targets, "{view:?} from {from} {w}x{h}");
                    glided += usize::from(mid != settled);
                    let (done, _) = frame(view, &s, at(1000), w, h);
                    assert_eq!(done, settled, "{view:?} from {from} {w}x{h}: lands");
                }
            }
        }
        assert!(glided > 4, "the glide shows part-way ({glided})");
    }

    /// A ping draws a ripple round its device in empty sky only: it moves no target,
    /// covers no label or link (every cell the still map draws stays as it was).
    #[test]
    fn a_ping_ripples_round_its_device_and_covers_nothing() {
        let s = LabState::fixture("typical").unwrap();
        let view = LabView::DeviceFocus(s.viewer.clone());
        let (still, targets) = frame(&view, &s, Motion::default(), 140, 42);
        let dev = s.devices.iter().position(|d| d.id != s.viewer).unwrap() as u16;
        for t in [100, 400, 800] {
            let m = Motion {
                pings: [
                    Some(Ping {
                        dev,
                        t,
                        tone: PingTone::Done,
                    }),
                    None,
                    None,
                    None,
                ],
                ..Motion::default()
            };
            let (f, tg) = frame(&view, &s, m, 140, 42);
            assert_eq!(tg, targets, "t {t}: targets moved");
            let mut added = 0;
            for (a, b) in still.content.iter().zip(&f.content) {
                if a == b {
                    continue;
                }
                assert_eq!(
                    a.symbol(),
                    " ",
                    "t {t}: a ripple drew over {:?}",
                    a.symbol()
                );
                added += 1;
            }
            assert!(added >= 6, "t {t}: no ripple ({added} cells)");
        }
    }

    /// The ambient life: each tick moves something (packets, the halo) while the
    /// map's targets stay put; at rest the frame is the same whatever the time, so a
    /// resting cx draws nothing. Packets ride only links to devices at work.
    #[test]
    fn ambient_ticks_move_the_sky_but_never_the_targets() {
        let s = LabState::fixture("typical").unwrap();
        let tick = |t| Motion {
            ambient: Some(t),
            ..Motion::default()
        };
        for view in [LabView::Hub, LabView::DeviceFocus(s.viewer.clone())] {
            let (still, targets) = frame(&view, &s, Motion::default(), 140, 42);
            let mut seen = vec![still.clone()];
            for t in [1, 2, 3, 5, 8, 13] {
                let (f, tg) = frame(&view, &s, tick(t), 140, 42);
                assert_eq!(tg, targets, "{view:?} tick {t}: targets moved");
                assert!(!seen.contains(&f), "{view:?} tick {t}: nothing moved");
                seen.push(f);
            }
        }
        // A packet: a bright dot on the busy device's link that is not on the still map.
        let mut quiet = s.clone();
        for x in &mut quiet.sessions {
            if x.state == SessionState::Working {
                x.state = SessionState::Idle;
            }
        }
        let busy = s.sessions.iter().any(|x| x.state == SessionState::Working);
        assert!(busy, "the fixture has work in flight");
        // (The map's rows only: the corner satellite also follows work in flight.)
        let diff = |a: &Buffer, b: &Buffer| {
            a.content
                .iter()
                .zip(&b.content)
                .take(140 * 24)
                .filter(|(x, y)| x != y)
                .count()
        };
        // (Idle sessions change the board and the bar too: the packet is what ticking
        // adds to the difference.)
        let gap = |m: Motion| {
            let (with, _) = frame(&LabView::Hub, &s, m, 140, 42);
            let (without, _) = frame(&LabView::Hub, &quiet, m, 140, 42);
            diff(&with, &without)
        };
        let still = gap(Motion::default());
        assert!(
            (1..12).any(|t| gap(tick(t)) > still),
            "no packet on the busy link"
        );
    }
}
