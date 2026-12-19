//! Terminal capabilities a concept renders for, plus the spec's semantic tokens
//! (docs/design/ui-revamp.md section 4) resolved per color level and theme.
use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorLevel {
    Truecolor,
    C256,
    C16,
    /// NO_COLOR: attributes only.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

/// Which region holds keyboard focus. Concepts may ignore panes they do not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Graph,
    Sessions,
    Files,
    Dialog,
    Custom(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LabCaps {
    pub color: ColorLevel,
    pub unicode: bool,
    pub theme: Theme,
    /// None: the concept picks its natural focus for the view.
    pub focus: Option<Pane>,
    /// Cursor index within the focused pane's list (concept-defined meaning).
    pub selected: usize,
    /// Pointer cell, for hover affordances. Hover must never change state.
    pub hover: Option<(u16, u16)>,
    /// Animation frame counter (spinners, pulses); captures use 0 unless CX_LAB_FRAME is set.
    pub frame: u32,
    /// Key chips as rounded pills (powerline caps the terminal draws; see ui::caps).
    pub pills: bool,
    /// The hub map's transition in progress (`ui::motion`); settled by default.
    pub motion: Motion,
    /// `⌫` asked to stop the selected session: its tile (or peek) shows the question.
    pub stop: bool,
    /// Where a device's SESSIONS stood scrolled on the last frame (the view returns the
    /// next in `Drawn::scroll`).
    pub scroll: TileScroll,
    /// Bare Shift is held (kitty keyboard protocol): launch keys show the resume look.
    pub shift: bool,
}

/// SESSIONS scrolled by lines, as a chat scrolls: the view brings the selected tile into
/// sight only after a key or a new selection (so the wheel scrolls freely, and another
/// panel taking the focus leaves the tiles where they were), and glides toward the
/// place it wants a few lines a frame. Ids are hashed (the caps stay `Copy`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileScroll {
    /// The device whose tiles these lines are (hashed id; 0: none yet).
    pub device: u64,
    /// The line drawn at the top, and the line it glides toward.
    pub shown: u16,
    pub target: u16,
    /// The tile kept in sight last (hashed session id; 0 after a key), and the tile
    /// stride then: a new selection, a key or a new layout brings it into sight again.
    pub seen: u64,
    pub stride: u16,
    /// Wheel lines not yet applied (down positive).
    pub wheel: i16,
    /// Glide (false: jump, with reduced motion).
    pub glide: bool,
    /// The window's height when last laid out: a panel opening or closing under the
    /// tiles keeps the tile row at the window's foot in sight.
    pub view: u16,
}

impl TileScroll {
    /// A stable hash of an id (never 0).
    pub fn id(s: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        h.finish().max(1)
    }
    /// Still gliding toward its place.
    pub fn moving(&self) -> bool {
        self.shown != self.target
    }
}

/// A map transition the view draws part-way: the highlight gliding from the previous
/// selection, clusters blooming and folding, nodes fading. The app's clock sets it
/// only while something changes; the state itself is always final (input never waits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Motion {
    /// The selection the highlight leaves (index into `LabState::devices`).
    pub from: Option<u16>,
    /// Progress in thousandths, already eased (1000 or no `from`: settled).
    pub t: u16,
    /// The device whose map was on screen before this one (index into
    /// `LabState::devices`): switching devices glides the map from its root to the new.
    pub from_root: Option<u16>,
    /// That glide's progress in thousandths (1000 or no `from_root`: settled).
    pub root_t: u16,
    /// The ambient clock: ticks of [`AMBIENT_TICK`] while the map's quiet life plays
    /// (packets on busy links, the halo's pulse, the corner satellite); None when it rests (reduced motion, or no key for a while):
    /// the scene then draws still, as one frame of it.
    pub ambient: Option<u32>,
    /// Ripples leaving devices where something just happened (a session asks for
    /// you, finishes its work; the device comes back or drops). Event-driven: a quiet
    /// fleet draws none.
    pub pings: [Option<Ping>; 4],
    /// A device's LINKS as the last frame drew it, with how far it has come in
    /// (thousandths, 1000 settled): a frame drawing the other form (the map where the
    /// list was, or the list where the map was) brings it in from nothing. None: no
    /// LINKS drawn last frame, or reduced motion.
    pub links: Option<LinksShown>,
    /// A popup rising into place (thousandths), None once settled.
    pub pop: Option<u16>,
}

/// LINKS' form on a device's screen: the device (`TileScroll::id`), and whether it
/// is the list (else the map).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinksShown {
    pub device: u64,
    pub list: bool,
    pub t: u16,
}

/// One ripple: the device (index into `LabState::devices`), its progress in
/// thousandths and what happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ping {
    pub dev: u16,
    pub t: u16,
    pub tone: PingTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PingTone {
    /// A session started waiting on you.
    Calls,
    /// A session finished its work.
    Done,
    /// The device answers again.
    Back,
    /// The device stopped answering.
    Lost,
}

/// One step of the ambient clock (8 frames a second: a few cells change per step,
/// and ratatui sends only those).
pub const AMBIENT_TICK: std::time::Duration = std::time::Duration::from_millis(125);

impl Motion {
    /// The ambient phase (0 at rest).
    pub fn phase(&self) -> u32 {
        self.ambient.unwrap_or(0)
    }
    /// Whether the ambient life plays.
    pub fn alive(&self) -> bool {
        self.ambient.is_some()
    }
}

impl Motion {
    /// Progress 0..=1 (1 when nothing moves).
    pub fn at(&self) -> f32 {
        if self.from.is_none() {
            1.0
        } else {
            f32::from(self.t.min(1000)) / 1000.0
        }
    }
    pub fn moving(&self) -> bool {
        self.from.is_some() && self.t < 1000
    }
    /// The root glide's progress 0..=1 (1 when nothing moves).
    pub fn root_at(&self) -> f32 {
        if self.from_root.is_none() {
            1.0
        } else {
            f32::from(self.root_t.min(1000)) / 1000.0
        }
    }
    pub fn root_moving(&self) -> bool {
        self.from_root.is_some() && self.root_t < 1000
    }
}

impl Default for LabCaps {
    fn default() -> Self {
        Self {
            color: ColorLevel::Truecolor,
            unicode: true,
            theme: Theme::Dark,
            focus: None,
            selected: 0,
            hover: None,
            frame: 0,
            pills: false,
            motion: Motion::default(),
            stop: false,
            scroll: TileScroll::default(),
            shift: false,
        }
    }
}

/// Semantic tokens. `Id(n)` is the per-device identity hue (0..5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Fg,
    Muted,
    Faint,
    Accent,
    Ok,
    Warn,
    Err,
    Info,
    Mesh,
    /// The third mesh's hue (a group colour, never a device's).
    Amber,
    Lan,
    Claude,
    Codex,
    /// Antigravity: the nebula's rose.
    Agy,
    /// opencode: the nebula's moss.
    Opencode,
    Shell,
    /// A pinned session (`P`): its mark, its tile's header band and Ctrl+P's Pinned
    /// header. A violet no provider, state or device letter uses.
    Pin,
    Id(u8),
}

type Rgb = (u8, u8, u8);
/// (dark rgb, light rgb, 256 dark, 256 light, 16-color)
type Row = (Rgb, Rgb, u8, u8, Option<Color>);

fn row(t: Tok) -> Option<Row> {
    use crate::ui::theme::{spec, Tok as T};
    // The tokens the rest of the UI draws too come from its table (`theme::spec`), so a
    // state has one colour everywhere.
    let shared = |t: T| {
        let r = spec(t);
        Some((r.dark, r.light, r.x256.0, r.x256.1, r.ansi))
    };
    match t {
        Tok::Fg => None,
        Tok::Muted => shared(T::Muted),
        Tok::Faint => shared(T::Faint),
        Tok::Accent => shared(T::Accent),
        Tok::Ok => shared(T::Ok),
        Tok::Warn => shared(T::Warn),
        Tok::Err => shared(T::Err),
        Tok::Info => shared(T::Info),
        Tok::Id(n) => shared(T::Id(n)),
        Tok::Mesh => Some((
            (0xc4, 0x9c, 0xf0),
            (0x70, 0x48, 0xc0),
            177,
            97,
            Some(Color::Magenta),
        )),
        Tok::Amber => Some((
            (0xd3, 0xa0, 0x62),
            (0x81, 0x4d, 0x00),
            179,
            130,
            Some(Color::Yellow),
        )),
        Tok::Lan => Some((
            (0x7f, 0xc9, 0xb4),
            (0x0f, 0x7a, 0x62),
            79,
            29,
            Some(Color::Cyan),
        )),
        Tok::Claude => Some((
            (0xe0, 0xa3, 0x7a),
            (0xa4, 0x53, 0x2a),
            173,
            130,
            Some(Color::Yellow),
        )),
        Tok::Codex => Some((
            (0x9e, 0xc5, 0xf8),
            (0x26, 0x59, 0xa8),
            111,
            25,
            Some(Color::Blue),
        )),
        Tok::Agy => Some((
            (0xd6, 0x92, 0xbf),
            (0x82, 0x3f, 0x6e),
            175,
            125,
            Some(Color::LightMagenta),
        )),
        Tok::Opencode => Some((
            (0xa3, 0xb4, 0x6b),
            (0x53, 0x63, 0x04),
            143,
            64,
            Some(Color::Green),
        )),
        Tok::Shell => Some(((0xaa, 0xb2, 0xbf), (0x4b, 0x55, 0x63), 249, 240, None)),
        // 6.5:1 on #282c34, 5.9:1 on #f0f0f0; bold magenta in 16 colours.
        Tok::Pin => Some((
            (0xb8, 0xa4, 0xff),
            (0x5b, 0x45, 0xc9),
            147,
            62,
            Some(Color::LightMagenta),
        )),
    }
}

impl LabCaps {
    /// The color a token resolves to at this level, or None for the terminal default.
    pub fn color(&self, t: Tok) -> Option<Color> {
        let (dark, light, d256, l256, c16) = row(t)?;
        let dark_theme = self.theme == Theme::Dark;
        match self.color {
            ColorLevel::Truecolor => {
                let (r, g, b) = if dark_theme { dark } else { light };
                Some(Color::Rgb(r, g, b))
            }
            ColorLevel::C256 => Some(Color::Indexed(if dark_theme { d256 } else { l256 })),
            ColorLevel::C16 => c16,
            ColorLevel::None => None,
        }
    }

    /// A ready style for a token (foreground), with the spec's NO_COLOR / 16-color attribute substitutes applied.
    pub fn tok(&self, t: Tok) -> Style {
        let c = self.color(t);
        let mut s = Style::default();
        if let Some(c) = c {
            s = s.fg(c);
        }
        if self.color == ColorLevel::None {
            s = match t {
                Tok::Muted | Tok::Faint => s.add_modifier(Modifier::DIM),
                Tok::Accent | Tok::Err => s.add_modifier(Modifier::BOLD),
                _ => s,
            };
        } else if self.color == ColorLevel::C16 && matches!(t, Tok::Faint) {
            s = s.add_modifier(Modifier::DIM);
        }
        s
    }

    /// Unicode glyph or its ASCII stand-in.
    pub fn glyph(&self, unicode: &'static str, ascii: &'static str) -> &'static str {
        if self.unicode {
            unicode
        } else {
            ascii
        }
    }

    pub fn has_color(&self) -> bool {
        self.color != ColorLevel::None
    }

    /// Parse a variant label such as `dark-truecolor`, `light-256`, `dark-16`, `nocolor`,
    /// `ascii` (dark, no color, no unicode) or `ascii-16`.
    #[cfg(test)]
    pub fn from_variant(label: &str) -> Option<Self> {
        let mut caps = Self::default();
        let mut color_set = false;
        let mut ascii = false;
        for part in label.split('-') {
            match part {
                "dark" => caps.theme = Theme::Dark,
                "light" => caps.theme = Theme::Light,
                "truecolor" | "24bit" | "tc" => {
                    caps.color = ColorLevel::Truecolor;
                    color_set = true
                }
                "256" => {
                    caps.color = ColorLevel::C256;
                    color_set = true
                }
                "16" => {
                    caps.color = ColorLevel::C16;
                    color_set = true
                }
                "nocolor" | "mono" => {
                    caps.color = ColorLevel::None;
                    color_set = true
                }
                "ascii" => ascii = true,
                "pills" => caps.pills = true,
                "unicode" => caps.unicode = true,
                _ => return None,
            }
        }
        if ascii {
            caps.unicode = false;
            if !color_set {
                caps.color = ColorLevel::None;
            }
        }
        Some(caps)
    }
}

/// Standard xterm 16-color values used to quantize (the PNG renderer shows a nicer palette).
pub const XTERM16: [Rgb; 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

pub fn index_rgb(i: u8) -> Rgb {
    match i {
        0..=15 => XTERM16[usize::from(i)],
        16..=231 => {
            let i = i - 16;
            let lv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (lv(i / 36), lv((i / 6) % 6), lv(i % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    }
}

fn dist(a: Rgb, b: Rgb) -> u32 {
    let d = |x: u8, y: u8| (i32::from(x) - i32::from(y)).pow(2) as u32;
    // Weighted for perceived luminance.
    2 * d(a.0, b.0) + 4 * d(a.1, b.1) + 3 * d(a.2, b.2)
}

pub fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    (16..=255u8)
        .min_by_key(|&i| dist(index_rgb(i), (r, g, b)))
        .unwrap_or(16)
}

pub fn rgb_to_16(r: u8, g: u8, b: u8) -> u8 {
    (0..16u8)
        .min_by_key(|&i| dist(XTERM16[usize::from(i)], (r, g, b)))
        .unwrap_or(7)
}

pub fn named_index(c: Color) -> Option<u8> {
    Some(match c {
        Color::Black => 0,
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::Gray => 7,
        Color::DarkGray => 8,
        Color::LightRed => 9,
        Color::LightGreen => 10,
        Color::LightYellow => 11,
        Color::LightBlue => 12,
        Color::LightMagenta => 13,
        Color::LightCyan => 14,
        Color::White => 15,
        Color::Indexed(i) => i,
        _ => return None,
    })
}

pub fn indexed_16(i: u8) -> Color {
    [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ][usize::from(i % 16)]
}

/// What a terminal at `level` can show of `c`; also counts colors the concept leaked above it.
#[cfg(test)]
pub fn degrade(c: Color, level: ColorLevel, leaked: &mut u32) -> Color {
    match (level, c) {
        (_, Color::Reset) => Color::Reset,
        (ColorLevel::Truecolor, c) => c,
        (ColorLevel::None, _) => {
            *leaked += 1;
            Color::Reset
        }
        (ColorLevel::C256, Color::Rgb(r, g, b)) => {
            *leaked += 1;
            Color::Indexed(rgb_to_256(r, g, b))
        }
        (ColorLevel::C256, c) => c,
        (ColorLevel::C16, Color::Rgb(r, g, b)) => {
            *leaked += 1;
            indexed_16(rgb_to_16(r, g, b))
        }
        (ColorLevel::C16, Color::Indexed(i)) if i >= 16 => {
            *leaked += 1;
            let (r, g, b) = index_rgb(i);
            indexed_16(rgb_to_16(r, g, b))
        }
        (ColorLevel::C16, c) => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_parse() {
        let a = LabCaps::from_variant("ascii").unwrap();
        assert!(!a.unicode && a.color == ColorLevel::None);
        let b = LabCaps::from_variant("light-16").unwrap();
        assert!(b.unicode && b.color == ColorLevel::C16 && b.theme == Theme::Light);
        assert!(LabCaps::from_variant("ascii-16").unwrap().color == ColorLevel::C16);
        assert!(LabCaps::from_variant("bogus").is_none());
    }

    /// Every agent has its own tone in each theme (truecolor and 256) and a 16-colour
    /// one; without colour (ASCII) they are plain text: foreground only, never a cell
    /// background (transparent terminals).
    /// Violet is the pin's alone: no device letter hue and no launch look sits near it,
    /// so a pinned title never reads as a device or a mode (0.8.16 palette).
    #[test]
    fn the_pin_hue_is_its_own() {
        fn hue((r, g, b): Rgb) -> f32 {
            let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let d = (max - min).max(1.0);
            let h = if max == r {
                (g - b) / d
            } else if max == g {
                2.0 + (b - r) / d
            } else {
                4.0 + (r - g) / d
            };
            (h * 60.0).rem_euclid(360.0)
        }
        let pin = hue(row(Tok::Pin).unwrap().0);
        let near = |t: Tok| {
            let h = hue(row(t).unwrap().0);
            let gap = (h - pin).abs();
            gap.min(360.0 - gap) < 30.0
        };
        for i in 0..crate::ui::theme::SWATCHES {
            assert!(!near(Tok::Id(i)), "device hue {i} reads as the pin");
        }
        for t in [
            Tok::Claude,
            Tok::Codex,
            Tok::Agy,
            Tok::Opencode,
            Tok::Accent,
        ] {
            assert!(!near(t), "{t:?} reads as the pin");
        }
    }
    #[test]
    fn every_agent_has_its_own_tone_at_every_level() {
        let toks = [Tok::Claude, Tok::Codex, Tok::Agy, Tok::Opencode, Tok::Shell];
        for color in [ColorLevel::Truecolor, ColorLevel::C256] {
            for theme in [Theme::Dark, Theme::Light] {
                let c = LabCaps {
                    color,
                    theme,
                    ..Default::default()
                };
                let mut seen: Vec<Color> = toks.iter().filter_map(|t| c.color(*t)).collect();
                assert_eq!(seen.len(), toks.len());
                seen.dedup();
                seen.sort_by_key(|c| format!("{c:?}"));
                seen.dedup();
                assert_eq!(seen.len(), toks.len(), "{color:?} {theme:?}");
                for t in toks {
                    assert_eq!(c.tok(t).bg, None);
                }
            }
        }
        let c16 = LabCaps::from_variant("dark-16").unwrap();
        assert!(c16.color(Tok::Agy).is_some() && c16.color(Tok::Opencode).is_some());
        assert_ne!(c16.color(Tok::Agy), c16.color(Tok::Opencode));
        let ascii = LabCaps::from_variant("ascii").unwrap();
        assert_eq!(ascii.color(Tok::Agy), None);
        assert_eq!(ascii.tok(Tok::Opencode), Style::default());
        use crate::ui::views::{mission::provider_tok, Provider};
        assert_eq!(provider_tok(Provider::of("agy")), Tok::Agy);
        assert_eq!(provider_tok(Provider::of("opencode")), Tok::Opencode);
        assert_eq!(Provider::of("agy").id(), "agy");
        assert_eq!(Provider::of("opencode").id(), "opencode");
    }

    #[test]
    fn quantizers_hit_exact_palette_entries() {
        assert_eq!(rgb_to_256(0, 0, 0), 16);
        assert_eq!(rgb_to_256(255, 255, 255), 231);
        assert_eq!(rgb_to_16(250, 10, 10), 9);
        let mut n = 0;
        assert_eq!(
            degrade(Color::Rgb(0, 200, 200), ColorLevel::C16, &mut n),
            Color::Cyan
        );
        assert_eq!(n, 1);
    }
}
