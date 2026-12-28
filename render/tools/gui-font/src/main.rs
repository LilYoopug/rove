//! Builds `render/viewer/src/gui_font.bin`, the 3D view's text atlas: every
//! glyph the view draws GUI text with, as a signed distance field, from an
//! open font (Liberation Sans 2.x, SIL Open Font License 1.1: see
//! render/viewer/src/gui_font.LICENSE).
//!
//! ```text
//! cargo run --release -- /usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf \
//!     /usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf ../../viewer/src/gui_font.bin
//! ```
//!
//! The file (little-endian):
//!
//! ```text
//! "RGF1" em:u8 spread:u8 faces:u8 0:u8 width:u16 height:u16
//! face  = ascent:f32 descent:f32 line_gap:f32 count:u16 glyph[count]   (em units)
//! glyph = char:u32 advance:f32 x0:f32 y0:f32 x1:f32 y1:f32 ax:u16 ay:u16 aw:u16 ah:u16
//! then width*height/2 bytes of distances, two texels a byte (the first in
//! the high nibble), 0..15 over -spread..+spread (7.5 = the outline, more inside)
//! ```
//!
//! A glyph's quad runs from (x0, y0) to (x1, y1) about the pen on the
//! baseline (y up, em units, padding included) and shows the atlas texels
//! (ax, ay)..(ax+aw, ay+ah).
use ab_glyph::{Font, FontRef, ScaleFont};

/// Atlas pixels per em.
const EM: u32 = 24;
/// Distance the field spans either side of the outline, atlas pixels.
const SPREAD: u32 = 3;
/// Supersampling of the outline before the distance transform.
const UP: u32 = 8;
const WIDTH: u32 = 512;

fn chars() -> Vec<char> {
    // ASCII, the accented letters of Latin-1 and the symbols games put on signs most.
    let mut out: Vec<char> = (0x20u32..=0x7e).chain(0xc0..=0xff).filter_map(char::from_u32).collect();
    out.extend(['¡', '¿', '©', '®', '°', '«', '»', '£', '¥', '¢', '§', '•', '…', '‘', '’', '“', '”', '–', '—', '€', '™', '←', '↑', '→', '↓', '♥', '★', '✓']);
    out
}

/// Squared distances to the nearest set sample (Felzenszwalb & Huttenlocher), in place.
fn edt_1d(f: &mut [f64]) {
    let n = f.len();
    let mut v = vec![0usize; n];
    let mut z = vec![0f64; n + 1];
    let mut d = vec![0f64; n];
    let mut k = 0usize;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        loop {
            let p = v[k];
            let s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2.0 * q as f64 - 2.0 * p as f64);
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s <= z[k] {
                // k == 0 and the new parabola wins everywhere left of z[1]
                v[0] = q;
                z[1] = f64::INFINITY;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f64::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let p = v[k];
        *out = (q as f64 - p as f64).powi(2) + f[p];
    }
    f.copy_from_slice(&d);
}

fn edt(set: &[bool], w: usize, h: usize) -> Vec<f64> {
    const BIG: f64 = 1e20;
    let mut g: Vec<f64> = set.iter().map(|s| if *s { 0.0 } else { BIG }).collect();
    let mut col = vec![0f64; h];
    for x in 0..w {
        for y in 0..h {
            col[y] = g[y * w + x];
        }
        edt_1d(&mut col);
        for y in 0..h {
            g[y * w + x] = col[y];
        }
    }
    for y in 0..h {
        edt_1d(&mut g[y * w..(y + 1) * w]);
    }
    g
}

struct Glyph {
    ch: char,
    advance: f32,
    plane: [f32; 4],
    w: u32,
    h: u32,
    pixels: Vec<u8>,
    at: (u32, u32),
}

fn face_glyphs(font: &FontRef) -> (f32, f32, f32, Vec<Glyph>) {
    let units = font.units_per_em().unwrap_or(2048.0);
    let hi = font.as_scaled((EM * UP) as f32);
    let mut out = Vec::new();
    for ch in chars() {
        let id = font.glyph_id(ch);
        if id.0 == 0 && ch != ' ' {
            continue;
        }
        let advance = font.h_advance_unscaled(id) / units;
        let glyph = id.with_scale_and_position((EM * UP) as f32, ab_glyph::point(0.0, 0.0));
        let Some(outline) = hi.outline_glyph(glyph) else {
            out.push(Glyph { ch, advance, plane: [0.0; 4], w: 0, h: 0, pixels: Vec::new(), at: (0, 0) });
            continue;
        };
        let b = outline.px_bounds();
        // The hi-res bitmap, padded by the spread, its origin on a whole atlas texel.
        let pad = (SPREAD * UP) as f32;
        let x0 = ((b.min.x - pad) / UP as f32).floor() * UP as f32;
        let y0 = ((b.min.y - pad) / UP as f32).floor() * UP as f32;
        let x1 = ((b.max.x + pad) / UP as f32).ceil() * UP as f32;
        let y1 = ((b.max.y + pad) / UP as f32).ceil() * UP as f32;
        let (hw, hh) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let mut cover = vec![0f32; hw * hh];
        let (ox, oy) = ((b.min.x - x0) as i64, (b.min.y - y0) as i64);
        outline.draw(|x, y, c| {
            let (px, py) = (x as i64 + ox, y as i64 + oy);
            if px >= 0 && py >= 0 && (px as usize) < hw && (py as usize) < hh {
                cover[py as usize * hw + px as usize] = c;
            }
        });
        let inside: Vec<bool> = cover.iter().map(|c| *c >= 0.5).collect();
        let outside: Vec<bool> = inside.iter().map(|v| !v).collect();
        let to_in = edt(&inside, hw, hh);
        let to_out = edt(&outside, hw, hh);
        let (w, h) = (hw as u32 / UP, hh as u32 / UP);
        let mut pixels = vec![0u8; (w * h) as usize];
        for ty in 0..h {
            for tx in 0..w {
                // The texel's centre in the hi-res bitmap: average its block's signed distance.
                let mut sum = 0.0;
                for sy in 0..UP {
                    for sx in 0..UP {
                        let i = ((ty * UP + sy) as usize) * hw + (tx * UP + sx) as usize;
                        let d = if inside[i] { -(to_out[i].sqrt() - 0.5) } else { to_in[i].sqrt() - 0.5 };
                        sum += d;
                    }
                }
                let d = sum / (UP * UP) as f64 / UP as f64; // atlas pixels, + outside
                let v = (0.5 - d / (2.0 * SPREAD as f64)).clamp(0.0, 1.0);
                pixels[(ty * w + tx) as usize] = (v * 255.0).round() as u8;
            }
        }
        // ab_glyph's y grows down from the baseline: the plane's y is up.
        let s = (EM * UP) as f32;
        let plane = [x0 / s, -y1 / s, x1 / s, -y0 / s];
        out.push(Glyph { ch, advance, plane, w, h, pixels, at: (0, 0) });
    }
    let ascent = font.ascent_unscaled() / units;
    let descent = font.descent_unscaled() / units;
    let gap = font.line_gap_unscaled() / units;
    (ascent, descent, gap, out)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: rove-gui-font <regular.ttf> [bold.ttf ...] <out.bin>");
        std::process::exit(2);
    }
    let out_path = args.last().unwrap();
    let datas: Vec<Vec<u8>> = args[1..args.len() - 1].iter().map(|p| std::fs::read(p).expect("a font file")).collect();
    let mut faces = Vec::new();
    for d in &datas {
        let font = FontRef::try_from_slice(d).expect("a TrueType font");
        faces.push(face_glyphs(&font));
    }
    // Shelf packing, tallest first, 1 texel apart.
    let mut order: Vec<(usize, usize)> = faces.iter().enumerate().flat_map(|(f, face)| (0..face.3.len()).map(move |g| (f, g))).collect();
    order.sort_by_key(|&(f, g)| std::cmp::Reverse((faces[f].3[g].h, faces[f].3[g].w)));
    let (mut x, mut y, mut shelf) = (0u32, 0u32, 0u32);
    for &(f, g) in &order {
        let gl = &mut faces[f].3[g];
        if gl.w == 0 {
            continue;
        }
        if x + gl.w > WIDTH {
            x = 0;
            y += shelf + 1;
            shelf = 0;
        }
        gl.at = (x, y);
        x += gl.w + 1;
        shelf = shelf.max(gl.h);
    }
    let height = (y + shelf).next_multiple_of(4);
    let mut atlas = vec![0u8; (WIDTH * height) as usize];
    for face in &faces {
        for gl in &face.3 {
            for row in 0..gl.h {
                let dst = ((gl.at.1 + row) * WIDTH + gl.at.0) as usize;
                atlas[dst..dst + gl.w as usize].copy_from_slice(&gl.pixels[(row * gl.w) as usize..((row + 1) * gl.w) as usize]);
            }
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RGF1");
    out.extend_from_slice(&[EM as u8, SPREAD as u8, faces.len() as u8, 0]);
    out.extend_from_slice(&(WIDTH as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    for (ascent, descent, gap, glyphs) in &faces {
        for v in [*ascent, *descent, *gap] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(glyphs.len() as u16).to_le_bytes());
        for g in glyphs {
            out.extend_from_slice(&(g.ch as u32).to_le_bytes());
            for v in [g.advance, g.plane[0], g.plane[1], g.plane[2], g.plane[3]] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for v in [g.at.0, g.at.1, g.w, g.h] {
                out.extend_from_slice(&(v as u16).to_le_bytes());
            }
        }
    }
    // Four bits a texel: the outline moves by at most a fifth of a texel.
    let q = |v: u8| ((v as u32 * 15 + 127) / 255) as u8;
    out.extend(atlas.chunks(2).map(|p| (q(p[0]) << 4) | q(p[1])));
    std::fs::write(out_path, &out).expect("write the atlas");
    eprintln!("{} faces, {}x{} atlas, {} bytes", faces.len(), WIDTH, height, out.len());
}
