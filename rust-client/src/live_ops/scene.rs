//! Live `scene.*` requests: the live 3D view's scene stream (features wave
//! C, C2; ~/relcheck/features/wave-c-arch.md section 4.2). A viewer
//! subscribes, then pulls RSC1 frames (crate::scene_format): the first
//! snapshot in parts (`more`), then what changed, culled by distance around
//! the character, the camera or a fly point, within a byte budget. Every
//! frame is delivered exactly once over a lossy RPC (see
//! rust_host::live_scene). Meshes come through `scene.asset`: fetched off
//! the owner thread from the session's own asset backend (the account's,
//! the same delivery service the real client downloads them from), decoded
//! by the engine's mesh reader and sent as RSM1 blobs.
//!
//! Verbs:
//! - `subscribe {radius 64-2048 (384), max_parts 500-50000 (20000), focus
//!   "character"|"camera"|{"position":[x,y,z]}, include [..]}` → `{sub, gen,
//!   format, radius, max_parts, max_bytes}`; at most two per worker (a third
//!   replaces the oldest).
//! - `pull {sub, ack, max_bytes 16 KiB-2 MiB (512 KiB)}` → `{frame (base64),
//!   cursor, more, gen, stats}`.
//! - `focus {sub, focus, radius?, max_parts?}`, `unsubscribe {sub}` → `{}`
//!   (a viewer whose quality changed asks for its new part budget here).
//! - `asset {kind:"mesh", id}` → `{state:"pending", retry_ms}` |
//!   `{state:"ready", mesh (base64 RSM1), vertices, triangles}` |
//!   `{state:"failed", error}`; only ids a live subscription has sent.
//!   `kind:"image"` (a view with the "images" cap): `{state:"ready", image
//!   (base64 PNG or JPEG as Roblox delivers it), width, height}`.
//! - `stats` → `{subs, cache_meshes, cache_bytes, ...}`.
//!
//! Nothing is pushed as an event: frames are pulled, so a busy scene never
//! crowds the console out of the session's event stream. `tick` expires
//! subscriptions 30 s after their last pull and spends a little of each
//! frame finding parts while the first snapshot is still being built.
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::Value;

/// Whether this build answers `scene.*` requests (reported by `live.status`).
#[cfg(feature = "rust-host")]
pub const CAPABLE: bool = true;
#[cfg(not(feature = "rust-host"))]
pub const CAPABLE: bool = false;

#[cfg(feature = "rust-host")]
pub use imp::State;

#[cfg(not(feature = "rust-host"))]
#[derive(Default)]
pub struct State {}

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let _ = emit;
    #[cfg(feature = "rust-host")]
    {
        imp::run(state, vm, verb, args)
    }
    #[cfg(not(feature = "rust-host"))]
    {
        let _ = (state, vm, args);
        Err(format!("This Rove worker doesn't support scene.{verb} yet; update Rove and relaunch the client"))
    }
}

pub fn tick(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    let _ = emit;
    #[cfg(feature = "rust-host")]
    imp::tick(state, vm);
    #[cfg(not(feature = "rust-host"))]
    let _ = (state, vm);
}

pub fn reset(state: &mut State) {
    // A teleport or leaving: every view starts over in the next world, with
    // a new generation, so nothing from before can match after it.
    #[cfg(feature = "rust-host")]
    imp::reset(state);
    #[cfg(not(feature = "rust-host"))]
    let _ = state;
}

#[cfg(feature = "rust-host")]
mod imp {
    use super::meshes::{self, Cache};
    use crate::runtime_owner::Runtime;
    use crate::rust_host::live_scene::{Caps, Focus, Include, Settings, Tracker, View};
    use base64::Engine;
    use serde_json::{json, Value};
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// The world's generation: `reset` (a teleport, leaving) moves it on.
    /// Process-wide and outside `State`, which `reset` rebuilds.
    static GENERATION: AtomicU32 = AtomicU32::new(1);
    static NEXT_SUB: AtomicU32 = AtomicU32::new(1);

    const MAX_SUBSCRIPTIONS: usize = 2;
    const EXPIRE: Duration = Duration::from_secs(30);
    const DEFAULT_MAX_BYTES: usize = 512 * 1024;
    const MIN_MAX_BYTES: usize = 16 * 1024;
    const MAX_MAX_BYTES: usize = 2 * 1024 * 1024;
    /// Owner-thread time a pull may spend (tracker refresh, then the frame).
    const REFRESH_BUDGET: Duration = Duration::from_millis(3);
    const BUILD_BUDGET: Duration = Duration::from_millis(4);
    /// While the first pass looks for parts, pulls give it more time.
    const DISCOVER_BUDGET: Duration = Duration::from_millis(8);
    /// And every frame gives it this much between pulls.
    const TICK_BUDGET: Duration = Duration::from_micros(1500);
    /// Mesh bytes (RSM1) a pushing view is sent: about 30 MiB a minute as
    /// base64, under rove-web's 48 MiB a minute of frames and meshes per
    /// visitor with room for the frames; at most 256 KiB with one pull.
    const PUSH_RATE: f64 = 384.0 * 1024.0;
    const PUSH_BURST: f64 = 1024.0 * 1024.0;
    const PUSH_PER_PULL: usize = 256 * 1024;
    /// The blob container in a pull's `mesh`: "RMB1", then per mesh
    /// `id:u64 len:u32 rsm1[len]` (little-endian).
    const PUSH_MAGIC: &[u8; 4] = b"RMB1";
    /// A pull's `image` holds the images the same way ("RIB1", PNG or JPEG bytes).
    use crate::scene_format::IMAGE_MAGIC;

    struct Sub {
        id: u32,
        view: View,
        created: Instant,
        last_pull: Instant,
        pulls: u64,
        bytes_sent: u64,
        build_ms: f64,
        /// Meshes come with the frames (`include` had "meshes"): `mesh` in a
        /// pull's answer holds the RSM1 blobs of the view's next meshes,
        /// nearest first, and `mesh_failed` the ones that can't load.
        push: Pushed,
    }

    /// The meshes a view was sent with its frames.
    struct Pushed {
        on: bool,
        /// Delivered: in a frame the viewer acknowledged.
        delivered: HashSet<u64>,
        /// Sent with frame `cursor`, delivered once the viewer acks it.
        sending: Option<(u64, Vec<u64>)>,
        /// Bytes it may send now (refills at PUSH_RATE).
        tokens: f64,
        at: Instant,
        sent_bytes: u64,
        sent_meshes: u64,
        sent_images: u64,
    }

    impl Pushed {
        fn new(on: bool) -> Self {
            Pushed { on, delivered: HashSet::new(), sending: None, tokens: PUSH_BURST, at: Instant::now(), sent_bytes: 0, sent_meshes: 0, sent_images: 0 }
        }
    }

    #[derive(Default)]
    pub struct State {
        subs: Vec<Sub>,
        tracker: Option<Tracker>,
        meshes: Option<Arc<Cache>>,
    }

    pub(super) fn generation() -> u32 {
        GENERATION.load(Ordering::Acquire)
    }

    /// CPU time this thread has used: a pull's own cost even on a busy
    /// machine, where wall time also counts the time it waited for a core.
    fn thread_cpu() -> Option<Duration> {
        #[cfg(unix)]
        {
            let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: clock_gettime writes one timespec we own.
            if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
                return Some(Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32));
            }
        }
        None
    }

    fn finite(v: &Value) -> Option<f64> {
        v.as_f64().filter(|n| n.is_finite())
    }

    fn parse_focus(v: &Value) -> Result<Option<Focus>, String> {
        match v {
            Value::Null => Ok(None),
            Value::String(s) if s == "character" => Ok(Some(Focus::Character)),
            Value::String(s) if s == "camera" => Ok(Some(Focus::Camera)),
            Value::Object(o) => {
                let p = o.get("position").and_then(Value::as_array).filter(|a| a.len() == 3);
                let p = p.and_then(|a| Some([finite(&a[0])?, finite(&a[1])?, finite(&a[2])?]));
                match p {
                    Some(p) if p.iter().all(|v| v.abs() < 1.0e7) => Ok(Some(Focus::Point(p.map(|v| v as f32)))),
                    _ => Err("focus.position must be three finite numbers".into()),
                }
            }
            _ => Err(r#"focus must be "character", "camera" or {"position":[x,y,z]}"#.into()),
        }
    }

    /// The parts a view holds at most. The viewer drops what is too small on
    /// screen itself (by its quality), so the budget is about memory and the
    /// stream's own work, not about drawing.
    const DEFAULT_MAX_PARTS: usize = 20_000;
    const MAX_MAX_PARTS: usize = 50_000;

    fn parse_max_parts(v: &Value) -> Result<Option<usize>, String> {
        match v {
            Value::Null => Ok(None),
            v => v.as_u64().map(|n| Some(n.clamp(500, MAX_MAX_PARTS as u64) as usize)).ok_or_else(|| format!("max_parts must be a whole number (500-{MAX_MAX_PARTS})")),
        }
    }

    fn parse_radius(v: &Value) -> Result<Option<f32>, String> {
        match v {
            Value::Null => Ok(None),
            v => finite(v).map(|r| Some(r.clamp(64.0, 2048.0) as f32)).ok_or_else(|| "radius must be a number of studs (64-2048)".into()),
        }
    }

    fn parse_include(v: &Value) -> Result<Include, String> {
        let Some(list) = v.as_array() else {
            return if v.is_null() { Ok(Include::default()) } else { Err("include must be a list".into()) };
        };
        let mut include = Include { parts: false, characters: false, lighting: false, camera: false };
        for item in list {
            match item.as_str() {
                Some("parts") => include.parts = true,
                Some("characters") => include.characters = true,
                Some("lighting") => include.lighting = true,
                Some("camera") => include.camera = true,
                _ => return Err(r#"include may hold "parts", "characters", "lighting" and "camera""#.into()),
            }
        }
        Ok(include)
    }

    /// `caps`: the newer records the viewer reads. Unknown names are ignored (a newer page on
    /// an older worker), so a page can always list everything it knows.
    fn parse_caps(v: &Value) -> Result<Caps, String> {
        let Some(list) = v.as_array() else {
            return if v.is_null() { Ok(Caps::default()) } else { Err("caps must be a list".into()) };
        };
        let mut caps = Caps::default();
        for item in list {
            match item.as_str() {
                Some(crate::scene_format::caps::CLOCK) => caps.clock = true,
                Some(crate::scene_format::caps::CHAR_STATE) => caps.char_state = true,
                Some(crate::scene_format::caps::TERRAIN) => caps.terrain = true,
                Some(crate::scene_format::caps::LIGHTS) => caps.lights = true,
                Some(crate::scene_format::caps::EFFECTS) => caps.effects = true,
                Some(crate::scene_format::caps::GUIS) => caps.guis = true,
                Some(crate::scene_format::caps::CHAR_LOOK) => caps.char_look = true,
                Some(crate::scene_format::caps::IMAGES) => caps.images = true,
                _ => {}
            }
        }
        Ok(caps)
    }

    fn caps_list(caps: Caps) -> Vec<&'static str> {
        let mut out = Vec::new();
        if caps.clock {
            out.push(crate::scene_format::caps::CLOCK);
        }
        if caps.char_state {
            out.push(crate::scene_format::caps::CHAR_STATE);
        }
        if caps.terrain {
            out.push(crate::scene_format::caps::TERRAIN);
        }
        if caps.lights {
            out.push(crate::scene_format::caps::LIGHTS);
        }
        if caps.effects {
            out.push(crate::scene_format::caps::EFFECTS);
        }
        if caps.guis {
            out.push(crate::scene_format::caps::GUIS);
        }
        if caps.char_look {
            out.push(crate::scene_format::caps::CHAR_LOOK);
        }
        if caps.images {
            out.push(crate::scene_format::caps::IMAGES);
        }
        out
    }

    fn sub_id(args: &Value) -> Result<u32, String> {
        args["sub"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| "A scene request needs its sub".into())
    }

    fn find<'a>(state: &'a mut State, args: &Value) -> Result<&'a mut Sub, String> {
        let id = sub_id(args)?;
        state.subs.iter_mut().find(|s| s.id == id).ok_or_else(|| "That view expired; subscribe again".into())
    }

    pub(super) fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value) -> Result<Value, String> {
        match verb {
            "subscribe" => {
                let radius = parse_radius(&args["radius"])?.unwrap_or(384.0);
                let max_parts = parse_max_parts(&args["max_parts"])?.unwrap_or(DEFAULT_MAX_PARTS);
                let focus = parse_focus(&args["focus"])?.unwrap_or(Focus::Character);
                // "meshes" in include: meshes come with the frames.
                let push = args["include"].as_array().is_some_and(|l| l.iter().any(|v| v == "meshes"));
                let include = match &args["include"] {
                    Value::Array(list) => {
                        let rest: Vec<Value> = list.iter().filter(|v| *v != "meshes").cloned().collect();
                        if rest.is_empty() { Include::default() } else { parse_include(&Value::Array(rest))? }
                    }
                    other => parse_include(other)?,
                };
                let caps = parse_caps(&args["caps"])?;
                if state.subs.len() >= MAX_SUBSCRIPTIONS {
                    // The oldest view gives way to the new one.
                    let oldest = state.subs.iter().enumerate().min_by_key(|(_, s)| s.created).map(|(i, _)| i).unwrap_or(0);
                    let gone = state.subs.remove(oldest);
                    if let Some(cache) = &state.meshes {
                        cache.forget(gone.id);
                    }
                }
                let id = NEXT_SUB.fetch_add(1, Ordering::Relaxed);
                let now = Instant::now();
                state.subs.push(Sub {
                    id,
                    view: View::new(Settings { radius, max_parts, focus, include, caps }),
                    created: now,
                    last_pull: now,
                    pulls: 0,
                    bytes_sent: 0,
                    build_ms: 0.0,
                    push: Pushed::new(push),
                });
                state.tracker.get_or_insert_with(Tracker::new);
                Ok(json!({
                    "sub": id,
                    "gen": generation(),
                    "format": crate::scene_format::VERSION,
                    "radius": radius,
                    "max_parts": max_parts,
                    "max_bytes": DEFAULT_MAX_BYTES,
                    "max_bytes_limit": MAX_MAX_BYTES,
                    "caps": caps_list(caps),
                    "meshes": push,
                }))
            }
            "pull" => {
                let ack = match &args["ack"] {
                    Value::Null => 0,
                    v => v.as_u64().ok_or("ack must be the cursor of the last frame applied (0 = none)")?,
                };
                let max_bytes = match &args["max_bytes"] {
                    Value::Null => DEFAULT_MAX_BYTES,
                    v => (v.as_u64().ok_or("max_bytes must be a whole number")? as usize).clamp(MIN_MAX_BYTES, MAX_MAX_BYTES),
                };
                let generation = generation();
                let start = Instant::now();
                let cpu_start = thread_cpu();
                let tracker = state.tracker.get_or_insert_with(Tracker::new);
                let refresh = if tracker.complete() { REFRESH_BUDGET } else { DISCOVER_BUDGET };
                let id = sub_id(args)?;
                let sub = state.subs.iter_mut().find(|s| s.id == id).ok_or("That view expired; subscribe again")?;
                let mut refresh_ms = 0.0;
                let built = vm
                    .with_host_world(|_, world| {
                        let at = Instant::now();
                        tracker.refresh(world, refresh);
                        refresh_ms = at.elapsed().as_secs_f64() * 1000.0;
                        Ok(sub.view.pull(tracker, world, ack, max_bytes, generation, BUILD_BUDGET))
                    })?
                    .ok_or("The client closed")?;
                let build_ms = start.elapsed().as_secs_f64() * 1000.0;
                let cpu_ms = match (cpu_start, thread_cpu()) {
                    (Some(a), Some(b)) => b.saturating_sub(a).as_secs_f64() * 1000.0,
                    _ => build_ms,
                };
                sub.last_pull = Instant::now();
                sub.pulls += 1;
                sub.bytes_sent += built.bytes.len() as u64;
                sub.build_ms = build_ms;
                // Meshes: the viewer took what came with the frame it acknowledged.
                if let Some((cursor, ids)) = sub.push.sending.take() {
                    if ack == cursor && ack != 0 {
                        sub.push.delivered.extend(ids);
                    }
                }
                // What its parts are drawn with, nearest first; the cache fetches
                // those first (before any page asks), and a pushing view gets them.
                let uses = sub.view.mesh_uses();
                let needed = uses.len();
                // Images (a viewer with the "images" cap) queue with the meshes as cache keys
                // of their own (meshes::image_key), counted twice as far (four times the
                // squared distance): a part without its mesh is a stand-in box, one without
                // its texture only plainer, so the meshes around a point come before its images.
                let image_uses = if sub.view.settings.caps.images { sub.view.image_uses() } else { Default::default() };
                let images_needed = image_uses.len();
                let keyed = uses.into_iter().chain(image_uses.into_iter().map(|(id, d)| (meshes::image_key(id), d * 4.0 + 16.0)));
                let mut order: Vec<(f32, u64)> = keyed.filter(|(id, _)| !sub.push.delivered.contains(id)).map(|(id, d)| (d, id)).collect();
                order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let ids: Vec<u64> = order.into_iter().map(|(_, id)| id).collect();
                let cache = state.meshes.get_or_insert_with(|| Arc::new(Cache::new())).clone();
                if !rove_client_core::lightweight::enabled() {
                    // A mesh dropped for room is fetched again only for a view that
                    // hasn't been sent it: one that asks by itself holds it already (or
                    // asks again), and fetching it every pull would never end once a
                    // view's meshes outgrow the cache.
                    cache.want(sub.id, &ids, sub.push.on, || vm.asset_backend());
                }
                let mut container: Vec<u8> = Vec::new();
                let mut failed: Vec<Value> = Vec::new();
                let mut images: Vec<u8> = Vec::new();
                let mut images_failed: Vec<Value> = Vec::new();
                let mut images_waiting = 0usize;
                let pending = if rove_client_core::lightweight::enabled() {
                    // A lightweight client has no meshes to give (the page says so).
                    0
                } else if sub.push.on {
                    let p = &mut sub.push;
                    let now = Instant::now();
                    p.tokens = (p.tokens + now.duration_since(p.at).as_secs_f64() * PUSH_RATE).min(PUSH_BURST);
                    p.at = now;
                    let mut sending = Vec::new();
                    let mut waiting = 0usize;
                    let mut pushed = 0usize;
                    cache.resolve_each(&ids, |key, resolved| {
                        let image = meshes::image_of(key);
                        let (id, out, out_failed, magic) = match image {
                            Some(id) => (id, &mut images, &mut images_failed, IMAGE_MAGIC),
                            None => (key, &mut container, &mut failed, PUSH_MAGIC),
                        };
                        let mut wait = || if image.is_some() { images_waiting += 1 } else { waiting += 1 };
                        match resolved {
                            Some(meshes::Resolved::Ready(blob)) => {
                                // Meshes and images share the pull's room and the view's rate.
                                let room = pushed < PUSH_PER_PULL && p.tokens > 0.0;
                                if !room {
                                    wait();
                                    return true;
                                }
                                if out.is_empty() {
                                    out.extend_from_slice(magic);
                                }
                                out.extend_from_slice(&id.to_le_bytes());
                                out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
                                out.extend_from_slice(&blob);
                                pushed += blob.len() + 12;
                                p.tokens -= blob.len() as f64;
                                p.sent_bytes += blob.len() as u64;
                                if image.is_some() {
                                    p.sent_images += 1;
                                } else {
                                    p.sent_meshes += 1;
                                }
                                sending.push(key);
                            }
                            Some(meshes::Resolved::Failed(error)) => {
                                if out_failed.len() < 256 {
                                    out_failed.push(json!({"id": id, "error": error}));
                                    sending.push(key);
                                } else {
                                    wait();
                                }
                            }
                            None => wait(),
                        }
                        true
                    });
                    if !sending.is_empty() {
                        p.sending = Some((built.cursor, sending));
                    }
                    waiting
                } else {
                    images_waiting = cache.pending_of(ids.iter().filter(|k| meshes::image_of(**k).is_some()));
                    cache.pending_of(ids.iter().filter(|k| meshes::image_of(**k).is_none()))
                };
                let s = built.stats;
                let mut answer = json!({
                    "frame": base64::engine::general_purpose::STANDARD.encode(&built.bytes),
                    "cursor": built.cursor,
                    "more": built.more,
                    "reset": built.reset,
                    "gen": generation,
                    "bytes": built.bytes.len(),
                    "stats": {
                        "in_view": s.in_view,
                        "total_parts": s.total_parts,
                        "culled": s.culled,
                        "over_budget": s.over_budget,
                        "characters": s.characters,
                        "records": s.records,
                        "meshes_pending": pending,
                        "meshes_needed": needed,
                        "images_pending": images_waiting,
                        "images_needed": images_needed,
                        "discovering": s.discovering,
                        "terrain_blocks": s.terrain_blocks,
                        "terrain_waiting": s.terrain_waiting,
                        "lightweight": rove_client_core::lightweight::enabled(),
                        "build_ms": (build_ms * 100.0).round() / 100.0,
                        "refresh_ms": (refresh_ms * 100.0).round() / 100.0,
                        "cpu_ms": (cpu_ms * 100.0).round() / 100.0,
                        "phase_us": s.phase_us,
                    },
                });
                if !container.is_empty() {
                    answer["mesh"] = json!(base64::engine::general_purpose::STANDARD.encode(&container));
                }
                if !failed.is_empty() {
                    answer["mesh_failed"] = Value::Array(failed);
                }
                if !images.is_empty() {
                    answer["image"] = json!(base64::engine::general_purpose::STANDARD.encode(&images));
                }
                if !images_failed.is_empty() {
                    answer["image_failed"] = Value::Array(images_failed);
                }
                Ok(answer)
            }
            "focus" => {
                let focus = parse_focus(&args["focus"])?;
                let radius = parse_radius(&args["radius"])?;
                let max_parts = parse_max_parts(&args["max_parts"])?;
                let sub = find(state, args)?;
                if let Some(focus) = focus {
                    sub.view.settings.focus = focus;
                }
                if let Some(radius) = radius {
                    sub.view.settings.radius = radius;
                }
                if let Some(max_parts) = max_parts {
                    sub.view.settings.max_parts = max_parts;
                }
                sub.last_pull = Instant::now();
                Ok(json!({}))
            }
            "unsubscribe" => {
                let id = sub_id(args)?;
                state.subs.retain(|s| s.id != id);
                if let Some(cache) = &state.meshes {
                    cache.forget(id);
                }
                if state.subs.is_empty() {
                    state.tracker = None;
                }
                Ok(json!({}))
            }
            "asset" if args["kind"].as_str() == Some("image") => {
                let id = args["id"].as_u64().filter(|id| *id > 0 && meshes::image_of(meshes::image_key(*id)) == Some(*id)).ok_or("scene.asset needs an image asset id")?;
                if !state.subs.iter().any(|s| s.view.settings.caps.images && s.view.images.contains(&id)) {
                    return Err("That image isn't in a view of this client".into());
                }
                if rove_client_core::lightweight::enabled() {
                    return Ok(json!({"state": "failed", "error": "A lightweight client doesn't load images"}));
                }
                let cache = state.meshes.get_or_insert_with(|| Arc::new(Cache::new()));
                Ok(match cache.request(meshes::image_key(id), || vm.asset_backend()) {
                    meshes::Answer::Pending(retry) => json!({"state": "pending", "retry_ms": retry}),
                    meshes::Answer::Ready { blob, vertices, triangles } => {
                        json!({"state": "ready", "image": base64::engine::general_purpose::STANDARD.encode(&blob), "width": vertices, "height": triangles})
                    }
                    meshes::Answer::Failed(error) => json!({"state": "failed", "error": error}),
                })
            }
            "asset" => {
                if args["kind"].as_str() != Some("mesh") {
                    return Err(r#"scene.asset needs kind "mesh" or "image""#.into());
                }
                let id = args["id"].as_u64().filter(|id| *id > 0).ok_or("scene.asset needs a mesh asset id")?;
                if !state.subs.iter().any(|s| s.view.meshes.contains(&id)) {
                    return Err("That mesh isn't in a view of this client".into());
                }
                let cache = state.meshes.get_or_insert_with(|| Arc::new(Cache::new()));
                Ok(match cache.request(id, || vm.asset_backend()) {
                    meshes::Answer::Pending(retry) => json!({"state": "pending", "retry_ms": retry}),
                    meshes::Answer::Ready { blob, vertices, triangles } => {
                        json!({"state": "ready", "mesh": base64::engine::general_purpose::STANDARD.encode(&blob), "vertices": vertices, "triangles": triangles})
                    }
                    meshes::Answer::Failed(error) => json!({"state": "failed", "error": error}),
                })
            }
            "stats" => {
                let subs: Vec<Value> = state
                    .subs
                    .iter()
                    .map(|s| {
                        json!({
                            "sub": s.id,
                            "in_view": s.view.shown(),
                            "bytes_sent": s.bytes_sent,
                            "pulls": s.pulls,
                            "last_build_ms": (s.build_ms * 100.0).round() / 100.0,
                            "radius": s.view.settings.radius,
                            "max_parts": s.view.settings.max_parts,
                            "meshes_pushed": s.push.on,
                            "meshes_sent": s.push.sent_meshes,
                            "mesh_bytes_sent": s.push.sent_bytes,
                            "meshes_delivered": s.push.delivered.len(),
                            "images_sent": s.push.sent_images,
                            "images": s.view.settings.caps.images,
                        })
                    })
                    .collect();
                let (cache_meshes, cache_bytes, fetches, failures, retries) = state.meshes.as_ref().map_or((0, 0, 0, 0, 0), |c| c.totals());
                let tracker = state.tracker.as_ref();
                Ok(json!({
                    "gen": generation(),
                    "subs": subs,
                    "cache_meshes": cache_meshes,
                    "cache_bytes": cache_bytes,
                    "mesh_fetches": fetches,
                    "mesh_failures": failures,
                    "mesh_retries": retries,
                    "tracked_parts": tracker.map_or(0, Tracker::part_count),
                    "tracker_complete": tracker.is_some_and(Tracker::complete),
                    "tracker_passes": tracker.map_or(0, |t| t.passes),
                    "last_refresh_us": tracker.map(|t| json!({
                        "characters": t.timing[0], "header_log": t.timing[1], "subtrees": t.timing[2], "sync_log": t.timing[3],
                        "mesh_children": t.timing[4], "pass": t.timing[5], "dirty": t.timing[6],
                        "header_ids": t.work[0], "subtrees_walked": t.work[1], "sync_entries": t.work[2], "settled": t.work[3],
                    })),
                    "settle_cost": tracker.map(|t| json!({
                        "pose_reads": t.reads[1], "pose_us_each": t.reads[0] as f64 / 1000.0 / t.reads[1].max(1) as f64,
                        "look_reads": t.reads[3], "look_us_each": t.reads[2] as f64 / 1000.0 / t.reads[3].max(1) as f64,
                        "pose_paths": crate::rust_host::live_scene::PATHS.with(|p| p.get()),
                        "differences": crate::rust_host::live_scene::DIFFERENCES.with(|d| d.borrow().clone()),
                    })),
                    "lightweight": rove_client_core::lightweight::enabled(),
                }))
            }
            _ => Err(format!("Unknown scene request: scene.{verb}")),
        }
    }

    pub(super) fn tick(state: &mut State, vm: &mut Runtime) {
        if state.subs.is_empty() {
            return;
        }
        let now = Instant::now();
        if let Some(cache) = &state.meshes {
            for s in state.subs.iter().filter(|s| now.duration_since(s.last_pull) >= EXPIRE) {
                cache.forget(s.id);
            }
        }
        state.subs.retain(|s| now.duration_since(s.last_pull) < EXPIRE);
        if state.subs.is_empty() {
            state.tracker = None;
            return;
        }
        // The first snapshot: find parts between pulls too.
        if let Some(tracker) = state.tracker.as_mut().filter(|t| !t.complete()) {
            let _ = vm.with_host_world(|_, world| {
                tracker.discover(world, TICK_BUDGET);
                Ok(())
            });
        }
    }

    pub(super) fn reset(state: &mut State) {
        GENERATION.fetch_add(1, Ordering::AcqRel);
        // Meshes stay (an asset id is the same mesh in any place, and the
        // viewers keep theirs); what was waiting goes with the old world.
        if let Some(cache) = &state.meshes {
            cache.restart();
        }
        // The subscriptions stay (a pull after the teleport starts the viewer
        // over with the new generation); what they showed and the world goes.
        state.tracker = None;
        for sub in &mut state.subs {
            sub.view.restart();
        }
    }
}

/// Meshes for the 3D view, fetched off the owner thread from the session's
/// asset backend (up to 16 meshes per delivery request, as Roblox's client
/// batches them; at most 90 requests a minute and three threads per worker),
/// decoded once into RSM1 and kept in a 48 MiB LRU.
///
/// What is fetched: first the ids a page asked for (`scene.asset`), then the
/// meshes each view's parts are drawn with, nearest its focus first
/// (`want`, every pull), so a mesh is on its way as soon as a frame names
/// it, before any page asks. A download that may work again (no answer, a
/// dropped connection, HTTP 429 or 5xx) is tried three times before it
/// counts as failed; a failure is remembered for 10 minutes. A mesh dropped
/// for room counts as delivered (the viewer that took it keeps it) and is
/// fetched again when asked for or wanted.
#[cfg(feature = "rust-host")]
pub(crate) mod meshes {
    use crate::animation_assets::{AnimationBackend, AssetError};
    use crate::scene_format::mesh as rsm;
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    pub(crate) const MAX_VERTICES: usize = 65_536;
    pub(crate) const MAX_BLOB: usize = 2 * 1024 * 1024;
    const MAX_CACHE_BYTES: usize = 48 * 1024 * 1024;
    const MAX_ENTRIES: usize = 8192;
    const MAX_QUEUE: usize = 1024;
    /// Ids one view may want at once (the nearest).
    const MAX_WANTED: usize = 4096;
    const THREADS: usize = 3;
    const BATCH: usize = 16;
    const PER_MINUTE: f64 = 90.0;
    const BURST: f64 = 20.0;
    const ATTEMPTS: u8 = 3;
    /// How long fetching pauses after Roblox answers 429.
    const LIMITED_PAUSE: Duration = Duration::from_secs(10);
    const FAILURE_TTL: Duration = Duration::from_secs(600);
    const IDLE_EXIT: Duration = Duration::from_secs(20);

    /// Images share the cache under keys of their own: the asset id with the top bit set
    /// (asset ids are far below 2^63).
    const IMAGE_BIT: u64 = 1 << 63;
    pub(crate) const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
    pub(crate) const MAX_IMAGE_SIDE: u32 = 4096;

    pub(crate) fn image_key(id: u64) -> u64 {
        id | IMAGE_BIT
    }

    /// The image asset id of a cache key (None: a mesh's).
    pub(crate) fn image_of(key: u64) -> Option<u64> {
        (key & IMAGE_BIT != 0).then_some(key & !IMAGE_BIT)
    }

    /// A JPEG's size from its frame header.
    fn jpeg_size(raw: &[u8]) -> Option<(u32, u32)> {
        let mut at = 2;
        while at + 4 <= raw.len() {
            if raw[at] != 0xff {
                return None;
            }
            let marker = raw[at + 1];
            if marker == 0xff {
                at += 1;
                continue;
            }
            if matches!(marker, 0xd0..=0xd9 | 0x01) {
                at += 2;
                continue;
            }
            let len = u16::from_be_bytes([raw[at + 2], raw[at + 3]]) as usize;
            let sof = matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
            if sof && at + 9 <= raw.len() {
                let h = u16::from_be_bytes([raw[at + 5], raw[at + 6]]) as u32;
                let w = u16::from_be_bytes([raw[at + 7], raw[at + 8]]) as u32;
                return Some((w, h));
            }
            at += 2 + len;
        }
        None
    }

    /// The image asset an XML asset points at (a Decal's Texture, a Shirt's or
    /// Pants' template, a ShirtGraphic's Graphic): a game may name the catalog
    /// item instead of its image.
    pub(crate) fn image_in_xml(xml: &[u8]) -> Option<u64> {
        let text = std::str::from_utf8(&xml[..xml.len().min(256 * 1024)]).ok()?;
        for name in ["Texture", "ShirtTemplate", "PantsTemplate", "Graphic", "ColorMap"] {
            let Some(at) = text.find(&format!("name=\"{name}\"")) else { continue };
            let rest = &text[at..];
            let end = rest.find("</Content>").unwrap_or(rest.len().min(512));
            let rest = &rest[..end];
            let Some(url) = rest.find("<url>").map(|u| &rest[u + 5..]) else { continue };
            let url = &url[..url.find("</url>").unwrap_or(url.len())];
            let id = crate::rust_host::live_scene::asset_id(url);
            if id != 0 {
                return Some(id);
            }
        }
        None
    }

    /// An image for the viewer: PNG or JPEG bytes as Roblox delivers them
    /// (the browser decodes them), checked against the limits; (bytes, width, height).
    pub(crate) fn image_blob(raw: Vec<u8>) -> Result<(Vec<u8>, u32, u32), String> {
        if raw.len() > MAX_IMAGE_BYTES {
            return Err("This image is too large to show".into());
        }
        let (w, h) = if raw.starts_with(&[0xff, 0xd8]) {
            jpeg_size(&raw).ok_or("Rove can't read this image (a broken JPEG)")?
        } else {
            match crate::render_assets::image_info(&raw) {
                Ok((_, Some(w), Some(h))) => (w, h),
                Ok(_) => return Err("Rove can't read this image".into()),
                Err(_) if raw.starts_with(b"<roblox") => return Err("This asset isn't an image".into()),
                Err(_) => return Err("Rove can't show this image format".into()),
            }
        };
        if w == 0 || h == 0 || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
            return Err("This image is too large to show".into());
        }
        Ok((raw, w, h))
    }

    pub(crate) enum Answer {
        Pending(u64),
        Ready { blob: Arc<[u8]>, vertices: u32, triangles: u32 },
        Failed(String),
    }

    /// What a viewer can be told about a mesh now.
    pub(crate) enum Resolved {
        Ready(Arc<[u8]>),
        Failed(String),
    }

    enum Entry {
        /// Queued or being fetched (`attempt` tries done before this one).
        Waiting { attempt: u8 },
        /// A download that may work again, fetched again from `after`.
        Retry { attempt: u8, after: Instant },
        Ready { blob: Arc<[u8]>, vertices: u32, triangles: u32, used: u64 },
        Failed { error: String, at: Instant },
        /// Ready once, then dropped for room.
        Evicted,
    }

    impl Entry {
        /// Ready, failed or delivered once: nothing a viewer waits for.
        fn resolved(&self) -> bool {
            match self {
                Entry::Ready { .. } | Entry::Evicted => true,
                Entry::Failed { at, .. } => at.elapsed() < FAILURE_TTL,
                _ => false,
            }
        }
        /// May a batch take it?
        fn fetchable(&self, now: Instant) -> Option<u8> {
            match self {
                Entry::Evicted => Some(0),
                Entry::Failed { at, .. } if at.elapsed() >= FAILURE_TTL => Some(0),
                Entry::Retry { attempt, after } if *after <= now => Some(*attempt),
                _ => None,
            }
        }
    }

    struct Inner {
        entries: HashMap<u64, Entry>,
        bytes: usize,
        /// Ids pages asked for, first come.
        asks: VecDeque<u64>,
        /// Each view's meshes, nearest first (by subscription).
        wanted: HashMap<u32, Vec<u64>>,
        threads: usize,
        tokens: f64,
        refilled: Instant,
        clock: u64,
        /// Moves on with the world (a teleport): older threads stop.
        epoch: u64,
        closed: bool,
        fetches: u64,
        failures: u64,
        retries: u64,
    }

    pub(crate) struct Cache {
        inner: Mutex<Inner>,
        wake: Condvar,
    }

    /// A mesh blob from Roblox mesh bytes: decoded by the 3D view's reader
    /// (versions 1.00-7.00, first LOD), checked against the limits. Texture
    /// coordinates come along (textures and clothing are drawn with them).
    pub(crate) fn blob(raw: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
        // Text meshes (versions 1.00 and 1.01) saved with Windows line
        // endings: the decoder reads "version 1.00\r" as an unknown version
        // (10 of 180 meshes in Natural Disaster Survival, 26 Dec 2026). A text
        // mesh is numbers, brackets and commas, so the carriage returns go.
        let unix;
        let raw = if raw.starts_with(b"version 1.0") && raw.contains(&b'\r') {
            unix = raw.iter().copied().filter(|b| *b != b'\r').collect::<Vec<u8>>();
            &unix[..]
        } else {
            raw
        };
        // The mesh file's first line ("version 6.00"), to say which format a
        // refused mesh is in.
        let header = raw
            .split(|b| *b == b'\n')
            .next()
            .filter(|line| line.starts_with(b"version ") && line.len() <= 16)
            .and_then(|line| std::str::from_utf8(line).ok())
            .map(|line| line.trim().to_owned());
        let decoded = crate::render_assets::decode_mesh_for_view(raw).map_err(|error| match error {
            crate::render_assets::RenderAssetError::InvalidAsset(why) => match &header {
                Some(version) => format!("Rove can't read this mesh ({why}: {version})"),
                None => format!("Rove can't read this mesh ({why})"),
            },
            crate::render_assets::RenderAssetError::TooLarge => "This mesh is too large to show".to_owned(),
            other => format!("Rove can't read this mesh ({other})"),
        })?;
        let n = decoded.positions.len() / 3;
        if n > MAX_VERTICES {
            return Err("This mesh is too large to show".into());
        }
        let positions: Vec<[f32; 3]> = decoded.positions.chunks_exact(3).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
        let normals: Vec<[f32; 3]> = if decoded.normals.len() == n * 3 {
            decoded.normals.chunks_exact(3).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect()
        } else {
            Vec::new()
        };
        let uvs: Vec<[f32; 2]> = if decoded.uv.len() == n * 2 {
            decoded.uv.chunks_exact(2).map(|p| [p[0] as f32, p[1] as f32]).collect()
        } else {
            Vec::new()
        };
        let mesh = rsm::Mesh { positions, normals, uvs, indices: decoded.indices.to_vec() };
        let triangles = mesh.triangles() as u32;
        let bytes = rsm::encode(&mesh).map_err(|e| format!("Rove can't read this mesh ({e})"))?;
        if bytes.len() > MAX_BLOB {
            return Err("This mesh is too large to show".into());
        }
        Ok((bytes, n as u32, triangles))
    }

    /// The sentence for a download error ("mesh" or "image"), and whether trying again may work.
    fn sentence(error: &AssetError, what: &str) -> (String, bool) {
        let plural = if what == "image" { "Images" } else { "Meshes" };
        match error {
            AssetError::Http(status) => (format!("Roblox didn't deliver this {what} (HTTP {status})"), *status == 429 || *status >= 500),
            AssetError::AuthenticationRequired => (format!("{plural} need a signed-in client"), false),
            AssetError::Challenge => (format!("Roblox asked this account for a challenge; {} are paused", plural.to_lowercase()), false),
            AssetError::TooLarge => (format!("This {what} is too large to show"), false),
            AssetError::InvalidDelivery => (format!("Roblox has no file for this {what}"), false),
            other => (format!("Couldn't download this {what} ({other})"), matches!(other, AssetError::DownloadFailed | AssetError::DeliveryFailed | AssetError::InvalidRedirect)),
        }
    }

    /// The wait before attempt `attempt` (1, 2) of a download that may work again.
    fn backoff(attempt: u8) -> Duration {
        Duration::from_millis(1500 * 3u64.pow(attempt.saturating_sub(1) as u32))
    }

    impl Cache {
        pub(crate) fn new() -> Self {
            Cache {
                inner: Mutex::new(Inner {
                    entries: HashMap::new(),
                    bytes: 0,
                    asks: VecDeque::new(),
                    wanted: HashMap::new(),
                    threads: 0,
                    tokens: BURST,
                    refilled: Instant::now(),
                    clock: 0,
                    epoch: 0,
                    closed: false,
                    fetches: 0,
                    failures: 0,
                    retries: 0,
                }),
                wake: Condvar::new(),
            }
        }

        /// The worker's world ended: fetch threads stop after their batch.
        pub(crate) fn close(&self) {
            if let Ok(mut inner) = self.inner.lock() {
                inner.closed = true;
                inner.asks.clear();
                inner.wanted.clear();
            }
            self.wake.notify_all();
        }

        /// A new world (a teleport): what was fetched stays (an asset id is
        /// the same mesh in any place), what was waiting goes, and the fetch
        /// threads of the old world stop; new ones take the new backend.
        pub(crate) fn restart(&self) {
            if let Ok(mut inner) = self.inner.lock() {
                inner.epoch += 1;
                inner.asks.clear();
                inner.wanted.clear();
                inner.entries.retain(|_, e| !matches!(e, Entry::Waiting { .. } | Entry::Retry { .. }));
            }
            self.wake.notify_all();
        }

        /// (ready meshes, bytes, delivery requests, failures, retries)
        pub(crate) fn totals(&self) -> (usize, usize, u64, u64, u64) {
            self.inner.lock().map_or((0, 0, 0, 0, 0), |i| {
                let ready = i.entries.values().filter(|e| matches!(e, Entry::Ready { .. })).count();
                (ready, i.bytes, i.fetches, i.failures, i.retries)
            })
        }

        /// Meshes of `ids` a viewer still waits for: not ready, failed or
        /// delivered once (waiting, retrying or never asked for).
        pub(crate) fn pending_of<'a>(&self, ids: impl Iterator<Item = &'a u64>) -> usize {
            self.inner.lock().map_or(0, |i| ids.filter(|id| !i.entries.get(*id).is_some_and(Entry::resolved)).count())
        }

        /// What a viewer can be told about `id` now (None: not yet).
        pub(crate) fn resolved(&self, id: u64) -> Option<Resolved> {
            let mut out = None;
            self.resolve_each(&[id], |_, r| {
                out = r;
                false
            });
            out
        }

        /// `each(id, what a viewer can be told now)` for `ids` in order, under
        /// one lock, until it answers false.
        pub(crate) fn resolve_each(&self, ids: &[u64], mut each: impl FnMut(u64, Option<Resolved>) -> bool) {
            let Ok(mut inner) = self.inner.lock() else { return };
            for &id in ids {
                inner.clock += 1;
                let clock = inner.clock;
                let r = match inner.entries.get_mut(&id) {
                    Some(Entry::Ready { blob, used, .. }) => {
                        *used = clock;
                        Some(Resolved::Ready(blob.clone()))
                    }
                    Some(Entry::Failed { error, at }) if at.elapsed() < FAILURE_TTL => Some(Resolved::Failed(error.clone())),
                    _ => None,
                };
                if !each(id, r) {
                    return;
                }
            }
        }

        /// The meshes view `sub` draws, nearest first, that it doesn't have:
        /// fetched after what pages asked for (`dropped`: also those dropped
        /// for room). Starts fetch threads (with the backend `backend` gives)
        /// when there is work.
        pub(crate) fn want(self: &Arc<Self>, sub: u32, ids: &[u64], dropped: bool, backend: impl FnOnce() -> Arc<dyn AnimationBackend>) {
            let Ok(mut inner) = self.inner.lock() else { return };
            if inner.closed {
                return;
            }
            let now = Instant::now();
            let list: Vec<u64> = ids
                .iter()
                .copied()
                .filter(|id| inner.entries.get(id).is_none_or(|e| (dropped || !matches!(e, Entry::Evicted)) && (e.fetchable(now).is_some() || matches!(e, Entry::Retry { .. }))))
                .take(MAX_WANTED)
                .collect();
            let work = list.len();
            if list.is_empty() {
                inner.wanted.remove(&sub);
            } else {
                inner.wanted.insert(sub, list);
            }
            self.start_threads(inner, work, backend);
        }

        /// A view ended.
        pub(crate) fn forget(&self, sub: u32) {
            if let Ok(mut inner) = self.inner.lock() {
                inner.wanted.remove(&sub);
            }
        }

        fn start_threads(self: &Arc<Self>, mut inner: std::sync::MutexGuard<'_, Inner>, work: usize, backend: impl FnOnce() -> Arc<dyn AnimationBackend>) {
            let want = work.div_ceil(BATCH).clamp(usize::from(work > 0), THREADS);
            if inner.threads < want {
                let backend = backend();
                while inner.threads < want {
                    inner.threads += 1;
                    let (cache, backend, epoch) = (self.clone(), backend.clone(), inner.epoch);
                    let spawned = std::thread::Builder::new().name("rove-scene-meshes".into()).spawn(move || cache.fetch_loop(backend, epoch));
                    if spawned.is_err() {
                        inner.threads -= 1;
                        break;
                    }
                }
            }
            drop(inner);
            self.wake.notify_all();
        }

        /// What the cache holds for `id`; a miss is queued first (and starts a
        /// fetch thread with the backend `backend` gives).
        pub(crate) fn request(self: &Arc<Self>, id: u64, backend: impl FnOnce() -> Arc<dyn AnimationBackend>) -> Answer {
            let Ok(mut inner) = self.inner.lock() else { return Answer::Failed("The mesh cache is unavailable".into()) };
            inner.clock += 1;
            let clock = inner.clock;
            let now = Instant::now();
            let attempt = match inner.entries.get_mut(&id) {
                Some(Entry::Ready { blob, vertices, triangles, used }) => {
                    *used = clock;
                    return Answer::Ready { blob: blob.clone(), vertices: *vertices, triangles: *triangles };
                }
                Some(Entry::Failed { error, at }) if at.elapsed() < FAILURE_TTL => return Answer::Failed(error.clone()),
                Some(Entry::Waiting { .. }) => {
                    let place = inner.asks.iter().position(|a| *a == id).unwrap_or(0);
                    return Answer::Pending(retry_ms(place));
                }
                Some(Entry::Retry { after, .. }) if *after > now => return Answer::Pending((after.duration_since(now).as_millis() as u64 + 300).min(5000)),
                Some(entry) => entry.fetchable(now).unwrap_or(0),
                None => 0,
            };
            if inner.closed {
                return Answer::Failed("The client moved on".into());
            }
            if inner.asks.len() >= MAX_QUEUE {
                return Answer::Pending(2000);
            }
            if inner.entries.len() >= MAX_ENTRIES {
                // Old failures and dropped meshes go first.
                inner.entries.retain(|_, e| !matches!(e, Entry::Evicted) && !matches!(e, Entry::Failed { at, .. } if at.elapsed() >= FAILURE_TTL));
            }
            inner.entries.insert(id, Entry::Waiting { attempt });
            inner.asks.push_back(id);
            let waiting = inner.asks.len();
            self.start_threads(inner, waiting, backend);
            Answer::Pending(retry_ms(waiting))
        }

        /// The next batch: asked-for ids first, then each view's nearest
        /// meshes in turn, then downloads due another try.
        fn take_batch(inner: &mut Inner) -> Vec<(u64, u8)> {
            let now = Instant::now();
            let mut batch: Vec<(u64, u8)> = Vec::with_capacity(BATCH);
            while batch.len() < BATCH {
                let Some(id) = inner.asks.pop_front() else { break };
                if let Some(Entry::Waiting { attempt }) = inner.entries.get(&id) {
                    batch.push((id, *attempt));
                }
            }
            let mut subs: Vec<u32> = inner.wanted.keys().copied().collect();
            subs.sort_unstable();
            let mut taken: HashSet<u64> = batch.iter().map(|(id, _)| *id).collect();
            let mut cursors = vec![0usize; subs.len()];
            while batch.len() < BATCH {
                let mut progressed = false;
                for (k, sub) in subs.iter().enumerate() {
                    if batch.len() >= BATCH {
                        break;
                    }
                    let Some(list) = inner.wanted.get(sub) else { continue };
                    while cursors[k] < list.len() {
                        let id = list[cursors[k]];
                        cursors[k] += 1;
                        let attempt = match inner.entries.get(&id) {
                            None => Some(0),
                            Some(e) => e.fetchable(now),
                        };
                        if let Some(attempt) = attempt.filter(|_| taken.insert(id)) {
                            batch.push((id, attempt));
                            progressed = true;
                            break;
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }
            // Retries nobody wants by now still finish (a page may be polling).
            if batch.len() < BATCH {
                let due: Vec<(u64, u8)> = inner
                    .entries
                    .iter()
                    .filter_map(|(id, e)| match e {
                        Entry::Retry { attempt, after } if *after <= now && !taken.contains(id) => Some((*id, *attempt)),
                        _ => None,
                    })
                    .take(BATCH - batch.len())
                    .collect();
                batch.extend(due);
            }
            // Drop the lists' fronts that are settled, so the next look is short.
            for (k, sub) in subs.iter().enumerate() {
                if let Some(list) = inner.wanted.get_mut(sub) {
                    list.drain(..cursors[k].min(list.len()));
                }
            }
            inner.wanted.retain(|_, list| !list.is_empty());
            for (id, attempt) in &batch {
                inner.entries.insert(*id, Entry::Waiting { attempt: *attempt });
            }
            batch
        }

        fn has_work(inner: &Inner) -> bool {
            !inner.asks.is_empty() || !inner.wanted.is_empty() || inner.entries.values().any(|e| matches!(e, Entry::Retry { .. }))
        }

        fn fetch_loop(self: Arc<Self>, backend: Arc<dyn AnimationBackend>, epoch: u64) {
            loop {
                let batch: Vec<(u64, u8)> = {
                    let Ok(mut inner) = self.inner.lock() else { return };
                    let mut idle_since = Instant::now();
                    loop {
                        if inner.closed || inner.epoch != epoch {
                            inner.threads -= 1;
                            return;
                        }
                        // Refill the delivery allowance.
                        let now = Instant::now();
                        let earned = now.duration_since(inner.refilled).as_secs_f64() * PER_MINUTE / 60.0;
                        inner.tokens = (inner.tokens + earned).min(BURST);
                        inner.refilled = now;
                        let work = Self::has_work(&inner);
                        if work && inner.tokens >= 1.0 {
                            let batch = Self::take_batch(&mut inner);
                            if !batch.is_empty() {
                                inner.tokens -= 1.0;
                                break batch;
                            }
                        }
                        if work {
                            idle_since = now;
                        } else if idle_since.elapsed() >= IDLE_EXIT {
                            inner.threads -= 1;
                            return;
                        }
                        let wait = if !work {
                            Duration::from_secs(1)
                        } else if inner.tokens < 1.0 {
                            Duration::from_secs_f64(((1.0 - inner.tokens) * 60.0 / PER_MINUTE).clamp(0.05, 2.0))
                        } else {
                            // Only retries not due yet.
                            Duration::from_millis(250)
                        };
                        inner = match self.wake.wait_timeout(inner, wait) {
                            Ok((guard, _)) => guard,
                            Err(_) => return,
                        };
                    }
                };
                // Images and meshes come through the same batched delivery request.
                let references: Vec<String> = batch.iter().map(|(key, _)| format!("rbxassetid://{}", image_of(*key).unwrap_or(*key))).collect();
                type Got = Result<(Vec<u8>, u32, u32), (String, bool)>;
                let mut raw: Vec<Option<Result<Vec<u8>, AssetError>>> = (0..batch.len()).map(|_| None).collect();
                let mut limited = false;
                backend.content_bytes_each(&references, &mut |index, bytes| {
                    limited |= matches!(bytes, Err(AssetError::Http(429)));
                    if let Some(slot) = raw.get_mut(index) {
                        *slot = Some(bytes);
                    }
                });
                let results: Vec<Option<Got>> = batch
                    .iter()
                    .zip(raw)
                    .map(|((key, _), bytes)| {
                        let bytes = bytes?;
                        Some(match image_of(*key) {
                            Some(_) => bytes
                                .and_then(|raw| match raw.starts_with(b"<roblox").then(|| image_in_xml(&raw)).flatten() {
                                    // A Decal / Shirt / Pants asset: the image it names.
                                    Some(image) => backend.platform_image_bytes(&format!("rbxassetid://{image}")),
                                    None => Ok(raw),
                                })
                                .map_err(|e| {
                                    limited |= matches!(e, AssetError::Http(429));
                                    sentence(&e, "image")
                                })
                                .and_then(|raw| image_blob(raw).map_err(|e| (e, false))),
                            None => bytes.map_err(|e| sentence(&e, "mesh")).and_then(|raw| {
                                // A reader fault must not end this thread (its batch would wait forever).
                                std::panic::catch_unwind(|| blob(&raw))
                                    .unwrap_or_else(|_| Err("Rove can't read this mesh (the reader failed)".into()))
                                    .map_err(|e| (e, false))
                            }),
                        })
                    })
                    .collect();
                let Ok(mut inner) = self.inner.lock() else { return };
                inner.fetches += 1;
                if limited {
                    // Roblox said slow down: no new batch for about 10 s (the account's
                    // own game assets come through the same limit).
                    inner.tokens = inner.tokens.min(0.0) - LIMITED_PAUSE.as_secs_f64() * PER_MINUTE / 60.0;
                }
                let now = Instant::now();
                for ((id, attempt), result) in batch.into_iter().zip(results) {
                    let what = if image_of(id).is_some() { "image" } else { "mesh" };
                    let result = result.unwrap_or_else(|| Err((format!("Roblox didn't answer for this {what}"), true)));
                    // A teleport dropped what was waiting: a mesh that came keeps (the same id
                    // is the same mesh anywhere), a failure goes.
                    let current = inner.entries.contains_key(&id);
                    match result {
                        Ok((bytes, vertices, triangles)) => {
                            let blob: Arc<[u8]> = bytes.into();
                            inner.bytes += blob.len();
                            inner.clock += 1;
                            let used = inner.clock;
                            if let Some(Entry::Ready { blob: old, .. }) = inner.entries.insert(id, Entry::Ready { blob, vertices, triangles, used }) {
                                inner.bytes -= old.len();
                            }
                        }
                        Err(_) if !current => {}
                        Err((_, true)) if attempt + 1 < ATTEMPTS => {
                            inner.retries += 1;
                            inner.entries.insert(id, Entry::Retry { attempt: attempt + 1, after: now + backoff(attempt + 1) });
                        }
                        Err((error, _)) => {
                            inner.failures += 1;
                            inner.entries.insert(id, Entry::Failed { error, at: now });
                        }
                    }
                }
                // Least recently used first, down to the cap.
                while inner.bytes > MAX_CACHE_BYTES {
                    let oldest = inner
                        .entries
                        .iter()
                        .filter_map(|(id, e)| match e {
                            Entry::Ready { used, .. } => Some((*used, *id)),
                            _ => None,
                        })
                        .min();
                    let Some((_, id)) = oldest else { break };
                    if let Some(Entry::Ready { blob, .. }) = inner.entries.insert(id, Entry::Evicted) {
                        inner.bytes -= blob.len();
                    }
                }
                drop(inner);
                self.wake.notify_all();
            }
        }
    }

    fn retry_ms(place: usize) -> u64 {
        (400 + place as u64 * 60).min(4000)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::Value;

        struct Limited;
        impl AnimationBackend for Limited {
            fn load(&self, _: &str) -> Result<Value, AssetError> {
                Err(AssetError::LocalUnavailable)
            }
            fn content_bytes(&self, _: &str) -> Result<Vec<u8>, AssetError> {
                Err(AssetError::Http(429))
            }
        }

        #[test]
        fn a_mesh_dropped_for_room_is_fetched_again_only_for_a_view_that_was_never_sent_it() {
            // A view whose page asks by itself holds a dropped mesh already: fetching
            // it again at every pull would never end once its meshes outgrow the cache.
            let cache = Arc::new(Cache::new());
            cache.inner.lock().unwrap().entries.insert(10, Entry::Evicted);
            cache.want(1, &[10], false, || Arc::new(Limited));
            assert!(cache.inner.lock().unwrap().wanted.is_empty());
            assert_eq!(cache.pending_of([10u64].iter()), 0, "delivered once: not loading");
            cache.close();
            let cache = Arc::new(Cache::new());
            cache.inner.lock().unwrap().entries.insert(10, Entry::Evicted);
            cache.inner.lock().unwrap().threads = THREADS; // no fetch thread here
            cache.want(2, &[10], true, || Arc::new(Limited));
            assert_eq!(cache.inner.lock().unwrap().wanted.get(&2), Some(&vec![10]), "a pushing view not sent it yet needs it");
        }

        #[test]
        fn roblox_answering_429_pauses_new_batches() {
            let cache = Arc::new(Cache::new());
            assert!(matches!(cache.request(77, || Arc::new(Limited)), Answer::Pending(_)));
            let start = Instant::now();
            loop {
                {
                    let inner = cache.inner.lock().unwrap();
                    if inner.fetches > 0 {
                        assert!(inner.tokens < -10.0, "{}", inner.tokens);
                        assert!(matches!(inner.entries.get(&77), Some(Entry::Retry { .. })), "429 is tried again");
                        break;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(10), "never fetched");
                std::thread::sleep(Duration::from_millis(20));
            }
            cache.close();
        }
    }
}

#[cfg(all(test, feature = "rust-host"))]
mod tests {
    use super::meshes::{self, Answer, Cache};
    use super::*;
    use crate::animation_assets::{AnimationBackend, AssetError};
    use crate::live_ops::LiveOps;
    use crate::scene_format as format;
    use base64::Engine;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn fixture() -> Runtime {
        let snapshot = serde_json::from_str(include_str!("../../../tools/fixtures/rust-rewrite/compact/snapshot.json")).unwrap();
        Runtime::new(snapshot, 32).unwrap()
    }

    fn call(state: &mut State, vm: &mut Runtime, verb: &str, args: Value) -> Result<Value, String> {
        run(state, vm, verb, &args, &|_, _| {})
    }

    fn frame_of(reply: &Value) -> format::Frame {
        let bytes = base64::engine::general_purpose::STANDARD.decode(reply["frame"].as_str().unwrap()).unwrap();
        format::decode(&bytes).unwrap()
    }

    /// Subscribes and pulls until the snapshot is complete.
    fn snapshot(state: &mut State, vm: &mut Runtime, args: Value) -> (u64, format::Scene, u64, Value) {
        let sub = call(state, vm, "subscribe", args).unwrap();
        let id = sub["sub"].as_u64().unwrap();
        let mut scene = format::Scene::new();
        let mut ack = 0;
        for _ in 0..100 {
            let reply = call(state, vm, "pull", json!({"sub": id, "ack": ack})).unwrap();
            scene.apply(&frame_of(&reply));
            ack = reply["cursor"].as_u64().unwrap();
            if reply["more"] == false {
                return (id, scene, ack, reply);
            }
        }
        panic!("the snapshot never completed");
    }

    #[test]
    fn subscribe_and_pull_stream_the_fixture_world() {
        let mut vm = fixture();
        let mut state = State::default();
        let sub = call(&mut state, &mut vm, "subscribe", json!({"radius": 2048, "focus": {"position": [0, 0, 0]}})).unwrap();
        assert_eq!((sub["format"].clone(), sub["radius"].clone(), sub["max_parts"].clone()), (json!(1), json!(2048.0), json!(20000)));
        assert_eq!(sub["max_bytes"], 512 * 1024);
        let (id, scene, ack, last) = snapshot(&mut state, &mut vm, json!({"radius": 2048, "focus": {"position": [0, 0, 0]}}));
        assert!(!scene.parts.is_empty());
        let stats = &last["stats"];
        for key in ["in_view", "total_parts", "culled", "over_budget", "meshes_pending", "build_ms", "lightweight", "characters"] {
            assert!(!stats[key].is_null(), "stats.{key} in {stats}");
        }
        assert_eq!(stats["in_view"].as_u64().unwrap() as usize, scene.parts.len());
        assert_eq!(last["gen"], sub["gen"]);
        // Nothing changed: an empty delta.
        let quiet = call(&mut state, &mut vm, "pull", json!({"sub": id, "ack": ack})).unwrap();
        assert!(frame_of(&quiet).records.iter().all(|r| !matches!(r, format::Record::PartNew { .. } | format::Record::PartPose { .. })));
        // Stats of the worker.
        let stats = call(&mut state, &mut vm, "stats", json!({})).unwrap();
        assert_eq!(stats["subs"].as_array().unwrap().len(), 2);
        assert!(stats["tracked_parts"].as_u64().unwrap() > 0);
    }

    #[test]
    fn caps_turn_the_clock_on_and_unknown_caps_are_ignored() {
        let mut vm = fixture();
        let mut state = State::default();
        let plain = call(&mut state, &mut vm, "subscribe", json!({"radius": 256})).unwrap();
        assert_eq!(plain["caps"], json!([]));
        let sub = call(&mut state, &mut vm, "subscribe", json!({"radius": 256, "caps": ["clock", "char_state", "from_the_future"]})).unwrap();
        assert_eq!(sub["caps"], json!(["clock", "char_state"]));
        let reply = call(&mut state, &mut vm, "pull", json!({"sub": sub["sub"], "ack": 0})).unwrap();
        assert!(matches!(frame_of(&reply).records.first(), Some(format::Record::Clock { .. })));
        let reply = call(&mut state, &mut vm, "pull", json!({"sub": plain["sub"], "ack": 0})).unwrap();
        assert!(!frame_of(&reply).records.iter().any(|r| matches!(r, format::Record::Clock { .. })));
        assert!(call(&mut state, &mut vm, "subscribe", json!({"caps": "clock"})).unwrap_err().contains("caps must be a list"));
        let mut state = State::default();
        let looks = call(&mut state, &mut vm, "subscribe", json!({"radius": 256, "caps": ["char_look", "images"]})).unwrap();
        assert_eq!(looks["caps"], json!(["char_look", "images"]));
        // An image no view has sent can't be fetched through this client.
        assert!(call(&mut state, &mut vm, "asset", json!({"kind": "image", "id": 5})).unwrap_err().contains("isn't in a view"));
        assert!(call(&mut state, &mut vm, "asset", json!({"kind": "sound", "id": 5})).unwrap_err().contains("\"image\""));
    }

    #[test]
    fn requests_are_checked_and_a_third_view_replaces_the_oldest() {
        let mut vm = fixture();
        let mut state = State::default();
        for (args, why) in [
            (json!({"focus": "sideways"}), "focus must be"),
            (json!({"focus": {"position": [1, 2]}}), "focus.position"),
            (json!({"include": ["parts", "sounds"]}), "include may hold"),
            (json!({"radius": "far"}), "radius must be"),
        ] {
            let error = call(&mut state, &mut vm, "subscribe", args).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        assert!(call(&mut state, &mut vm, "pull", json!({"sub": 999_999, "ack": 0})).unwrap_err().contains("expired"));
        assert!(call(&mut state, &mut vm, "pull", json!({})).unwrap_err().contains("needs its sub"));
        let clamped = call(&mut state, &mut vm, "subscribe", json!({"radius": 5, "max_parts": 1})).unwrap();
        assert_eq!((clamped["radius"].clone(), clamped["max_parts"].clone()), (json!(64.0), json!(500)));
        let big = call(&mut state, &mut vm, "subscribe", json!({"max_parts": 1_000_000})).unwrap();
        assert_eq!(big["max_parts"], json!(50000));
        assert!(call(&mut state, &mut vm, "subscribe", json!({"max_parts": "lots"})).unwrap_err().contains("max_parts must be"));
        // A viewer whose quality changed asks for its new budget with `focus`.
        call(&mut state, &mut vm, "focus", json!({"sub": big["sub"], "max_parts": 12000})).unwrap();
        let listed = call(&mut state, &mut vm, "stats", json!({})).unwrap();
        assert!(listed["subs"].as_array().unwrap().iter().any(|s| s["max_parts"] == json!(12000)), "{listed}");
        let first = clamped["sub"].as_u64().unwrap();
        call(&mut state, &mut vm, "subscribe", json!({})).unwrap();
        call(&mut state, &mut vm, "subscribe", json!({})).unwrap();
        assert!(call(&mut state, &mut vm, "pull", json!({"sub": first, "ack": 0})).unwrap_err().contains("expired"), "the oldest gave way");
        assert!(call(&mut state, &mut vm, "focus", json!({"sub": first, "focus": "camera"})).is_err());
        assert!(call(&mut state, &mut vm, "asset", json!({"kind": "mesh", "id": 5})).unwrap_err().contains("isn't in a view"));
        assert!(call(&mut state, &mut vm, "asset", json!({"kind": "texture", "id": 5})).is_err());
        assert!(call(&mut state, &mut vm, "teleport", json!({})).is_err());
    }

    #[test]
    fn focus_moves_the_view_and_unsubscribe_ends_it() {
        let mut vm = fixture();
        let mut state = State::default();
        // Parts only: the local character would stay in view wherever the focus goes.
        let (id, scene, ack, _) = snapshot(&mut state, &mut vm, json!({"radius": 2048, "focus": {"position": [0, 0, 0]}, "include": ["parts"]}));
        let near = scene.parts.len();
        assert!(near > 0);
        call(&mut state, &mut vm, "focus", json!({"sub": id, "focus": {"position": [100000, 0, 0]}, "radius": 2048})).unwrap();
        let away = call(&mut state, &mut vm, "pull", json!({"sub": id, "ack": ack})).unwrap();
        let removed = frame_of(&away).records.iter().filter(|r| matches!(r, format::Record::PartDel { .. })).count();
        assert_eq!(removed, near, "everything left the view");
        call(&mut state, &mut vm, "unsubscribe", json!({"sub": id})).unwrap();
        assert!(call(&mut state, &mut vm, "pull", json!({"sub": id, "ack": 0})).is_err());
    }

    #[test]
    fn a_view_may_ask_for_its_meshes_with_its_frames() {
        let mut vm = fixture();
        let mut state = State::default();
        let pushed = call(&mut state, &mut vm, "subscribe", json!({"include": ["parts", "characters", "lighting", "camera", "meshes"], "focus": {"position": [0, 0, 0]}})).unwrap();
        assert_eq!(pushed["meshes"], true);
        let only = call(&mut state, &mut vm, "subscribe", json!({"include": ["meshes"]})).unwrap();
        assert_eq!(only["meshes"], true);
        let plain = call(&mut state, &mut vm, "subscribe", json!({})).unwrap();
        assert_eq!(plain["meshes"], false);
        let error = call(&mut state, &mut vm, "subscribe", json!({"include": ["meshes", "sounds"]})).unwrap_err();
        assert!(error.contains("include may hold"), "{error}");
        let reply = call(&mut state, &mut vm, "pull", json!({"sub": only["sub"], "ack": 0})).unwrap();
        assert_eq!(reply["stats"]["meshes_needed"], 0);
        assert_eq!(reply["stats"]["meshes_pending"], 0);
        assert!(reply.get("mesh").is_none(), "no meshes, no container");
    }

    #[test]
    fn a_reset_moves_the_generation_and_starts_every_view_over() {
        let mut vm = fixture();
        let mut state = State::default();
        let (id, _, ack, last) = snapshot(&mut state, &mut vm, json!({"radius": 2048, "focus": {"position": [0, 0, 0]}}));
        reset(&mut state);
        let after = call(&mut state, &mut vm, "pull", json!({"sub": id, "ack": ack})).unwrap();
        assert_ne!(after["gen"], last["gen"]);
        let frame = frame_of(&after);
        assert!(frame.reset());
        assert_eq!(frame.generation as u64, after["gen"].as_u64().unwrap());
    }

    #[test]
    fn the_worker_answers_scene_requests_through_live_ops() {
        let mut vm = fixture();
        let lines = Arc::new(Mutex::new(Vec::<Value>::new()));
        let out = lines.clone();
        let live = LiveOps::new(Box::new(move |line| out.lock().unwrap().push(serde_json::from_slice(line).unwrap())));
        // Only the replies: other groups push their own events between them
        // (the world group's roster on the first frame).
        let replies = |lines: &Mutex<Vec<Value>>| -> Vec<Value> {
            lines.lock().unwrap().iter().filter(|l| l["kind"] == "live_reply").cloned().collect()
        };
        live.submit(json!({"op":"live","id":1,"action":"live.status"}), || true);
        live.submit(json!({"op":"live","id":2,"action":"scene.subscribe","args":{"radius":2048,"focus":{"position":[0,0,0]}}}), || true);
        live.poll(&mut vm, true);
        let sub = {
            let lines = replies(&lines);
            assert_eq!(lines[0]["data"]["scene"], true);
            assert_eq!(lines[1]["ok"], true, "{}", lines[1]);
            lines[1]["data"]["sub"].as_u64().unwrap()
        };
        live.submit(json!({"op":"live","id":3,"action":"scene.pull","args":{"sub":sub,"ack":0}}), || true);
        live.poll(&mut vm, true);
        let lines = replies(&lines);
        assert_eq!((lines[2]["id"].clone(), lines[2]["ok"].clone()), (json!(3), json!(true)), "{}", lines[2]);
        assert!(frame_of(&lines[2]["data"]).reset());
    }

    // ----- meshes

    /// One triangle in the text mesh format (version 1.01).
    const TRIANGLE: &[u8] = b"version 1.01\n1\n[0,0,0][0,1,0][0,0,0][1,0,0][0,1,0][1,0,0][0,0,1][0,1,0][0,1,0]";

    struct Fake;
    /// Mesh 4 fails to download twice, then comes.
    static FLAKY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    impl AnimationBackend for Fake {
        fn load(&self, _: &str) -> Result<Value, AssetError> {
            Err(AssetError::LocalUnavailable)
        }
        fn content_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
            match reference {
                "rbxassetid://1" | "rbxassetid://10" | "rbxassetid://11" => Ok(TRIANGLE.to_vec()),
                "rbxassetid://2" => Ok(b"version 9.00\nwho knows".to_vec()),
                "rbxassetid://4" => {
                    if FLAKY.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                        Err(AssetError::DownloadFailed)
                    } else {
                        Ok(TRIANGLE.to_vec())
                    }
                }
                "rbxassetid://5" => Err(AssetError::DownloadFailed),
                "rbxassetid://20" => Ok(png(585, 559)),
                // A Shirt asset (the catalog item) instead of its template image.
                "rbxassetid://21" => Ok(br#"<roblox><Item class="Shirt"><Properties><Content name="ShirtTemplate"><url>http://www.roblox.com/asset/?id=20</url></Content></Properties></Item></roblox>"#.to_vec()),
                "rbxassetid://22" => Ok(jpeg(128, 64)),
                "rbxassetid://23" => Ok(png(8192, 16)),
                "rbxassetid://24" => Ok(b"GIF89a....".to_vec()),
                _ => Err(AssetError::Http(403)),
            }
        }
        fn platform_image_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
            self.content_bytes(reference)
        }
    }

    /// A PNG's signature and header (all the worker reads of it).
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(b"IDAT....IEND");
        out
    }

    /// A JPEG's start, an APP0 segment and a baseline frame header.
    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe0, 0, 6, b'J', b'F', b'I', b'F', 0xff, 0xc0, 0, 11, 8];
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[1, 1, 0x11, 0, 0xff, 0xd9]);
        out
    }

    fn wait(cache: &Arc<Cache>, id: u64) -> Answer {
        let start = Instant::now();
        loop {
            match cache.request(id, || Arc::new(Fake)) {
                Answer::Pending(retry) => {
                    assert!((250..=5000).contains(&retry), "{retry}");
                    assert!(start.elapsed() < Duration::from_secs(15), "mesh {id} never arrived");
                    std::thread::sleep(Duration::from_millis(20));
                }
                answer => return answer,
            }
        }
    }

    #[test]
    fn meshes_are_fetched_off_the_owner_thread_decoded_and_cached() {
        let cache = Arc::new(Cache::new());
        assert!(matches!(cache.request(1, || Arc::new(Fake)), Answer::Pending(_)), "a miss is queued, never fetched here");
        let Answer::Ready { blob, vertices, triangles } = wait(&cache, 1) else { panic!("mesh 1 should decode") };
        assert_eq!((vertices, triangles), (3, 1));
        let mesh = format::mesh::decode(&blob).unwrap();
        assert_eq!(mesh.positions, vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
        assert_eq!(mesh.indices, vec![0, 1, 2]);
        assert_eq!(mesh.uvs, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], "texture coordinates come along");
        let Answer::Failed(unreadable) = wait(&cache, 2) else { panic!() };
        assert!(unreadable.contains("can't read this mesh") && unreadable.contains("version 9.00"), "{unreadable}");
        let Answer::Failed(refused) = wait(&cache, 3) else { panic!() };
        assert_eq!(refused, "Roblox didn't deliver this mesh (HTTP 403)");
        // Remembered: no new fetch for a failure or a ready mesh.
        let (ready, bytes, fetches, failures, _) = cache.totals();
        assert_eq!((ready, failures), (1, 2));
        assert!(bytes > 0 && fetches >= 1);
        assert!(matches!(cache.request(3, || Arc::new(Fake)), Answer::Failed(_)));
        assert!(matches!(cache.request(1, || Arc::new(Fake)), Answer::Ready { .. }));
        assert_eq!(cache.totals().2, fetches);
        cache.close();
        assert!(matches!(cache.request(9, || Arc::new(Fake)), Answer::Failed(_)), "closed with the world");
    }

    #[test]
    fn a_download_that_may_work_again_is_tried_three_times_before_it_fails() {
        // Brookhaven, 26 Dec 2026: one dropped CDN connection made a mesh fail for
        // 10 minutes; it downloaded in 0.05 s when asked again.
        let cache = Arc::new(Cache::new());
        let Answer::Ready { .. } = wait(&cache, 4) else { panic!("mesh 4 comes on its third try") };
        assert_eq!(FLAKY.load(std::sync::atomic::Ordering::SeqCst), 3);
        let (_, _, _, failures, retries) = cache.totals();
        assert_eq!((failures, retries), (0, 2));
        let Answer::Failed(error) = wait(&cache, 5) else { panic!() };
        assert!(error.contains("Couldn't download"), "{error}");
        assert_eq!(cache.totals().4, 4, "two more tries for mesh 5");
    }

    #[test]
    fn wanted_meshes_are_fetched_before_any_page_asks_and_a_teleport_keeps_them() {
        let cache = Arc::new(Cache::new());
        // A view names 10 and 11 (nearest first): fetched without a request.
        cache.want(1, &[10, 11], true, || Arc::new(Fake));
        let start = Instant::now();
        while cache.pending_of([10u64, 11].iter()) > 0 {
            assert!(start.elapsed() < Duration::from_secs(10), "wanted meshes never came");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(cache.resolved(10), Some(meshes::Resolved::Ready(_))));
        assert!(cache.resolved(12).is_none());
        // Never asked, never wanted: still loading (the count's rule for a page that asks).
        assert_eq!(cache.pending_of([12u64].iter()), 1);
        // A teleport: what was fetched stays.
        cache.restart();
        assert!(matches!(cache.request(10, || Arc::new(Fake)), Answer::Ready { .. }));
        assert_eq!(cache.pending_of([10u64, 11].iter()), 0);
        cache.forget(1);
    }

    fn wait_image(cache: &Arc<Cache>, id: u64) -> Answer {
        let start = Instant::now();
        loop {
            match cache.request(meshes::image_key(id), || Arc::new(Fake)) {
                Answer::Pending(_) => {
                    assert!(start.elapsed() < Duration::from_secs(15), "image {id} never arrived");
                    std::thread::sleep(Duration::from_millis(20));
                }
                answer => return answer,
            }
        }
    }

    #[test]
    fn images_come_through_the_mesh_cache_as_roblox_delivers_them() {
        let cache = Arc::new(Cache::new());
        let Answer::Ready { blob, vertices, triangles } = wait_image(&cache, 20) else { panic!("image 20 is a PNG") };
        assert_eq!((vertices, triangles), (585, 559), "width and height");
        assert_eq!(&blob[..], &png(585, 559)[..], "the bytes as delivered (the browser decodes them)");
        // A Shirt asset: the template it names.
        let Answer::Ready { blob, .. } = wait_image(&cache, 21) else { panic!("image 21 names image 20") };
        assert_eq!(&blob[..], &png(585, 559)[..]);
        let Answer::Ready { vertices, triangles, .. } = wait_image(&cache, 22) else { panic!("image 22 is a JPEG") };
        assert_eq!((vertices, triangles), (128, 64));
        let Answer::Failed(big) = wait_image(&cache, 23) else { panic!() };
        assert_eq!(big, "This image is too large to show");
        let Answer::Failed(gif) = wait_image(&cache, 24) else { panic!() };
        assert_eq!(gif, "Rove can't show this image format");
        let Answer::Failed(refused) = wait_image(&cache, 25) else { panic!() };
        assert_eq!(refused, "Roblox didn't deliver this image (HTTP 403)");
        // An image and a mesh with the same id are different entries.
        let Answer::Ready { .. } = wait(&cache, 1) else { panic!() };
        assert!(matches!(wait_image(&cache, 1), Answer::Failed(_)), "mesh 1 isn't an image");
        cache.close();
    }

    #[test]
    fn image_keys_and_xml_references() {
        assert_eq!(meshes::image_of(meshes::image_key(123)), Some(123));
        assert_eq!(meshes::image_of(123), None);
        let decal = br#"<roblox><Item class="Decal"><Properties><token name="Face">5</token><Content name="Texture"><url>rbxassetid://456</url></Content></Properties></Item></roblox>"#;
        assert_eq!(meshes::image_in_xml(decal), Some(456));
        let pants = br#"<Content name="PantsTemplate"><url>http://www.roblox.com/asset/?id=789</url></Content>"#;
        assert_eq!(meshes::image_in_xml(pants), Some(789));
        assert_eq!(meshes::image_in_xml(br#"<Content name="Texture"><null></null></Content>"#), None);
        assert!(meshes::image_blob(png(1024, 1024)).is_ok());
        assert!(meshes::image_blob(png(0, 10)).is_err());
        assert!(meshes::image_blob(vec![0xff, 0xd8, 0xff, 0xd9]).is_err(), "a JPEG without a frame");
    }

    #[test]
    fn mesh_blobs_keep_their_limits() {
        let (bytes, vertices, triangles) = meshes::blob(TRIANGLE).unwrap();
        assert_eq!((vertices, triangles), (3, 1));
        assert!(bytes.starts_with(b"RSM1"));
        // The same text mesh with Windows line endings.
        let crlf: Vec<u8> = String::from_utf8(TRIANGLE.to_vec()).unwrap().replace('\n', "\r\n").into_bytes();
        assert_eq!(meshes::blob(&crlf).unwrap(), (bytes, vertices, triangles));
        assert!(meshes::blob(b"version 1.01\n0\n").is_err());
        assert!(meshes::blob(b"").is_err());
    }
}

#[cfg(all(test, feature = "rust-host"))]
#[path = "scene_fuzz_tests.rs"]
mod fuzz_tests;
