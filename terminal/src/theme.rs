//! Colour roles and how a frame reaches terminals with fewer colours.
//!
//! Colour carries meaning only: violet marks focus, selection and measured
//! levels; green, amber and red are states. Everything else is greyscale.
//! A frame is drawn in 24-bit colour and then adapted once to what the
//! terminal can show: nearest xterm-256 colours, the terminal's own 16 ANSI
//! roles, or no colour at all (`NO_COLOR`), where emphasis falls back to
//! bold and dim.
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier},
};
use std::sync::OnceLock;

#[derive(Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    /// The canvas behind everything.
    pub bg: Color,
    /// Inset wells: the editor and search fields.
    pub well: Color,
    /// Selected rows, key caps and the editor's current line.
    pub raised: Color,
    /// Hairlines of the grid.
    pub line: Color,
    /// Overlay frames and idle focus.
    pub line_hi: Color,
    pub text: Color,
    pub body: Color,
    pub muted: Color,
    pub faint: Color,
    /// Brand violet: focus, selection and measured levels.
    pub accent: Color,
    /// Violet that stays legible as small text on the canvas.
    pub accent_text: Color,
    /// The low end of level gradients.
    pub accent_dim: Color,
    pub green: Color,
    pub amber: Color,
    pub red: Color,
    /// Use the terminal's own colours (its 16 ANSI roles) at any depth.
    pub ansi: bool,
    /// The level gradient in xterm-256 colours, low to high.
    pub ramp256: [u8; 5],
}
const fn rgb(n: u32) -> Color {
    Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}
pub const THEMES: [Theme; 3] = [
    Theme {
        name: "dark",
        bg: rgb(0x09080b),
        well: rgb(0x0f0e13),
        raised: rgb(0x1c1a23),
        line: rgb(0x2e2b37),
        line_hi: rgb(0x48445a),
        text: rgb(0xf4f3f7),
        body: rgb(0xc9c6d2),
        muted: rgb(0x8f8c9a),
        faint: rgb(0x5f5c6a),
        accent: rgb(0x9362f4),
        accent_text: rgb(0xb49cff),
        accent_dim: rgb(0x2b1f4d),
        green: rgb(0x7fd6a4),
        amber: rgb(0xe8c391),
        red: rgb(0xf0707a),
        ansi: false,
        ramp256: [60, 61, 97, 98, 99],
    },
    Theme {
        name: "light",
        bg: rgb(0xf7f6f9),
        well: rgb(0xefedf3),
        raised: rgb(0xe3dfec),
        line: rgb(0xdcd8e3),
        line_hi: rgb(0xb9b3c6),
        text: rgb(0x16141c),
        body: rgb(0x3b3846),
        muted: rgb(0x67637a),
        faint: rgb(0x9792a6),
        accent: rgb(0x7c4ee8),
        accent_text: rgb(0x6236d6),
        accent_dim: rgb(0xd9cdf8),
        green: rgb(0x1d8655),
        amber: rgb(0x9a5f00),
        red: rgb(0xc93245),
        ansi: false,
        ramp256: [189, 183, 147, 141, 99],
    },
    Theme {
        name: "terminal",
        bg: rgb(0x0c0c0f),
        well: rgb(0x0d0d10),
        raised: rgb(0x1f1f25),
        line: rgb(0x2a2a31),
        line_hi: rgb(0x40404a),
        text: rgb(0xe8e8ec),
        body: rgb(0xd0d0d6),
        muted: rgb(0x92929c),
        faint: rgb(0x62626c),
        accent: rgb(0xa070f0),
        accent_text: rgb(0xb88cf6),
        accent_dim: rgb(0x2e2245),
        green: rgb(0x6cc68e),
        amber: rgb(0xd8b06a),
        red: rgb(0xe56b6f),
        ansi: true,
        ramp256: [5, 5, 5, 5, 5],
    },
];

/// How many colours the terminal shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    True,
    Ansi256,
    Ansi16,
    Mono,
}
pub fn depth() -> Depth {
    static DEPTH: OnceLock<Depth> = OnceLock::new();
    *DEPTH.get_or_init(|| detect(&|name| std::env::var(name).ok()))
}
/// `NO_COLOR` wins; `ROVE_COLORS` (truecolor, 256, 16, none) overrides the
/// guess, which reads COLORTERM, TERM and known terminal programs.
pub fn detect(var: &dyn Fn(&str) -> Option<String>) -> Depth {
    if var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return Depth::Mono;
    }
    match var("ROVE_COLORS").unwrap_or_default().to_ascii_lowercase().as_str() {
        "truecolor" | "24bit" => return Depth::True,
        "256" => return Depth::Ansi256,
        "16" => return Depth::Ansi16,
        "none" | "mono" | "0" => return Depth::Mono,
        _ => {}
    }
    let colorterm = var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        return Depth::True;
    }
    let term = var("TERM").unwrap_or_default().to_ascii_lowercase();
    let program = var("TERM_PROGRAM").unwrap_or_default();
    // Terminal.app before macOS 26 shows 256 colours and garbles 24-bit ones.
    if program == "Apple_Terminal" {
        return Depth::Ansi256;
    }
    if ["iTerm.app", "WezTerm", "vscode", "ghostty", "Hyper", "Tabby", "rio", "WarpTerminal"]
        .contains(&program.as_str())
        || var("WT_SESSION").is_some()
        || ["direct", "truecolor", "24bit"].iter().any(|t| term.contains(t))
        || ["xterm-kitty", "xterm-ghostty", "alacritty", "foot", "wezterm", "contour"]
            .iter()
            .any(|t| term.starts_with(t))
    {
        return Depth::True;
    }
    if term.contains("256") {
        return Depth::Ansi256;
    }
    if term == "dumb" {
        return Depth::Mono;
    }
    if term.is_empty() && cfg!(windows) {
        // The Windows console has shown 24-bit colour since 2017.
        return Depth::True;
    }
    Depth::Ansi16
}
/// The theme to start with: the terminal's own colours when it has only 16,
/// light when the terminal reports a light background (COLORFGBG).
pub fn initial() -> usize {
    initial_for(depth(), std::env::var("COLORFGBG").ok().as_deref())
}
pub fn initial_for(depth: Depth, colorfgbg: Option<&str>) -> usize {
    let light = colorfgbg
        .and_then(|v| v.rsplit(';').next())
        .and_then(|bg| bg.trim().parse::<u8>().ok())
        .is_some_and(|bg| bg == 7 || bg == 15);
    if matches!(depth, Depth::Ansi16 | Depth::Mono) {
        2
    } else if light {
        1
    } else {
        0
    }
}
/// Whether photos and the brand mark are drawn at all: not in 16 colours
/// (the blocks would be a smear) and not under NO_COLOR.
pub fn pictures() -> bool {
    matches!(depth(), Depth::True | Depth::Ansi256)
}
/// How a level area is filled: a 24-bit gradient, a ramp of xterm-256
/// violets, or one flat colour with a shaded body.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fill {
    Gradient,
    Ramp([u8; 5]),
    Flat,
}
pub fn fill(t: &Theme) -> Fill {
    match depth() {
        _ if t.ansi => Fill::Flat,
        Depth::True => Fill::Gradient,
        Depth::Ansi256 => Fill::Ramp(t.ramp256),
        _ => Fill::Flat,
    }
}

pub fn mix(a: Color, b: Color, amount: f64) -> Color {
    match (a, b) {
        (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) => {
            let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * amount.clamp(0., 1.)).round() as u8;
            Color::Rgb(m(ar, br), m(ag, bg), m(ab, bb))
        }
        _ => b,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Canvas,
    Raised,
    Text,
    Quiet,
    Line,
    Accent,
    Green,
    Amber,
    Red,
}
impl Theme {
    fn roles(&self) -> [(Color, Role); 15] {
        [
            (self.bg, Role::Canvas),
            (self.well, Role::Canvas),
            (self.raised, Role::Raised),
            (self.line, Role::Line),
            (self.line_hi, Role::Line),
            (self.text, Role::Text),
            (self.body, Role::Text),
            (self.muted, Role::Quiet),
            (self.faint, Role::Quiet),
            (self.accent, Role::Accent),
            (self.accent_text, Role::Accent),
            (self.accent_dim, Role::Accent),
            (self.green, Role::Green),
            (self.amber, Role::Amber),
            (self.red, Role::Red),
        ]
    }
    /// The role a colour belongs to. Theme colours match exactly; blends
    /// and gradients keep the meaning of the colours they were mixed from:
    /// a tinted colour takes the role with the nearest hue, a grey the
    /// neutral role with the nearest lightness.
    fn role(&self, color: Color) -> Option<Role> {
        let Color::Rgb(r, g, b) = color else {
            return None;
        };
        let roles = self.roles();
        if let Some((_, role)) = roles.iter().find(|(c, _)| *c == color) {
            return Some(*role);
        }
        let tinted = chroma((r, g, b)) >= 30;
        roles
            .iter()
            .filter_map(|(c, role)| match c {
                Color::Rgb(x, y, z) if (chroma((*x, *y, *z)) >= 30) == tinted => {
                    let d = if tinted {
                        hue_gap(hue((r, g, b)), hue((*x, *y, *z)))
                    } else {
                        (lightness((r, g, b)) - lightness((*x, *y, *z))).abs()
                    };
                    Some(((d * 1000.) as u32, *role))
                }
                _ => None,
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, role)| role)
    }
}
fn chroma(c: (u8, u8, u8)) -> u8 {
    c.0.max(c.1).max(c.2) - c.0.min(c.1).min(c.2)
}
fn lightness(c: (u8, u8, u8)) -> f64 {
    (0.299 * c.0 as f64 + 0.587 * c.1 as f64 + 0.114 * c.2 as f64) / 255.
}
fn hue(c: (u8, u8, u8)) -> f64 {
    let (r, g, b) = (c.0 as f64, c.1 as f64, c.2 as f64);
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    if d == 0. {
        return 0.;
    }
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.)
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    h * 60.
}
fn hue_gap(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % 360.;
    d.min(360. - d)
}
fn distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).pow(2) as u32;
    // Weighted towards green, as the eye is.
    3 * d(a.0, b.0) + 4 * d(a.1, b.1) + 2 * d(a.2, b.2)
}
/// The nearest xterm-256 colour (the 6x6x6 cube or the grey ramp).
pub fn to_256(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| {
        (0..6)
            .min_by_key(|i| (LEVELS[*i] as i32 - v as i32).abs())
            .unwrap_or(0)
    };
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let cube = (LEVELS[ri], LEVELS[gi], LEVELS[bi]);
    let average = (r as u32 + g as u32 + b as u32) / 3;
    let grey_index = ((average.saturating_sub(8) + 5) / 10).min(23) as u8;
    let grey = 8 + grey_index * 10;
    if distance((r, g, b), (grey, grey, grey)) < distance((r, g, b), cube) {
        Color::Indexed(232 + grey_index)
    } else {
        Color::Indexed(16 + 36 * ri as u8 + 6 * gi as u8 + bi as u8)
    }
}
/// Adapt a finished 24-bit frame to the terminal. Cells inside `keep` are
/// pictures: in 256 colours they take the nearest colour, otherwise they
/// stay as they are (a 16-colour frame never draws pictures).
pub fn adapt(buffer: &mut Buffer, t: &Theme, keep: &[Rect]) {
    adapt_to(buffer, t, depth(), keep)
}
pub fn adapt_to(buffer: &mut Buffer, t: &Theme, depth: Depth, keep: &[Rect]) {
    let mode = match depth {
        Depth::Mono => Depth::Mono,
        _ if t.ansi => Depth::Ansi16,
        other => other,
    };
    if mode == Depth::True {
        return;
    }
    let area = buffer.area;
    for (index, cell) in buffer.content.iter_mut().enumerate() {
        let picture = !keep.is_empty() && {
            let x = area.x + (index % area.width.max(1) as usize) as u16;
            let y = area.y + (index / area.width.max(1) as usize) as u16;
            keep.iter().any(|r| r.contains(Position::new(x, y)))
        };
        if picture {
            if depth == Depth::Ansi256 {
                cell.fg = to_256(cell.fg);
                cell.bg = to_256(cell.bg);
            }
            continue;
        }
        match mode {
            Depth::Ansi256 => {
                cell.fg = to_256(cell.fg);
                cell.bg = to_256(cell.bg);
            }
            Depth::Ansi16 => {
                let bg = t.role(cell.bg);
                let fg = t.role(cell.fg);
                cell.bg = match bg {
                    Some(Role::Accent) => Color::Magenta,
                    Some(Role::Green) => Color::Green,
                    Some(Role::Amber) => Color::Yellow,
                    Some(Role::Red) => Color::Red,
                    Some(_) => Color::Reset,
                    None => cell.bg,
                };
                if bg == Some(Role::Raised) {
                    cell.modifier.insert(Modifier::BOLD);
                }
                let on_colour = matches!(bg, Some(Role::Accent | Role::Green | Role::Amber | Role::Red));
                cell.fg = match fg {
                    _ if on_colour => Color::Reset,
                    Some(Role::Canvas | Role::Text | Role::Raised) => Color::Reset,
                    Some(Role::Quiet) => {
                        cell.modifier.insert(Modifier::DIM);
                        Color::Reset
                    }
                    Some(Role::Line) => Color::DarkGray,
                    Some(Role::Accent) => Color::Magenta,
                    Some(Role::Green) => Color::Green,
                    Some(Role::Amber) => Color::Yellow,
                    Some(Role::Red) => Color::Red,
                    None => cell.fg,
                };
            }
            _ => {
                let bg = t.role(cell.bg);
                let fg = t.role(cell.fg);
                match bg {
                    Some(Role::Raised) => cell.modifier.insert(Modifier::BOLD),
                    Some(Role::Accent | Role::Green | Role::Amber | Role::Red) => {
                        cell.modifier.insert(Modifier::REVERSED | Modifier::BOLD)
                    }
                    _ => {}
                }
                match fg {
                    Some(Role::Quiet | Role::Line) => cell.modifier.insert(Modifier::DIM),
                    Some(Role::Accent | Role::Red) => cell.modifier.insert(Modifier::BOLD),
                    _ => {}
                }
                if matches!(bg, Some(Role::Accent | Role::Green | Role::Amber | Role::Red)) {
                    cell.modifier.remove(Modifier::DIM);
                }
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }
    #[test]
    fn colour_depth_follows_the_terminal_and_no_color_wins() {
        assert_eq!(detect(&env(&[("COLORTERM", "truecolor"), ("TERM", "xterm-256color")])), Depth::True);
        assert_eq!(detect(&env(&[("TERM", "xterm-256color")])), Depth::Ansi256);
        assert_eq!(detect(&env(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "Apple_Terminal")])), Depth::Ansi256);
        assert_eq!(detect(&env(&[("TERM", "xterm-kitty")])), Depth::True);
        assert_eq!(detect(&env(&[("TERM", "xterm")])), Depth::Ansi16);
        assert_eq!(detect(&env(&[("TERM", "linux")])), Depth::Ansi16);
        assert_eq!(detect(&env(&[("COLORTERM", "truecolor"), ("NO_COLOR", "1")])), Depth::Mono);
        assert_eq!(detect(&env(&[("COLORTERM", "truecolor"), ("NO_COLOR", "")])), Depth::True);
        assert_eq!(detect(&env(&[("COLORTERM", "truecolor"), ("ROVE_COLORS", "16")])), Depth::Ansi16);
    }
    #[test]
    fn light_terminals_start_on_paper_and_sixteen_colours_on_the_terminal_theme() {
        assert_eq!(initial_for(Depth::True, None), 0);
        assert_eq!(initial_for(Depth::True, Some("15;0")), 0);
        assert_eq!(initial_for(Depth::True, Some("0;15")), 1);
        assert_eq!(initial_for(Depth::Ansi256, Some("0;default;7")), 1);
        assert_eq!(initial_for(Depth::Ansi16, Some("0;15")), 2);
        assert_eq!(THEMES[initial_for(Depth::Mono, None)].name, "terminal");
    }
    #[test]
    fn nearest_256_colours_keep_the_brand_and_the_greys() {
        assert_eq!(to_256(rgb(0x9362f4)), Color::Indexed(99));
        assert_eq!(to_256(rgb(0x09080b)), Color::Indexed(232));
        assert_eq!(to_256(rgb(0xf4f3f7)), Color::Indexed(255));
        assert_eq!(to_256(Color::Reset), Color::Reset);
    }
    #[test]
    fn sixteen_colours_and_no_color_keep_meaning_without_painting_the_canvas() {
        let t = THEMES[0];
        let mut buffer = Buffer::empty(Rect::new(0, 0, 4, 1));
        buffer[(0, 0)].set_fg(t.muted).set_bg(t.bg);
        buffer[(1, 0)].set_fg(t.red).set_bg(t.bg);
        buffer[(2, 0)].set_fg(t.text).set_bg(t.raised);
        buffer[(3, 0)].set_fg(mix(t.bg, t.accent, 0.6)).set_bg(t.bg);
        let mut ansi = buffer.clone();
        adapt_to(&mut ansi, &t, Depth::Ansi16, &[]);
        assert_eq!(ansi[(0, 0)].fg, Color::Reset);
        assert!(ansi[(0, 0)].modifier.contains(Modifier::DIM));
        assert_eq!(ansi[(1, 0)].fg, Color::Red);
        assert_eq!(ansi[(1, 0)].bg, Color::Reset);
        assert!(ansi[(2, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(ansi[(3, 0)].fg, Color::Magenta);
        let mut mono = buffer;
        adapt_to(&mut mono, &t, Depth::Mono, &[]);
        assert!(mono.content.iter().all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
        assert!(mono[(1, 0)].modifier.contains(Modifier::BOLD));
    }
}
