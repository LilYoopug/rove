//! Colour roles and how a frame reaches terminals with fewer colours.
//!
//! Colour carries meaning only: violet marks focus, selection and measured
//! levels; green, amber and red are states. Everything else is greyscale.
//! Widgets draw in 24-bit colour with the roles below; one pass at the end
//! of each frame (`adapt`) turns the frame into what the terminal shows:
//! each role's xterm-256 colour, the terminal's own 16 ANSI colours, or no
//! colour at all (`NO_COLOR`), where bold, dim and reverse carry emphasis.
//! Nothing here reads from the terminal: a probe could swallow the first
//! keys someone types.
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier},
};

#[derive(Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    /// The canvas behind everything.
    pub bg: Color,
    /// Inset wells: the editor and search fields.
    pub well: Color,
    /// Key caps, the editor's current line and cards.
    pub raised: Color,
    /// Selected list and palette rows.
    pub select: Color,
    /// Hairlines of the grid.
    pub line: Color,
    /// Picture frames, scrollbar thumbs and outlined buttons.
    pub line_hi: Color,
    pub text: Color,
    pub body: Color,
    pub muted: Color,
    pub faint: Color,
    /// Brand violet: focus, selection and measured levels.
    pub accent: Color,
    /// Violet that stays legible as small text on the canvas.
    pub accent_text: Color,
    /// The low end of the chart's gradient.
    pub accent_dim: Color,
    pub green: Color,
    pub amber: Color,
    pub red: Color,
    /// Strings in Luau code.
    pub string: Color,
    /// The drop shadow under cards.
    pub shadow: Color,
    /// The chart body: `mix(accent_dim, accent, base + rise * level)`.
    pub chart: (f64, f64),
    /// The xterm-256 colour of each role, in `Role` order.
    pub x256: [u8; ROLES],
    /// The chart body in xterm-256 colours (its top edge is the accent's).
    pub chart256: u8,
    /// Use the terminal's own colours (its 16 ANSI roles) at any depth and
    /// never paint the background.
    pub ansi: bool,
}
const fn rgb(n: u32) -> Color {
    Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}
pub const DARK: usize = 0;
pub const LIGHT: usize = 1;
pub const TERMINAL: usize = 2;
pub const THEMES: [Theme; 3] = [
    Theme {
        name: "dark",
        bg: rgb(0x09080b),
        well: rgb(0x0f0e13),
        raised: rgb(0x1c1a23),
        select: rgb(0x211a33),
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
        string: rgb(0xa3d7b0),
        shadow: rgb(0x050407),
        chart: (0.25, 0.55),
        // canvas well raised select line line_hi text body muted faint
        // accent accent_text accent_dim green amber red string shadow
        x256: [232, 233, 234, 235, 236, 238, 255, 251, 245, 59, 99, 141, 60, 115, 180, 203, 151, 232],
        chart256: 60,
        ansi: false,
    },
    Theme {
        name: "light",
        bg: rgb(0xf7f6f9),
        well: rgb(0xefedf3),
        raised: rgb(0xe3dfec),
        select: rgb(0xe9e1fb),
        line: rgb(0xdcd8e3),
        line_hi: rgb(0xb9b3c6),
        text: rgb(0x16141c),
        body: rgb(0x3b3846),
        muted: rgb(0x67637a),
        faint: rgb(0x8a8599),
        accent: rgb(0x7c4ee8),
        accent_text: rgb(0x6236d6),
        accent_dim: rgb(0xd9cdf8),
        green: rgb(0x177a4c),
        amber: rgb(0x9a5f00),
        red: rgb(0xc93245),
        string: rgb(0x1f6f49),
        shadow: rgb(0xdcdae2),
        chart: (0.15, 0.45),
        x256: [231, 255, 254, 189, 253, 249, 233, 237, 242, 246, 98, 56, 189, 29, 94, 160, 29, 253],
        chart256: 189,
        ansi: false,
    },
    Theme {
        // Role keys only: every colour here becomes the terminal's own.
        name: "terminal",
        bg: rgb(0x0c0c0f),
        well: rgb(0x0d0d10),
        raised: rgb(0x1f1f25),
        select: rgb(0x24202e),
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
        string: rgb(0x8fcf9f),
        shadow: rgb(0x060608),
        chart: (0.25, 0.55),
        x256: [232, 233, 234, 235, 236, 238, 255, 251, 245, 59, 99, 141, 60, 115, 180, 203, 151, 232],
        chart256: 60,
        ansi: true,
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
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}
/// The colour depth in use, read from the environment once.
#[cfg(not(test))]
pub fn depth() -> Depth {
    static DEPTH: std::sync::OnceLock<Depth> = std::sync::OnceLock::new();
    *DEPTH.get_or_init(|| detect(&env))
}
/// The basic glyph set (TERM=linux, ROVE_GLYPHS=basic): console fonts have
/// no rounded corners, braille or eighth blocks.
#[cfg(not(test))]
pub fn basic_glyphs() -> bool {
    static BASIC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *BASIC.get_or_init(|| basic_from(&env))
}
#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<(Depth, bool)> = const { std::cell::Cell::new((Depth::True, false)) };
}
/// Tests draw in 24-bit colour with full glyphs unless they choose otherwise.
#[cfg(test)]
pub fn depth() -> Depth {
    FORCED.with(|f| f.get().0)
}
#[cfg(test)]
pub fn basic_glyphs() -> bool {
    FORCED.with(|f| f.get().1)
}
/// Draw this thread's frames as a terminal with `depth` colours (and the
/// basic glyph set) would show them.
#[cfg(test)]
pub fn force(depth: Depth, basic: bool) {
    FORCED.with(|f| f.set((depth, basic)));
}

/// Colour depth from the environment, first match wins: NO_COLOR, then
/// ROVE_COLOR (truecolor, 256, 16, none), then what TERM, COLORTERM, a
/// multiplexer or a known terminal program say. Without a sign of a limited
/// terminal, 24-bit colour, as Rove always sent.
pub fn detect(var: &dyn Fn(&str) -> Option<String>) -> Depth {
    let get = |name: &str| var(name).filter(|v| !v.is_empty());
    if get("NO_COLOR").is_some() {
        return Depth::Mono;
    }
    if let Some(choice) = get("ROVE_COLOR") {
        match choice.trim().to_ascii_lowercase().as_str() {
            "truecolor" | "24bit" => return Depth::True,
            "256" => return Depth::Ansi256,
            "16" => return Depth::Ansi16,
            "none" | "off" => return Depth::Mono,
            _ => {}
        }
    }
    let term = get("TERM").unwrap_or_default().to_ascii_lowercase();
    if term == "dumb" {
        return Depth::Mono;
    }
    let colorterm = get("COLORTERM").unwrap_or_default().to_ascii_lowercase();
    if colorterm == "truecolor" || colorterm == "24bit" {
        return Depth::True;
    }
    // A multiplexer converts colours itself for an outer terminal with fewer.
    if get("TMUX").is_some() || get("ZELLIJ").is_some() {
        return Depth::True;
    }
    let program = get("TERM_PROGRAM").unwrap_or_default();
    // Terminal.app before macOS 26 shows 256 colours and garbles 24-bit ones.
    if program == "Apple_Terminal" {
        return Depth::Ansi256;
    }
    if ["iTerm.app", "WezTerm", "vscode", "ghostty", "Hyper", "Tabby", "rio", "WarpTerminal"].contains(&program.as_str())
        || get("WT_SESSION").is_some()
        || ["direct", "truecolor", "24bit"].iter().any(|t| term.contains(t))
        || ["xterm-kitty", "xterm-ghostty", "alacritty", "foot", "wezterm", "contour"].iter().any(|t| term.starts_with(t))
    {
        return Depth::True;
    }
    if term.starts_with("screen") || term.contains("rxvt") {
        return if term.contains("256") { Depth::Ansi256 } else { Depth::Ansi16 };
    }
    if ["linux", "xterm", "xterm-color", "xterm-16color", "vt100", "vt102", "vt220", "ansi", "cygwin", "cons25"].contains(&term.as_str())
        || term.ends_with("-16color")
        || term.ends_with("-8color")
    {
        return Depth::Ansi16;
    }
    // Windows with an empty TERM is the Windows console, which has shown
    // 24-bit colour since 2017; anything else gets what Rove always sent.
    Depth::True
}
pub fn basic_from(var: &dyn Fn(&str) -> Option<String>) -> bool {
    var("ROVE_GLYPHS").is_some_and(|v| v.trim().eq_ignore_ascii_case("basic"))
        || var("TERM").is_some_and(|t| t == "linux")
}
/// The theme to start with, first match wins: ROVE_THEME (dark, light or
/// terminal); the terminal's own colours when it has 16 or none; light when
/// COLORFGBG reports a light background; else dark.
pub fn initial() -> usize {
    initial_from(depth(), &env)
}
pub fn initial_from(depth: Depth, var: &dyn Fn(&str) -> Option<String>) -> usize {
    if let Some(name) = var("ROVE_THEME") {
        if let Some(i) = THEMES.iter().position(|t| t.name.eq_ignore_ascii_case(name.trim())) {
            return i;
        }
    }
    if matches!(depth, Depth::Ansi16 | Depth::Mono) {
        return TERMINAL;
    }
    // "fg;bg" or "fg;default;bg": a light background is colour 7 or 9..15.
    let light = var("COLORFGBG")
        .and_then(|v| v.rsplit(';').next().and_then(|bg| bg.trim().parse::<u8>().ok()))
        .is_some_and(|bg| bg == 7 || (9..=15).contains(&bg));
    if light {
        LIGHT
    } else {
        DARK
    }
}
/// Whether this terminal can show pictures at all (256 colours or more).
/// With `--images auto`, fewer colours turn pictures off.
pub fn pictures() -> bool {
    matches!(depth(), Depth::True | Depth::Ansi256)
}
/// True when the frame is shown in 16 colours or none: nothing paints the
/// background, and bold, dim and reverse carry what colour would.
pub fn plain(t: &Theme) -> bool {
    t.ansi || matches!(depth(), Depth::Ansi16 | Depth::Mono)
}
/// True under NO_COLOR.
pub fn mono() -> bool {
    depth() == Depth::Mono
}
/// How the chart's area is coloured: a 24-bit gradient; two xterm-256
/// colours (a bright top edge over a quiet body); or, with 16 colours or
/// none, an accent edge over a shaded body.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fill {
    Gradient,
    TwoTone { top: u8, body: u8 },
    Flat,
}
pub fn fill(t: &Theme) -> Fill {
    if plain(t) {
        return Fill::Flat;
    }
    match depth() {
        Depth::True => Fill::Gradient,
        _ => Fill::TwoTone { top: t.x256[Role::Accent as usize], body: t.chart256 },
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

pub const ROLES: usize = 18;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Canvas,
    Well,
    Raised,
    Select,
    Line,
    LineHi,
    Text,
    Body,
    Muted,
    Faint,
    Accent,
    AccentText,
    AccentDim,
    Green,
    Amber,
    Red,
    String,
    Shadow,
}
impl Theme {
    pub fn roles(&self) -> [(Color, Role); ROLES] {
        use Role::*;
        [
            (self.bg, Canvas),
            (self.well, Well),
            (self.raised, Raised),
            (self.select, Select),
            (self.line, Line),
            (self.line_hi, LineHi),
            (self.text, Text),
            (self.body, Body),
            (self.muted, Muted),
            (self.faint, Faint),
            (self.accent, Accent),
            (self.accent_text, AccentText),
            (self.accent_dim, AccentDim),
            (self.green, Green),
            (self.amber, Amber),
            (self.red, Red),
            (self.string, String),
            (self.shadow, Shadow),
        ]
    }
    /// The role a colour belongs to. Theme colours match exactly; blends
    /// keep the meaning of the colours they were mixed from: a tinted
    /// colour takes the role with the nearest hue, a grey the neutral role
    /// with the nearest lightness.
    pub fn role(&self, color: Color) -> Option<Role> {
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
            .filter(|(_, role)| !matches!(role, Role::Shadow | Role::Select))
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
    /// A colour as the theme's xterm-256 palette shows it: a role's own
    /// index, else the nearest colour.
    pub fn to_256(self, color: Color) -> Color {
        match self.roles().iter().find(|(c, _)| *c == color) {
            Some((_, role)) => Color::Indexed(self.x256[*role as usize]),
            None => indexed(color),
        }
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
/// The nearest xterm-256 colour (the 6x6x6 cube or the grey ramp; the first
/// 16 follow the terminal's own palette, so they are never chosen), by
/// Oklab distance with hue weighted, so a brand violet never turns blue to
/// be a little closer in lightness.
pub fn indexed(c: Color) -> Color {
    let Color::Rgb(r, g, b) = c else {
        return c;
    };
    // Pictures repeat their colours from frame to frame: remember answers.
    thread_local! {
        static SEEN: std::cell::RefCell<std::collections::HashMap<(u8, u8, u8), u8>> = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(n) = SEEN.with(|s| s.borrow().get(&(r, g, b)).copied()) {
        return Color::Indexed(n);
    }
    let n = nearest_256(r, g, b);
    SEEN.with(|s| {
        let mut seen = s.borrow_mut();
        if seen.len() >= 8192 {
            seen.clear();
        }
        seen.insert((r, g, b), n);
    });
    Color::Indexed(n)
}
fn nearest_256(r: u8, g: u8, b: u8) -> u8 {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| -> [usize; 2] {
        let i = STEPS.iter().rposition(|s| *s <= v).unwrap_or(0);
        [i, (i + 1).min(5)]
    };
    let target = oklab(r, g, b);
    let mut best = (f64::MAX, 16u8);
    for ri in near(r) {
        for gi in near(g) {
            for bi in near(b) {
                let d = distance(target, oklab(STEPS[ri], STEPS[gi], STEPS[bi]));
                if d < best.0 {
                    best = (d, (16 + 36 * ri + 6 * gi + bi) as u8);
                }
            }
        }
    }
    let grey = ((r as f64 + g as f64 + b as f64) / 3. - 8.) / 10.;
    for i in [grey.floor(), grey.ceil()] {
        let i = i.clamp(0., 23.) as u8;
        let v = 8 + 10 * i;
        let d = distance(target, oklab(v, v, v));
        if d < best.0 {
            best = (d, 232 + i);
        }
    }
    best.1
}
/// The colour an xterm-256 index stands for (16 and up).
#[cfg(test)]
pub fn xterm(index: u8) -> (u8, u8, u8) {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        16..=231 => {
            let i = index - 16;
            (STEPS[(i / 36) as usize], STEPS[(i / 6 % 6) as usize], STEPS[(i % 6) as usize])
        }
        232..=255 => {
            let v = 8 + 10 * (index - 232);
            (v, v, v)
        }
        _ => (0, 0, 0),
    }
}
fn oklab(r: u8, g: u8, b: u8) -> [f64; 3] {
    let lin = |v: u8| {
        let v = v as f64 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin(r), lin(g), lin(b));
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let chroma = |c: [f64; 3]| c[1].hypot(c[2]);
    let dc = chroma(a) - chroma(b);
    let dab = (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2);
    let dh = (dab - dc * dc).max(0.);
    (a[0] - b[0]).powi(2) + dc * dc + 3. * dh
}

/// Adapt a finished 24-bit frame to the terminal. Cells inside `keep` are
/// pictures: in 256 colours they take the nearest colour, otherwise they
/// stay as they are (with `--images auto`, fewer colours draw none).
pub fn adapt(buffer: &mut Buffer, t: &Theme, keep: &[Rect]) {
    adapt_to(buffer, t, depth(), keep);
    if basic_glyphs() {
        basic(buffer, keep);
    }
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
                // A theme colour in a picture (the mark's canvas and violet)
                // takes the role's own index, so it meets the page exactly.
                cell.fg = t.to_256(cell.fg);
                cell.bg = t.to_256(cell.bg);
            }
            continue;
        }
        let (bg, fg) = (t.role(cell.bg), t.role(cell.fg));
        match mode {
            Depth::Ansi256 => {
                cell.fg = t.to_256(cell.fg);
                cell.bg = t.to_256(cell.bg);
            }
            Depth::Ansi16 => {
                if bg == Some(Role::Select) {
                    cell.modifier.insert(Modifier::REVERSED);
                    cell.modifier.remove(Modifier::DIM);
                    cell.fg = Color::Reset;
                    cell.bg = Color::Reset;
                    continue;
                }
                cell.bg = match bg {
                    Some(Role::Accent | Role::AccentText) => Color::Magenta,
                    Some(Role::Green) => Color::Green,
                    Some(Role::Amber) => Color::Yellow,
                    Some(Role::Red) => Color::Red,
                    Some(_) => Color::Reset,
                    None => cell.bg,
                };
                // Labels on a coloured background are black and plain: many
                // terminals brighten bold black into grey.
                let on_colour = matches!(cell.bg, Color::Magenta | Color::Green | Color::Yellow | Color::Red);
                if on_colour {
                    cell.modifier.remove(Modifier::BOLD);
                }
                cell.fg = match fg {
                    _ if on_colour => Color::Black,
                    Some(Role::Muted) => {
                        cell.modifier.insert(Modifier::DIM);
                        Color::Reset
                    }
                    Some(Role::Faint | Role::Line | Role::LineHi) => Color::DarkGray,
                    Some(Role::Accent | Role::AccentText | Role::AccentDim) => Color::Magenta,
                    Some(Role::Green | Role::String) => Color::Green,
                    Some(Role::Amber) => Color::Yellow,
                    Some(Role::Red) => Color::Red,
                    Some(_) => Color::Reset,
                    None => cell.fg,
                };
            }
            _ => {
                match bg {
                    Some(Role::Select) => {
                        cell.modifier.insert(Modifier::REVERSED);
                        cell.modifier.remove(Modifier::DIM);
                    }
                    Some(Role::Accent | Role::AccentText | Role::Green | Role::Amber | Role::Red) => {
                        cell.modifier.insert(Modifier::REVERSED | Modifier::BOLD);
                        cell.modifier.remove(Modifier::DIM);
                    }
                    _ => match fg {
                        Some(Role::Muted | Role::Faint | Role::Line | Role::AccentDim) => cell.modifier.insert(Modifier::DIM),
                        Some(Role::Accent | Role::AccentText | Role::Amber | Role::Red) => cell.modifier.insert(Modifier::BOLD),
                        _ => {}
                    },
                }
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
            }
        }
    }
}
/// The basic glyph set for console fonts: square corners, no braille or
/// eighth blocks, plain dots and dashes.
pub fn basic(buffer: &mut Buffer, keep: &[Rect]) {
    let area = buffer.area;
    for (index, cell) in buffer.content.iter_mut().enumerate() {
        if !keep.is_empty() {
            let x = area.x + (index % area.width.max(1) as usize) as u16;
            let y = area.y + (index / area.width.max(1) as usize) as u16;
            if keep.iter().any(|r| r.contains(Position::new(x, y))) {
                continue;
            }
        }
        let Some(c) = cell.symbol().chars().next() else {
            continue;
        };
        let to = match c {
            '╭' => '┌',
            '╮' => '┐',
            '╰' => '└',
            '╯' => '┘',
            '\u{2801}'..='\u{28ff}' => '·',
            '▁' | '▂' | '▃' | '▄' => '▄',
            '▅' | '▆' | '▇' => '█',
            '╌' | '╍' => '-',
            '┈' => '·',
            '•' => '.',
            '━' | '╸' => '═',
            '▎' => '▌',
            _ => continue,
        };
        cell.set_char(to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }
    fn d(pairs: &[(&str, &str)]) -> Depth {
        detect(&env(pairs))
    }
    #[test]
    fn colour_depth_follows_the_detection_order() {
        use Depth::*;
        // 1. NO_COLOR, when set and not empty, wins.
        assert_eq!(d(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor"), ("ROVE_COLOR", "256")]), Mono);
        assert_eq!(d(&[("NO_COLOR", ""), ("COLORTERM", "truecolor")]), True);
        // 2. ROVE_COLOR chooses; an unknown value is ignored.
        assert_eq!(d(&[("ROVE_COLOR", "truecolor"), ("TERM", "linux")]), True);
        assert_eq!(d(&[("ROVE_COLOR", "24bit"), ("TERM", "dumb")]), True);
        assert_eq!(d(&[("ROVE_COLOR", "256"), ("COLORTERM", "truecolor")]), Ansi256);
        assert_eq!(d(&[("ROVE_COLOR", "16"), ("COLORTERM", "truecolor")]), Ansi16);
        assert_eq!(d(&[("ROVE_COLOR", "none"), ("COLORTERM", "truecolor")]), Mono);
        assert_eq!(d(&[("ROVE_COLOR", "off")]), Mono);
        assert_eq!(d(&[("ROVE_COLOR", "lots"), ("TERM", "linux")]), Ansi16);
        // 3. TERM=dumb.
        assert_eq!(d(&[("TERM", "dumb"), ("COLORTERM", "truecolor")]), Mono);
        // 4. COLORTERM.
        assert_eq!(d(&[("COLORTERM", "truecolor"), ("TERM", "xterm")]), True);
        assert_eq!(d(&[("COLORTERM", "24bit"), ("TERM", "screen")]), True);
        // 5. Multiplexers convert colours themselves.
        assert_eq!(d(&[("TMUX", "/tmp/tmux-1/default,1,0"), ("TERM", "screen-256color")]), True);
        assert_eq!(d(&[("ZELLIJ", "0"), ("TERM", "xterm")]), True);
        // 6. Apple Terminal.
        assert_eq!(d(&[("TERM_PROGRAM", "Apple_Terminal"), ("TERM", "xterm-256color")]), Ansi256);
        // 7. Known 24-bit terminals.
        assert_eq!(d(&[("TERM_PROGRAM", "iTerm.app"), ("TERM", "xterm-256color")]), True);
        assert_eq!(d(&[("TERM_PROGRAM", "WarpTerminal")]), True);
        assert_eq!(d(&[("WT_SESSION", "8c3c"), ("TERM", "xterm")]), True);
        assert_eq!(d(&[("TERM", "xterm-direct")]), True);
        assert_eq!(d(&[("TERM", "xterm-kitty")]), True);
        assert_eq!(d(&[("TERM", "alacritty")]), True);
        assert_eq!(d(&[("TERM", "foot-extra")]), True);
        // 8. screen and rxvt.
        assert_eq!(d(&[("TERM", "screen-256color")]), Ansi256);
        assert_eq!(d(&[("TERM", "screen")]), Ansi16);
        assert_eq!(d(&[("TERM", "rxvt-unicode-256color")]), Ansi256);
        assert_eq!(d(&[("TERM", "rxvt-unicode")]), Ansi16);
        // 9. 16-colour terminals.
        for term in ["linux", "xterm", "xterm-color", "xterm-16color", "vt100", "vt102", "vt220", "ansi", "cygwin", "cons25", "putty-16color", "wy-8color"] {
            assert_eq!(d(&[("TERM", term)]), Ansi16, "{term}");
        }
        // 10, 11. Everything else, including xterm-256color over SSH: 24-bit.
        assert_eq!(d(&[("TERM", "xterm-256color")]), True);
        assert_eq!(d(&[]), True);
    }
    #[test]
    fn the_starting_theme_follows_rove_theme_depth_and_colorfgbg() {
        let start = |depth, pairs: &[(&str, &str)]| THEMES[initial_from(depth, &env(pairs))].name;
        assert_eq!(start(Depth::True, &[]), "dark");
        assert_eq!(start(Depth::True, &[("COLORFGBG", "15;0")]), "dark");
        assert_eq!(start(Depth::True, &[("COLORFGBG", "0;15")]), "light");
        assert_eq!(start(Depth::Ansi256, &[("COLORFGBG", "0;default;7")]), "light");
        assert_eq!(start(Depth::True, &[("COLORFGBG", "0;9")]), "light");
        assert_eq!(start(Depth::True, &[("COLORFGBG", "15;8")]), "dark");
        assert_eq!(start(Depth::Ansi16, &[("COLORFGBG", "0;15")]), "terminal");
        assert_eq!(start(Depth::Mono, &[]), "terminal");
        assert_eq!(start(Depth::True, &[("ROVE_THEME", "Light")]), "light");
        assert_eq!(start(Depth::Mono, &[("ROVE_THEME", "dark")]), "dark");
        assert_eq!(start(Depth::True, &[("ROVE_THEME", "terminal"), ("COLORFGBG", "0;15")]), "terminal");
        assert_eq!(start(Depth::True, &[("ROVE_THEME", "aurora"), ("COLORFGBG", "0;15")]), "light");
        assert!(basic_from(&env(&[("TERM", "linux")])));
        assert!(basic_from(&env(&[("ROVE_GLYPHS", "basic"), ("TERM", "xterm-256color")])));
        assert!(!basic_from(&env(&[("TERM", "xterm-256color")])));
    }
    #[test]
    fn the_brand_violet_stays_violet_in_256_colours() {
        assert_eq!(indexed(rgb(0x9362f4)), Color::Indexed(99));
        assert_eq!(indexed(rgb(0xb49cff)), Color::Indexed(141));
        for theme in THEMES {
            for c in [theme.bg, theme.well, theme.text, theme.muted] {
                assert!(matches!(indexed(c), Color::Indexed(n) if n >= 16), "{c:?}");
            }
        }
        let t = THEMES[DARK];
        assert_eq!(t.to_256(t.accent), Color::Indexed(99));
        assert_eq!(t.to_256(t.bg), Color::Indexed(232));
        assert_eq!(t.to_256(t.select), Color::Indexed(235));
        assert_eq!(t.to_256(Color::Reset), Color::Reset);
        assert_eq!(t.to_256(Color::Indexed(60)), Color::Indexed(60));
        let l = THEMES[LIGHT];
        assert_eq!(l.to_256(l.muted), Color::Indexed(242));
        assert_eq!(xterm(99), (135, 95, 255));
        assert_eq!(xterm(232), (8, 8, 8));
    }
    fn luminance((r, g, b): (u8, u8, u8)) -> f64 {
        let lin = |v: u8| {
            let v = v as f64 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }
    fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }
    #[test]
    fn every_theme_keeps_its_contrast_floors_in_truecolor_and_256_colours() {
        for t in &THEMES[..2] {
            let floors = [
                (t.text, 7.),
                (t.body, 7.),
                (t.muted, 4.5),
                (t.accent_text, 4.5),
                (t.green, 4.5),
                (t.amber, 4.5),
                (t.red, 4.5),
                (t.string, 4.5),
                (t.faint, 3.),
            ];
            let rgb_of = |c: Color| match c {
                Color::Rgb(r, g, b) => (r, g, b),
                Color::Indexed(n) => xterm(n),
                _ => unreachable!(),
            };
            for (color, floor) in floors {
                let role = t.role(color).unwrap();
                let truecolor = contrast(rgb_of(color), rgb_of(t.bg));
                assert!(truecolor >= floor, "{} {role:?} {truecolor:.2} < {floor}", t.name);
                let x256 = contrast(rgb_of(t.to_256(color)), rgb_of(t.to_256(t.bg)));
                assert!(x256 >= floor, "{} {role:?} in 256 colours {x256:.2} < {floor}", t.name);
            }
            // Canvas-coloured text on the accent (the primary button).
            assert!(contrast(rgb_of(t.bg), rgb_of(t.accent)) >= 4.5, "{} button", t.name);
            assert!(contrast(rgb_of(t.to_256(t.bg)), rgb_of(t.to_256(t.accent))) >= 4.4, "{} button in 256", t.name);
        }
    }
    #[test]
    fn roles_are_distinct_within_each_theme() {
        for t in THEMES {
            let colours: Vec<Color> = t.roles().iter().map(|(c, _)| *c).collect();
            for (i, c) in colours.iter().enumerate() {
                assert_eq!(colours.iter().position(|x| x == c), Some(i), "{} repeats {c:?}", t.name);
            }
        }
    }
    #[test]
    fn sixteen_colours_and_no_color_keep_meaning_without_painting_the_canvas() {
        let t = THEMES[DARK];
        let mut buffer = Buffer::empty(Rect::new(0, 0, 7, 1));
        buffer[(0, 0)].set_fg(t.muted).set_bg(t.bg);
        buffer[(1, 0)].set_fg(t.red).set_bg(t.bg);
        buffer[(2, 0)].set_fg(t.text).set_bg(t.raised);
        buffer[(3, 0)].set_fg(mix(t.bg, t.accent, 0.6)).set_bg(t.bg);
        buffer[(4, 0)].set_fg(t.text).set_bg(t.select);
        buffer[(5, 0)].set_fg(t.bg).set_bg(t.accent);
        buffer[(6, 0)].set_fg(t.faint).set_bg(t.well);
        let mut ansi = buffer.clone();
        adapt_to(&mut ansi, &t, Depth::Ansi16, &[]);
        assert_eq!(ansi[(0, 0)].fg, Color::Reset);
        assert!(ansi[(0, 0)].modifier.contains(Modifier::DIM));
        assert_eq!(ansi[(1, 0)].fg, Color::Red);
        assert_eq!(ansi[(1, 0)].bg, Color::Reset);
        assert_eq!(ansi[(2, 0)].bg, Color::Reset);
        assert!(!ansi[(2, 0)].modifier.contains(Modifier::BOLD), "cards are not bold");
        assert_eq!(ansi[(3, 0)].fg, Color::Magenta);
        assert!(ansi[(4, 0)].modifier.contains(Modifier::REVERSED));
        assert_eq!((ansi[(5, 0)].fg, ansi[(5, 0)].bg), (Color::Black, Color::Magenta));
        assert_eq!((ansi[(6, 0)].fg, ansi[(6, 0)].bg), (Color::DarkGray, Color::Reset));
        let mut mono = buffer;
        adapt_to(&mut mono, &t, Depth::Mono, &[]);
        assert!(mono.content.iter().all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
        assert!(mono[(0, 0)].modifier.contains(Modifier::DIM));
        assert!(mono[(1, 0)].modifier.contains(Modifier::BOLD));
        assert!(mono[(4, 0)].modifier.contains(Modifier::REVERSED));
        assert!(mono[(5, 0)].modifier.contains(Modifier::REVERSED | Modifier::BOLD));
    }
    #[test]
    fn the_basic_glyph_set_squares_corners_and_drops_braille_and_eighths() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 8, 1));
        for (x, c) in "╭╮⠒▂▆╌┈•".chars().enumerate() {
            buffer[(x as u16, 0)].set_char(c);
        }
        basic(&mut buffer, &[]);
        let shown: String = buffer.content.iter().map(|c| c.symbol()).collect();
        assert_eq!(shown, "┌┐·▄█-·.");
    }
}
