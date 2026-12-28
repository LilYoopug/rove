//! In-world GUIs: BillboardGuis (facing the camera over their part) and
//! SurfaceGuis (on one face of their part) with their Frames, TextLabels,
//! TextButtons, TextBoxes and ImageLabels, laid out like Roblox lays them
//! out (UDim2 sizes and positions, AnchorPoint, ZIndex, ClipsDescendants,
//! TextScaled, TextWrapped, the alignments, UICorner, UIStroke, TextStroke).
//!
//! Text is drawn from a signed-distance glyph atlas built into the module
//! (`gui_font.bin`, from Liberation Sans Regular and Bold under the SIL Open
//! Font License: see `gui_font.LICENSE` and `render/tools/gui-font`), so it
//! stays sharp at any size and costs one texture.
//!
//! Everything here is CPU side and unit-testable: [`build`] turns the
//! scene's GUIs into [`GuiQuad`]s (one per box, outline or glyph) for the
//! frame, within the quality's budget ([`Budget`]). Images (ImageLabel.Image)
//! are not fetched yet: an image tinted by ImageColor3 (bars, shapes) draws
//! as a box of that colour, an untinted one (a picture) as nothing but its
//! background; [`image_ids`] lists them for when images can be had.

use crate::format::gui::{element_flags as ef, flags as gf, kind, Gui, GuiElement, GuiKind, ROOT};
use crate::format::Pose;
use glam::{Quat, Vec3};
use std::collections::HashMap;
use std::sync::OnceLock;

// ---------------------------------------------------------------- the font

/// One glyph of the atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    /// Pen advance, em.
    pub advance: f32,
    /// The quad about the pen on the baseline (x0, y0, x1, y1), em, y up.
    pub plane: [f32; 4],
    /// Its texels in the atlas, normalised (u0, v0, u1, v1).
    pub uv: [f32; 4],
}

/// One weight of the font.
#[derive(Clone, Debug, Default)]
pub struct Face {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    ascii: Vec<Option<Glyph>>,
    other: HashMap<char, Glyph>,
}

impl Face {
    pub fn glyph(&self, c: char) -> Option<&Glyph> {
        let n = c as usize;
        if n < 128 {
            self.ascii.get(n).and_then(|g| g.as_ref())
        } else {
            self.other.get(&c)
        }
    }

    /// The advance of `c` (em): an unknown character takes the width of an "n".
    pub fn advance(&self, c: char) -> f32 {
        match self.glyph(c) {
            Some(g) => g.advance,
            None if c.is_control() => 0.0,
            None => self.glyph('n').map_or(0.55, |g| g.advance),
        }
    }
}

/// The text atlas: two faces (regular, bold) over one distance texture.
#[derive(Clone, Debug)]
pub struct Font {
    /// Atlas texels per em.
    pub em: f32,
    /// Distance the field covers either side of an outline, texels.
    pub spread: f32,
    pub width: u32,
    pub height: u32,
    pub faces: Vec<Face>,
    /// One byte per texel: 0..255 over -spread..+spread, 127.5 on the outline.
    pub pixels: Vec<u8>,
}

impl Font {
    /// Reads a `RGF1` atlas (see `render/tools/gui-font`).
    pub fn parse(bytes: &[u8]) -> Option<Font> {
        let mut at = 0usize;
        let mut take = |n: usize| -> Option<&[u8]> {
            let s = bytes.get(at..at.checked_add(n)?)?;
            at += n;
            Some(s)
        };
        if take(4)? != b"RGF1" {
            return None;
        }
        let h = take(4)?;
        let (em, spread, faces) = (h[0] as f32, h[1] as f32, h[2] as usize);
        let width = u16::from_le_bytes(take(2)?.try_into().ok()?) as u32;
        let height = u16::from_le_bytes(take(2)?.try_into().ok()?) as u32;
        if em == 0.0 || width == 0 || height == 0 || faces == 0 {
            return None;
        }
        let f32_at = |s: &[u8], i: usize| f32::from_le_bytes(s[i * 4..i * 4 + 4].try_into().unwrap());
        let mut out = Vec::with_capacity(faces);
        for _ in 0..faces {
            let m = take(12)?;
            let mut face = Face { ascent: f32_at(m, 0), descent: f32_at(m, 1), line_gap: f32_at(m, 2), ascii: vec![None; 128], other: HashMap::new() };
            let count = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
            for _ in 0..count {
                let g = take(32)?;
                let ch = char::from_u32(u32::from_le_bytes(g[0..4].try_into().unwrap()))?;
                let v = |i: usize| f32::from_le_bytes(g[4 + i * 4..8 + i * 4].try_into().unwrap());
                let a = |i: usize| u16::from_le_bytes(g[24 + i * 2..26 + i * 2].try_into().unwrap()) as f32;
                let (ax, ay, aw, ah) = (a(0), a(1), a(2), a(3));
                let glyph = Glyph {
                    advance: v(0),
                    plane: [v(1), v(2), v(3), v(4)],
                    uv: [ax / width as f32, ay / height as f32, (ax + aw) / width as f32, (ay + ah) / height as f32],
                };
                if (ch as usize) < 128 {
                    face.ascii[ch as usize] = Some(glyph);
                } else {
                    face.other.insert(ch, glyph);
                }
            }
            out.push(face);
        }
        let packed = take((width * height / 2) as usize)?;
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for b in packed {
            pixels.push((b >> 4) * 17);
            pixels.push((b & 15) * 17);
        }
        Some(Font { em, spread, width, height, faces: out, pixels })
    }

    pub fn face(&self, bold: bool) -> &Face {
        &self.faces[if bold && self.faces.len() > 1 { 1 } else { 0 }]
    }
}

/// The font built into the module.
pub fn font() -> &'static Font {
    static FONT: OnceLock<Font> = OnceLock::new();
    FONT.get_or_init(|| Font::parse(include_bytes!("gui_font.bin")).expect("the built-in GUI font reads"))
}

// ---------------------------------------------------------------- text layout

/// A laid-out glyph: its character and pen position (px, the baseline).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub ch: char,
    pub x: f32,
    pub baseline: f32,
}

/// Lines of text broken to fit `width` px (wrapping at spaces; a word longer
/// than a line is broken between characters only if `break_words`).
fn break_lines(face: &Face, text: &str, em: f32, width: f32, wrap: bool, break_words: bool) -> Vec<(String, f32)> {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        if !wrap {
            let w: f32 = raw.chars().map(|c| face.advance(c) * em).sum();
            lines.push((raw.to_string(), w));
            continue;
        }
        let mut line = String::new();
        let mut line_w = 0.0f32;
        for word in raw.split_inclusive(' ') {
            let word_w: f32 = word.chars().map(|c| face.advance(c) * em).sum();
            let trimmed_w: f32 = word.trim_end_matches(' ').chars().map(|c| face.advance(c) * em).sum();
            if line_w + trimmed_w <= width + 0.01 || line.is_empty() && !break_words {
                line.push_str(word);
                line_w += word_w;
                continue;
            }
            if !line.is_empty() {
                let w = line.trim_end_matches(' ').chars().map(|c| face.advance(c) * em).sum();
                lines.push((std::mem::take(&mut line).trim_end_matches(' ').to_string(), w));
                line_w = 0.0;
            }
            if trimmed_w <= width + 0.01 || !break_words {
                line.push_str(word);
                line_w = word_w;
                continue;
            }
            // A word longer than the line: as many characters as fit per line.
            for c in word.chars() {
                let a = face.advance(c) * em;
                if line_w + a > width + 0.01 && !line.is_empty() {
                    let w = line.chars().map(|c| face.advance(c) * em).sum();
                    lines.push((std::mem::take(&mut line), w));
                    line_w = 0.0;
                }
                line.push(c);
                line_w += a;
            }
        }
        let w = line.trim_end_matches(' ').chars().map(|c| face.advance(c) * em).sum();
        lines.push((line.trim_end_matches(' ').to_string(), w));
    }
    lines
}

/// Em size for a TextSize: Roblox's TextSize is the line's height.
fn em_for(face: &Face, size: f32) -> f32 {
    size / (face.ascent - face.descent).max(0.5)
}

/// Whether `text` at `size` fits a `w` x `h` box (wrapping at spaces, as TextScaled does).
fn fits(face: &Face, text: &str, size: f32, w: f32, h: f32) -> bool {
    let em = em_for(face, size);
    let lines = break_lines(face, text, em, w, true, false);
    lines.len() as f32 * size <= h + 0.01 && lines.iter().all(|(_, lw)| *lw <= w + 0.01)
}

/// The TextSize TextScaled picks: the largest (whole pixels, at most
/// `max`, Roblox's 100 or a UITextSizeConstraint's) whose text fits the box.
pub fn scaled_size(face: &Face, text: &str, w: f32, h: f32, max: f32) -> f32 {
    let (mut lo, mut hi) = (1.0f32, max.clamp(1.0, 100.0));
    if text.trim().is_empty() || w <= 0.0 || h <= 0.0 {
        return lo;
    }
    if fits(face, text, hi, w, h) {
        return hi;
    }
    while hi - lo > 0.5 {
        let mid = ((lo + hi) * 0.5).floor().max(lo + 0.5);
        if fits(face, text, mid, w, h) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo.floor().max(1.0)
}

#[allow(clippy::too_many_arguments)]
/// TextScaled sizes already worked out, by text, weight, box and cap: a
/// billboard's box changes with its distance, but by whole pixels rarely.
#[derive(Clone, Debug, Default)]
pub struct ScaledCache {
    sizes: HashMap<(u64, u32, u32, u8, bool), f32>,
}

impl ScaledCache {
    /// `scaled_size`, remembered.
    pub fn size(&mut self, face: &Face, bold: bool, text: &str, w: f32, h: f32, max: f32) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        let key = (hasher.finish(), w.round().max(0.0) as u32, h.round().max(0.0) as u32, max as u8, bold);
        if let Some(size) = self.sizes.get(&key) {
            return *size;
        }
        if self.sizes.len() >= 4096 {
            self.sizes.clear();
        }
        let size = scaled_size(face, text, w.round(), h.round(), max);
        self.sizes.insert(key, size);
        size
    }
}

/// Lays `text` out in a box at (`x`, `y`), `w` x `h` px: `align` is
/// TextXAlignment | TextYAlignment << 4 (as in the stream).
pub fn layout(face: &Face, text: &str, size: f32, x: f32, y: f32, w: f32, h: f32, wrap: bool, align: u8) -> Vec<Placed> {
    let em = em_for(face, size);
    let lines = break_lines(face, text, em, w, wrap, wrap);
    let total = lines.len() as f32 * size;
    let top = match align >> 4 {
        0 => y,
        2 => y + h - total,
        _ => y + (h - total) * 0.5,
    };
    // The baseline sits where the font's ascent puts it inside the line.
    let ascent = face.ascent * em + (size - (face.ascent - face.descent) * em) * 0.5;
    let mut out = Vec::new();
    for (i, (line, lw)) in lines.iter().enumerate() {
        let left = match align & 15 {
            0 => x,
            1 => x + w - lw,
            _ => x + (w - lw) * 0.5,
        };
        let baseline = top + i as f32 * size + ascent;
        let mut pen = left;
        for c in line.chars() {
            out.push(Placed { ch: c, x: pen, baseline });
            pen += face.advance(c) * em;
        }
    }
    out
}

// ---------------------------------------------------------------- quads

/// One quad of a GUI as the GPU reads it (instance data, `shaders/gui.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GuiQuad {
    /// World position of the GUI canvas's top-left corner.
    pub origin: [f32; 3],
    /// World step of one canvas pixel to the right.
    pub axis_x: [f32; 3],
    /// World step of one canvas pixel down.
    pub axis_y: [f32; 3],
    /// The quad on the canvas, px (x0, y0, x1, y1).
    pub rect: [f32; 4],
    /// What is drawn of it, px (x0, y0, x1, y1).
    pub clip: [f32; 4],
    /// A glyph: its atlas texels (u0, v0, u1, v1). A box: corner radius px, then unused.
    pub tex: [f32; 4],
    /// sRGB colour, alpha = opacity.
    pub color: [u8; 4],
    /// x kind (0 box, 1 glyph), y a glyph's edge in the field (0.5 = its
    /// outline, lower = bolder or an outline), z light (colour multiplier),
    /// w a box's hole: the border's inner edge inset, px (0 = filled).
    pub params: [f32; 4],
}

pub const QUAD_BOX: f32 = 0.0;
pub const QUAD_GLYPH: f32 = 1.0;

/// What a quality draws of the GUIs at most.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// GUIs drawn (the nearest).
    pub guis: usize,
    /// Quads drawn in all (boxes, outlines and glyphs).
    pub quads: usize,
    /// Text outlines (TextStroke, UIStroke) are drawn.
    pub strokes: bool,
}

/// The frame's GUIs: quads in draw order, the depth-tested ones first.
#[derive(Clone, Debug, Default)]
pub struct GuiList {
    pub quads: Vec<GuiQuad>,
    /// How many of `quads` (from the start) are depth-tested; the rest are AlwaysOnTop.
    pub world: u32,
    /// GUIs drawn.
    pub drawn: u32,
    /// GUIs left out by the budget.
    pub over_budget: u32,
}

impl GuiList {
    pub fn clear(&mut self) {
        self.quads.clear();
        self.world = 0;
        self.drawn = 0;
        self.over_budget = 0;
    }
}

/// Where a GUI is this frame: its canvas in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub origin: Vec3,
    pub axis_x: Vec3,
    pub axis_y: Vec3,
    /// Canvas size, px.
    pub size: [f32; 2],
    /// Its centre (sorting, distance).
    pub centre: Vec3,
    /// Toward the viewer from its face (lighting).
    pub normal: Vec3,
}

/// The camera as GUI placement needs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub eye: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// Toward where the camera looks.
    pub forward: Vec3,
    /// Vertical field of view, radians.
    pub fov_y: f32,
    /// Canvas height, CSS pixels (a GUI's offsets are CSS pixels).
    pub viewport_h: f32,
}

impl View {
    /// Screen pixels per stud at a point.
    pub fn pixels_per_stud(&self, at: Vec3) -> f32 {
        let depth = (at - self.eye).dot(self.forward).max(0.05);
        self.viewport_h / (2.0 * depth * (self.fov_y * 0.5).tan().max(1e-3))
    }
}

/// `Enum.NormalId` -> the face's outward normal, the canvas's right and its
/// down, in the part's frame (a face reads upright from outside it). On Top
/// and Bottom the canvas's up is the part's -X, so its width runs along Z:
/// Roblox's way, and what places are built for (Brookhaven's standing signs
/// are parts lying on their side, local -X up, their long side along Z, with
/// the text on Top; drawn along X it squeezed into columns).
pub fn face_axes(face: u8) -> (Vec3, Vec3, Vec3) {
    match face {
        0 => (Vec3::X, Vec3::NEG_Z, Vec3::NEG_Y),
        1 => (Vec3::Y, Vec3::NEG_Z, Vec3::X),
        2 => (Vec3::Z, Vec3::X, Vec3::NEG_Y),
        3 => (Vec3::NEG_X, Vec3::Z, Vec3::NEG_Y),
        4 => (Vec3::NEG_Y, Vec3::Z, Vec3::X),
        _ => (Vec3::NEG_Z, Vec3::NEG_X, Vec3::NEG_Y),
    }
}

/// Where `gui` is drawn this frame on its part (pose and size), or None
/// when it isn't (behind the camera, too far, facing away, no size).
pub fn place(gui: &Gui, pose: &Pose, part_size: Vec3, view: &View) -> Option<Placement> {
    let rot = Quat::from_array(pose.rotation).normalize();
    let pos = Vec3::from(pose.position);
    let anchor = pos + rot * Vec3::from(gui.offset);
    let max_distance = gui.max_distance;
    match gui.kind {
        GuiKind::Billboard => {
            let half = part_size * 0.5;
            let mut centre = anchor + rot * Vec3::from(gui.studs_offset_world) + rot * (Vec3::from(gui.extents_offset_world) * half);
            let cam_space = |v: Vec3| view.right * v.x + view.up * v.y - view.forward * v.z;
            centre += cam_space(Vec3::from(gui.studs_offset));
            centre += cam_space(Vec3::from(gui.extents_offset) * half.length());
            let distance = centre.distance(view.eye);
            if max_distance > 0.0 && distance > max_distance {
                return None;
            }
            if (centre - view.eye).dot(view.forward) < 0.1 {
                return None;
            }
            let ppx = view.pixels_per_stud(centre);
            let size = [gui.size.scale[0] * ppx + gui.size.offset[0], gui.size.scale[1] * ppx + gui.size.offset[1]];
            if !(size[0] > 0.5 && size[1] > 0.5 && size[0].is_finite() && size[1].is_finite()) || size[0] > 8192.0 || size[1] > 8192.0 {
                return None;
            }
            let (ax, ay) = (view.right / ppx, -view.up / ppx);
            // SizeOffset moves it by its own size (x right, y up).
            let c = centre + view.right * (gui.size_offset[0] * size[0] / ppx) + view.up * (gui.size_offset[1] * size[1] / ppx);
            let origin = c - ax * (size[0] * 0.5) - ay * (size[1] * 0.5);
            Some(Placement { origin, axis_x: ax, axis_y: ay, size, centre: c, normal: -view.forward })
        }
        GuiKind::Surface => {
            let (n, right, down) = face_axes(gui.face);
            let extent = |v: Vec3| (v.abs() * part_size).max_element();
            let (fw, fh) = (extent(right), extent(down));
            if fw <= 1e-3 || fh <= 1e-3 {
                return None;
            }
            let normal = rot * n;
            let depth = extent(n) * 0.5;
            // A little off the face (and ZOffset further), so it doesn't fight the part.
            let lift = 0.012 + gui.z_offset.clamp(0.0, 100.0) * 0.002;
            let centre = pos + normal * (depth + lift);
            if (view.eye - centre).dot(normal) <= 0.0 {
                return None;
            }
            let distance = centre.distance(view.eye);
            if max_distance > 0.0 && distance > max_distance {
                return None;
            }
            let size = if gui.sizing_mode == 1 {
                let ppu = if gui.pixels_per_stud > 0.0 { gui.pixels_per_stud } else { 50.0 };
                [fw * ppu, fh * ppu]
            } else {
                let c = gui.canvas_size;
                [if c[0] > 0.0 { c[0] } else { 800.0 }, if c[1] > 0.0 { c[1] } else { 600.0 }]
            };
            if !(size[0].is_finite() && size[1].is_finite()) || size[0] < 1.0 || size[1] < 1.0 {
                return None;
            }
            let (ax, ay) = (rot * right * (fw / size[0]), rot * down * (fh / size[1]));
            let origin = centre - rot * right * (fw * 0.5) - rot * down * (fh * 0.5);
            Some(Placement { origin, axis_x: ax, axis_y: ay, size, centre, normal })
        }
    }
}

/// An element's box on the canvas (px) and what of it may draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Laid {
    pub rect: [f32; 4],
    pub clip: [f32; 4],
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Every element's box on a `size` px canvas (parents come first in the
/// list). A parent with a UIListLayout places its children one after another
/// (in their list order, `Padding` apart, aligned as the layout says) instead
/// of by their Position.
pub fn lay_out(gui: &Gui, size: [f32; 2], clip_canvas: bool) -> Vec<Laid> {
    let canvas = [0.0, 0.0, size[0], size[1]];
    let open = [-1.0e6, -1.0e6, 1.0e6, 1.0e6];
    let root_clip = if clip_canvas { canvas } else { open };
    let n = gui.elements.len();
    let parent_of = |i: usize| -> Option<usize> {
        let p = gui.elements[i].parent as usize;
        (gui.elements[i].parent != ROOT && p < i).then_some(p)
    };
    // Sizes first (a size depends only on the parent's).
    let mut sizes: Vec<[f32; 2]> = Vec::with_capacity(n);
    for (i, e) in gui.elements.iter().enumerate() {
        let pw = parent_of(i).map_or(size, |p| sizes[p]);
        sizes.push(e.size.resolve(pw));
    }
    // Where list layouts put their children, relative to the parent's corner.
    let mut listed: Vec<Option<[f32; 2]>> = vec![None; n];
    let mut lists: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let p = parent_of(i);
        let lays_out = p.is_some_and(|p| gui.elements[p].layout != crate::format::gui::layout::NONE);
        if lays_out {
            lists.entry(p).or_default().push(i);
        }
    }
    for (p, mut kids) in lists {
        let Some(p) = p else { continue };
        let pe = &gui.elements[p];
        let ps = sizes[p];
        kids.sort_by_key(|&k| (gui.elements[k].layout_index, k));
        let vertical = pe.layout == crate::format::gui::layout::VERTICAL;
        let axis = if vertical { 1 } else { 0 };
        let gap = pe.layout_padding[0] * ps[axis] + pe.layout_padding[1];
        let total: f32 = kids.iter().map(|&k| sizes[k][axis]).sum::<f32>() + gap * kids.len().saturating_sub(1) as f32;
        let (h_align, v_align) = (pe.layout_align & 15, pe.layout_align >> 4);
        let along_align = if vertical { v_align } else { h_align };
        let across_align = if vertical { h_align } else { v_align };
        let mut pen = match along_align {
            1 => (ps[axis] - total) * 0.5,
            2 => ps[axis] - total,
            _ => 0.0,
        };
        for k in kids {
            let s = sizes[k];
            let across = match across_align {
                1 => (ps[1 - axis] - s[1 - axis]) * 0.5,
                2 => ps[1 - axis] - s[1 - axis],
                _ => 0.0,
            };
            listed[k] = Some(if vertical { [across, pen] } else { [pen, across] });
            pen += s[axis] + gap;
        }
    }
    let mut out: Vec<Laid> = Vec::with_capacity(n);
    for (i, e) in gui.elements.iter().enumerate() {
        let (prect, pclip) = match parent_of(i) {
            Some(p) => {
                let pl = &out[p];
                (pl.rect, if gui.elements[p].flags & ef::CLIPS != 0 { intersect(pl.clip, pl.rect) } else { pl.clip })
            }
            None => (canvas, root_clip),
        };
        let pw = [prect[2] - prect[0], prect[3] - prect[1]];
        let s = sizes[i];
        let (x0, y0) = match listed[i] {
            Some(at) => (prect[0] + at[0], prect[1] + at[1]),
            None => {
                let p = e.position.resolve(pw);
                (prect[0] + p[0] - e.anchor[0] * s[0], prect[1] + p[1] - e.anchor[1] * s[1])
            }
        };
        out.push(Laid { rect: [x0, y0, x0 + s[0], y0 + s[1]], clip: pclip });
    }
    out
}

/// The draw order of a GUI's elements: as listed (Sibling), or by ZIndex
/// first (Global), each stable.
pub fn draw_order(gui: &Gui) -> Vec<usize> {
    let mut order: Vec<usize> = (0..gui.elements.len()).collect();
    if gui.flags & gf::GLOBAL_Z != 0 {
        order.sort_by_key(|&i| gui.elements[i].z_index);
    }
    order
}

/// A colour's alpha byte draws something.
fn shows(rgba: [u8; 4]) -> bool {
    rgba[3] > 0
}

/// A box's corner radius in px (UICorner: scale of the shorter side + offset).
fn corner_px(e: &GuiElement, rect: [f32; 4]) -> f32 {
    if e.flags & ef::CORNER == 0 {
        return 0.0;
    }
    let short = (rect[2] - rect[0]).abs().min((rect[3] - rect[1]).abs());
    (e.corner[0] * short + e.corner[1]).clamp(0.0, short * 0.5)
}

/// Appends the quads of one placed GUI (in draw order) to `out`, at most
/// `room` of them. Answers how many it added.
#[allow(clippy::too_many_arguments)]
pub fn emit(gui: &Gui, at: &Placement, light: f32, budget: &Budget, room: usize, ppx_screen: f32, cache: &mut ScaledCache, out: &mut Vec<GuiQuad>) -> usize {
    let start = out.len();
    let font = font();
    let clip_canvas = gui.kind == GuiKind::Surface || gui.flags & gf::CLIPS != 0;
    let laid = lay_out(gui, at.size, clip_canvas);
    // Screen pixels per canvas pixel: text smaller than a few screen pixels isn't drawn.
    let screen = ppx_screen.max(0.0);
    let base = GuiQuad { origin: at.origin.to_array(), axis_x: at.axis_x.to_array(), axis_y: at.axis_y.to_array(), ..GuiQuad::default() };
    let full = |out: &Vec<GuiQuad>| out.len() - start >= room;
    for i in draw_order(gui) {
        if full(out) {
            break;
        }
        let e = &gui.elements[i];
        let Laid { rect, clip } = laid[i];
        let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
        if w <= 0.0 || h <= 0.0 || clip[2] <= clip[0] || clip[3] <= clip[1] {
            continue;
        }
        let radius = corner_px(e, rect);
        // The border: Roblox draws BorderSizePixel outside the box (none with a
        // UICorner); a Border UIStroke outlines it, rounded with it.
        let stroke_border = e.flags & ef::STROKE_BORDER != 0;
        if e.border_size > 0 && shows(e.border) && (stroke_border || radius == 0.0) {
            let b = e.border_size as f32;
            let r = [rect[0] - b, rect[1] - b, rect[2] + b, rect[3] + b];
            out.push(GuiQuad { rect: r, clip, tex: [if radius > 0.0 { radius + b } else { 0.0 }, 0.0, 0.0, 0.0], color: e.border, params: [QUAD_BOX, 0.0, light, if stroke_border { b } else { 0.0 }], ..base });
        }
        if shows(e.background) {
            out.push(GuiQuad { rect, clip, tex: [radius, 0.0, 0.0, 0.0], color: e.background, params: [QUAD_BOX, 0.0, light, 0.0], ..base });
        }
        if e.kind == kind::IMAGE && e.image != 0 && shows(e.image_color) && e.image_color[..3] != [255, 255, 255] {
            // No images yet: a tinted image (a bar, a shape) as a box of its tint.
            out.push(GuiQuad { rect, clip, tex: [radius, 0.0, 0.0, 0.0], color: e.image_color, params: [QUAD_BOX, 0.0, light, 0.0], ..base });
        }
        if e.kind != kind::TEXT || e.text.is_empty() || !shows(e.text_color) {
            continue;
        }
        let face = font.face(e.flags & ef::BOLD != 0);
        let size = if e.flags & ef::TEXT_SCALED != 0 {
            let max = if e.max_text_size > 0 { e.max_text_size as f32 } else { 100.0 };
            cache.size(face, e.flags & ef::BOLD != 0, &e.text, w, h, max)
        } else {
            e.text_size.max(1) as f32
        };
        if size * screen < 3.0 {
            continue;
        }
        let wrap = e.flags & (ef::TEXT_WRAPPED | ef::TEXT_SCALED) != 0;
        // TextScaled picked its size for the box rounded to whole pixels: lay out in
        // that width too, or a word that fits it by a fraction of a pixel more than
        // the exact box is broken between its letters.
        let lw = if e.flags & ef::TEXT_SCALED != 0 { w.round().max(w) } else { w };
        let placed = layout(face, &e.text, size, rect[0] - (lw - w) * 0.5, rect[1], lw, h, wrap, e.align);
        let em = em_for(face, size);
        let tclip = intersect(clip, if e.flags & ef::CLIPS != 0 { rect } else { clip });
        // Outlines first (all of them, so no outline covers a neighbour's fill), then the glyphs.
        let atlas_per_px = font.em / em;
        let mut passes: Vec<([u8; 4], f32)> = Vec::with_capacity(2);
        if budget.strokes && e.stroke[3] > 0 && e.stroke_size > 0 {
            let edge = 0.5 - (e.stroke_size as f32 * atlas_per_px) / (2.0 * font.spread);
            passes.push((e.stroke, edge.max(0.02)));
        }
        passes.push((e.text_color, 0.5));
        for (color, edge) in passes {
            for p in &placed {
                if full(out) {
                    break;
                }
                let Some(g) = face.glyph(p.ch) else { continue };
                if g.uv[2] <= g.uv[0] {
                    continue;
                }
                let r = [p.x + g.plane[0] * em, p.baseline - g.plane[3] * em, p.x + g.plane[2] * em, p.baseline - g.plane[1] * em];
                if r[2] < tclip[0] || r[0] > tclip[2] || r[3] < tclip[1] || r[1] > tclip[3] {
                    continue;
                }
                out.push(GuiQuad { rect: r, clip: tclip, tex: g.uv, color, params: [QUAD_GLYPH, edge, light, 0.0], ..base });
            }
        }
    }
    out.len() - start
}

/// A part a GUI can be drawn on: its pose this frame and size.
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub pose: Pose,
    pub size: Vec3,
}

/// The scene light at a GUI facing `normal` (LightInfluence 1), as a colour
/// multiplier: ambient, outdoor ambient and the sun on its face.
pub fn scene_light(env: &crate::lighting::Environment, normal: Vec3) -> f32 {
    let lum = |c: Vec3| c.dot(Vec3::new(0.2126, 0.7152, 0.0722));
    let sun = lum(env.light_color) * normal.dot(env.light_dir).max(0.0);
    (lum(env.ambient) + lum(env.outdoor) * 0.6 + sun * 0.35).clamp(0.12, 1.25)
}

/// The frame's GUI quads: the GUIs on parts the view has (`anchor`), nearest
/// first within the budget, drawn far to near (depth-tested, then AlwaysOnTop).
pub fn build(guis: &HashMap<u32, Gui>, anchor: impl Fn(u32) -> Option<Anchor>, view: &View, env: &crate::lighting::Environment, budget: &Budget, cache: &mut ScaledCache, out: &mut GuiList) {
    out.clear();
    let mut placed: Vec<(f32, u32, Placement)> = Vec::new();
    for (id, gui) in guis {
        if gui.elements.is_empty() {
            continue;
        }
        let Some(a) = anchor(gui.part) else { continue };
        if let Some(p) = place(gui, &a.pose, a.size, view) {
            placed.push((p.centre.distance_squared(view.eye), *id, p));
        }
    }
    placed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    if placed.len() > budget.guis {
        out.over_budget = (placed.len() - budget.guis) as u32;
        placed.truncate(budget.guis);
    }
    // Far to near; the depth-tested ones first.
    placed.reverse();
    let on_top = |id: u32| guis[&id].flags & gf::ALWAYS_ON_TOP != 0;
    let (top, world): (Vec<_>, Vec<_>) = placed.into_iter().partition(|(_, id, _)| on_top(*id));
    for (pass, list) in [world, top].into_iter().enumerate() {
        for (_, id, at) in list {
            let gui = &guis[&id];
            let room = budget.quads.saturating_sub(out.quads.len());
            if room == 0 {
                out.over_budget += 1;
                continue;
            }
            let li = gui.light_influence.clamp(0.0, 1.0);
            let brightness = if gui.brightness > 0.0 { gui.brightness.min(4.0) } else { 1.0 };
            let light = brightness * (1.0 - li) + scene_light(env, at.normal) * li;
            // Screen pixels per canvas pixel at its centre.
            let screen = view.pixels_per_stud(at.centre) * at.axis_x.length();
            if emit(gui, &at, light, budget, room, screen, cache, &mut out.quads) > 0 {
                out.drawn += 1;
            }
        }
        if pass == 0 {
            out.world = out.quads.len() as u32;
        }
    }
}

/// The image asset ids the scene's GUIs show (ImageLabel.Image), each once.
pub fn image_ids(guis: &HashMap<u32, Gui>) -> Vec<u64> {
    let mut ids: Vec<u64> = guis.values().flat_map(|g| g.elements.iter()).filter(|e| e.kind == kind::IMAGE && e.image != 0).map(|e| e.image).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::gui::{element_flags, UDim2};

    fn view() -> View {
        View { eye: Vec3::new(0.0, 0.0, 20.0), right: Vec3::X, up: Vec3::Y, forward: Vec3::NEG_Z, fov_y: 70f32.to_radians(), viewport_h: 720.0 }
    }

    fn label(text: &str) -> GuiElement {
        GuiElement {
            parent: ROOT,
            kind: kind::TEXT,
            size: UDim2::new(1.0, 0.0, 1.0, 0.0),
            background: [0, 0, 0, 0],
            text_color: [255, 255, 255, 255],
            text_size: 20,
            align: 2 | (1 << 4),
            text: text.into(),
            ..GuiElement::default()
        }
    }

    fn billboard(elements: Vec<GuiElement>) -> Gui {
        Gui { id: 1, part: 1, size: UDim2::new(4.0, 0.0, 1.0, 0.0), brightness: 1.0, elements, ..Gui::default() }
    }

    #[test]
    fn the_built_in_font_has_ascii_both_weights_and_sane_metrics() {
        let f = font();
        assert_eq!(f.faces.len(), 2);
        assert_eq!(f.pixels.len(), (f.width * f.height) as usize);
        for face in &f.faces {
            for c in (0x21u8..0x7f).map(char::from) {
                let g = face.glyph(c).unwrap_or_else(|| panic!("{c:?}"));
                assert!(g.advance > 0.1 && g.advance < 1.2, "{c:?} {}", g.advance);
                assert!(g.uv[2] > g.uv[0] && g.uv[3] > g.uv[1]);
            }
            assert!(face.glyph(' ').is_some_and(|g| g.advance > 0.2));
            assert!(face.glyph('é').is_some() && face.glyph('€').is_some());
            assert!(face.ascent > 0.8 && face.descent < -0.1);
        }
        // Bold is wider.
        assert!(f.face(true).advance('r') > f.face(false).advance('r'));
        // The outline value sits in the middle of the field: a glyph's centre is inside, its padding outside.
        let g = f.face(false).glyph('l').unwrap();
        let px = |u: f32, v: f32| f.pixels[((v * f.height as f32) as u32 * f.width + (u * f.width as f32) as u32) as usize];
        assert!(px((g.uv[0] + g.uv[2]) * 0.5, (g.uv[1] + g.uv[3]) * 0.5) > 140);
        assert!(px(g.uv[0] + 0.5 / f.width as f32, g.uv[1] + 0.5 / f.height as f32) < 40);
        assert!(Font::parse(b"RGF1").is_none() && Font::parse(b"nope").is_none());
    }

    #[test]
    fn text_wraps_aligns_and_scales_like_roblox() {
        let face = font().face(false);
        // One line, centred both ways.
        let p = layout(face, "Hi", 20.0, 0.0, 0.0, 200.0, 100.0, false, 2 | (1 << 4));
        assert_eq!(p.len(), 2);
        let em = em_for(face, 20.0);
        let w = (face.advance('H') + face.advance('i')) * em;
        assert!((p[0].x - (100.0 - w * 0.5)).abs() < 0.01);
        assert!(p[0].baseline > 50.0 && p[0].baseline < 60.0, "{}", p[0].baseline);
        // Left/top and right/bottom.
        let l = layout(face, "Hi", 20.0, 10.0, 5.0, 200.0, 100.0, false, 0);
        assert!((l[0].x - 10.0).abs() < 1e-4 && l[0].baseline < 25.0);
        let r = layout(face, "Hi", 20.0, 0.0, 0.0, 200.0, 100.0, false, 1 | (2 << 4));
        assert!((r[0].x - (200.0 - w)).abs() < 0.01 && r[0].baseline > 90.0);
        // Wrapping at spaces into a narrow box, and new lines.
        let wrapped = layout(face, "one two three", 20.0, 0.0, 0.0, 60.0, 100.0, true, 0);
        let lines: std::collections::BTreeSet<i32> = wrapped.iter().map(|p| p.baseline as i32).collect();
        assert_eq!(lines.len(), 3, "{wrapped:?}");
        assert_eq!(layout(face, "a\nb", 20.0, 0.0, 0.0, 100.0, 100.0, false, 0).iter().map(|p| p.baseline as i32).collect::<std::collections::BTreeSet<_>>().len(), 2);
        // TextScaled: the biggest size that fits, capped.
        let s = scaled_size(face, "Shop", 100.0, 30.0, 100.0);
        assert!((25.0..=30.0).contains(&s), "{s}");
        assert!(fits(face, "Shop", s, 100.0, 30.0) && !fits(face, "Shop", s + 1.0, 100.0, 30.0));
        assert_eq!(scaled_size(face, "Shop", 1000.0, 1000.0, 100.0), 100.0);
        assert_eq!(scaled_size(face, "Shop", 1000.0, 1000.0, 24.0), 24.0);
        // A long sentence in a square wraps to more lines at a smaller size.
        let long = scaled_size(face, "the quick brown fox jumps over the lazy dog", 100.0, 100.0, 100.0);
        assert!(long < 30.0 && long > 8.0, "{long}");
        assert_eq!(scaled_size(face, "", 100.0, 100.0, 100.0), 1.0);
        // A scaled word in a box a fraction of a pixel narrower than the whole-pixel
        // width its size was picked for stays one word (the draw lays out in that width).
        let mut broke_before = 0;
        for k in 0..200 {
            let w = 40.0 + k as f32 * 0.13;
            let size = scaled_size(face, "800687846", w.round(), 300.0, 100.0);
            let lines = |lw: f32| layout(face, "800687846", size, 0.0, 0.0, lw, 300.0, true, 0).iter().map(|p| p.baseline.to_bits()).collect::<std::collections::BTreeSet<_>>().len();
            broke_before += usize::from(lines(w) > 1);
            assert_eq!(lines(w.round().max(w)), 1, "w {w} size {size}");
        }
        assert!(broke_before > 0, "the exact width broke some of these words");
    }

    #[test]
    fn billboards_face_the_camera_and_keep_studs_and_pixels() {
        let v = view();
        let pose = Pose { position: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] };
        let mut gui = billboard(vec![label("x")]);
        gui.studs_offset = [0.0, 2.0, 0.0];
        let p = place(&gui, &pose, Vec3::splat(2.0), &v).unwrap();
        // 4 studs wide whatever the distance: width in the world = 4.
        assert!(((p.axis_x * p.size[0]).length() - 4.0).abs() < 1e-3);
        assert!((p.centre - Vec3::new(0.0, 2.0, 0.0)).length() < 1e-4);
        assert!(p.axis_x.normalize().dot(Vec3::X) > 0.999 && p.axis_y.normalize().dot(Vec3::NEG_Y) > 0.999);
        // An offset-only size stays the same on screen: twice as far, twice as big in the world.
        let mut px = gui.clone();
        px.size = UDim2::new(0.0, 200.0, 0.0, 50.0);
        let near = place(&px, &pose, Vec3::ONE, &v).unwrap();
        let far = place(&px, &Pose { position: [0.0, 0.0, -20.0], ..pose }, Vec3::ONE, &v).unwrap();
        assert_eq!(near.size, [200.0, 50.0]);
        assert!(((far.axis_x.length() / near.axis_x.length()) - 2.0).abs() < 0.01);
        // MaxDistance, behind the camera, no size.
        px.max_distance = 10.0;
        assert!(place(&px, &pose, Vec3::ONE, &v).is_none());
        assert!(place(&gui, &Pose { position: [0.0, 0.0, 40.0], ..pose }, Vec3::ONE, &v).is_none());
        let mut empty = gui.clone();
        empty.size = UDim2::default();
        assert!(place(&empty, &pose, Vec3::ONE, &v).is_none());
        // SizeOffset moves it by its own size.
        let mut shifted = gui.clone();
        shifted.size_offset = [0.0, 0.5];
        let s = place(&shifted, &pose, Vec3::ONE, &v).unwrap();
        assert!((s.centre.y - p.centre.y - 0.5).abs() < 1e-3, "{}", s.centre.y);
    }

    #[test]
    fn surface_guis_lie_on_their_face_and_hide_from_behind() {
        let v = view();
        let pose = Pose { position: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] };
        let size = Vec3::new(8.0, 4.0, 1.0);
        // The Back face (+Z) looks at the camera at +Z.
        let gui = Gui { kind: GuiKind::Surface, face: 2, canvas_size: [800.0, 400.0], elements: vec![label("x")], ..billboard(vec![]) };
        let p = place(&gui, &pose, size, &v).unwrap();
        assert_eq!(p.size, [800.0, 400.0]);
        assert!(((p.axis_x * 800.0).length() - 8.0).abs() < 1e-3 && ((p.axis_y * 400.0).length() - 4.0).abs() < 1e-3);
        assert!(p.centre.z > 0.5 && p.centre.z < 0.6);
        // Reads upright from outside: right is +X (the camera's right), down is -Y.
        assert!(p.axis_x.normalize().dot(Vec3::X) > 0.999 && p.axis_y.normalize().dot(Vec3::NEG_Y) > 0.999);
        // The Front face (-Z) faces away from this camera.
        assert!(place(&Gui { face: 5, ..gui.clone() }, &pose, size, &v).is_none());
        // PixelsPerStud sizing.
        let pps = Gui { sizing_mode: 1, pixels_per_stud: 25.0, ..gui.clone() };
        assert_eq!(place(&pps, &pose, size, &v).unwrap().size, [200.0, 100.0]);
        // Every face's axes are a right-handed frame pointing out of the part.
        for f in 0..6 {
            let (n, r, d) = face_axes(f);
            assert!((r.cross(-d) - n).length() < 1e-6, "face {f}");
        }
        // Top: a sign lying on its side (local -X up, as Brookhaven builds them) reads
        // upright, its canvas's width along the part's Z.
        let sign = Pose { position: [0.0, 0.0, 0.0], rotation: Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2).to_array() };
        let lying = Vec3::new(2.8, 0.2, 8.5);
        // The camera 12 studs out along the top's normal (world +X), looking back at it.
        let facing = View { eye: Vec3::new(12.0, 0.0, 0.0), right: Vec3::NEG_Z, up: Vec3::Y, forward: Vec3::NEG_X, ..view() };
        let top = place(&Gui { face: 1, sizing_mode: 1, pixels_per_stud: 10.0, ..gui.clone() }, &sign, lying, &facing).expect("the top faces the camera");
        assert_eq!(top.size, [85.0, 28.0]);
        assert!(top.axis_y.normalize().dot(Vec3::NEG_Y) > 0.999, "down is down: {:?}", top.axis_y);
    }

    #[test]
    fn elements_lay_out_by_udim2_and_anchor_and_clip_by_their_parents() {
        let mut frame = GuiElement { kind: kind::FRAME, size: UDim2::new(0.5, 0.0, 0.5, 0.0), position: UDim2::new(0.5, 0.0, 0.5, 0.0), anchor: [0.5, 0.5], flags: element_flags::CLIPS, background: [255, 0, 0, 255], ..GuiElement::default() };
        frame.parent = ROOT;
        let child = GuiElement { parent: 0, kind: kind::FRAME, size: UDim2::new(1.0, 20.0, 0.0, 10.0), position: UDim2::new(0.0, -5.0, 0.0, 0.0), background: [0, 255, 0, 255], ..GuiElement::default() };
        let gui = billboard(vec![frame, child]);
        let laid = lay_out(&gui, [200.0, 100.0], false);
        assert_eq!(laid[0].rect, [50.0, 25.0, 150.0, 75.0]);
        assert_eq!(laid[1].rect, [45.0, 25.0, 165.0, 35.0]);
        assert_eq!(laid[1].clip, [50.0, 25.0, 150.0, 75.0]);
        // Global ZIndex sorts; Sibling keeps the stream's order.
        let mut g = gui.clone();
        g.elements[0].z_index = 5;
        assert_eq!(draw_order(&g), vec![0, 1]);
        g.flags |= gf::GLOBAL_Z;
        assert_eq!(draw_order(&g), vec![1, 0]);
    }

    #[test]
    fn a_list_layout_stacks_its_children_in_order_with_padding() {
        use crate::format::gui::layout;
        let list = GuiElement { kind: kind::FRAME, size: UDim2::new(1.0, 0.0, 1.0, 0.0), layout: layout::VERTICAL, layout_align: 1, layout_padding: [0.0, 4.0], ..GuiElement::default() };
        let row = |index: u8, h: f32| GuiElement { parent: 0, kind: kind::FRAME, size: UDim2::new(0.5, 0.0, 0.0, h), position: UDim2::new(0.0, 999.0, 0.0, 999.0), layout_index: index, ..GuiElement::default() };
        let mut first = list.clone();
        first.parent = ROOT;
        // Streamed in draw order: the second row (index 1) comes first.
        let gui = billboard(vec![first, row(1, 20.0), row(0, 10.0)]);
        let laid = lay_out(&gui, [100.0, 100.0], false);
        // Centred across (50 wide in 100), stacked from the top: 10, 4 apart, then 20.
        assert_eq!(laid[2].rect, [25.0, 0.0, 75.0, 10.0]);
        assert_eq!(laid[1].rect, [25.0, 14.0, 75.0, 34.0]);
        // Horizontal, right-aligned, vertically centred.
        let mut h = gui.clone();
        h.elements[0].layout = layout::HORIZONTAL;
        h.elements[0].layout_align = 2 | (1 << 4);
        h.elements[0].layout_padding = [0.1, 0.0];
        let laid = lay_out(&h, [200.0, 100.0], false);
        // Widths 100 and 100 plus a 20 gap = 220 > 200: it runs off the left.
        assert_eq!(laid[2].rect[0], -20.0);
        assert_eq!(laid[1].rect[0], 100.0);
        assert_eq!(laid[1].rect[1], 40.0);
    }

    fn budget() -> Budget {
        Budget { guis: 100, quads: 10_000, strokes: true }
    }

    #[test]
    fn a_label_becomes_boxes_outlines_and_glyphs_in_order() {
        let v = view();
        let mut l = label("Ab");
        l.background = [10, 20, 30, 200];
        l.border_size = 2;
        l.border = [1, 2, 3, 255];
        l.stroke = [0, 0, 0, 255];
        l.stroke_size = 1;
        let gui = billboard(vec![l.clone()]);
        let at = place(&gui, &Pose { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0] }, Vec3::ONE, &v).unwrap();
        let mut out = Vec::new();
        let n = emit(&gui, &at, 1.0, &budget(), 1000, 1.0, &mut ScaledCache::default(), &mut out);
        // Border, background, 2 outlines, 2 glyphs.
        assert_eq!(n, 6);
        assert_eq!(out[0].color, [1, 2, 3, 255]);
        assert_eq!(out[0].rect[0], -2.0);
        assert_eq!(out[1].color, [10, 20, 30, 200]);
        assert!(out[2].params[0] == QUAD_GLYPH && out[2].params[1] < 0.5 && out[2].color == [0, 0, 0, 255]);
        assert!(out[4].params[1] == 0.5 && out[4].color == [255, 255, 255, 255]);
        // No strokes on a budget without them; nothing past the room.
        let mut out = Vec::new();
        assert_eq!(emit(&gui, &at, 1.0, &Budget { strokes: false, ..budget() }, 1000, 1.0, &mut ScaledCache::default(), &mut out), 4);
        let mut out = Vec::new();
        assert_eq!(emit(&gui, &at, 1.0, &budget(), 3, 1.0, &mut ScaledCache::default(), &mut out), 3);
        // Text too small on screen isn't drawn (its boxes are).
        let mut out = Vec::new();
        assert_eq!(emit(&gui, &at, 1.0, &budget(), 1000, 0.05, &mut ScaledCache::default(), &mut out), 2);
        // A UICorner rounds the box and drops the plain border.
        let mut round = l.clone();
        round.flags |= element_flags::CORNER;
        round.corner = [0.0, 8.0];
        let mut out = Vec::new();
        emit(&billboard(vec![round]), &at, 1.0, &budget(), 1000, 1.0, &mut ScaledCache::default(), &mut out);
        assert_eq!(out[0].color, [10, 20, 30, 200]);
        assert_eq!(out[0].tex[0], 8.0);
        // A tinted image shows as its tint; a picture (white) as nothing yet.
        let img = GuiElement { kind: kind::IMAGE, image: 5, image_color: [0, 200, 0, 255], background: [0; 4], size: UDim2::new(1.0, 0.0, 1.0, 0.0), ..GuiElement::default() };
        let mut out = Vec::new();
        assert_eq!(emit(&billboard(vec![img.clone()]), &at, 1.0, &budget(), 1000, 1.0, &mut ScaledCache::default(), &mut out), 1);
        let mut out = Vec::new();
        assert_eq!(emit(&billboard(vec![GuiElement { image_color: [255, 255, 255, 255], ..img }]), &at, 1.0, &budget(), 1000, 1.0, &mut ScaledCache::default(), &mut out), 0);
    }

    #[test]
    fn build_keeps_the_nearest_within_budget_and_draws_on_top_last() {
        let v = view();
        let env = crate::lighting::environment(&Default::default(), &Default::default(), &Default::default());
        let mut guis = HashMap::new();
        for i in 1..=10u32 {
            let mut g = billboard(vec![label("hi")]);
            g.id = i;
            g.part = i;
            if i == 3 {
                g.flags = gf::ALWAYS_ON_TOP;
            }
            guis.insert(i, g);
        }
        // A GUI whose part the view hasn't got draws nothing.
        guis.insert(99, Gui { id: 99, part: 99, ..guis[&1].clone() });
        let anchor = |part: u32| (part <= 10).then(|| Anchor { pose: Pose { position: [0.0, 0.0, -(part as f32) * 5.0], rotation: [0.0, 0.0, 0.0, 1.0] }, size: Vec3::ONE });
        let mut list = GuiList::default();
        build(&guis, anchor, &v, &env, &Budget { guis: 4, quads: 10_000, strokes: true }, &mut ScaledCache::default(), &mut list);
        assert_eq!((list.drawn, list.over_budget), (4, 6));
        // Parts 1-4 are the nearest; part 3 is on top: drawn last.
        let ends = list.quads.len() as u32;
        assert!(list.world > 0 && list.world < ends);
        let z_of = |q: &GuiQuad| q.origin[2];
        let world: Vec<f32> = list.quads[..list.world as usize].iter().map(z_of).collect();
        assert!(world.windows(2).all(|w| w[0] <= w[1] + 1e-3), "far to near: {world:?}");
        assert!(list.quads[list.world as usize..].iter().all(|q| (q.origin[2] + 15.0).abs() < 2.0));
        // The quad budget holds.
        build(&guis, anchor, &v, &env, &Budget { guis: 10, quads: 5, strokes: true }, &mut ScaledCache::default(), &mut list);
        assert!(list.quads.len() <= 5);
        assert_eq!(image_ids(&guis), Vec::<u64>::new());
    }

    #[test]
    fn light_influence_mixes_the_scene_light_in() {
        let env = crate::lighting::environment(&Default::default(), &Default::default(), &Default::default());
        let lit = scene_light(&env, Vec3::Y);
        assert!(lit > 0.12 && lit <= 1.25);
        assert!(scene_light(&env, Vec3::NEG_Y) <= lit);
    }

    #[test]
    fn the_quad_layout_is_what_the_shader_reads() {
        assert_eq!(std::mem::size_of::<GuiQuad>(), 104);
    }
}
