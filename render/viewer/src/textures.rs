//! Texture images on the CPU: Roblox's own image files (PNG or JPEG, as
//! delivered for a MeshPart's TextureID, a SpecialMesh's TextureId, a
//! SurfaceAppearance's ColorMap, a Shirt's or Pants' template, a T-shirt or
//! a face) turned into what the GPU uploads: RGBA8, its alpha premultiplied
//! (so filtering and mipmaps never bleed the colour of see-through pixels
//! into the edges), no larger than the quality's cap, with every mip level
//! made here (WebGL2 and WebGPU alike, no render pass needed).
//!
//! The browser decodes the files itself (`createImageBitmap`, no decoder in
//! the WebAssembly module) and hands the pixels over; natively (`native`)
//! PNG and JPEG are decoded here.
//!
//! The clothing template's layout ([`template`]) is Roblox's published
//! classic layout (585 x 559 pixels), written out here as rectangles; no
//! Roblox file is shipped.

/// The most pixels a side of an uploaded image has, by quality (larger
/// images are scaled down first).
pub fn cap(quality: crate::Quality) -> u32 {
    match quality {
        crate::Quality::High => 1024,
        crate::Quality::Medium => 512,
        crate::Quality::Low => 256,
    }
}

/// Images larger than this a side are refused outright (Roblox's own limit is 1024).
pub const MAX_SIDE: u32 = 4096;

/// One image ready for the GPU: RGBA8 with premultiplied alpha, every mip
/// level from the full size down to 1 x 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// (width, height, pixels) per level, largest first.
    pub levels: Vec<(u32, u32, Vec<u8>)>,
}

impl Image {
    /// GPU bytes all its levels take.
    pub fn bytes(&self) -> u64 {
        self.levels.iter().map(|(_, _, p)| p.len() as u64).sum()
    }
}

/// A clothing template's faces grown a few pixels into the unused space
/// around them (each border pixel copied outward), so filtering and the
/// smaller mip levels near a face's edge read the face's own colour, not the
/// see-through space beside it (which would show a thin line of skin along
/// every edge of a sleeve or trouser leg). Images of another size are taken
/// as the template scaled.
pub fn pad_template(width: u32, height: u32, rgba: &mut [u8]) {
    const PAD: i64 = 4;
    let (w, h) = (width as i64, height as i64);
    if rgba.len() != (w * h * 4) as usize || w < 8 || h < 8 {
        return;
    }
    let (kx, ky) = (width as f32 / template::WIDTH, height as f32 / template::HEIGHT);
    let rects: Vec<[i64; 4]> = template::all()
        .iter()
        .map(|r| {
            let x0 = (r[0] * kx).round() as i64;
            let y0 = (r[1] * ky).round() as i64;
            let x1 = ((r[0] + r[2]) * kx).round() as i64;
            let y1 = ((r[1] + r[3]) * ky).round() as i64;
            [x0.clamp(0, w), y0.clamp(0, h), x1.clamp(0, w), y1.clamp(0, h)]
        })
        .collect();
    let mut inside = vec![false; (w * h) as usize];
    for &[x0, y0, x1, y1] in &rects {
        for y in y0..y1 {
            for x in x0..x1 {
                inside[(y * w + x) as usize] = true;
            }
        }
    }
    let mut written = inside.clone();
    for &[x0, y0, x1, y1] in &rects {
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        for y in (y0 - PAD).max(0)..(y1 + PAD).min(h) {
            for x in (x0 - PAD).max(0)..(x1 + PAD).min(w) {
                let at = (y * w + x) as usize;
                if written[at] {
                    continue;
                }
                let (sx, sy) = (x.clamp(x0, x1 - 1), y.clamp(y0, y1 - 1));
                let from = ((sy * w + sx) * 4) as usize;
                let px: [u8; 4] = rgba[from..from + 4].try_into().unwrap();
                rgba[at * 4..at * 4 + 4].copy_from_slice(&px);
                written[at] = true;
            }
        }
    }
}

/// Straight RGBA (`width` x `height`) as an [`Image`] no larger than `cap` a side.
pub fn prepare(width: u32, height: u32, rgba: &[u8], cap: u32) -> Result<Image, String> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("An image of {width} x {height} pixels can't be shown"));
    }
    if rgba.len() != width as usize * height as usize * 4 {
        return Err("The image's pixels don't match its size".into());
    }
    let mut pixels = rgba.to_vec();
    premultiply(&mut pixels);
    let cap = cap.max(1);
    let (mut w, mut h) = (width, height);
    if w > cap || h > cap {
        let k = cap as f64 / w.max(h) as f64;
        let (nw, nh) = (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1));
        pixels = resize(&pixels, w, h, nw, nh);
        (w, h) = (nw, nh);
    }
    let mut levels = vec![(w, h, pixels)];
    while w > 1 || h > 1 {
        let (pw, ph) = (w, h);
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
        let next = resize(&levels.last().unwrap().2, pw, ph, w, h);
        levels.push((w, h, next));
    }
    Ok(Image { width: levels[0].0, height: levels[0].1, levels })
}

fn premultiply(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a == 255 {
            continue;
        }
        for c in &mut p[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
}

/// Area-averaged resampling (each target pixel the mean of the source
/// pixels it covers, partly covered ones weighted by how much).
pub fn resize(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw.max(1) as usize, dh.max(1) as usize);
    // Each axis: for every target index, the (source index, weight) it averages.
    let spans = |s: usize, d: usize| -> Vec<Vec<(usize, f32)>> {
        let k = s as f64 / d as f64;
        (0..d)
            .map(|i| {
                let (a, b) = (i as f64 * k, ((i + 1) as f64 * k).min(s as f64));
                let mut out = Vec::new();
                let mut x = a.floor() as usize;
                while (x as f64) < b && x < s {
                    let lo = a.max(x as f64);
                    let hi = b.min(x as f64 + 1.0);
                    if hi > lo {
                        out.push((x, (hi - lo) as f32));
                    }
                    x += 1;
                }
                if out.is_empty() {
                    out.push((a.floor().min(s as f64 - 1.0) as usize, 1.0));
                }
                out
            })
            .collect()
    };
    let (xs, ys) = (spans(sw, dw), spans(sh, dh));
    let mut out = vec![0u8; dw * dh * 4];
    for (y, yspan) in ys.iter().enumerate() {
        for (x, xspan) in xs.iter().enumerate() {
            let mut acc = [0f32; 4];
            let mut total = 0f32;
            for &(sy, wy) in yspan {
                for &(sx, wx) in xspan {
                    let w = wx * wy;
                    let at = (sy * sw + sx) * 4;
                    for c in 0..4 {
                        acc[c] += src[at + c] as f32 * w;
                    }
                    total += w;
                }
            }
            let at = (y * dw + x) * 4;
            for c in 0..4 {
                out[at + c] = (acc[c] / total.max(1e-6)).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// What kind of image file `bytes` is (by its signature).
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        Some("jpeg")
    } else {
        None
    }
}

/// A PNG or JPEG file's straight RGBA pixels (native builds).
#[cfg(feature = "native")]
pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    match sniff(bytes) {
        Some("png") => {
            let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
            decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
            let mut reader = decoder.read_info().map_err(|e| format!("That PNG can't be read: {e}"))?;
            let (w, h) = (reader.info().width, reader.info().height);
            if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
                return Err(format!("An image of {w} x {h} pixels can't be shown"));
            }
            let mut buf = vec![0; reader.output_buffer_size().ok_or("That PNG is too large")?];
            let info = reader.next_frame(&mut buf).map_err(|e| format!("That PNG can't be read: {e}"))?;
            buf.truncate(info.buffer_size());
            let rgba = match info.color_type {
                png::ColorType::Rgba => buf,
                png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
                png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
                png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
                other => return Err(format!("That PNG's colour type ({other:?}) isn't supported")),
            };
            Ok((info.width, info.height, rgba))
        }
        Some("jpeg") => {
            use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
            let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
            let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), options);
            // The size from the frame header first: a huge image is refused before any pixel is decoded.
            decoder.decode_headers().map_err(|e| format!("That JPEG can't be read: {e:?}"))?;
            let (w, h) = decoder.dimensions().ok_or("That JPEG can't be read")?;
            if w == 0 || h == 0 || w as u32 > MAX_SIDE || h as u32 > MAX_SIDE {
                return Err(format!("An image of {w} x {h} pixels can't be shown"));
            }
            let pixels = decoder.decode().map_err(|e| format!("That JPEG can't be read: {e:?}"))?;
            let (w, h) = decoder.dimensions().ok_or("That JPEG can't be read")?;
            let (w, h) = (w as u32, h as u32);
            if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || pixels.len() != (w * h * 4) as usize {
                return Err("That JPEG can't be read".into());
            }
            Ok((w, h, pixels))
        }
        _ => Err("Not a PNG or JPEG image".into()),
    }
}

/// Roblox's classic clothing template (Shirt, Pants): 585 x 559 pixels, the
/// torso in the middle at the top, the right limb's faces on the left below
/// it and the left limb's on the right (as seen facing the character). Each
/// face's rectangle in pixels, the face seen upright from outside.
pub mod template {
    pub const WIDTH: f32 = 585.0;
    pub const HEIGHT: f32 = 559.0;

    /// x, y, width, height in template pixels.
    pub type Rect = [f32; 4];

    /// The six faces of one body part. Front is the part's -Z face (where a
    /// character looks), right its +X face, left its -X face.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Region {
        pub front: Rect,
        pub back: Rect,
        pub right: Rect,
        pub left: Rect,
        pub top: Rect,
        pub bottom: Rect,
    }

    /// The torso: R, F, L, B left to right across the middle row, U above F, D below it.
    pub const TORSO: Region = Region {
        right: [165.0, 74.0, 64.0, 128.0],
        front: [231.0, 74.0, 128.0, 128.0],
        left: [361.0, 74.0, 64.0, 128.0],
        back: [427.0, 74.0, 128.0, 128.0],
        top: [231.0, 8.0, 128.0, 64.0],
        bottom: [231.0, 204.0, 128.0, 64.0],
    };

    /// The right arm (Shirt) or leg (Pants): L, B, R, F left to right, U and D over and under F.
    pub const RIGHT_LIMB: Region = Region {
        left: [19.0, 355.0, 64.0, 128.0],
        back: [85.0, 355.0, 64.0, 128.0],
        right: [151.0, 355.0, 64.0, 128.0],
        front: [217.0, 355.0, 64.0, 128.0],
        top: [217.0, 289.0, 64.0, 64.0],
        bottom: [217.0, 485.0, 64.0, 64.0],
    };

    /// The left arm or leg: F, L, B, R left to right, U and D over and under F.
    pub const LEFT_LIMB: Region = Region {
        front: [308.0, 355.0, 64.0, 128.0],
        left: [374.0, 355.0, 64.0, 128.0],
        back: [440.0, 355.0, 64.0, 128.0],
        right: [506.0, 355.0, 64.0, 128.0],
        top: [308.0, 289.0, 64.0, 64.0],
        bottom: [308.0, 485.0, 64.0, 64.0],
    };

    /// Where a T-shirt (ShirtGraphic) goes: the torso's front.
    pub const GRAPHIC: Rect = TORSO.front;

    /// Every face of the three regions.
    pub fn all() -> [Rect; 18] {
        let mut out = [[0.0; 4]; 18];
        for (k, r) in [TORSO, RIGHT_LIMB, LEFT_LIMB].into_iter().enumerate() {
            out[k * 6..k * 6 + 6].copy_from_slice(&[r.front, r.back, r.right, r.left, r.top, r.bottom]);
        }
        out
    }

    /// The template coordinates (0..1) of point (a, b) of `rect` (0..1 across
    /// and down), kept half a pixel inside it so filtering never reads the
    /// neighbouring face's pixels.
    pub fn uv(rect: Rect, a: f32, b: f32) -> [f32; 2] {
        let [x, y, w, h] = rect;
        [(x + 0.5 + a * (w - 1.0)) / WIDTH, (y + 0.5 + b * (h - 1.0)) / HEIGHT]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_premultiplied_capped_and_get_every_mip_level() {
        // 585 x 559 (a clothing template), half of it see-through red.
        let (w, h) = (585u32, 559u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for _x in 0..w {
                rgba.extend_from_slice(if y < h / 2 { &[255, 0, 0, 0] } else { &[0, 0, 255, 255] });
            }
        }
        let img = prepare(w, h, &rgba, 256).unwrap();
        assert_eq!((img.width, img.height), (256, 245));
        assert_eq!(img.levels.last().map(|l| (l.0, l.1)), Some((1, 1)));
        assert_eq!(img.levels.len(), 9);
        // The see-through half carries no colour (premultiplied), the rest stays blue.
        let top = &img.levels[0].2[..4];
        assert_eq!(top, &[0, 0, 0, 0]);
        let last = img.levels[0].2.len() - 4;
        assert_eq!(&img.levels[0].2[last..], &[0, 0, 255, 255]);
        // The 1 x 1 level averages both: half-covered blue, no red bled in.
        let px = &img.levels.last().unwrap().2;
        assert!(px[0] == 0 && (px[2] as i32 - px[3] as i32).abs() <= 1 && (120..=136).contains(&px[3]), "{px:?}");
        assert!(img.bytes() > (256 * 245 * 4) as u64 && img.bytes() < (256 * 245 * 4 * 3 / 2) as u64);
        // Under the cap: kept as is.
        let small = prepare(4, 2, &[255; 32], 1024).unwrap();
        assert_eq!((small.width, small.height, small.levels.len()), (4, 2, 3));
        assert!(prepare(0, 2, &[], 64).is_err());
        assert!(prepare(2, 2, &[0; 15], 64).is_err());
        assert!(prepare(5000, 1, &vec![0; 20000], 64).is_err());
    }

    #[test]
    fn the_template_rectangles_stay_inside_it_and_do_not_overlap() {
        let regions = [template::TORSO, template::RIGHT_LIMB, template::LEFT_LIMB];
        let mut rects = Vec::new();
        for r in regions {
            rects.extend([r.front, r.back, r.right, r.left, r.top, r.bottom]);
        }
        for (i, a) in rects.iter().enumerate() {
            assert!(a[0] >= 0.0 && a[1] >= 0.0 && a[0] + a[2] <= template::WIDTH && a[1] + a[3] <= template::HEIGHT, "{a:?}");
            for b in &rects[i + 1..] {
                let apart = a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0] || a[1] + a[3] <= b[1] || b[1] + b[3] <= a[1];
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
        // Half a pixel in from each corner.
        let [u0, v0] = template::uv(template::TORSO.front, 0.0, 0.0);
        let [u1, v1] = template::uv(template::TORSO.front, 1.0, 1.0);
        assert!((u0 * 585.0 - 231.5).abs() < 1e-3 && (v0 * 559.0 - 74.5).abs() < 1e-3);
        assert!((u1 * 585.0 - 358.5).abs() < 1e-3 && (v1 * 559.0 - 201.5).abs() < 1e-3);
    }

    #[test]
    fn template_faces_grow_into_the_space_around_them_but_never_into_each_other() {
        let (w, h) = (585u32, 559u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        let set = |rgba: &mut Vec<u8>, x: u32, y: u32, c: [u8; 4]| {
            let at = ((y * w + x) * 4) as usize;
            rgba[at..at + 4].copy_from_slice(&c);
        };
        // The torso front's top-left pixel red, the right side face's top-right pixel green.
        set(&mut rgba, 231, 74, [255, 0, 0, 255]);
        set(&mut rgba, 228, 74, [0, 255, 0, 255]);
        pad_template(w, h, &mut rgba);
        let at = |x: u32, y: u32| -> [u8; 4] { rgba[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize].try_into().unwrap() };
        // Above the front (the gap between the top face and it): the front's border copied up.
        assert_eq!(at(231, 73), [255, 0, 0, 255]);
        assert_eq!(at(231, 72), [255, 0, 0, 255]);
        // The two pixels between the right side face (ends at 229) and the front (starts at
        // 231): taken by the first face to claim them, never painted over a face.
        assert_eq!(at(228, 74), [0, 255, 0, 255]);
        assert_eq!(at(231, 74), [255, 0, 0, 255]);
        // Far from every face: untouched.
        assert_eq!(at(5, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn image_files_are_told_apart_by_their_signature() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some("png"));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Some("jpeg"));
        assert_eq!(sniff(b"<roblox"), None);
    }

    #[cfg(feature = "native")]
    #[test]
    fn png_files_decode_natively() {
        let png = crate::native::encode_png(2, 1, &[255, 0, 0, 255, 0, 255, 0, 128]).unwrap();
        let (w, h, px) = decode(&png).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(px, vec![255, 0, 0, 255, 0, 255, 0, 128]);
        assert!(decode(b"nope").is_err());
        assert!(decode(&png[..20]).is_err());
    }

    #[cfg(feature = "native")]
    #[test]
    fn a_huge_jpeg_is_refused_from_its_header() {
        // SOI, a baseline frame header of 8192 x 16 (one component), a Huffman table, then SOS.
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 16, 0x20, 0x00, 1, 1, 0x11, 0];
        jpeg.extend_from_slice(&[0xff, 0xc4, 0, 20, 0x00, 1]);
        jpeg.extend_from_slice(&[0; 15]);
        jpeg.push(0);
        jpeg.extend_from_slice(&[0xff, 0xda, 0, 8, 1, 1, 0x00, 0, 63, 0]);
        jpeg.extend_from_slice(&[0; 64]);
        jpeg.extend_from_slice(&[0xff, 0xd9]);
        let error = decode(&jpeg).unwrap_err();
        assert!(error.contains("8192 x 16"), "{error}");
    }
}
