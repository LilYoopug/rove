//! The CPU side of a frame on a recorded or synthetic scene, without a GPU:
//! `SceneView::update` + `build` (culling, LOD, batching) timed over many
//! frames, with what they drew. Count instructions on a busy machine with
//! `perf stat -e instructions:u`, which wall time can't be trusted there.
//!
//! ```text
//! cargo run --release --example build_bench -- <recording.jsonl | synthetic:city-20000> [--frames 200] [--quality high]
//!     [--camera follow|orbit] [--distance STUDS] [--pitch DEG] [--moving]   (--moving: the camera turns every frame)
//! ```
use rove_render::recording::Recording;
use rove_render::{synth, CameraMode, Quality, SceneView};
use std::time::Instant;

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rec = match args.first().and_then(|a| a.strip_prefix("synthetic:")) {
        Some(city) if city.starts_with("city") => synth::city(city.trim_start_matches("city").trim_start_matches('-').parse().unwrap_or(6000)),
        Some(_) => synth::showcase(),
        None => Recording::parse(&std::fs::read_to_string(&args[0]).expect("read the recording")).expect("a recording"),
    };
    let frames: usize = arg(&args, "--frames").and_then(|s| s.parse().ok()).unwrap_or(200);
    let quality = arg(&args, "--quality").and_then(Quality::parse).unwrap_or(Quality::High);
    let mut v = SceneView::new();
    v.viewport = (1280.0, 720.0);
    let end = rec.duration();
    rec.play(0, end, &mut v);
    let mode = arg(&args, "--camera").and_then(CameraMode::parse).unwrap_or(CameraMode::Follow);
    v.camera.set_mode(mode);
    if let Some(d) = arg(&args, "--distance").and_then(|s| s.parse::<f32>().ok()) {
        v.camera.distance = d;
    }
    if let Some(p) = arg(&args, "--pitch").and_then(|s| s.parse::<f32>().ok()) {
        v.camera.pitch = p.to_radians();
    }
    let moving = args.iter().any(|a| a == "--moving");
    let mut now = end;
    for _ in 0..30 {
        now += 16.7;
        v.update(now);
        v.build(quality, true);
    }
    let started = Instant::now();
    let mut drawn = 0u64;
    for _ in 0..frames {
        now += 16.7;
        if moving {
            v.camera.yaw += 0.01;
        }
        v.update(now);
        v.build(quality, true);
        drawn += v.list.drawn() as u64;
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    let (parts, _) = v.counts();
    println!(
        "{{\"parts\":{parts},\"frames\":{frames},\"quality\":{:?},\"ms_per_frame\":{ms:.3},\"drawn\":{},\"culled\":{},\"lod_dropped\":{},\"opaque_batches\":{},\"shadow_batches\":{},\"instances\":{}}}",
        quality.name(),
        drawn / frames as u64,
        v.list.culled,
        v.list.lod_dropped,
        v.list.opaque.len(),
        v.list.shadow.len(),
        v.list.instances.len()
    );
}
