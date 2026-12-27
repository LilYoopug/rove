//! A contact sheet of the showcase's material row: each named material up
//! close, drawn natively (lavapipe works: VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json).
//!
//! ```text
//! cargo run --release --features native --example material_gallery -- <out.png> [--quality high] [--tile 360x270] [--distance 7]
//! ```

use rove_render::{materials, synth, CameraMode, Quality, QualityChoice};

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

// The showcase's material row (synth.rs `showcase`): 22 blocks 4 studs apart.
const ROW: [u16; 22] = [256, 272, 288, 512, 528, 784, 800, 816, 832, 848, 880, 1280, 1296, 1312, 1088, 1056, 1040, 1072, 1536, 1568, 1584, 804];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::PathBuf::from(args.first().map(String::as_str).unwrap_or("materials.png"));
    let quality = arg(&args, "--quality").and_then(Quality::parse).unwrap_or(Quality::High);
    let (tw, th) = arg(&args, "--tile").and_then(|s| s.split_once('x')).map(|(a, b)| (a.parse().unwrap_or(360), b.parse().unwrap_or(270))).unwrap_or((360u32, 270u32));
    let distance = arg(&args, "--distance").and_then(|s| s.parse::<f32>().ok()).unwrap_or(7.0);
    let cols = 6u32;
    let rows = (ROW.len() as u32).div_ceil(cols);
    let rec = synth::showcase();
    let mut off = rove_render::native::Offscreen::new(tw, th, QualityChoice::Fixed(quality)).unwrap_or_else(|e| panic!("{e}"));
    let t = 6000.0;
    let mut next = rec.play(0, t - 1000.0, &mut off.viewer);
    let mut now = t - 1000.0;
    while now < t {
        next = rec.play(next, now, &mut off.viewer);
        off.draw(now);
        now += 100.0;
    }
    let _ = rec.play(next, rec.duration(), &mut off.viewer);
    let mut sheet = vec![0u8; (tw * cols * th * rows * 4) as usize];
    for (i, raw) in ROW.iter().enumerate() {
        let cam = &mut off.viewer.view.camera;
        cam.set_mode(CameraMode::Orbit);
        cam.orbit_centre = Some(glam::Vec3::new(-42.0 + i as f32 * 4.0, 1.75, -34.0));
        cam.yaw = 32f32.to_radians();
        cam.pitch = (-24f32).to_radians();
        cam.distance = distance;
        // The camera eases to its target: draw until it is there (the clock goes on).
        for _ in 0..40 {
            now += 33.0;
            off.draw(now);
        }
        let rgba = off.render(now).unwrap_or_else(|e| panic!("{e}"));
        let (cx, cy) = (i as u32 % cols, i as u32 / cols);
        for y in 0..th {
            let src = (y * tw * 4) as usize;
            let dst = (((cy * th + y) * tw * cols + cx * tw) * 4) as usize;
            sheet[dst..dst + (tw * 4) as usize].copy_from_slice(&rgba[src..src + (tw * 4) as usize]);
        }
        eprintln!("{i:2} {}", materials::material(*raw).name);
    }
    rove_render::native::write_png(&out, tw * cols, th * rows, &sheet).unwrap_or_else(|e| panic!("{e}"));
    println!("{}", out.display());
}
