//! Effects: ParticleEmitter, the legacy Fire / Smoke / Sparkles, Beam and
//! Trail (stream caps `effects`).
//!
//! The server never sends single particles (and `:Emit` bursts aren't seen by
//! the stream), so the view runs each emitter's steady emission itself:
//! deterministic per emitter (its own random sequence, seeded by its id),
//! within a particle budget per quality tier, nearer emitters first. Beams are
//! cubic Béziers between their attachments; trails are laid down behind their
//! two attachments as the drawn parts move. Everything is drawn as soft shapes
//! made here (a puff, a flame tongue, a smoke puff, Roblox's four-point
//! sparkle) until an image path can draw the emitters' own textures.
//!
//! The GPU gets instanced quads for particles ([`ParticleInstance`]) and
//! triangle lists for ribbons ([`RibbonVertex`]), both premultiplied so
//! LightEmission blends from normal (0) to additive (1) in one pipeline.

use crate::Quality;
use glam::{Quat, Vec3};
use rove_scene_format::{self as format, effect_flags, sprite, Anchor, ColorKey, Effect, LegacyKind, NumberKey, Pose};
use std::collections::{HashMap, VecDeque};

/// One particle as the GPU reads it (an instance of the quad).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ParticleInstance {
    pub center: [f32; 3],
    /// Radians, in the quad's plane.
    pub rotation: f32,
    /// The particle's direction of motion (VelocityParallel / Perpendicular).
    pub axis: [f32; 3],
    pub brightness: f32,
    /// Half width and half height, studs.
    pub size: [f32; 2],
    /// sRGB colour; alpha = opacity.
    pub color: [u8; 4],
    /// Sprite (low 4 bits; bit 7 = the plain version), orientation,
    /// LightEmission * 255, LightInfluence * 255.
    pub params: [u8; 4],
}

/// One corner of a beam's or a trail's ribbon.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct RibbonVertex {
    pub position: [f32; 3],
    /// u along (texture coordinates, scrolled), v across (0..1).
    pub uv: [f32; 2],
    pub color: [u8; 4],
    /// Profile (0 solid, 1 soft: an image not drawn yet), unused,
    /// LightEmission * 255, LightInfluence * 255.
    pub params: [u8; 4],
    pub brightness: f32,
}

/// Ribbon profiles.
pub mod ribbon {
    pub const SOLID: u8 = 0;
    pub const SOFT: u8 = 1;
}

/// Bit 7 of a particle's sprite: draw the plain version (Low quality).
pub const PLAIN: u8 = 0x80;

/// How much effect work a quality tier allows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    /// Particles alive at once, over every emitter.
    pub particles: usize,
    /// One emitter's particles at most.
    pub per_emitter: usize,
    /// Emitters farther than this from the camera stop (and drop their particles).
    pub range: f32,
    /// Segments a beam is cut into at most.
    pub beam_segments: u16,
    /// Points a trail keeps at most.
    pub trail_points: usize,
    /// Plain sprites (no noise in the shader).
    pub plain: bool,
}

impl Budget {
    pub fn of(q: Quality) -> Budget {
        match q {
            Quality::Low => Budget { particles: 800, per_emitter: 160, range: 160.0, beam_segments: 8, trail_points: 32, plain: true },
            Quality::Medium => Budget { particles: 3000, per_emitter: 500, range: 320.0, beam_segments: 24, trail_points: 96, plain: false },
            Quality::High => Budget { particles: 6000, per_emitter: 1000, range: 500.0, beam_segments: 64, trail_points: 256, plain: false },
        }
    }
}

/// What the effects drew (`viewer.stats()`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectStats {
    pub emitters: u32,
    pub particles: u32,
    pub beams: u32,
    pub trails: u32,
}

/// An emitter as the simulation runs it: a ParticleEmitter's properties, or
/// one layer of a legacy effect.
#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    pub enabled: bool,
    pub point: bool,
    pub locked: bool,
    pub surface: bool,
    pub rate: f32,
    pub lifetime: [f32; 2],
    pub speed: [f32; 2],
    /// Degrees.
    pub spread: [f32; 2],
    pub rotation: [f32; 2],
    pub rot_speed: [f32; 2],
    pub acceleration: Vec3,
    pub drag: f32,
    pub light_emission: f32,
    pub light_influence: f32,
    pub brightness: f32,
    pub time_scale: f32,
    pub z_offset: f32,
    pub shape_partial: f32,
    pub direction: u8,
    pub shape: u8,
    pub shape_in_out: u8,
    pub orientation: u8,
    pub sprite: u8,
    /// Particles start this far around the emitter's centre (legacy effects), studs.
    pub jitter: f32,
    pub size: Vec<NumberKey>,
    pub transparency: Vec<NumberKey>,
    pub color: Vec<ColorKey>,
}

impl Params {
    pub fn from_emitter(e: &format::Emitter) -> Params {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let range = |r: [f32; 2], lo: f32, hi: f32| {
            let a = fin(r[0], 0.0).clamp(lo, hi);
            let b = fin(r[1], 0.0).clamp(lo, hi);
            [a.min(b), a.max(b)]
        };
        Params {
            enabled: e.flags & effect_flags::ENABLED != 0,
            point: e.flags & effect_flags::POINT != 0,
            locked: e.flags & effect_flags::LOCKED != 0,
            surface: e.flags & effect_flags::SURFACE != 0,
            rate: fin(e.rate, 0.0).clamp(0.0, 4096.0),
            lifetime: range(e.lifetime, 0.0, 20.0),
            speed: range(e.speed, -1000.0, 1000.0),
            spread: [fin(e.spread[0], 0.0).clamp(-360.0, 360.0), fin(e.spread[1], 0.0).clamp(-360.0, 360.0)],
            rotation: range(e.rotation, -36000.0, 36000.0),
            rot_speed: range(e.rot_speed, -36000.0, 36000.0),
            acceleration: Vec3::from(e.acceleration.map(|v| fin(v, 0.0).clamp(-1e4, 1e4))),
            drag: fin(e.drag, 0.0).clamp(-100.0, 100.0),
            light_emission: fin(e.light_emission, 0.0).clamp(0.0, 1.0),
            light_influence: fin(e.light_influence, 1.0).clamp(0.0, 1.0),
            brightness: fin(e.brightness, 1.0).clamp(0.0, 1000.0),
            time_scale: fin(e.time_scale, 1.0).clamp(0.0, 1.0),
            z_offset: fin(e.z_offset, 0.0).clamp(-100.0, 100.0),
            shape_partial: fin(e.shape_partial, 1.0).clamp(0.0, 1.0),
            direction: e.direction.min(5),
            shape: e.shape.min(3),
            shape_in_out: e.shape_in_out.min(2),
            orientation: e.orientation.min(3),
            sprite: e.sprite.min(sprite::SQUARE),
            jitter: 0.0,
            size: e.size.clone(),
            transparency: e.transparency.clone(),
            color: e.color.clone(),
        }
    }

    fn base() -> Params {
        Params {
            enabled: true,
            point: true,
            locked: false,
            surface: false,
            rate: 20.0,
            lifetime: [1.0, 1.0],
            speed: [0.0, 0.0],
            spread: [0.0, 0.0],
            rotation: [0.0, 360.0],
            rot_speed: [0.0, 0.0],
            acceleration: Vec3::ZERO,
            drag: 0.0,
            light_emission: 0.0,
            light_influence: 0.0,
            brightness: 1.0,
            time_scale: 1.0,
            z_offset: 0.0,
            shape_partial: 1.0,
            direction: 1,
            shape: 0,
            shape_in_out: 0,
            orientation: 0,
            sprite: sprite::ROUND,
            jitter: 0.0,
            size: Vec::new(),
            transparency: Vec::new(),
            color: Vec::new(),
        }
    }

    /// The layers Roblox draws a Fire, Smoke or Sparkles with (their look, approximated).
    pub fn from_legacy(l: &format::Legacy) -> Vec<Params> {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let n = |time: f32, value: f32, envelope: f32| NumberKey { time, value, envelope };
        let c = |time: f32, color: [u8; 3]| ColorKey { time, color };
        let time_scale = fin(l.time_scale, 1.0).clamp(0.0, 1.0);
        match l.kind {
            LegacyKind::Fire => {
                let size = fin(l.size, 5.0).clamp(2.0, 30.0);
                let heat = fin(l.heat, 9.0).clamp(-25.0, 25.0);
                // Flames: the outer colour, big, rising with Heat and dying out.
                let flames = Params {
                    enabled: l.enabled,
                    rate: 40.0,
                    lifetime: [0.55, 1.0],
                    speed: [heat * 0.35, heat * 0.55],
                    spread: [12.0, 12.0],
                    rotation: [-25.0, 25.0],
                    rot_speed: [-40.0, 40.0],
                    acceleration: Vec3::new(0.0, heat * 0.4, 0.0),
                    light_emission: 0.4,
                    time_scale,
                    sprite: sprite::FIRE,
                    orientation: 1,
                    jitter: size * 0.16,
                    size: vec![n(0.0, size * 0.42, size * 0.08), n(0.35, size * 0.58, size * 0.1), n(1.0, size * 0.14, 0.0)],
                    transparency: vec![n(0.0, 0.5, 0.0), n(0.4, 0.55, 0.08), n(1.0, 1.0, 0.0)],
                    color: vec![c(0.0, l.color), c(0.6, l.color), c(1.0, l.secondary)],
                    ..Params::base()
                };
                // The core: the second colour, small and bright at the base.
                let core = Params {
                    rate: 22.0,
                    lifetime: [0.35, 0.6],
                    speed: [heat * 0.2, heat * 0.35],
                    spread: [6.0, 6.0],
                    light_emission: 0.7,
                    jitter: size * 0.08,
                    size: vec![n(0.0, size * 0.3, size * 0.05), n(1.0, size * 0.1, 0.0)],
                    transparency: vec![n(0.0, 0.45, 0.0), n(1.0, 1.0, 0.0)],
                    color: vec![c(0.0, [255, 214, 120]), c(1.0, l.color)],
                    ..flames.clone()
                };
                vec![flames, core]
            }
            LegacyKind::Smoke => {
                let size = fin(l.size, 1.0).clamp(0.1, 100.0);
                let rise = fin(l.heat, 1.0).clamp(-25.0, 25.0);
                let opacity = fin(l.opacity, 0.5).clamp(0.0, 1.0);
                let fade = |o: f32| 1.0 - opacity * o;
                vec![Params {
                    enabled: l.enabled,
                    rate: 12.0,
                    lifetime: [4.0, 6.0],
                    speed: [rise * 0.8, rise * 1.2],
                    spread: [18.0, 18.0],
                    rotation: [0.0, 360.0],
                    rot_speed: [-15.0, 15.0],
                    light_influence: 1.0,
                    time_scale,
                    sprite: sprite::SMOKE,
                    jitter: size * 0.2,
                    size: vec![n(0.0, size * 0.6, 0.0), n(1.0, size * 2.2, size * 0.3)],
                    transparency: vec![n(0.0, 1.0, 0.0), n(0.12, fade(0.85), 0.0), n(0.6, fade(0.5), 0.0), n(1.0, 1.0, 0.0)],
                    color: vec![c(0.0, l.color)],
                    ..Params::base()
                }]
            }
            LegacyKind::Sparkles => vec![Params {
                enabled: l.enabled,
                rate: 18.0,
                lifetime: [0.9, 1.6],
                speed: [1.5, 3.5],
                spread: [180.0, 180.0],
                rotation: [0.0, 90.0],
                rot_speed: [-90.0, 90.0],
                light_emission: 1.0,
                time_scale,
                sprite: sprite::SPARKLE,
                jitter: 0.8,
                size: vec![n(0.0, 0.25, 0.0), n(0.2, 0.7, 0.15), n(1.0, 0.0, 0.0)],
                transparency: vec![n(0.0, 0.0, 0.0), n(0.7, 0.2, 0.0), n(1.0, 1.0, 0.0)],
                color: vec![c(0.0, l.color)],
                ..Params::base()
            }],
        }
    }

    /// Particles this emitter holds once it runs steadily.
    pub fn steady(&self) -> f32 {
        if !self.enabled || self.time_scale <= 0.0 {
            return 0.0;
        }
        self.rate * (self.lifetime[0] + self.lifetime[1]) * 0.5
    }
}

/// A NumberSequence at `t` (0..1) with each key moved by `r` (-1..1) of its
/// envelope; an empty sequence is `default`.
pub fn number_at(keys: &[NumberKey], t: f32, r: f32, default: f32) -> f32 {
    let Some(first) = keys.first() else { return default };
    let value = |k: &NumberKey| k.value + k.envelope * r;
    if t <= first.time || keys.len() == 1 {
        return value(first);
    }
    for w in keys.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if t <= b.time {
            let k = ((t - a.time) / (b.time - a.time).max(1e-6)).clamp(0.0, 1.0);
            return value(a) + (value(b) - value(a)) * k;
        }
    }
    value(keys.last().unwrap())
}

/// A ColorSequence at `t` (0..1); an empty one is white.
pub fn color_at(keys: &[ColorKey], t: f32) -> [f32; 3] {
    let rgb = |k: &ColorKey| k.color.map(|c| c as f32);
    let Some(first) = keys.first() else { return [255.0; 3] };
    if t <= first.time || keys.len() == 1 {
        return rgb(first);
    }
    for w in keys.windows(2) {
        if t <= w[1].time {
            let k = ((t - w[0].time) / (w[1].time - w[0].time).max(1e-6)).clamp(0.0, 1.0);
            let (a, b) = (rgb(&w[0]), rgb(&w[1]));
            return std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k);
        }
    }
    rgb(keys.last().unwrap())
}

/// xorshift64*: each emitter's own sequence, the same on every run.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Rng((z ^ (z >> 31)) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// [0, 1).
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
    fn range(&mut self, r: [f32; 2]) -> f32 {
        r[0] + (r[1] - r[0]) * self.unit()
    }
}

#[derive(Clone, Copy, Debug)]
struct Particle {
    /// World space, or the emitter's own while it is locked to its part.
    position: Vec3,
    velocity: Vec3,
    age: f32,
    life: f32,
    rotation: f32,
    spin: f32,
    r_size: f32,
    r_alpha: f32,
}

#[derive(Clone, Debug)]
struct Layer {
    params: Params,
    particles: Vec<Particle>,
    carry: f32,
    rng: Rng,
    /// Ran up to steady state since it last started (first seen, back in range).
    warm: bool,
}

/// An anchor's pose as drawn: a part's, or a pose of its own eased toward the
/// newest the stream sent.
#[derive(Clone, Copy, Debug, Default)]
struct Eased {
    shown: Option<(Vec3, Quat)>,
}

impl Eased {
    fn toward(&mut self, target: (Vec3, Quat), dt: f32) -> (Vec3, Quat) {
        let next = match self.shown {
            Some((p, q)) if p.distance(target.0) < 20.0 && dt > 0.0 => {
                let k = 1.0 - (-dt * 18.0).exp();
                (p.lerp(target.0, k), q.slerp(target.1, k))
            }
            Some(shown) if dt <= 0.0 => shown,
            _ => target,
        };
        self.shown = Some(next);
        next
    }
}

#[derive(Clone, Copy, Debug)]
struct TrailPoint {
    a: Vec3,
    b: Vec3,
    t: f64,
}

#[derive(Debug)]
enum Sim {
    Emitter { layers: Vec<Layer>, frame: Option<(Vec3, Quat)> },
    Beam,
    Trail { points: VecDeque<TrailPoint>, head: Option<(Vec3, Vec3)> },
}

#[derive(Debug)]
struct Entry {
    /// The record the sim was made from (a change makes it again, keeping what can be kept).
    source: Effect,
    sim: Sim,
    eased: [Eased; 2],
}

/// Every effect's simulation and the frame's effect geometry.
#[derive(Debug, Default)]
pub struct Effects {
    entries: HashMap<u32, Entry>,
    /// Seconds of simulation (the view's clock).
    clock: f64,
    last: Option<f64>,
    pub particles: Vec<ParticleInstance>,
    pub ribbons: Vec<RibbonVertex>,
    pub stats: EffectStats,
    sorted: Vec<(f32, ParticleInstance)>,
}

fn quat(r: [f32; 4]) -> Quat {
    let q = Quat::from_array(r);
    if q.length_squared() > 1e-6 && q.is_finite() { q.normalize() } else { Quat::IDENTITY }
}

/// `Enum.NormalId` as a direction in the emitter's frame.
pub fn normal(direction: u8) -> Vec3 {
    match direction {
        0 => Vec3::X,
        2 => Vec3::Z,
        3 => Vec3::NEG_X,
        4 => Vec3::NEG_Y,
        5 => Vec3::NEG_Z,
        _ => Vec3::Y,
    }
}

fn unit8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// `dir` turned by up to `spread` degrees (x about one side axis, y the other), as SpreadAngle does.
fn spread_dir(dir: Vec3, spread: [f32; 2], rng: &mut Rng) -> Vec3 {
    if spread[0] == 0.0 && spread[1] == 0.0 {
        return dir;
    }
    let side = if dir.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
    let u = dir.cross(side).normalize();
    let v = dir.cross(u).normalize();
    let a = rng.signed() * spread[0].to_radians();
    let b = rng.signed() * spread[1].to_radians();
    (Quat::from_axis_angle(v, b) * (Quat::from_axis_angle(u, a) * dir)).normalize_or_zero()
}

impl Layer {
    fn new(params: Params, seed: u64) -> Layer {
        Layer { params, particles: Vec::new(), carry: 0.0, rng: Rng::new(seed), warm: false }
    }

    /// A new particle in the emitter's frame (`size`: the part's, for its shape).
    fn spawn(&mut self, size: Vec3) -> Particle {
        let p = &self.params;
        let rng = &mut self.rng;
        let half = size * 0.5;
        let mut dir = normal(p.direction);
        let mut position = Vec3::ZERO;
        if !p.point && half.length_squared() > 0.0 {
            match p.shape {
                // Sphere: inside the part's ellipsoid (or on it), outward.
                1 => {
                    let d = Vec3::new(rng.signed(), rng.signed(), rng.signed()).normalize_or(Vec3::Y);
                    let r = if p.surface { 1.0 } else { rng.unit().cbrt() };
                    position = d * r * half;
                    dir = d;
                }
                // Cylinder along Y: out from its axis.
                2 => {
                    let a = rng.unit() * std::f32::consts::TAU;
                    let r = if p.surface { 1.0 } else { rng.unit().sqrt() };
                    let radial = Vec3::new(a.cos(), 0.0, a.sin());
                    position = radial * r * Vec3::new(half.x, 0.0, half.z) + Vec3::Y * rng.signed() * half.y;
                    dir = radial;
                }
                // Disc in the XZ plane: ShapePartial is how much of the radius it fills.
                3 => {
                    let a = rng.unit() * std::f32::consts::TAU;
                    let inner = 1.0 - p.shape_partial;
                    let r = if p.surface { 1.0 } else { (inner * inner + (1.0 - inner * inner) * rng.unit()).sqrt() };
                    let radial = Vec3::new(a.cos(), 0.0, a.sin());
                    position = radial * r * Vec3::new(half.x, 0.0, half.z);
                    dir = radial;
                }
                // Box: in the part (or on its faces), toward EmissionDirection.
                _ => {
                    if p.surface {
                        let areas = [size.y * size.z, size.x * size.z, size.x * size.y];
                        let pick = rng.unit() * (areas[0] + areas[1] + areas[2]).max(1e-6);
                        let axis = if pick < areas[0] { 0 } else if pick < areas[0] + areas[1] { 1 } else { 2 };
                        let mut q = Vec3::new(rng.signed(), rng.signed(), rng.signed());
                        q[axis] = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
                        position = q * half;
                    } else {
                        position = Vec3::new(rng.signed(), rng.signed(), rng.signed()) * half;
                    }
                }
            }
            match p.shape_in_out {
                1 => dir = -dir,
                2 if rng.unit() < 0.5 => dir = -dir,
                _ => {}
            }
        }
        if p.jitter > 0.0 {
            position += Vec3::new(rng.signed(), rng.signed() * 0.4, rng.signed()) * p.jitter;
        }
        let dir = spread_dir(dir, p.spread, rng);
        Particle {
            position,
            velocity: dir * rng.range(p.speed),
            age: 0.0,
            life: rng.range(p.lifetime).max(0.01),
            rotation: rng.range(p.rotation).to_radians(),
            spin: rng.range(p.rot_speed).to_radians(),
            r_size: rng.signed(),
            r_alpha: rng.signed(),
        }
    }

    /// Advances `dt` seconds with the emitter at `frame`, emitting at `rate_scale` of its Rate
    /// while it holds fewer than `cap` particles.
    fn step(&mut self, dt: f32, frame: (Vec3, Quat), size: Vec3, rate_scale: f32, cap: usize) {
        let dt = dt * self.params.time_scale;
        if dt <= 0.0 {
            return;
        }
        let accel = if self.params.locked { frame.1.conjugate() * self.params.acceleration } else { self.params.acceleration };
        let drag = if self.params.drag != 0.0 { 0.5f32.powf(self.params.drag * dt) } else { 1.0 };
        self.particles.retain_mut(|q| {
            q.age += dt;
            if q.age >= q.life {
                return false;
            }
            q.velocity = (q.velocity + accel * dt) * drag;
            q.position += q.velocity * dt;
            q.rotation += q.spin * dt;
            true
        });
        if !self.params.enabled {
            self.carry = 0.0;
            return;
        }
        self.carry += self.params.rate * rate_scale * dt;
        let mut n = self.carry.floor();
        self.carry -= n;
        // A long step (a stall) doesn't come back as one burst.
        n = n.min(cap as f32 * 0.5 + 8.0);
        let mut made = 0usize;
        while (made as f32) < n && self.particles.len() < cap {
            let mut q = self.spawn(size);
            // Spread the step's particles over it, as if they came out one by one.
            let back = dt * (made as f32 + 0.5) / n.max(1.0);
            if !self.params.locked {
                q.position = frame.0 + frame.1 * q.position;
                q.velocity = frame.1 * q.velocity;
            }
            q.age = back.min(q.life * 0.5);
            q.position += q.velocity * q.age;
            self.particles.push(q);
            made += 1;
        }
    }
}

/// A Bézier beam's point and tangent at `t`.
fn bezier(p0: Vec3, c0: Vec3, c1: Vec3, p1: Vec3, t: f32) -> (Vec3, Vec3) {
    let u = 1.0 - t;
    let p = p0 * (u * u * u) + c0 * (3.0 * u * u * t) + c1 * (3.0 * u * t * t) + p1 * (t * t * t);
    let d = (c0 - p0) * (3.0 * u * u) + (c1 - c0) * (6.0 * u * t) + (p1 - c1) * (3.0 * t * t);
    (p, d)
}

impl Effects {
    pub fn new() -> Effects {
        Effects::default()
    }

    /// Effects with a simulation (what the scene holds as of the last step).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Particles alive.
    pub fn alive(&self) -> usize {
        self.entries
            .values()
            .map(|e| match &e.sim {
                Sim::Emitter { layers, .. } => layers.iter().map(|l| l.particles.len()).sum(),
                _ => 0,
            })
            .sum()
    }

    /// Steps every effect to `now` (ms) and builds the frame's particles and ribbons.
    /// `pose_of` gives a stream part's pose as drawn; `eye` and `forward` are the camera's.
    pub fn frame(&mut self, scene: &format::Scene, pose_of: &dyn Fn(u32) -> Option<Pose>, now: f64, eye: Vec3, quality: Quality) {
        let budget = Budget::of(quality);
        let dt = self.last.map_or(0.0, |l| ((now - l) / 1000.0).clamp(0.0, 0.1)) as f32;
        self.last = Some(now);
        self.clock += dt as f64;
        self.sync(scene);
        self.particles.clear();
        self.ribbons.clear();
        self.sorted.clear();
        self.stats = EffectStats::default();
        if self.entries.is_empty() {
            return;
        }
        let world = |anchor: &Anchor, eased: &mut Eased, dt: f32| -> Option<(Vec3, Quat)> {
            if anchor.part != 0 {
                let p = pose_of(anchor.part)?;
                let (pq, oq) = (quat(p.rotation), quat(anchor.offset.rotation));
                Some((Vec3::from(p.position) + pq * Vec3::from(anchor.offset.position), pq * oq))
            } else {
                Some(eased.toward((Vec3::from(anchor.offset.position), quat(anchor.offset.rotation)), dt))
            }
        };
        // Where each emitter is, and how much of its Rate the budget gives it: nearer ones keep
        // theirs, farther ones thin out, and over the tier's budget every one gives up the same share.
        let mut ids: Vec<u32> = self.entries.keys().copied().collect();
        ids.sort_unstable();
        let mut placed: Vec<(u32, Option<(Vec3, Quat)>, Option<(Vec3, Quat)>, f32)> = Vec::with_capacity(ids.len());
        let mut demand = 0.0f32;
        for &id in &ids {
            let e = self.entries.get_mut(&id).unwrap();
            let [a0, a1] = e.source.anchors();
            let w0 = a0.and_then(|a| world(a, &mut e.eased[0], dt));
            let w1 = a1.and_then(|a| world(a, &mut e.eased[1], dt));
            let distance = w0.map_or(f32::INFINITY, |w| w.0.distance(eye));
            let lod = if distance > budget.range { 0.0 } else { (1.0 - (distance - budget.range * 0.5).max(0.0) / (budget.range * 0.5) * 0.7).clamp(0.3, 1.0) };
            if let Sim::Emitter { layers, .. } = &e.sim {
                demand += layers.iter().map(|l| l.params.steady().min(budget.per_emitter as f32)).sum::<f32>() * lod;
            }
            placed.push((id, w0, w1, lod));
        }
        let share = if demand > budget.particles as f32 { budget.particles as f32 / demand } else { 1.0 };
        let mut total: usize = self.alive();
        for (id, w0, w1, lod) in placed {
            let e = self.entries.get_mut(&id).unwrap();
            let size = Vec3::from(e.source.anchors()[0].map_or([0.0; 3], |a| a.size));
            match &mut e.sim {
                Sim::Emitter { layers, frame } => {
                    let Some(at) = w0 else {
                        // Its part isn't here: what it emitted lives out, nothing new.
                        for l in layers.iter_mut() {
                            let before = l.particles.len();
                            let enabled = std::mem::replace(&mut l.params.enabled, false);
                            l.step(dt, (Vec3::ZERO, Quat::IDENTITY), size, 0.0, 0);
                            l.params.enabled = enabled;
                            total -= before - l.particles.len();
                        }
                        continue;
                    };
                    *frame = Some(at);
                    if lod <= 0.0 {
                        for l in layers.iter_mut() {
                            total -= l.particles.len();
                            l.particles.clear();
                            l.warm = false;
                        }
                        continue;
                    }
                    for l in layers.iter_mut() {
                        let cap = ((l.params.steady() * lod * share).ceil() as usize + 4).min(budget.per_emitter);
                        let room = budget.particles.saturating_sub(total) + l.particles.len();
                        let cap = cap.min(room);
                        let before = l.particles.len();
                        if !l.warm {
                            // First seen (or back in range): run it up to how it looks after a while.
                            l.warm = true;
                            if l.params.enabled && l.particles.is_empty() {
                                let span = (l.params.lifetime[1] / l.params.time_scale.max(0.05)).min(3.0);
                                let steps = (span * 15.0).ceil() as usize;
                                for _ in 0..steps {
                                    l.step(1.0 / 15.0, at, size, lod * share, cap);
                                }
                            }
                        }
                        l.step(dt, at, size, lod * share, cap);
                        total = total + l.particles.len() - before;
                    }
                    self.stats.emitters += 1;
                }
                Sim::Beam => {
                    if let (Some(a), Some(b), Effect::Beam(beam)) = (w0, w1, &e.source) {
                        if beam.flags & effect_flags::ENABLED != 0 && lod > 0.0 {
                            Self::beam(&mut self.ribbons, beam, a, b, eye, self.clock, &budget);
                            self.stats.beams += 1;
                        }
                    }
                }
                Sim::Trail { points, head } => {
                    let Effect::Trail(trail) = &e.source else { continue };
                    let now = self.clock;
                    let life = (trail.lifetime.is_finite().then_some(trail.lifetime).unwrap_or(2.0)).clamp(0.01, 20.0) as f64;
                    while points.back().is_some_and(|p| now - p.t > life) {
                        points.pop_back();
                    }
                    *head = None;
                    if let (Some(a), Some(b)) = (w0, w1) {
                        if trail.flags & effect_flags::ENABLED != 0 && lod > 0.0 {
                            let (a, b) = (a.0, b.0);
                            let min = trail.min_length.clamp(0.01, 1000.0);
                            let moved = points.front().is_none_or(|p| (p.a + p.b).distance(a + b) * 0.5 >= min);
                            if moved {
                                points.push_front(TrailPoint { a, b, t: now });
                                points.truncate(budget.trail_points);
                            }
                            *head = Some((a, b));
                        }
                    }
                    if lod > 0.0 && (points.len() > 1 || (head.is_some() && !points.is_empty())) {
                        Self::trail(&mut self.ribbons, trail, *head, points, now, life, eye);
                        self.stats.trails += 1;
                    }
                }
            }
        }
        // The particles, far to near.
        let plain = if budget.plain { PLAIN } else { 0 };
        for e in self.entries.values() {
            let Sim::Emitter { layers, frame } = &e.sim else { continue };
            for l in layers {
                let p = &l.params;
                for q in &l.particles {
                    let t = (q.age / q.life).clamp(0.0, 1.0);
                    let size = number_at(&p.size, t, q.r_size, 1.0);
                    let alpha = 1.0 - number_at(&p.transparency, t, q.r_alpha, 0.0).clamp(0.0, 1.0);
                    if size <= 0.001 || alpha <= 0.004 {
                        continue;
                    }
                    let (mut position, mut velocity) = (q.position, q.velocity);
                    if p.locked {
                        let (fp, fq) = frame.unwrap_or((Vec3::ZERO, Quat::IDENTITY));
                        position = fp + fq * position;
                        velocity = fq * velocity;
                    }
                    let to_eye = eye - position;
                    if p.z_offset != 0.0 {
                        position += to_eye.normalize_or_zero() * p.z_offset;
                    }
                    let color = color_at(&p.color, t);
                    let inst = ParticleInstance {
                        center: position.to_array(),
                        rotation: q.rotation,
                        axis: velocity.normalize_or(Vec3::Y).to_array(),
                        brightness: p.brightness,
                        size: [size * 0.5, size * 0.5],
                        color: [color[0].round() as u8, color[1].round() as u8, color[2].round() as u8, unit8(alpha)],
                        params: [p.sprite | plain, p.orientation, unit8(p.light_emission), unit8(p.light_influence)],
                    };
                    self.sorted.push((to_eye.length_squared(), inst));
                }
            }
        }
        self.sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.particles.extend(self.sorted.iter().map(|(_, i)| *i));
        self.stats.particles = self.particles.len() as u32;
    }

    /// Makes, keeps or drops each effect's simulation to match the scene.
    fn sync(&mut self, scene: &format::Scene) {
        self.entries.retain(|id, _| scene.effects.contains_key(id));
        for (id, effect) in &scene.effects {
            if let Some(entry) = self.entries.get_mut(id) {
                if entry.source == *effect {
                    continue;
                }
                // A change: the same kind keeps its particles and trail.
                let same_kind = std::mem::discriminant(&entry.source) == std::mem::discriminant(effect);
                if same_kind {
                    if let (Sim::Emitter { layers, .. }, Some(params)) = (&mut entry.sim, emitter_params(effect)) {
                        if layers.len() == params.len() {
                            for (l, p) in layers.iter_mut().zip(params) {
                                l.params = p;
                            }
                            entry.source = effect.clone();
                            continue;
                        }
                    } else if !matches!(entry.sim, Sim::Emitter { .. }) {
                        entry.source = effect.clone();
                        continue;
                    }
                }
            }
            self.entries.insert(*id, Entry { source: effect.clone(), sim: new_sim(*id, effect), eased: [Eased::default(); 2] });
        }
    }

    fn beam(out: &mut Vec<RibbonVertex>, beam: &format::Beam, a: (Vec3, Quat), b: (Vec3, Quat), eye: Vec3, clock: f64, budget: &Budget) {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let (p0, p1) = (a.0, b.0);
        let (c0, c1) = (p0 + a.1 * Vec3::X * fin(beam.curve[0], 0.0), p1 - b.1 * Vec3::X * fin(beam.curve[1], 0.0));
        let curved = beam.curve[0] != 0.0 || beam.curve[1] != 0.0;
        let keys = beam.color.len().max(beam.transparency.len());
        let mut n = beam.segments.clamp(1, budget.beam_segments.max(1)) as usize;
        if !curved {
            n = n.min(if keys <= 1 { 1 } else { (keys - 1) * 4 });
        }
        let length = p0.distance(p1).max(1e-3);
        let wrap = beam.flags & effect_flags::WRAP != 0;
        let tex_len = fin(beam.texture_length, 1.0).max(0.01);
        let scroll = (clock as f32 * fin(beam.texture_speed, 0.0)).rem_euclid(1024.0);
        let params = [if beam.texture != 0 { ribbon::SOFT } else { ribbon::SOLID }, 0, unit8(beam.light_emission), unit8(beam.light_influence)];
        let face_camera = beam.flags & effect_flags::FACE_CAMERA != 0;
        let mut rows: Vec<(RibbonVertex, RibbonVertex)> = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let (p, d) = bezier(p0, c0, c1, p1, t);
            let tangent = d.normalize_or((p1 - p0).normalize_or(Vec3::X));
            let side = if face_camera {
                tangent.cross(eye - p).normalize_or(Vec3::Y)
            } else {
                // The beam lies across its attachments' Z axes (eased from one to the other).
                let z = (a.1.slerp(b.1, t) * Vec3::Z).normalize_or(Vec3::Z);
                (z - tangent * z.dot(tangent)).normalize_or(tangent.any_orthonormal_vector())
            };
            let width = fin(beam.width[0], 1.0) + (fin(beam.width[1], 1.0) - fin(beam.width[0], 1.0)) * t;
            let c = color_at(&beam.color, t);
            let alpha = 1.0 - number_at(&beam.transparency, t, 0.0, 0.0).clamp(0.0, 1.0);
            let color = [c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, unit8(alpha)];
            let u = if wrap { t * length / tex_len } else { t } - scroll;
            let vertex = |pos: Vec3, v: f32| RibbonVertex { position: pos.to_array(), uv: [u, v], color, params, brightness: fin(beam.brightness, 1.0).max(0.0) };
            rows.push((vertex(p - side * width * 0.5, 0.0), vertex(p + side * width * 0.5, 1.0)));
        }
        push_strip(out, &rows);
    }

    fn trail(out: &mut Vec<RibbonVertex>, trail: &format::Trail, head: Option<(Vec3, Vec3)>, points: &VecDeque<TrailPoint>, now: f64, life: f64, eye: Vec3) {
        let mut chain: Vec<(Vec3, Vec3, f32)> = Vec::with_capacity(points.len() + 1);
        if let Some((a, b)) = head {
            chain.push((a, b, 0.0));
        }
        for p in points {
            let age = ((now - p.t) / life).clamp(0.0, 1.0) as f32;
            if chain.last().is_some_and(|c| (c.0 + c.1).distance(p.a + p.b) < 1e-4) {
                continue;
            }
            chain.push((p.a, p.b, age));
        }
        // MaxLength: only so much of it, from the newest end.
        if trail.max_length.is_finite() && trail.max_length > 0.0 {
            let mut along = 0.0;
            for i in 1..chain.len() {
                along += ((chain[i].0 + chain[i].1) - (chain[i - 1].0 + chain[i - 1].1)).length() * 0.5;
                if along > trail.max_length {
                    chain.truncate(i + 1);
                    break;
                }
            }
        }
        if chain.len() < 2 {
            return;
        }
        let face_camera = trail.flags & effect_flags::FACE_CAMERA != 0;
        let wrap = trail.flags & effect_flags::WRAP != 0;
        let tex_len = if trail.texture_length.is_finite() { trail.texture_length.max(0.01) } else { 1.0 };
        let params = [if trail.texture != 0 { ribbon::SOFT } else { ribbon::SOLID }, 0, unit8(trail.light_emission), unit8(trail.light_influence)];
        let mut along = 0.0f32;
        let mut rows: Vec<(RibbonVertex, RibbonVertex)> = Vec::with_capacity(chain.len());
        for i in 0..chain.len() {
            let (a, b, age) = chain[i];
            let mid = (a + b) * 0.5;
            if i > 0 {
                along += mid.distance((chain[i - 1].0 + chain[i - 1].1) * 0.5);
            }
            let scale = number_at(&trail.width_scale, age, 0.0, 1.0).max(0.0);
            let mut half = (b - a) * 0.5 * scale;
            if face_camera {
                let next = chain.get(i + 1).or(chain.get(i.wrapping_sub(1))).map_or(mid, |c| (c.0 + c.1) * 0.5);
                let tangent = (next - mid).normalize_or(Vec3::Y);
                half = tangent.cross(eye - mid).normalize_or(Vec3::Y) * half.length();
            }
            let c = color_at(&trail.color, age);
            let alpha = 1.0 - number_at(&trail.transparency, age, 0.0, 0.5).clamp(0.0, 1.0);
            let color = [c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, unit8(alpha)];
            let u = if wrap { along / tex_len } else { age };
            let vertex = |pos: Vec3, v: f32| RibbonVertex { position: pos.to_array(), uv: [u, v], color, params, brightness: if trail.brightness.is_finite() { trail.brightness.max(0.0) } else { 1.0 } };
            rows.push((vertex(mid - half, 0.0), vertex(mid + half, 1.0)));
        }
        push_strip(out, &rows);
    }
}

/// Two triangles per pair of rows.
fn push_strip(out: &mut Vec<RibbonVertex>, rows: &[(RibbonVertex, RibbonVertex)]) {
    for w in rows.windows(2) {
        let ((l0, r0), (l1, r1)) = (w[0], w[1]);
        out.extend_from_slice(&[l0, r0, l1, r0, r1, l1]);
    }
}

fn emitter_params(effect: &Effect) -> Option<Vec<Params>> {
    match effect {
        Effect::Emitter(e) => Some(vec![Params::from_emitter(e)]),
        Effect::Legacy(l) => Some(Params::from_legacy(l)),
        _ => None,
    }
}

fn new_sim(id: u32, effect: &Effect) -> Sim {
    match effect {
        Effect::Beam(_) => Sim::Beam,
        Effect::Trail(_) => Sim::Trail { points: VecDeque::new(), head: None },
        _ => {
            let params = emitter_params(effect).unwrap_or_default();
            let layers = params.into_iter().enumerate().map(|(k, p)| Layer::new(p, ((id as u64) << 8) | k as u64)).collect();
            Sim::Emitter { layers, frame: None }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use format::{Beam, Emitter, Frame, Legacy, Record, Scene, Trail, FLAG_RESET};

    fn n(time: f32, value: f32, envelope: f32) -> NumberKey {
        NumberKey { time, value, envelope }
    }

    pub(crate) fn emitter(id: u32, part: u32, rate: f32) -> Emitter {
        Emitter {
            id,
            anchor: Anchor { part, offset: Pose::IDENTITY, size: [4.0, 1.0, 2.0] },
            flags: effect_flags::ENABLED,
            rate,
            lifetime: [2.0, 2.0],
            speed: [5.0, 5.0],
            spread: [0.0, 0.0],
            rotation: [0.0, 0.0],
            rot_speed: [0.0, 0.0],
            acceleration: [0.0; 3],
            drag: 0.0,
            light_emission: 0.0,
            light_influence: 1.0,
            brightness: 1.0,
            time_scale: 1.0,
            z_offset: 0.0,
            shape_partial: 1.0,
            direction: 1,
            shape: 0,
            shape_in_out: 0,
            orientation: 0,
            sprite: sprite::SPARKLE,
            texture: 0,
            size: vec![n(0.0, 1.0, 0.0)],
            transparency: vec![n(0.0, 0.0, 0.0)],
            color: vec![],
        }
    }

    fn scene_with(records: Vec<Record>) -> Scene {
        let mut s = Scene::new();
        s.apply(&Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records });
        s
    }

    fn at_origin(_: u32) -> Option<Pose> {
        Some(Pose::IDENTITY)
    }

    fn run(fx: &mut Effects, scene: &Scene, from: f64, to: f64, quality: Quality) {
        let mut t = from;
        while t <= to {
            fx.frame(scene, &at_origin, t, Vec3::new(0.0, 0.0, 30.0), quality);
            t += 16.0;
        }
    }

    #[test]
    fn sequences_interpolate_with_their_envelopes() {
        let keys = [n(0.0, 1.0, 0.5), n(0.5, 3.0, 0.0), n(1.0, 0.0, 0.0)];
        assert_eq!(number_at(&keys, 0.0, 0.0, 9.0), 1.0);
        assert_eq!(number_at(&keys, 0.0, 1.0, 9.0), 1.5);
        assert!((number_at(&keys, 0.25, 0.0, 9.0) - 2.0).abs() < 1e-6);
        assert!((number_at(&keys, 0.75, 0.0, 9.0) - 1.5).abs() < 1e-6);
        assert_eq!(number_at(&[], 0.3, 0.0, 9.0), 9.0);
        let colors = [ColorKey { time: 0.0, color: [0, 0, 0] }, ColorKey { time: 1.0, color: [200, 100, 0] }];
        assert_eq!(color_at(&colors, 0.5), [100.0, 50.0, 0.0]);
        assert_eq!(color_at(&[], 0.5), [255.0; 3]);
    }

    #[test]
    fn an_emitter_reaches_its_steady_count_and_its_particles_rise_along_its_direction() {
        let scene = scene_with(vec![Record::Emitter(emitter(1, 7, 20.0))]);
        let mut fx = Effects::new();
        run(&mut fx, &scene, 0.0, 4000.0, Quality::High);
        // Rate 20 x lifetime 2 s: about 40 alive, prewarmed from the first frame.
        let alive = fx.alive();
        assert!((34..=46).contains(&alive), "{alive}");
        assert_eq!(fx.particles.len(), alive);
        assert_eq!(fx.stats.emitters, 1);
        // EmissionDirection Top at speed 5: every particle is above the part, at most 10 studs up.
        assert!(fx.particles.iter().all(|p| p.center[1] > -0.51 && p.center[1] <= 10.6), "{:?}", fx.particles.iter().map(|p| p.center[1]).collect::<Vec<_>>());
        // Far to near.
        let d: Vec<f32> = fx.particles.iter().map(|p| Vec3::from(p.center).distance(Vec3::new(0.0, 0.0, 30.0))).collect();
        assert!(d.windows(2).all(|w| w[0] >= w[1] - 1e-4));
    }

    #[test]
    fn the_simulation_is_the_same_on_every_run() {
        let scene = scene_with(vec![Record::Emitter(Emitter { spread: [40.0, 40.0], rot_speed: [-90.0, 90.0], ..emitter(3, 7, 50.0) })]);
        let mut a = Effects::new();
        let mut b = Effects::new();
        run(&mut a, &scene, 0.0, 1000.0, Quality::High);
        run(&mut b, &scene, 0.0, 1000.0, Quality::High);
        assert_eq!(a.particles, b.particles);
        assert!(!a.particles.is_empty());
    }

    #[test]
    fn disabled_emitters_stop_and_what_they_made_lives_out() {
        let mut scene = scene_with(vec![Record::Emitter(emitter(1, 7, 20.0))]);
        let mut fx = Effects::new();
        run(&mut fx, &scene, 0.0, 1000.0, Quality::High);
        let fx_before = fx.alive();
        assert!(fx_before > 20);
        let off = Emitter { flags: 0, ..emitter(1, 7, 20.0) };
        scene.apply(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::Emitter(off)] });
        run(&mut fx, &scene, 1016.0, 1500.0, Quality::High);
        let left = fx.alive();
        assert!(left > 15 && left < fx_before, "{left}");
        run(&mut fx, &scene, 1516.0, 3600.0, Quality::High);
        assert_eq!(fx.alive(), 0);
        // A disabled emitter seen first emits nothing at all.
        let cold = scene_with(vec![Record::Emitter(Emitter { flags: 0, ..emitter(2, 7, 20.0) })]);
        let mut fx = Effects::new();
        run(&mut fx, &cold, 0.0, 500.0, Quality::High);
        assert_eq!(fx.alive(), 0);
    }

    #[test]
    fn the_budget_caps_particles_per_tier_and_low_draws_plain_sprites() {
        let records: Vec<Record> = (1..=40).map(|i| Record::Emitter(Emitter { lifetime: [5.0, 5.0], ..emitter(i, 7, 500.0) })).collect();
        let scene = scene_with(records);
        for q in [Quality::Low, Quality::Medium, Quality::High] {
            let mut fx = Effects::new();
            run(&mut fx, &scene, 0.0, 2000.0, q);
            let cap = Budget::of(q).particles;
            assert!(fx.alive() <= cap, "{q:?}: {} > {cap}", fx.alive());
            assert!(fx.alive() > cap / 2, "{q:?}: the budget is used: {}", fx.alive());
            let plain = fx.particles.iter().all(|p| p.params[0] & PLAIN != 0);
            assert_eq!(plain, q == Quality::Low);
        }
    }

    #[test]
    fn far_emitters_stop_and_parts_that_are_gone_emit_nothing() {
        let scene = scene_with(vec![
            Record::Emitter(emitter(1, 7, 20.0)),
            Record::Emitter(Emitter { anchor: Anchor { part: 0, offset: Pose { position: [0.0, 0.0, 400.0], rotation: [0.0, 0.0, 0.0, 1.0] }, size: [0.0; 3] }, ..emitter(2, 0, 20.0) }),
            Record::Emitter(emitter(3, 99, 20.0)),
        ]);
        let pose_of = |id: u32| (id == 7).then_some(Pose::IDENTITY);
        let mut fx = Effects::new();
        let mut t = 0.0;
        while t < 1000.0 {
            // The camera 330 studs from the part-less one: past Medium's range, inside High's.
            fx.frame(&scene, &pose_of, t, Vec3::new(0.0, 0.0, 70.0), Quality::Medium);
            t += 16.0;
        }
        assert_eq!(fx.stats.emitters, 1, "only the one on part 7 runs");
        let mut fx = Effects::new();
        t = 0.0;
        while t < 1000.0 {
            fx.frame(&scene, &pose_of, t, Vec3::new(0.0, 0.0, 70.0), Quality::High);
            t += 16.0;
        }
        assert_eq!(fx.stats.emitters, 2);
    }

    #[test]
    fn locked_particles_move_with_their_part() {
        let scene = scene_with(vec![Record::Emitter(Emitter { flags: effect_flags::ENABLED | effect_flags::LOCKED, speed: [0.0, 0.0], ..emitter(1, 7, 20.0) })]);
        let mut fx = Effects::new();
        let here = |_: u32| Some(Pose::IDENTITY);
        let there = |_: u32| Some(Pose { position: [100.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] });
        fx.frame(&scene, &here, 0.0, Vec3::ZERO, Quality::High);
        fx.frame(&scene, &here, 16.0, Vec3::ZERO, Quality::High);
        assert!(fx.particles.iter().all(|p| p.center[0].abs() <= 2.0));
        fx.frame(&scene, &there, 32.0, Vec3::ZERO, Quality::High);
        assert!(fx.particles.iter().all(|p| (p.center[0] - 100.0).abs() <= 2.0), "they went with it");
    }

    #[test]
    fn legacy_effects_become_layers_of_particles() {
        let fire = Legacy { id: 1, kind: LegacyKind::Fire, anchor: Anchor { part: 7, ..Anchor::default() }, enabled: true, color: [236, 139, 70], secondary: [139, 80, 55], size: 5.0, heat: 9.0, opacity: 0.0, time_scale: 1.0 };
        let layers = Params::from_legacy(&fire);
        assert_eq!(layers.len(), 2);
        assert!(layers.iter().all(|l| l.sprite == sprite::FIRE && l.light_emission >= 0.4 && l.speed[0] > 0.0));
        let smoke = Legacy { kind: LegacyKind::Smoke, color: [128, 128, 128], size: 2.0, heat: 1.0, opacity: 0.5, ..fire };
        let s = &Params::from_legacy(&smoke)[0];
        assert_eq!(s.sprite, sprite::SMOKE);
        // Opacity 0.5: never more than half opaque.
        assert!((0..=20).all(|i| number_at(&s.transparency, i as f32 / 20.0, 0.0, 0.0) >= 0.5 - 1e-4));
        let scene = scene_with(vec![Record::Legacy(fire), Record::Legacy(Legacy { id: 2, kind: LegacyKind::Sparkles, ..fire })]);
        let mut fx = Effects::new();
        run(&mut fx, &scene, 0.0, 1000.0, Quality::High);
        assert!(fx.alive() > 30);
        assert!(fx.particles.iter().any(|p| p.params[0] == sprite::SPARKLE));
        assert!(fx.particles.iter().any(|p| p.params[0] == sprite::FIRE));
    }

    fn beam(id: u32, curve: f32, segments: u16) -> Beam {
        Beam {
            id,
            a0: Anchor { part: 7, offset: Pose::IDENTITY, size: [1.0; 3] },
            a1: Anchor { part: 0, offset: Pose { position: [10.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }, size: [0.0; 3] },
            flags: effect_flags::ENABLED,
            width: [2.0, 1.0],
            curve: [curve, curve],
            segments,
            light_emission: 1.0,
            light_influence: 0.0,
            brightness: 1.0,
            texture_speed: 0.0,
            texture_length: 1.0,
            z_offset: 0.0,
            texture: 0,
            color: vec![],
            transparency: vec![n(0.0, 0.25, 0.0)],
        }
    }

    #[test]
    fn beams_are_ribbons_between_their_attachments_with_their_widths() {
        let scene = scene_with(vec![Record::Beam(beam(1, 0.0, 10))]);
        let mut fx = Effects::new();
        fx.frame(&scene, &at_origin, 0.0, Vec3::new(5.0, 20.0, 0.0), Quality::High);
        // Straight and one colour: one segment, two triangles.
        assert_eq!(fx.ribbons.len(), 6);
        assert_eq!(fx.stats.beams, 1);
        let xs: Vec<f32> = fx.ribbons.iter().map(|v| v.position[0]).collect();
        assert!(xs.iter().all(|x| (*x - 0.0).abs() < 1e-4 || (*x - 10.0).abs() < 1e-4));
        // Flat across the attachments' Z axes: width 2 at the start, 1 at the end.
        let at = |x: f32| fx.ribbons.iter().filter(|v| (v.position[0] - x).abs() < 1e-3).map(|v| v.position[2]).fold((f32::MAX, f32::MIN), |(lo, hi), z| (lo.min(z), hi.max(z)));
        assert!(((at(0.0).1 - at(0.0).0) - 2.0).abs() < 1e-4);
        assert!(((at(10.0).1 - at(10.0).0) - 1.0).abs() < 1e-4);
        assert_eq!(fx.ribbons[0].color[3], 191, "Transparency 0.25");
        // Curved: Segments rows, capped by the tier.
        let scene = scene_with(vec![Record::Beam(beam(1, 3.0, 40))]);
        fx.frame(&scene, &at_origin, 16.0, Vec3::new(5.0, 20.0, 0.0), Quality::High);
        assert_eq!(fx.ribbons.len(), 40 * 6);
        fx.frame(&scene, &at_origin, 32.0, Vec3::new(5.0, 20.0, 0.0), Quality::Low);
        assert_eq!(fx.ribbons.len(), Budget::of(Quality::Low).beam_segments as usize * 6);
        // A disabled beam draws nothing.
        let scene = scene_with(vec![Record::Beam(Beam { flags: 0, ..beam(1, 0.0, 10) })]);
        fx.frame(&scene, &at_origin, 48.0, Vec3::ZERO, Quality::High);
        assert!(fx.ribbons.is_empty());
    }

    #[test]
    fn trails_follow_their_part_and_fade_over_their_lifetime() {
        let trail = Trail {
            id: 1,
            a0: Anchor { part: 7, offset: Pose::IDENTITY, size: [1.0; 3] },
            a1: Anchor { part: 7, offset: Pose { position: [0.0, 2.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }, size: [1.0; 3] },
            flags: effect_flags::ENABLED,
            lifetime: 1.0,
            min_length: 0.1,
            max_length: 0.0,
            light_emission: 0.0,
            light_influence: 1.0,
            brightness: 1.0,
            texture_length: 1.0,
            texture: 0,
            color: vec![],
            transparency: vec![n(0.0, 0.0, 0.0), n(1.0, 1.0, 0.0)],
            width_scale: vec![],
        };
        let scene = scene_with(vec![Record::Trail(trail)]);
        let mut fx = Effects::new();
        let x = std::cell::Cell::new(0.0f32);
        let pose = |_: u32| Some(Pose { position: [x.get(), 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] });
        let mut t = 0.0;
        // Moving 10 studs a second for half a second.
        while t <= 500.0 {
            x.set(t as f32 / 100.0);
            fx.frame(&scene, &pose, t, Vec3::new(0.0, 1.0, 30.0), Quality::High);
            t += 16.0;
        }
        assert_eq!(fx.stats.trails, 1);
        let xs: Vec<f32> = fx.ribbons.iter().map(|v| v.position[0]).collect();
        let (lo, hi) = xs.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(lo < 0.5 && hi > 4.5, "{lo}..{hi}");
        // The newest end is opaque, the oldest faded.
        let newest = fx.ribbons.iter().max_by(|a, b| a.position[0].total_cmp(&b.position[0])).unwrap();
        let oldest = fx.ribbons.iter().min_by(|a, b| a.position[0].total_cmp(&b.position[0])).unwrap();
        assert!(newest.color[3] > 240 && oldest.color[3] < newest.color[3]);
        // It stops; after its lifetime it is gone.
        while t <= 2000.0 {
            fx.frame(&scene, &pose, t, Vec3::new(0.0, 1.0, 30.0), Quality::High);
            t += 16.0;
        }
        assert!(fx.ribbons.is_empty());
    }

    #[test]
    fn effects_leave_with_the_scene() {
        let mut scene = scene_with(vec![Record::Emitter(emitter(1, 7, 20.0)), Record::Beam(beam(2, 0.0, 4))]);
        let mut fx = Effects::new();
        run(&mut fx, &scene, 0.0, 200.0, Quality::High);
        assert_eq!(fx.len(), 2);
        scene.apply(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::EffectDel { id: 1 }] });
        run(&mut fx, &scene, 216.0, 240.0, Quality::High);
        assert_eq!((fx.len(), fx.alive()), (1, 0));
        assert!(fx.particles.is_empty() && !fx.ribbons.is_empty());
    }
}
