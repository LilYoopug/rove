//! Synthetic scenes for the demo's fixtures and the golden-image tests: every
//! shape, many materials, transparency, Neon, meshes (one that fails), and
//! blocky characters walking about. No real players: the names are made up.
//!
//! `showcase()`, `sunset()`, `night()`, `effects()`, `guis()`, `city(parts)`
//! and `valley()` (smooth terrain and water) return recordings in the same
//! format the session worker's recorder writes (`recording.rs`).

use crate::recording::{Event, Meta, Recording};
use glam::{Mat3, Quat, Vec3};
use rove_scene_format::{
    self as fmt, mesh, part_flags, Atmosphere, Light, LightKind, Lighting, Look, MeshKind, MeshRef, Pose, Record, Shape, Sky, Writer, FLAG_MORE, FLAG_RESET,
};
use std::f32::consts::{PI, TAU};

/// A deterministic random sequence (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

#[derive(Clone, Copy, Debug)]
struct Cf {
    p: Vec3,
    r: Quat,
}

impl Cf {
    fn at(p: Vec3) -> Cf {
        Cf { p, r: Quat::IDENTITY }
    }
    fn new(p: Vec3, r: Quat) -> Cf {
        Cf { p, r }
    }
    fn then(self, o: Cf) -> Cf {
        Cf { p: self.p + self.r * o.p, r: (self.r * o.r).normalize() }
    }
    fn pose(self) -> Pose {
        Pose { position: self.p.to_array(), rotation: fmt::quat::normalize(self.r.to_array()) }
    }
}

/// A camera's rotation looking along `look` (its -Z), Y up.
fn looking(look: Vec3) -> Quat {
    let back = -look.normalize();
    let right = Vec3::Y.cross(back).normalize_or(Vec3::X);
    let up = back.cross(right);
    Quat::from_mat3(&Mat3::from_cols(right, up, back)).normalize()
}

#[derive(Clone, Copy)]
enum Motion {
    Still(Cf),
    /// Up and down around `base` (an elevator).
    Bob { base: Cf, height: f32, period: f32 },
    /// Turning about Y.
    Spin { base: Cf, rate: f32 },
    /// Back and forth between `a` and `b` (a car).
    Slide { a: Vec3, b: Vec3, period: f32, phase: f32 },
    /// One limb of a character.
    Limb { ch: usize, limb: usize },
    /// Fixed to a character's limb (an accessory on the head).
    Attached { ch: usize, limb: usize, offset: Cf },
}

struct Part {
    id: u32,
    look: Look,
    name: String,
    group: u32,
    mesh: Option<MeshRef>,
    motion: Motion,
}

#[derive(Clone, Copy)]
enum Path {
    Circle { centre: Vec3, radius: f32, speed: f32, phase: f32 },
    Line { a: Vec3, b: Vec3, speed: f32 },
    Idle { at: Vec3, facing: f32, jump: bool },
}

struct Character {
    id: u32,
    name: String,
    display: String,
    local: bool,
    team: [u8; 3],
    path: Path,
    parts: [u32; 7],
}

// Limbs: root, torso, head, left arm, right arm, left leg, right leg.
const LIMBS: [(&str, [f32; 3]); 7] = [
    ("HumanoidRootPart", [2.0, 2.0, 1.0]),
    ("Torso", [2.0, 2.0, 1.0]),
    ("Head", [2.0, 1.0, 1.0]),
    ("Left Arm", [1.0, 2.0, 1.0]),
    ("Right Arm", [1.0, 2.0, 1.0]),
    ("Left Leg", [1.0, 2.0, 1.0]),
    ("Right Leg", [1.0, 2.0, 1.0]),
];

impl Character {
    /// The root's CFrame at `t` seconds and whether it is walking.
    fn root(&self, t: f32) -> (Cf, bool) {
        match self.path {
            Path::Circle { centre, radius, speed, phase } => {
                let a = phase + t * speed / radius;
                let p = centre + Vec3::new(a.cos() * radius, 3.0, a.sin() * radius);
                // Walking counter-clockwise seen from above: facing along the tangent.
                let tangent = Vec3::new(-a.sin(), 0.0, a.cos()) * speed.signum();
                (Cf::new(p, looking(tangent)), true)
            }
            Path::Line { a, b, speed } => {
                let len = (b - a).length().max(0.01);
                let s = (t * speed) % (2.0 * len);
                let (u, dir) = if s < len { (s / len, b - a) } else { (2.0 - s / len, a - b) };
                (Cf::new(a.lerp(b, u) + Vec3::Y * 3.0, looking(dir)), true)
            }
            Path::Idle { at, facing, jump } => {
                let hop = if jump { ((t * 2.2).sin().max(0.0)).powf(0.7) * 4.0 } else { 0.0 };
                (Cf::new(at + Vec3::Y * (3.0 + hop), Quat::from_rotation_y(facing)), false)
            }
        }
    }

    fn limb(&self, t: f32, limb: usize) -> Cf {
        let (root, walking) = self.root(t);
        let swing = if walking { (t * TAU * 1.5).sin() * 0.7 } else { (t * 1.3).sin() * 0.06 };
        let at = |pivot: [f32; 3], angle: f32| root.then(Cf::new(Vec3::from(pivot), Quat::from_rotation_x(angle))).then(Cf::at(Vec3::new(0.0, -0.5, 0.0)));
        match limb {
            0 | 1 => root,
            2 => root.then(Cf::at(Vec3::new(0.0, 1.5, 0.0))),
            3 => at([-1.5, 0.5, 0.0], swing),
            4 => at([1.5, 0.5, 0.0], -swing),
            5 => root.then(Cf::new(Vec3::new(-0.5, -1.0, 0.0), Quat::from_rotation_x(-swing))).then(Cf::at(Vec3::new(0.0, -1.0, 0.0))),
            _ => root.then(Cf::new(Vec3::new(0.5, -1.0, 0.0), Quat::from_rotation_x(swing))).then(Cf::at(Vec3::new(0.0, -1.0, 0.0))),
        }
    }
}

/// An image's width, height and RGBA pixels.
type Pixels = (u32, u32, Vec<u8>);

/// A scene being built.
struct Synth {
    parts: Vec<Part>,
    chars: Vec<Character>,
    meshes: Vec<(u64, f64, Option<mesh::Mesh>)>,
    lighting: Lighting,
    sky: Sky,
    atmosphere: Atmosphere,
    lights: Vec<(u32, Light)>,
    next: u32,
    focus: Vec3,
    /// Terrain records (look and blocks), sent after the lighting.
    terrain: Vec<Record>,
    /// Effect records (caps `effects`), sent after the parts.
    effects: Vec<Record>,
    guis: Vec<fmt::Gui>,
    /// What the characters wear, and the images (id, when, width, height, RGBA; None = fails).
    looks: Vec<fmt::CharLook>,
    images: Vec<(u64, f64, Option<Pixels>)>,
}

fn look(shape: Shape, size: [f32; 3], color: [u8; 3], material: u16) -> Look {
    Look { shape, flags: part_flags::CAST_SHADOW | part_flags::ANCHORED, size, color, transparency: 0, reflectance: 0, material }
}

impl Synth {
    fn new(clock: f32) -> Synth {
        let a = (clock / 24.0) * TAU - PI / 2.0;
        let sun = Vec3::new(-a.cos() * 0.82, a.sin(), 0.42).normalize();
        Synth {
            parts: vec![],
            chars: vec![],
            meshes: vec![],
            lighting: Lighting { clock_time: clock, sun_direction: sun.to_array(), ..Lighting::default() },
            sky: Sky { present: true, sun_angular_size: 21.0, moon_angular_size: 11.0, star_count: 3000, celestial_bodies_shown: true, ..Sky::default() },
            atmosphere: Atmosphere::default(),
            lights: vec![],
            next: 1,
            focus: Vec3::ZERO,
            terrain: Vec::new(),
            effects: vec![],
            guis: vec![],
            looks: vec![],
            images: vec![],
        }
    }

    fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn add(&mut self, name: &str, look: Look, motion: Motion) -> u32 {
        let id = self.id();
        self.parts.push(Part { id, look, name: name.to_string(), group: 0, mesh: None, motion });
        id
    }

    fn still(&mut self, name: &str, look: Look, at: Vec3) -> u32 {
        self.add(name, look, Motion::Still(Cf::at(at)))
    }

    fn with_mesh(&mut self, id: u32, mesh: MeshRef) {
        if let Some(p) = self.parts.iter_mut().find(|p| p.id == id) {
            p.mesh = Some(mesh);
            if mesh.kind == MeshKind::MeshPart {
                p.look.shape = Shape::Mesh;
            }
        }
    }

    /// A MeshPart's `scale` is Size / MeshSize, as the worker sends it (0 when the
    /// mesh isn't known, like a mesh the worker couldn't decode).
    fn mesh_part_scales(&mut self) {
        for p in &mut self.parts {
            let Some(m) = p.mesh.as_mut() else { continue };
            if m.kind != MeshKind::MeshPart {
                continue;
            }
            m.scale = match self.meshes.iter().find(|(id, _, _)| *id == m.mesh).and_then(|(_, _, mesh)| mesh.as_ref()) {
                Some(mesh) => {
                    let (lo, hi) = mesh.bounds();
                    let mut s = [0.0f32; 3];
                    for k in 0..3 {
                        s[k] = if hi[k] - lo[k] > 1e-5 { p.look.size[k] / (hi[k] - lo[k]) } else { 0.0 };
                    }
                    s
                }
                None => [0.0; 3],
            };
        }
    }

    fn character(&mut self, name: &str, display: &str, local: bool, team: [u8; 3], path: Path, colors: [[u8; 3]; 3]) -> usize {
        let index = self.chars.len();
        let id = index as u32 + 1;
        let mut parts = [0u32; 7];
        for (limb, (limb_name, size)) in LIMBS.iter().enumerate() {
            let color = match limb {
                1 => colors[1],
                5 | 6 => colors[2],
                _ => colors[0],
            };
            let mut flags = part_flags::CAST_SHADOW | part_flags::CHARACTER;
            if local {
                flags |= part_flags::LOCAL_CHARACTER;
            }
            let look = Look { shape: Shape::Block, flags, size: *size, color, transparency: if limb == 0 { 255 } else { 0 }, reflectance: 0, material: 256 };
            let pid = self.id();
            self.parts.push(Part { id: pid, look, name: limb_name.to_string(), group: id, mesh: None, motion: Motion::Limb { ch: index, limb } });
            parts[limb] = pid;
            if limb == 2 {
                self.parts.last_mut().unwrap().mesh = Some(MeshRef { kind: MeshKind::SpecialMesh, mesh_type: 0, mesh: 0, texture: 0, scale: [1.25; 3], offset: [0.0; 3], vertex_color: [1.0; 3] });
            }
        }
        self.chars.push(Character { id, name: name.to_string(), display: display.to_string(), local, team, path, parts });
        index
    }

    fn pose_at(&self, part: &Part, t: f32) -> Pose {
        match part.motion {
            Motion::Still(cf) => cf.pose(),
            Motion::Bob { base, height, period } => Cf::new(base.p + Vec3::Y * (((t / period) * TAU).sin() * 0.5 + 0.5) * height, base.r).pose(),
            Motion::Spin { base, rate } => Cf::new(base.p, base.r * Quat::from_rotation_y(t * rate)).pose(),
            Motion::Slide { a, b, period, phase } => {
                let u = ((t / period + phase) % 1.0) * 2.0;
                let u = if u > 1.0 { 2.0 - u } else { u };
                let dir = if (t / period + phase) % 1.0 < 0.5 { b - a } else { a - b };
                Cf::new(a.lerp(b, u), looking(dir)).pose()
            }
            Motion::Limb { ch, limb } => self.chars[ch].limb(t, limb).pose(),
            Motion::Attached { ch, limb, offset } => self.chars[ch].limb(t, limb).then(offset).pose(),
        }
    }

    fn moving(part: &Part) -> bool {
        !matches!(part.motion, Motion::Still(_))
    }

    fn character_record(&self, c: &Character, t: f32) -> Record {
        let health = if c.name == "Builder_3" { 60.0 + 40.0 * ((t * 0.4).sin() * 0.5 + 0.5) } else { 100.0 };
        Record::Character { id: c.id, local: c.local, root: c.parts[0], head: c.parts[2], health: health.round(), max_health: 100.0, team_color: c.team, name: c.name.clone(), display_name: c.display.clone() }
    }

    fn camera_record(&self, t: f32) -> Option<Record> {
        let c = self.chars.iter().find(|c| c.local)?;
        let (root, _) = c.root(t);
        let behind = root.r * Vec3::new(0.0, 0.0, 1.0);
        let eye = root.p + behind * 13.0 + Vec3::Y * 5.0;
        let target = root.p + Vec3::Y * 1.5;
        Some(Record::Camera { pose: Cf::new(eye, looking(target - eye)).pose(), fov: 70.0 })
    }

    /// Records `seconds` of the scene at `hz` pulls a second.
    fn record(mut self, seconds: f32, hz: f32, budget: usize) -> Recording {
        self.mesh_part_scales();
        let generation = 1;
        let mut cursor = 1u64;
        let mut events = Vec::new();
        // The first snapshot: lighting, characters and their parts first, then the rest by distance.
        let focus = self.chars.iter().find(|c| c.local).map(|c| c.root(0.0).0.p).unwrap_or(self.focus);
        self.focus = focus;
        let mut snapshot: Vec<Record> = vec![
            Record::Lighting(self.lighting),
            Record::Sky(self.sky),
            Record::Atmosphere(self.atmosphere),
            Record::Focus { position: focus.to_array(), radius: 384.0 },
        ];
        snapshot.extend(self.terrain.iter().cloned());
        let mut order: Vec<usize> = (0..self.parts.len()).collect();
        order.sort_by(|&a, &b| {
            let (pa, pb) = (&self.parts[a], &self.parts[b]);
            let da = if pa.group != 0 { -1.0 } else { (Vec3::from(self.pose_at(pa, 0.0).position) - focus).length() };
            let db = if pb.group != 0 { -1.0 } else { (Vec3::from(self.pose_at(pb, 0.0).position) - focus).length() };
            da.total_cmp(&db).then(pa.id.cmp(&pb.id))
        });
        for c in &self.chars {
            snapshot.push(self.character_record(c, 0.0));
        }
        for l in &self.looks {
            snapshot.push(Record::CharLook(*l));
        }
        for i in order {
            let p = &self.parts[i];
            snapshot.push(Record::PartNew { id: p.id, look: p.look, pose: self.pose_at(p, 0.0), group: p.group, name: p.name.clone(), instance: format!("synth:{}", p.id) });
            if let Some(m) = p.mesh {
                snapshot.push(Record::PartMesh { id: p.id, mesh: m });
            }
        }
        for (id, light) in &self.lights {
            snapshot.push(Record::Light { id: *id, light: *light });
        }
        snapshot.extend(self.effects.iter().cloned());
        if let Some(cam) = self.camera_record(0.0) {
            snapshot.push(cam);
        }
        for g in &self.guis {
            snapshot.push(Record::Gui(Box::new(g.clone())));
        }
        let mut t_ms = 0.0f64;
        let mut first = true;
        let mut rest = snapshot.as_slice();
        while !rest.is_empty() {
            let mut w = Writer::new(if first { FLAG_RESET } else { 0 }, generation, cursor, budget);
            let mut n = 0;
            while n < rest.len() && w.push(&rest[n]) {
                n += 1;
            }
            if n == 0 {
                // A record bigger than the budget gets a frame of its own.
                w = Writer::new(if first { FLAG_RESET } else { 0 }, generation, cursor, usize::MAX);
                w.push(&rest[0]);
                n = 1;
            }
            rest = &rest[n..];
            let more = !rest.is_empty();
            if more {
                w.set_flags(if first { FLAG_RESET | FLAG_MORE } else { FLAG_MORE });
            }
            events.push(Event::Frame { t: t_ms, bytes: w.finish(), more });
            cursor += 1;
            t_ms += 6.0;
            first = false;
        }
        for (id, at, mesh) in &self.meshes {
            match mesh {
                Some(m) => events.push(Event::Mesh { t: *at, id: *id, bytes: mesh::encode(m).expect("synthetic meshes are valid") }),
                None => events.push(Event::MeshFailed { t: *at, id: *id, error: "That mesh could not be decoded".into() }),
            }
        }
        for (id, at, image) in &self.images {
            match image {
                Some((width, height, rgba)) => events.push(Event::ImageRgba { t: *at, id: *id, width: *width, height: *height, rgba: rgba.clone() }),
                None => events.push(Event::ImageFailed { t: *at, id: *id, error: "Roblox didn't deliver this image (HTTP 403)".into() }),
            }
        }
        let steps = (seconds * hz) as u32;
        let dt = 1000.0 / hz as f64;
        for k in 1..=steps {
            let t = k as f64 * dt;
            let ts = t as f32 / 1000.0;
            let mut records: Vec<Record> = self.parts.iter().filter(|p| Self::moving(p)).map(|p| Record::PartPose { id: p.id, pose: self.pose_at(p, ts) }).collect();
            if let Some(cam) = self.camera_record(ts) {
                records.push(cam);
            }
            if k % 10 == 0 {
                for c in &self.chars {
                    records.push(self.character_record(c, ts));
                }
            }
            events.push(Event::Frame { t, bytes: fmt::encode(&fmt::Frame { flags: 0, generation, cursor, records }), more: false });
            cursor += 1;
        }
        events.sort_by(|a, b| a.t().total_cmp(&b.t()));
        let end = events.last().map(Event::t).unwrap_or(0.0);
        events.push(Event::End { t: end });
        Recording { meta: Meta { place_id: 0, seconds: seconds as f64, radius: 384.0, lightweight: false }, events }
    }
}

/// A torus (ring), R = 1, r = 0.35, with normals.
pub fn torus_mesh() -> mesh::Mesh {
    let (big, small, segs, sides) = (1.0f32, 0.35f32, 40u32, 18u32);
    let mut m = mesh::Mesh::default();
    for i in 0..=segs {
        let a = i as f32 / segs as f32 * TAU;
        for j in 0..=sides {
            let b = j as f32 / sides as f32 * TAU;
            let n = Vec3::new(a.cos() * b.cos(), b.sin(), a.sin() * b.cos());
            let p = Vec3::new(a.cos() * big, 0.0, a.sin() * big) + n * small;
            m.positions.push(p.to_array());
            m.normals.push(n.to_array());
            m.uvs.push([i as f32 / segs as f32, j as f32 / sides as f32]);
        }
    }
    let row = sides + 1;
    for i in 0..segs {
        for j in 0..sides {
            let a = i * row + j;
            let b = a + row;
            m.indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    m
}

/// A lumpy rock without normals (the viewer makes them).
pub fn rock_mesh() -> mesh::Mesh {
    let (segs, rings) = (20u32, 12u32);
    let mut rng = Rng(0x5eed_1234_abcd);
    let mut m = mesh::Mesh::default();
    let bumps: Vec<f32> = (0..((segs + 1) * (rings + 1))).map(|_| rng.range(0.82, 1.12)).collect();
    for r in 0..=rings {
        let phi = r as f32 / rings as f32 * PI;
        for s in 0..=segs {
            let theta = s as f32 / segs as f32 * TAU;
            // Seams (s == segs, poles) reuse the same bump so the rock stays closed.
            let key = if r == 0 || r == rings { r * (segs + 1) } else { r * (segs + 1) + s % segs };
            let k = bumps[key as usize];
            m.positions.push([phi.sin() * theta.cos() * k * 1.3, phi.cos() * k * 0.8, phi.sin() * theta.sin() * k]);
        }
    }
    let row = segs + 1;
    for r in 0..rings {
        for s in 0..segs {
            let a = r * row + s;
            let b = a + row;
            m.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    m
}

/// A spire: a cone on a short drum, with normals.
pub fn spire_mesh() -> mesh::Mesh {
    let segs = 24u32;
    let mut m = mesh::Mesh::default();
    let push = |m: &mut mesh::Mesh, p: Vec3, n: Vec3| {
        m.positions.push(p.to_array());
        m.normals.push(n.normalize().to_array());
        (m.positions.len() - 1) as u32
    };
    for i in 0..segs {
        let (a0, a1) = (i as f32 / segs as f32 * TAU, (i + 1) as f32 / segs as f32 * TAU);
        let (c0, s0, c1, s1) = (a0.cos(), a0.sin(), a1.cos(), a1.sin());
        // Drum side.
        let v0 = push(&mut m, Vec3::new(c0, 0.0, s0), Vec3::new(c0, 0.0, s0));
        let v1 = push(&mut m, Vec3::new(c1, 0.0, s1), Vec3::new(c1, 0.0, s1));
        let v2 = push(&mut m, Vec3::new(c1, 0.6, s1), Vec3::new(c1, 0.0, s1));
        let v3 = push(&mut m, Vec3::new(c0, 0.6, s0), Vec3::new(c0, 0.0, s0));
        m.indices.extend([v0, v2, v1, v0, v3, v2]);
        // Cone.
        let slope = |c: f32, s: f32| Vec3::new(c * 4.0, 1.0, s * 4.0);
        let w0 = push(&mut m, Vec3::new(c0, 0.6, s0), slope(c0, s0));
        let w1 = push(&mut m, Vec3::new(c1, 0.6, s1), slope(c1, s1));
        let tip = push(&mut m, Vec3::new(0.0, 4.6, 0.0), slope((c0 + c1) * 0.5, (s0 + s1) * 0.5));
        m.indices.extend([w0, tip, w1]);
        // Base.
        let b0 = push(&mut m, Vec3::new(c0, 0.0, s0), Vec3::NEG_Y);
        let b1 = push(&mut m, Vec3::new(c1, 0.0, s1), Vec3::NEG_Y);
        let bc = push(&mut m, Vec3::ZERO, Vec3::NEG_Y);
        m.indices.extend([bc, b0, b1]);
    }
    m
}

fn mesh_part(kind: MeshKind, id: u64) -> MeshRef {
    MeshRef { kind, mesh_type: if kind == MeshKind::SpecialMesh { 5 } else { 0 }, mesh: id, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] }
}

/// Every shape, many materials, transparency, Neon, meshes and four
/// characters walking around a plaza (20 s at 10 pulls a second).
pub fn showcase() -> Recording {
    let mut s = Synth::new(14.5);
    s.still("Baseplate", look(Shape::Block, [512.0, 1.0, 512.0], [99, 95, 98], 256), Vec3::new(0.0, -0.5, 0.0));

    // A row of shapes.
    let shapes: [(&str, Shape, [f32; 3], [u8; 3]); 7] = [
        ("Block", Shape::Block, [4.0, 4.0, 4.0], [196, 40, 28]),
        ("Ball", Shape::Ball, [4.0, 4.0, 4.0], [13, 105, 172]),
        ("Cylinder", Shape::Cylinder, [6.0, 4.0, 4.0], [75, 151, 75]),
        ("Wedge", Shape::Wedge, [4.0, 4.0, 6.0], [245, 205, 48]),
        ("CornerWedge", Shape::CornerWedge, [4.0, 4.0, 4.0], [218, 133, 65]),
        ("Truss", Shape::Truss, [2.0, 12.0, 2.0], [163, 162, 165]),
        ("Union", Shape::Union, [5.0, 3.0, 3.0], [107, 50, 124]),
    ];
    for (i, (name, shape, size, color)) in shapes.iter().enumerate() {
        let x = -27.0 + i as f32 * 9.0;
        s.still(name, look(*shape, *size, *color, 256), Vec3::new(x, size[1] * 0.5, -22.0));
    }

    // A row of materials (each a 4-stud block).
    let materials: [(u16, [u8; 3]); 22] = [
        (256, [163, 162, 165]),
        (272, [196, 40, 28]),
        (288, [4, 175, 236]),
        (512, [160, 95, 53]),
        (528, [124, 92, 70]),
        (784, [242, 243, 243]),
        (800, [99, 95, 98]),
        (816, [163, 162, 165]),
        (832, [130, 128, 130]),
        (848, [138, 86, 62]),
        (880, [120, 118, 112]),
        (1280, [75, 151, 75]),
        (1296, [226, 220, 188]),
        (1312, [180, 50, 60]),
        (1088, [163, 162, 165]),
        (1056, [150, 150, 155]),
        (1040, [110, 120, 128]),
        (1072, [200, 200, 205]),
        (1536, [175, 221, 255]),
        (1568, [120, 160, 200]),
        (1584, [80, 200, 255]),
        (804, [70, 60, 58]),
    ];
    for (i, (material, color)) in materials.iter().enumerate() {
        let x = -42.0 + i as f32 * 4.0;
        let mut lk = look(Shape::Block, [3.5, 3.5, 3.5], *color, *material);
        if *material == 1568 {
            lk.transparency = 90;
        }
        s.still(crate::materials::material(*material).name, lk, Vec3::new(x, 1.75, -34.0));
    }

    // Transparency and reflectance.
    for (i, tr) in [0u8, 64, 128, 191].iter().enumerate() {
        let mut lk = look(Shape::Block, [1.0, 7.0, 6.0], [255, 255, 255], 1568);
        lk.transparency = *tr;
        s.still("Pane", lk, Vec3::new(22.0 + i as f32 * 3.0, 3.5, -6.0));
        let mut cube = look(Shape::Block, [3.0, 3.0, 3.0], [255, 89, 89], 256);
        cube.transparency = *tr;
        s.still("Ghost", cube, Vec3::new(22.0 + i as f32 * 4.0, 1.5, 4.0));
    }
    let mut mirror = look(Shape::Ball, [5.0, 5.0, 5.0], [220, 220, 225], 1088);
    mirror.reflectance = 170;
    s.still("Mirror ball", mirror, Vec3::new(36.0, 2.5, 4.0));

    // Neon bars and an arch.
    for (i, c) in [[255, 0, 191], [0, 255, 255], [255, 176, 0]].iter().enumerate() {
        s.still("Neon", look(Shape::Block, [0.6, 9.0, 0.6], *c, 288), Vec3::new(-36.0 + i as f32 * 3.0, 4.5, 6.0));
    }
    s.still("Arch left", look(Shape::Block, [2.0, 10.0, 2.0], [242, 243, 243], 784), Vec3::new(-8.0, 5.0, 30.0));
    s.still("Arch right", look(Shape::Block, [2.0, 10.0, 2.0], [242, 243, 243], 784), Vec3::new(8.0, 5.0, 30.0));
    s.still("Arch top", look(Shape::Block, [18.0, 2.0, 2.0], [242, 243, 243], 784), Vec3::new(0.0, 11.0, 30.0));
    let wedge_roof = s.add("Roof", look(Shape::Wedge, [18.0, 3.0, 4.0], [138, 86, 62], 848), Motion::Still(Cf::new(Vec3::new(0.0, 13.5, 28.0), Quat::IDENTITY)));
    let _ = wedge_roof;

    // Moving things.
    s.add("Elevator", look(Shape::Block, [8.0, 1.0, 8.0], [91, 93, 105], 1056), Motion::Bob { base: Cf::at(Vec3::new(-30.0, 0.5, 20.0)), height: 10.0, period: 6.0 });
    s.add("Spinner", look(Shape::Block, [14.0, 1.0, 1.0], [255, 0, 0], 288), Motion::Spin { base: Cf::at(Vec3::new(30.0, 6.0, 22.0)), rate: 1.4 });

    // Meshes: a ring, a rock and a spire arrive over the first seconds; one fails.
    let ring = s.add("Ring", look(Shape::Mesh, [6.0, 1.4, 6.0], [255, 176, 0], 1088), Motion::Spin { base: Cf::new(Vec3::new(-14.0, 6.0, 12.0), Quat::from_rotation_x(PI / 2.0)), rate: 0.9 });
    s.with_mesh(ring, mesh_part(MeshKind::MeshPart, 1001));
    let rock = s.still("Rock", look(Shape::Mesh, [7.0, 4.0, 5.5], [110, 105, 95], 896), Vec3::new(14.0, 2.0, 14.0));
    s.with_mesh(rock, mesh_part(MeshKind::MeshPart, 1002));
    let spire = s.still("Spire", look(Shape::Block, [2.0, 2.0, 2.0], [242, 243, 243], 272), Vec3::new(-20.0, 0.0, -8.0));
    s.with_mesh(spire, MeshRef { scale: [2.0, 2.0, 2.0], ..mesh_part(MeshKind::SpecialMesh, 1003) });
    let broken = s.still("Broken mesh", look(Shape::Mesh, [3.0, 3.0, 3.0], [255, 102, 204], 256), Vec3::new(20.0, 1.5, -12.0));
    s.with_mesh(broken, mesh_part(MeshKind::MeshPart, 1004));
    s.meshes.push((1001, 1500.0, Some(torus_mesh())));
    s.meshes.push((1002, 2000.0, Some(rock_mesh())));
    s.meshes.push((1003, 2500.0, Some(spire_mesh())));
    s.meshes.push((1004, 1800.0, None));

    // Characters.
    let classic = [[245, 205, 48], [13, 105, 172], [75, 151, 75]];
    s.character("Player1", "Player One", true, [13, 105, 172], Path::Circle { centre: Vec3::new(0.0, 0.0, 6.0), radius: 14.0, speed: 12.0, phase: 0.0 }, classic);
    s.character("Guest_2", "Guest", false, [196, 40, 28], Path::Line { a: Vec3::new(-24.0, 0.0, -10.0), b: Vec3::new(24.0, 0.0, -10.0), speed: 14.0 }, [[204, 142, 105], [196, 40, 28], [40, 40, 40]]);
    s.character("Builder_3", "Builder", false, [245, 205, 48], Path::Idle { at: Vec3::new(-6.0, 0.0, -14.0), facing: 0.6, jump: true }, [[245, 205, 48], [218, 133, 65], [99, 95, 98]]);
    s.character("Noob_4", "Noob", false, [75, 151, 75], Path::Circle { centre: Vec3::new(10.0, 0.0, 18.0), radius: 6.0, speed: -8.0, phase: 1.0 }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    s.record(20.0, 10.0, 6 * 1024)
}

/// Dusk with an Atmosphere: a short street of buildings, Neon signs, one walker.
pub fn sunset() -> Recording {
    let mut s = Synth::new(17.5);
    s.atmosphere = Atmosphere { present: true, density: 0.32, offset: 0.1, color: [0.78, 0.66, 0.55], decay: [0.42, 0.3, 0.2], glare: 0.4, haze: 1.6 };
    s.lighting.brightness = 2.4;
    s.lighting.outdoor_ambient = [0.45, 0.42, 0.45];
    s.still("Road", look(Shape::Block, [400.0, 1.0, 400.0], [60, 60, 66], 1376), Vec3::new(0.0, -0.5, 0.0));
    let mut rng = Rng(0xdec0_ded5);
    let wall = [[163, 162, 165], [138, 86, 62], [226, 220, 188], [99, 95, 98], [160, 95, 53]];
    for side in [-1.0f32, 1.0] {
        for k in 0..8 {
            let h = rng.range(10.0, 34.0);
            let w = rng.range(10.0, 14.0);
            let c = wall[(rng.next() % wall.len() as u64) as usize];
            let mat = [816u16, 848, 912, 800, 528][(rng.next() % 5) as usize];
            let z = -70.0 + k as f32 * 18.0;
            s.still("Building", look(Shape::Block, [w, h, 14.0], c, mat), Vec3::new(side * 22.0, h * 0.5, z));
            if k % 2 == 0 {
                let neon = [[255, 0, 191], [0, 255, 255], [255, 176, 0]][(k / 2 % 3) as usize];
                s.still("Sign", look(Shape::Block, [0.4, 1.6, 6.0], neon, 288), Vec3::new(side * (22.0 - w * 0.5 - 0.3), h.min(14.0) - 3.0, z));
            }
        }
        for k in 0..10 {
            let z = -80.0 + k as f32 * 18.0;
            // A part cylinder lies along X: stand it up.
            s.add("Lamp post", look(Shape::Cylinder, [8.0, 0.5, 0.5], [40, 40, 40], 1088), Motion::Still(Cf::new(Vec3::new(side * 12.0, 4.0, z), Quat::from_rotation_z(PI / 2.0))));
            s.still("Lamp", look(Shape::Ball, [1.2, 1.2, 1.2], [255, 220, 160], 288), Vec3::new(side * 12.0, 8.4, z));
        }
    }
    s.character("Player1", "Player One", true, [13, 105, 172], Path::Line { a: Vec3::new(-3.0, 0.0, -50.0), b: Vec3::new(3.0, 0.0, 60.0), speed: 14.0 }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    s.record(8.0, 10.0, 8 * 1024)
}

/// A light in part `part` (0: in the world at `at`), its own id.
fn lamp(kind: LightKind, part: u32, at: Vec3, rotation: Quat, color: [u8; 3], brightness: f32, range: f32, angle: f32, face: u8) -> Light {
    Light { kind, flags: 0, part, pose: Cf::new(at, rotation).pose(), color, brightness, range, angle, face }
}

impl Synth {
    fn light(&mut self, light: Light) {
        let id = 10_000 + self.lights.len() as u32;
        self.lights.push((id, light));
    }
}

/// Midnight on a street: lamp posts (Neon bulbs with PointLights), SpotLights
/// on the buildings, SurfaceLights under shop signs, Neon signs, and a walker
/// with a torch (a SpotLight on its torso).
pub fn night() -> Recording {
    let mut s = Synth::new(0.5);
    s.lighting.brightness = 2.0;
    s.lighting.ambient = [0.0, 0.0, 0.0];
    s.lighting.outdoor_ambient = [0.5, 0.5, 0.5];
    s.still("Road", look(Shape::Block, [400.0, 1.0, 400.0], [60, 60, 66], 1376), Vec3::new(0.0, -0.5, 0.0));
    s.still("Pavement", look(Shape::Block, [6.0, 1.2, 200.0], [150, 150, 150], 1056), Vec3::new(-13.0, -0.3, 0.0));
    s.still("Pavement", look(Shape::Block, [6.0, 1.2, 200.0], [150, 150, 150], 1056), Vec3::new(13.0, -0.3, 0.0));
    let mut rng = Rng(0x0dd_ba11);
    let wall = [[163, 162, 165], [138, 86, 62], [226, 220, 188], [99, 95, 98], [160, 95, 53]];
    let warm = [255, 214, 160];
    for side in [-1.0f32, 1.0] {
        for k in 0..8 {
            let h = rng.range(10.0, 34.0);
            let w = rng.range(10.0, 14.0);
            let c = wall[(rng.next() % wall.len() as u64) as usize];
            let mat = [816u16, 848, 912, 800, 528][(rng.next() % 5) as usize];
            let z = -70.0 + k as f32 * 18.0;
            let front = side * (22.0 - w * 0.5);
            let b = s.still("Building", look(Shape::Block, [w, h, 14.0], c, mat), Vec3::new(side * 22.0, h * 0.5, z));
            match k % 3 {
                0 => {
                    let neon = [[255, 0, 191], [0, 255, 255], [255, 176, 0]][(k / 3 % 3) as usize];
                    let sign = s.still("Sign", look(Shape::Block, [0.4, 1.6, 6.0], neon, 288), Vec3::new(front - side * 0.3, h.min(14.0) - 3.0, z));
                    // A sign lights the wall and the pavement in its colour.
                    s.light(lamp(LightKind::PointLight, sign, Vec3::ZERO, Quat::IDENTITY, neon, 1.2, 10.0, 90.0, 5));
                }
                1 => {
                    // A shop awning with a SurfaceLight on its underside.
                    let awning = s.still("Awning", look(Shape::Block, [2.4, 0.4, 8.0], [40, 40, 44], 1088), Vec3::new(front - side * 1.2, 7.0, z));
                    s.light(lamp(LightKind::SurfaceLight, awning, Vec3::ZERO, Quat::IDENTITY, warm, 2.0, 12.0, 120.0, 4));
                }
                _ => {
                    // A floodlight high on the wall, aimed down the facade.
                    s.light(lamp(LightKind::SpotLight, b, Vec3::new(-side * (w * 0.5 + 0.5), h * 0.5 - 1.0, 0.0), Quat::IDENTITY, [200, 220, 255], 4.0, 24.0, 70.0, 4));
                }
            }
        }
        for k in 0..10 {
            let z = -80.0 + k as f32 * 18.0;
            s.add("Lamp post", look(Shape::Cylinder, [8.0, 0.5, 0.5], [40, 40, 40], 1088), Motion::Still(Cf::new(Vec3::new(side * 12.0, 4.0, z), Quat::from_rotation_z(PI / 2.0))));
            let bulb = s.still("Lamp", look(Shape::Ball, [1.2, 1.2, 1.2], warm, 288), Vec3::new(side * 12.0, 8.4, z));
            s.light(lamp(LightKind::PointLight, bulb, Vec3::ZERO, Quat::IDENTITY, warm, 1.5, 18.0, 90.0, 5));
        }
    }
    // A light with no part in the stream (an invisible lamp): in the world.
    s.light(lamp(LightKind::PointLight, 0, Vec3::new(0.0, 3.0, 40.0), Quat::IDENTITY, [120, 255, 140], 2.0, 14.0, 90.0, 5));
    let walker = s.character("Player1", "Player One", true, [13, 105, 172], Path::Line { a: Vec3::new(-3.0, 0.0, -50.0), b: Vec3::new(3.0, 0.0, 60.0), speed: 10.0 }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    let torso = s.chars[walker].parts[1];
    // A torch on the chest, aimed ahead and a little down.
    s.light(lamp(LightKind::SpotLight, torso, Vec3::new(0.0, 0.3, -0.6), Quat::from_rotation_x(-0.35), [255, 244, 220], 3.0, 40.0, 50.0, 5));
    s.record(8.0, 10.0, 8 * 1024)
}

/// A city of about `parts` parts on a grid (performance tests), a few of them moving.
pub fn city(parts: usize) -> Recording {
    let mut s = Synth::new(13.0);
    s.still("Ground", look(Shape::Block, [2048.0, 1.0, 2048.0], [75, 151, 75], 1280), Vec3::new(0.0, -0.5, 0.0));
    let mut rng = Rng(0xc17e_5eed);
    let per_block = 2;
    let blocks = parts.saturating_sub(60) / per_block;
    let side = (blocks as f32).sqrt().ceil() as i32;
    let colors = [[163, 162, 165], [242, 243, 243], [138, 86, 62], [99, 95, 98], [13, 105, 172], [226, 220, 188], [160, 95, 53], [91, 93, 105]];
    let mats = [256u16, 272, 816, 848, 1088, 1568, 800, 528];
    let mut placed = 0;
    'grid: for gx in 0..side {
        for gz in 0..side {
            if placed >= blocks {
                break 'grid;
            }
            placed += 1;
            let x = (gx - side / 2) as f32 * 14.0;
            let z = (gz - side / 2) as f32 * 14.0;
            let h = rng.range(4.0, 40.0) * if (gx - side / 2).abs() < 4 && (gz - side / 2).abs() < 4 { 2.0 } else { 1.0 };
            let c = colors[(rng.next() % colors.len() as u64) as usize];
            let m = mats[(rng.next() % mats.len() as u64) as usize];
            let mut lk = look(Shape::Block, [10.0, h, 10.0], c, m);
            if m == 1568 {
                lk.transparency = 70;
            }
            s.still("Tower", lk, Vec3::new(x, h * 0.5, z));
            let roof = if rng.unit() < 0.3 { Shape::Wedge } else { Shape::Block };
            s.still("Roof", look(roof, [10.5, 1.5, 10.5], [99, 95, 98], 800), Vec3::new(x, h + 0.75, z));
        }
    }
    for k in 0..12 {
        let lane = (k as f32 - 6.0) * 14.0 + 7.0;
        let (a, b) = (Vec3::new(lane, 1.0, -120.0), Vec3::new(lane, 1.0, 120.0));
        s.add("Car", look(Shape::Block, [4.0, 2.0, 8.0], colors[k % colors.len()], 272), Motion::Slide { a, b, period: 12.0 + k as f32, phase: k as f32 * 0.37 });
    }
    s.character("Player1", "Player One", true, [13, 105, 172], Path::Circle { centre: Vec3::new(7.0, 0.0, 7.0), radius: 30.0, speed: 14.0, phase: 0.0 }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    s.record(10.0, 10.0, 256 * 1024)
}

/// Smooth terrain: grassy hills over a lake, rock on the steep slopes,
/// snow on the peaks, sand at the shore, a jetty and a walker by the water.
pub fn valley() -> Recording {
    use fmt::terrain::{encode_runs, index, TerrainLook, Voxel, BLOCK, BLOCK_VOXELS};
    let mut s = Synth::new(15.0);
    s.atmosphere = Atmosphere { present: true, density: 0.28, offset: 0.0, color: [0.78, 0.84, 0.9], decay: [0.36, 0.42, 0.5], glare: 0.1, haze: 1.2 };
    // Heights in voxels (4 studs) over a 768-stud square: hills, a basin, peaks to the north.
    let height = |x: f32, z: f32| -> f32 {
        let hills = 7.0 + 2.6 * (x * 0.021).sin() * (z * 0.017).cos() + 1.4 * (x * 0.047 + z * 0.031).sin();
        let lake = 6.5 * (-((x - 40.0).powi(2) + (z + 30.0).powi(2)) / 9000.0).exp();
        let peaks = 16.0 * (((-z - 140.0) / 120.0).clamp(0.0, 1.0)).powf(1.6) * (0.75 + 0.25 * (x * 0.033).sin());
        hills - lake + peaks
    };
    let water = 5.6f32;
    let span = 6; // blocks each way from the centre
    for bx in -span..span {
        for bz in -span..span {
            for by in 0..3 {
                let mut v = vec![Voxel::AIR; BLOCK_VOXELS];
                let mut any = false;
                for y in 0..BLOCK {
                    for z in 0..BLOCK {
                        for x in 0..BLOCK {
                            let (gx, gy, gz) = (bx * BLOCK as i32 + x as i32, by * BLOCK as i32 + y as i32, bz * BLOCK as i32 + z as i32);
                            let (wx, wz) = ((gx as f32 + 0.5) * 4.0, (gz as f32 + 0.5) * 4.0);
                            let h = height(wx, wz);
                            let fill = (h - gy as f32).clamp(0.0, 1.0);
                            let slope = ((height(wx + 4.0, wz) - height(wx - 4.0, wz)).powi(2) + (height(wx, wz + 4.0) - height(wx, wz - 4.0)).powi(2)).sqrt() * 0.5;
                            let material = if h - (gy as f32) > 3.0 {
                                8
                            } else if slope > 0.75 {
                                8
                            } else if h > 19.0 {
                                10
                            } else if h < water + 0.9 {
                                6
                            } else if ((wx * 0.05).sin() + (wz * 0.07).cos()) > 1.1 {
                                19
                            } else {
                                2
                            };
                            // Water fills what the ground leaves of a voxel below the water line.
                            let level = (water - gy as f32).clamp(0.0, 1.0);
                            let wet = (level * 255.0) as u8;
                            let voxel = if fill > 0.0 {
                                let shore = ((level - fill).max(0.0) * 255.0) as u8;
                                Voxel { material, solid: (fill * 255.0).round().max(1.0) as u8, water: shore }
                            } else if wet > 0 {
                                Voxel { material: 1, solid: 0, water: wet }
                            } else {
                                Voxel::AIR
                            };
                            any |= voxel.normal() != Voxel::AIR;
                            v[index(x, y, z)] = voxel;
                        }
                    }
                }
                if any {
                    s.terrain.push(Record::TerrainBlock { key: [bx, by, bz], runs: encode_runs(&v) });
                }
            }
        }
    }
    s.terrain.insert(0, Record::Terrain(TerrainLook::default()));
    // A jetty into the lake and a hut on the shore.
    let ground = |x: f32, z: f32| height(x, z).max(water) * 4.0;
    s.still("Jetty", look(Shape::Block, [6.0, 1.0, 40.0], [139, 109, 79], 528), Vec3::new(-10.0, water * 4.0 + 1.0, 30.0));
    let hx = -40.0;
    let hz = 60.0;
    s.still("Hut", look(Shape::Block, [16.0, 10.0, 12.0], [160, 95, 53], 512), Vec3::new(hx, ground(hx, hz) + 4.0, hz));
    s.still("Roof", look(Shape::Wedge, [16.0, 5.0, 12.0], [99, 95, 98], 800), Vec3::new(hx, ground(hx, hz) + 11.5, hz));
    s.character("Player1", "Player One", true, [13, 105, 172], Path::Line { a: Vec3::new(-10.0, water * 4.0 + 1.5, 46.0), b: Vec3::new(-10.0, water * 4.0 + 1.5, 14.0), speed: 8.0 }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    s.focus = Vec3::new(-10.0, water * 4.0, 30.0);
    s.record(8.0, 10.0, 64 * 1024)
}

fn keys(pairs: &[(f32, f32)]) -> Vec<fmt::NumberKey> {
    pairs.iter().map(|&(time, value)| fmt::NumberKey { time, value, envelope: 0.0 }).collect()
}

fn colors(pairs: &[(f32, [u8; 3])]) -> Vec<fmt::ColorKey> {
    pairs.iter().map(|&(time, color)| fmt::ColorKey { time, color }).collect()
}

fn anchor(part: u32, at: Vec3, size: [f32; 3]) -> fmt::Anchor {
    fmt::Anchor { part, offset: Cf::at(at).pose(), size }
}

/// A ParticleEmitter with Roblox's defaults (Rate 20, Lifetime 5-10, Speed 5, Size 1, the sparkle image).
fn default_emitter(id: u32, anchor: fmt::Anchor) -> fmt::Emitter {
    fmt::Emitter {
        id,
        anchor,
        flags: fmt::effect_flags::ENABLED,
        rate: 20.0,
        lifetime: [5.0, 10.0],
        speed: [5.0, 5.0],
        spread: [0.0, 0.0],
        rotation: [0.0, 0.0],
        rot_speed: [0.0, 0.0],
        acceleration: [0.0; 3],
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
        sprite: fmt::sprite::SPARKLE,
        texture: 0,
        size: keys(&[(0.0, 1.0)]),
        transparency: keys(&[(0.0, 0.0)]),
        color: colors(&[(0.0, [255, 255, 255])]),
    }
}

/// Effects: a campfire (Fire and Smoke), torches, Sparkles, a fountain, a portal, Roblox's
/// default emitter, beams between pillars and trails on a spinner and a runner.
pub fn effects() -> Recording {
    let mut s = Synth::new(16.8);
    s.lighting.brightness = 2.2;
    s.still("Baseplate", look(Shape::Block, [512.0, 1.0, 512.0], [75, 151, 75], 1280), Vec3::new(0.0, -0.5, 0.0));
    let mut fx: Vec<Record> = Vec::new();
    let mut next = 1u32;
    let mut id = || {
        next += 1;
        next - 1
    };
    // The campfire: logs in a ring, Fire and Smoke in an invisible part.
    for k in 0..5 {
        let a = k as f32 / 5.0 * TAU;
        s.add("Log", look(Shape::Cylinder, [3.2, 0.7, 0.7], [105, 64, 40], 512), Motion::Still(Cf::new(Vec3::new(a.cos() * 1.1, 0.35, a.sin() * 1.1), Quat::from_rotation_y(-a))));
    }
    s.still("Embers", look(Shape::Block, [2.2, 0.3, 2.2], [255, 89, 0], 288), Vec3::new(0.0, 0.15, 0.0));
    for k in 0..8 {
        let a = k as f32 / 8.0 * TAU;
        s.still("Stone", look(Shape::Ball, [1.0, 1.0, 1.0], [110, 105, 100], 1088), Vec3::new(a.cos() * 2.4, 0.3, a.sin() * 2.4));
    }
    fx.push(Record::Legacy(fmt::Legacy { id: id(), kind: fmt::LegacyKind::Fire, anchor: anchor(0, Vec3::new(0.0, 1.0, 0.0), [2.0, 2.0, 2.0]), enabled: true, color: [236, 139, 70], secondary: [139, 80, 55], size: 5.0, heat: 9.0, opacity: 0.0, time_scale: 1.0 }));
    fx.push(Record::Legacy(fmt::Legacy { id: id(), kind: fmt::LegacyKind::Smoke, anchor: anchor(0, Vec3::new(0.0, 5.0, 0.0), [2.0, 2.0, 2.0]), enabled: true, color: [90, 88, 86], secondary: [0; 3], size: 3.0, heat: 3.0, opacity: 0.35, time_scale: 1.0 }));
    // Torches.
    for x in [-12.0f32, 12.0] {
        let post = s.still("Torch", look(Shape::Block, [0.6, 5.0, 0.6], [105, 64, 40], 512), Vec3::new(x, 2.5, -6.0));
        fx.push(Record::Legacy(fmt::Legacy { id: id(), kind: fmt::LegacyKind::Fire, anchor: anchor(post, Vec3::new(0.0, 3.0, 0.0), [0.6, 5.0, 0.6]), enabled: true, color: [255, 170, 60], secondary: [255, 90, 20], size: 2.0, heat: 6.0, opacity: 0.0, time_scale: 1.0 }));
    }
    // Sparkles on a ball.
    let ball = s.still("Crystal", look(Shape::Ball, [3.0, 3.0, 3.0], [170, 0, 170], 288), Vec3::new(-16.0, 1.5, 6.0));
    fx.push(Record::Legacy(fmt::Legacy { id: id(), kind: fmt::LegacyKind::Sparkles, anchor: anchor(ball, Vec3::ZERO, [3.0, 3.0, 3.0]), enabled: true, color: [144, 25, 255], secondary: [0; 3], size: 0.0, heat: 0.0, opacity: 0.0, time_scale: 1.0 }));
    // Roblox's default ParticleEmitter, in a part.
    let pad = s.still("Emitter pad", look(Shape::Block, [4.0, 1.0, 4.0], [163, 162, 165], 256), Vec3::new(16.0, 0.5, 6.0));
    fx.push(Record::Emitter(default_emitter(id(), anchor(pad, Vec3::ZERO, [4.0, 1.0, 4.0]))));
    // A fountain: water that falls back.
    let basin = s.add("Fountain", look(Shape::Cylinder, [1.2, 6.0, 6.0], [200, 200, 205], 816), Motion::Still(Cf::new(Vec3::new(0.0, 0.6, 16.0), Quat::from_rotation_z(PI / 2.0))));
    let _ = basin;
    let spout = s.still("Spout", look(Shape::Block, [0.8, 2.0, 0.8], [200, 200, 205], 816), Vec3::new(0.0, 2.0, 16.0));
    fx.push(Record::Emitter(fmt::Emitter {
        anchor: anchor(spout, Vec3::new(0.0, 1.0, 0.0), [0.8, 2.0, 0.8]),
        flags: fmt::effect_flags::ENABLED | fmt::effect_flags::POINT,
        rate: 160.0,
        lifetime: [1.2, 1.6],
        speed: [16.0, 19.0],
        spread: [12.0, 12.0],
        acceleration: [0.0, -30.0, 0.0],
        light_influence: 1.0,
        sprite: fmt::sprite::ROUND,
        texture: 1,
        size: keys(&[(0.0, 0.35), (1.0, 0.7)]),
        transparency: keys(&[(0.0, 0.2), (0.8, 0.4), (1.0, 1.0)]),
        color: colors(&[(0.0, [190, 230, 255]), (1.0, [120, 170, 230])]),
        ..default_emitter(id(), anchor(0, Vec3::ZERO, [0.0; 3]))
    }));
    // A portal: a ring of light drawn inward, and a pull of motes.
    let frame_part = s.add("Portal", Look { transparency: 255, ..look(Shape::Cylinder, [0.6, 9.0, 9.0], [40, 40, 60], 1088) }, Motion::Still(Cf::new(Vec3::new(-14.0, 5.0, 22.0), Quat::from_rotation_y(PI / 2.0))));
    fx.push(Record::Emitter(fmt::Emitter {
        anchor: anchor(frame_part, Vec3::ZERO, [0.6, 9.0, 9.0]),
        flags: fmt::effect_flags::ENABLED | fmt::effect_flags::SURFACE,
        rate: 120.0,
        lifetime: [0.8, 1.2],
        speed: [2.0, 3.0],
        shape: 1,
        shape_in_out: 1,
        light_emission: 1.0,
        sprite: fmt::sprite::ROUND,
        texture: 2,
        size: keys(&[(0.0, 0.2), (0.4, 0.8), (1.0, 0.0)]),
        transparency: keys(&[(0.0, 0.0), (1.0, 0.6)]),
        color: colors(&[(0.0, [120, 60, 255]), (1.0, [0, 220, 255])]),
        ..default_emitter(id(), anchor(0, Vec3::ZERO, [0.0; 3]))
    }));
    // Beams: a glowing arc between two pillars, facing the camera, and a flat rope.
    let left = s.still("Pillar", look(Shape::Block, [1.5, 10.0, 1.5], [242, 243, 243], 784), Vec3::new(4.0, 5.0, 26.0));
    let right = s.still("Pillar", look(Shape::Block, [1.5, 10.0, 1.5], [242, 243, 243], 784), Vec3::new(20.0, 5.0, 26.0));
    let up = Quat::from_rotation_z(PI / 2.0);
    let top = |part: u32| fmt::Anchor { part, offset: Cf::new(Vec3::new(0.0, 5.2, 0.0), up).pose(), size: [1.5, 10.0, 1.5] };
    fx.push(Record::Beam(fmt::Beam {
        id: id(),
        a0: top(left),
        a1: top(right),
        flags: fmt::effect_flags::ENABLED | fmt::effect_flags::FACE_CAMERA,
        width: [1.6, 0.6],
        curve: [6.0, -6.0],
        segments: 24,
        light_emission: 1.0,
        light_influence: 0.0,
        brightness: 1.5,
        texture_speed: 1.0,
        texture_length: 1.0,
        z_offset: 0.0,
        texture: 3,
        color: colors(&[(0.0, [0, 255, 255]), (1.0, [255, 0, 191])]),
        transparency: keys(&[(0.0, 0.1), (1.0, 0.1)]),
    }));
    let mid = |part: u32| fmt::Anchor { part, offset: Cf::at(Vec3::new(0.0, 1.0, 0.0)).pose(), size: [1.5, 10.0, 1.5] };
    fx.push(Record::Beam(fmt::Beam {
        id: id(),
        a0: mid(left),
        a1: mid(right),
        flags: fmt::effect_flags::ENABLED,
        width: [0.5, 0.5],
        curve: [0.0, 0.0],
        segments: 10,
        light_emission: 0.0,
        light_influence: 1.0,
        brightness: 1.0,
        texture_speed: 0.0,
        texture_length: 1.0,
        z_offset: 0.0,
        texture: 0,
        color: colors(&[(0.0, [245, 205, 48])]),
        transparency: keys(&[(0.0, 0.0)]),
    }));
    // A spinner with trails on both ends.
    let spinner = s.add("Spinner", look(Shape::Block, [14.0, 0.6, 0.6], [196, 40, 28], 272), Motion::Spin { base: Cf::at(Vec3::new(18.0, 4.0, -14.0)), rate: 2.4 });
    for side in [-1.0f32, 1.0] {
        fx.push(Record::Trail(fmt::Trail {
            id: id(),
            a0: anchor(spinner, Vec3::new(side * 7.0, 0.8, 0.0), [14.0, 0.6, 0.6]),
            a1: anchor(spinner, Vec3::new(side * 7.0, -0.8, 0.0), [14.0, 0.6, 0.6]),
            flags: fmt::effect_flags::ENABLED,
            lifetime: 0.7,
            min_length: 0.1,
            max_length: 0.0,
            light_emission: 1.0,
            light_influence: 0.0,
            brightness: 1.0,
            texture_length: 1.0,
            texture: 0,
            color: colors(&[(0.0, [255, 176, 0]), (1.0, [255, 0, 0])]),
            transparency: keys(&[(0.0, 0.0), (1.0, 1.0)]),
            width_scale: keys(&[(0.0, 1.0), (1.0, 0.2)]),
        }));
    }
    // A runner with a trail at its back.
    let runner = s.character("Player1", "Player One", true, [13, 105, 172], Path::Circle { centre: Vec3::new(0.0, 0.0, 2.0), radius: 10.0, speed: 14.0, phase: 0.6 }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    let torso = s.chars[runner].parts[1];
    fx.push(Record::Trail(fmt::Trail {
        id: id(),
        a0: anchor(torso, Vec3::new(0.0, 0.9, 0.6), [2.0, 2.0, 1.0]),
        a1: anchor(torso, Vec3::new(0.0, -0.9, 0.6), [2.0, 2.0, 1.0]),
        flags: fmt::effect_flags::ENABLED,
        lifetime: 1.2,
        min_length: 0.1,
        max_length: 0.0,
        light_emission: 0.6,
        light_influence: 0.3,
        brightness: 1.0,
        texture_length: 1.0,
        texture: 4,
        color: colors(&[(0.0, [0, 170, 255]), (1.0, [255, 255, 255])]),
        transparency: keys(&[(0.0, 0.2), (1.0, 1.0)]),
        width_scale: keys(&[(0.0, 1.0), (1.0, 0.0)]),
    }));
    s.effects = fx;
    s.record(12.0, 20.0, 8 * 1024)
}

/// In-world GUIs: shop signs and a leaderboard on parts (SurfaceGui), name
/// plates with health bars and a quest marker over heads and an invisible part
/// (BillboardGui), text of every alignment, scaled, wrapped and outlined.
pub fn guis() -> Recording {
    use fmt::gui::{element_flags as ef, flags as gf, kind, GuiElement, GuiKind, UDim2, ROOT};
    let mut s = Synth::new(15.0);
    s.still("Baseplate", look(Shape::Block, [256.0, 1.0, 256.0], [99, 95, 98], 256), Vec3::new(0.0, -0.5, 0.0));
    let text = |parent: u8, t: &str, size: UDim2, pos: UDim2, color: [u8; 3], flags: u16, align: u8| GuiElement {
        parent,
        kind: kind::TEXT,
        flags,
        size,
        position: pos,
        background: [0, 0, 0, 0],
        text_color: [color[0], color[1], color[2], 255],
        text_size: 24,
        align,
        text: t.into(),
        ..GuiElement::default()
    };
    let frame = |parent: u8, size: UDim2, pos: UDim2, bg: [u8; 4], corner: f32| GuiElement {
        parent,
        kind: kind::FRAME,
        flags: if corner > 0.0 { ef::CORNER } else { 0 },
        size,
        position: pos,
        background: bg,
        corner: [0.0, corner],
        ..GuiElement::default()
    };
    let full = UDim2::new(1.0, 0.0, 1.0, 0.0);
    let centre = 2 | (1 << 4);
    let mut next_gui = 1u32;
    let mut gui = |part: u32, kind: GuiKind, elements: Vec<GuiElement>| {
        let g = fmt::Gui { id: next_gui, kind, part, brightness: 1.0, face: 5, canvas_size: [800.0, 600.0], pixels_per_stud: 50.0, elements, ..fmt::Gui::default() };
        next_gui += 1;
        g
    };

    // A shop stall: a wooden sign with a big outlined title.
    let stall = s.still("Stall", look(Shape::Block, [12.0, 6.0, 4.0], [160, 95, 53], 512), Vec3::new(-10.0, 3.0, -14.0));
    let sign = s.still("Sign", look(Shape::Block, [12.0, 3.0, 0.6], [124, 92, 70], 512), Vec3::new(-10.0, 8.5, -12.5));
    let mut title = text(ROOT, "SHOP", full, UDim2::default(), [255, 214, 64], ef::TEXT_SCALED | ef::BOLD, centre);
    title.stroke = [60, 30, 10, 255];
    title.stroke_size = 4;
    // The sign faces the camera at +Z: its Back face.
    let mut g = gui(sign, GuiKind::Surface, vec![title]);
    g.face = 2;
    g.canvas_size = [600.0, 150.0];
    s.guis.push(g);
    let mut prices = gui(stall, GuiKind::Surface, vec![
        frame(ROOT, UDim2::new(0.9, 0.0, 0.8, 0.0), UDim2::new(0.05, 0.0, 0.1, 0.0), [20, 20, 24, 220], 24.0),
        text(0, "Sword ........ 100", UDim2::new(1.0, -40.0, 0.3, 0.0), UDim2::new(0.0, 20.0, 0.05, 0.0), [240, 240, 240], ef::TEXT_SCALED, 1 << 4),
        text(0, "Shield ....... 250", UDim2::new(1.0, -40.0, 0.3, 0.0), UDim2::new(0.0, 20.0, 0.35, 0.0), [240, 240, 240], ef::TEXT_SCALED, 1 << 4),
        text(0, "Potion ......... 40", UDim2::new(1.0, -40.0, 0.3, 0.0), UDim2::new(0.0, 20.0, 0.65, 0.0), [120, 230, 120], ef::TEXT_SCALED, 1 << 4),
    ]);
    prices.face = 2;
    prices.sizing_mode = 1;
    s.guis.push(prices);

    // A leaderboard on a dark slab.
    let board = s.still("Leaderboard", look(Shape::Block, [10.0, 12.0, 1.0], [27, 42, 53], 272), Vec3::new(14.0, 6.0, -16.0));
    let mut rows = vec![
        frame(ROOT, full, UDim2::default(), [17, 24, 39, 255], 0.0),
        frame(0, UDim2::new(1.0, 0.0, 0.14, 0.0), UDim2::default(), [37, 99, 235, 255], 0.0),
        text(1, "Top Players", full, UDim2::default(), [255, 255, 255], ef::TEXT_SCALED | ef::BOLD, centre),
    ];
    for (i, (name, score)) in [("builderman", "12,400"), ("Guest_2", "9,870"), ("Noob_4", "7,215"), ("Player1", "5,002"), ("Builder_3", "1,337")].iter().enumerate() {
        let y = 0.17 + i as f32 * 0.16;
        let stripe = if i % 2 == 0 { [31, 41, 55, 255] } else { [17, 24, 39, 0] };
        rows.push(frame(0, UDim2::new(0.94, 0.0, 0.14, 0.0), UDim2::new(0.03, 0.0, y, 0.0), stripe, 10.0));
        let row = (rows.len() - 1) as u8;
        rows.push(text(row, &format!("{}. {name}", i + 1), UDim2::new(0.6, 0.0, 1.0, 0.0), UDim2::new(0.04, 0.0, 0.0, 0.0), [229, 231, 235], 0, 1 << 4));
        rows.push(text(row, score, UDim2::new(0.35, 0.0, 1.0, 0.0), UDim2::new(0.61, 0.0, 0.0, 0.0), [250, 204, 21], ef::BOLD, 1 | (1 << 4)));
    }
    let mut lb = gui(board, GuiKind::Surface, rows);
    lb.face = 2;
    lb.canvas_size = [500.0, 600.0];
    for e in &mut lb.elements {
        if e.kind == kind::TEXT && e.flags & ef::TEXT_SCALED == 0 {
            e.text_size = 34;
        }
    }
    s.guis.push(lb);

    // A welcome mat on the floor (Top face: its canvas's width runs along Z).
    let mat = s.still("Mat", look(Shape::Block, [4.0, 0.2, 10.0], [196, 40, 28], 1312), Vec3::new(0.0, 0.1, 2.0));
    let mut welcome = gui(mat, GuiKind::Surface, vec![text(ROOT, "WELCOME", full, UDim2::default(), [255, 255, 255], ef::TEXT_SCALED | ef::BOLD, centre)]);
    welcome.face = 1;
    welcome.canvas_size = [500.0, 200.0];
    s.guis.push(welcome);

    // An NPC with a name plate and a health bar over its head.
    let npc = s.character("Shopkeeper", "Shopkeeper", false, [255, 255, 255], Path::Idle { at: Vec3::new(-10.0, 0.0, -9.0), facing: 0.0, jump: false }, [[204, 142, 105], [13, 105, 172], [40, 40, 40]]);
    let head = s.chars[npc].parts[2];
    let mut name = text(ROOT, "Shopkeeper", UDim2::new(1.0, 0.0, 0.6, 0.0), UDim2::default(), [255, 255, 255], ef::TEXT_SCALED | ef::BOLD, centre);
    name.stroke = [0, 0, 0, 160];
    name.stroke_size = 1;
    let mut plate = gui(head, GuiKind::Billboard, vec![
        name,
        frame(ROOT, UDim2::new(0.8, 0.0, 0.25, 0.0), UDim2::new(0.1, 0.0, 0.7, 0.0), [30, 30, 30, 200], 6.0),
        frame(1, UDim2::new(0.72, 0.0, 1.0, 0.0), UDim2::default(), [70, 220, 90, 255], 6.0),
    ]);
    plate.size = UDim2::new(5.0, 0.0, 1.4, 0.0);
    plate.studs_offset = [0.0, 2.6, 0.0];
    plate.max_distance = 120.0;
    s.guis.push(plate);

    // A quest marker over an invisible part, always on top, fixed pixel size.
    let mut hidden = look(Shape::Block, [1.0, 1.0, 1.0], [255, 255, 255], 256);
    hidden.transparency = 255;
    let marker = s.add("QuestAnchor", hidden, Motion::Bob { base: Cf::at(Vec3::new(6.0, 7.0, -8.0)), height: 0.8, period: 2.0 });
    let mut bang = text(ROOT, "!", full, UDim2::default(), [255, 221, 0], ef::TEXT_SCALED | ef::BOLD, centre);
    bang.stroke = [0, 0, 0, 255];
    bang.stroke_size = 3;
    let mut quest = gui(marker, GuiKind::Billboard, vec![bang, text(ROOT, "New quest", UDim2::new(1.0, 60.0, 0.0, 22.0), UDim2::new(-0.5, -30.0, 1.0, 0.0), [255, 255, 255], ef::BOLD, centre)]);
    quest.size = UDim2::new(0.0, 48.0, 0.0, 64.0);
    quest.flags = gf::ALWAYS_ON_TOP;
    for e in &mut quest.elements {
        e.stroke = [0, 0, 0, 255];
        e.stroke_size = e.stroke_size.max(2);
        e.text_size = 20;
    }
    s.guis.push(quest);

    // A wrapped notice on a post.
    let post = s.still("Notice", look(Shape::Block, [5.0, 4.0, 0.4], [226, 220, 188], 1312), Vec3::new(2.0, 4.0, -14.0));
    let mut notice = gui(post, GuiKind::Surface, vec![
        text(ROOT, "Rules", UDim2::new(1.0, 0.0, 0.25, 0.0), UDim2::default(), [60, 40, 20], ef::TEXT_SCALED | ef::BOLD, centre),
        text(ROOT, "Be kind to other players. No exploiting. Have fun out there!", UDim2::new(0.9, 0.0, 0.7, 0.0), UDim2::new(0.05, 0.0, 0.27, 0.0), [40, 30, 20], ef::TEXT_WRAPPED, 0),
    ]);
    notice.face = 2;
    notice.canvas_size = [400.0, 320.0];
    notice.elements[1].text_size = 30;
    s.guis.push(notice);

    s.character("Player1", "Player One", true, [13, 105, 172], Path::Idle { at: Vec3::new(0.0, 0.0, 6.0), facing: 0.0, jump: false }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
    s.record(6.0, 10.0, 16 * 1024)
}

/// An RGBA canvas for the synthetic images.
struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Canvas {
        Canvas { w, h, px: vec![0; (w * h * 4) as usize] }
    }
    fn fill(&mut self, rect: [f32; 4], c: [u8; 4]) {
        let [x, y, w, h] = rect.map(|v| v.round() as i64);
        for yy in y.max(0)..(y + h).min(self.h as i64) {
            for xx in x.max(0)..(x + w).min(self.w as i64) {
                let at = ((yy as u32 * self.w + xx as u32) * 4) as usize;
                self.px[at..at + 4].copy_from_slice(&c);
            }
        }
    }
    /// A filled circle.
    fn disc(&mut self, cx: f32, cy: f32, r: f32, c: [u8; 4]) {
        for y in 0..self.h {
            for x in 0..self.w {
                if (x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2) <= r * r {
                    let at = ((y * self.w + x) * 4) as usize;
                    self.px[at..at + 4].copy_from_slice(&c);
                }
            }
        }
    }
    fn image(self) -> Option<(u32, u32, Vec<u8>)> {
        Some((self.w, self.h, self.px))
    }
}

/// A shirt template drawn here (585 x 559): every face its own shade so the
/// orientation shows (a yellow collar band at the top of the torso front,
/// darker back, short sleeves: the skin shows below them).
pub fn synthetic_shirt() -> (u32, u32, Vec<u8>) {
    use crate::textures::template::{LEFT_LIMB, RIGHT_LIMB, TORSO};
    let mut c = Canvas::new(585, 559);
    let shade = |k: u8| [20, 60 + k, 170 + k / 2, 255];
    c.fill(TORSO.front, shade(40));
    let [fx, fy, fw, _] = TORSO.front;
    c.fill([fx, fy, fw, 14.0], [250, 210, 40, 255]);
    // Buttons down the middle of the front.
    for k in 0..4 {
        c.disc(fx + fw * 0.5, fy + 30.0 + 26.0 * k as f32, 4.0, [240, 240, 240, 255]);
    }
    c.fill(TORSO.back, shade(0));
    c.fill(TORSO.right, shade(20));
    c.fill(TORSO.left, shade(60));
    c.fill(TORSO.top, shade(80));
    c.fill(TORSO.bottom, shade(10));
    for limb in [RIGHT_LIMB, LEFT_LIMB] {
        for (k, face) in [limb.front, limb.back, limb.right, limb.left].into_iter().enumerate() {
            // Short sleeves: the top 45% of each face.
            c.fill([face[0], face[1], face[2], face[3] * 0.45], shade(10 + 15 * k as u8));
        }
        c.fill(limb.top, shade(80));
        // A red cuff on the front of the sleeve.
        c.fill([limb.front[0], limb.front[1] + limb.front[3] * 0.38, limb.front[2], 8.0], [200, 30, 30, 255]);
    }
    c.image().unwrap()
}

/// Pants (585 x 559): dark trousers with a light stripe down each leg's
/// front and a brown belt round the bottom of the torso.
pub fn synthetic_pants() -> (u32, u32, Vec<u8>) {
    use crate::textures::template::{LEFT_LIMB, RIGHT_LIMB, TORSO};
    let mut c = Canvas::new(585, 559);
    for face in [TORSO.front, TORSO.back, TORSO.right, TORSO.left] {
        c.fill([face[0], face[1] + face[3] * 0.72, face[2], face[3] * 0.28], [110, 70, 30, 255]);
    }
    c.fill(TORSO.bottom, [50, 50, 60, 255]);
    for limb in [RIGHT_LIMB, LEFT_LIMB] {
        for face in [limb.front, limb.back, limb.right, limb.left, limb.bottom] {
            c.fill(face, [50, 50, 60, 255]);
        }
        let f = limb.front;
        c.fill([f[0] + f[2] * 0.42, f[1], f[2] * 0.16, f[3]], [200, 200, 210, 255]);
    }
    c.image().unwrap()
}

/// A T-shirt picture: a white disc with a red one inside, on see-through.
pub fn synthetic_graphic() -> (u32, u32, Vec<u8>) {
    let mut c = Canvas::new(128, 128);
    c.disc(64.0, 64.0, 40.0, [245, 245, 245, 255]);
    c.disc(64.0, 64.0, 22.0, [220, 40, 40, 255]);
    c.image().unwrap()
}

/// A face: two eyes and a smile on see-through (128 x 128).
pub fn synthetic_face() -> (u32, u32, Vec<u8>) {
    let mut c = Canvas::new(128, 128);
    c.fill([40.0, 38.0, 10.0, 22.0], [20, 20, 20, 255]);
    c.fill([78.0, 38.0, 10.0, 22.0], [20, 20, 20, 255]);
    for k in 0..40 {
        let x = 44.0 + k as f32;
        let y = 82.0 + ((k as f32 - 20.0) / 20.0).powi(2) * -10.0 + 10.0;
        c.fill([x, y, 2.0, 4.0], [20, 20, 20, 255]);
    }
    c.image().unwrap()
}

/// A checkerboard with a see-through band (a hat's texture).
fn synthetic_checker() -> (u32, u32, Vec<u8>) {
    let mut c = Canvas::new(64, 64);
    for y in 0..8 {
        for x in 0..8 {
            let on = (x + y) % 2 == 0;
            c.fill([x as f32 * 8.0, y as f32 * 8.0, 8.0, 8.0], if on { [240, 240, 240, 255] } else { [180, 40, 160, 255] });
        }
    }
    c.image().unwrap()
}

/// A box mesh whose faces carry a template region, as an RSM1 mesh (the
/// R15-like body parts of the outfit scene).
fn template_mesh(region: crate::textures::template::Region) -> mesh::Mesh {
    let cpu = crate::meshes::template_box(region);
    mesh::Mesh {
        positions: cpu.vertices.iter().map(|v| v.position).collect(),
        normals: cpu.vertices.iter().map(|v| v.normal).collect(),
        uvs: cpu.vertices.iter().map(|v| v.uv).collect(),
        indices: cpu.indices.clone(),
    }
}

/// A sphere mesh with longitude / latitude texture coordinates.
fn ball_mesh() -> mesh::Mesh {
    let cpu = crate::meshes::sphere(24, 16);
    let mut m = mesh::Mesh::default();
    for v in &cpu.vertices {
        let p = Vec3::from(v.position);
        m.positions.push(v.position);
        m.normals.push(v.normal);
        m.uvs.push([0.5 + p.z.atan2(p.x) / TAU, 0.5 - p.y]);
    }
    m.indices = cpu.indices.clone();
    m
}

/// Two characters dressed in clothes drawn here, side by side, facing the
/// camera: an R6 one (plain-box body parts wearing the templates) with a
/// textured hat (a FileMesh) and an R15-like one (MeshPart body pieces whose
/// own texture coordinates point into the templates, a MeshPart head) with a
/// textured MeshPart accessory, plus one accessory whose image fails (drawn
/// in its own colour). 4 s at 10 pulls a second.
pub fn outfit() -> Recording {
    let mut s = Synth::new(13.0);
    s.lighting.brightness = 2.5;
    s.still("Baseplate", look(Shape::Block, [128.0, 1.0, 128.0], [99, 95, 98], 256), Vec3::new(0.0, -0.5, 0.0));
    let skin = [[245, 205, 48], [245, 205, 48], [245, 205, 48]];
    let r6 = s.character("Outfit_R6", "Classic", true, [13, 105, 172], Path::Idle { at: Vec3::new(-3.0, 0.0, 0.0), facing: PI, jump: false }, skin);
    let brown = [[160, 110, 80], [160, 110, 80], [160, 110, 80]];
    let r15 = s.character("Outfit_R15", "Meshes", false, [196, 40, 28], Path::Idle { at: Vec3::new(3.0, 0.0, 0.0), facing: PI, jump: false }, brown);
    // The R15-like one: MeshPart body pieces with template coordinates and a ball head.
    let names = [(1, "UpperTorso", 2101u64), (3, "LeftUpperArm", 2103), (4, "RightUpperArm", 2102), (5, "LeftUpperLeg", 2103), (6, "RightUpperLeg", 2102), (2, "Head", 2104)];
    for (limb, name, mesh_id) in names {
        let pid = s.chars[r15].parts[limb];
        let p = s.parts.iter_mut().find(|p| p.id == pid).unwrap();
        p.name = name.to_string();
        p.look.shape = Shape::Mesh;
        if limb == 2 {
            p.look.size = [1.2, 1.2, 1.2];
        }
        p.mesh = Some(mesh_part(MeshKind::MeshPart, mesh_id));
    }
    s.meshes.push((2101, 300.0, Some(template_mesh(crate::textures::template::TORSO))));
    s.meshes.push((2102, 300.0, Some(template_mesh(crate::textures::template::RIGHT_LIMB))));
    s.meshes.push((2103, 300.0, Some(template_mesh(crate::textures::template::LEFT_LIMB))));
    s.meshes.push((2104, 300.0, Some(ball_mesh())));
    // Accessories: a ring "hat" on the R6 head (a FileMesh with a texture), a ring on the
    // R15 one (a MeshPart with a texture over its colour) and one whose image fails.
    let flags = part_flags::CAST_SHADOW | part_flags::CHARACTER;
    let acc = |s: &mut Synth, ch: usize, offset: Vec3, color: [u8; 3]| -> u32 {
        let id = s.id();
        let group = s.chars[ch].id;
        let lk = Look { shape: Shape::Block, flags: if s.chars[ch].local { flags | part_flags::LOCAL_CHARACTER } else { flags }, size: [1.0, 1.0, 1.0], color, transparency: 0, reflectance: 0, material: 256 };
        s.parts.push(Part { id, look: lk, name: "Handle".into(), group, mesh: None, motion: Motion::Attached { ch, limb: 2, offset: Cf::at(offset) } });
        id
    };
    let hat = acc(&mut s, r6, Vec3::new(0.0, 0.75, 0.0), [255, 255, 255]);
    s.with_mesh(hat, MeshRef { texture: 2201, scale: [0.9, 0.9, 0.9], vertex_color: [1.0, 1.0, 1.0], ..mesh_part(MeshKind::SpecialMesh, 2001) });
    let halo = acc(&mut s, r15, Vec3::new(0.0, 0.95, 0.0), [40, 200, 90]);
    s.with_mesh(halo, MeshRef { texture: 2201, ..mesh_part(MeshKind::MeshPart, 2001) });
    if let Some(p) = s.parts.iter_mut().find(|p| p.id == halo) {
        p.look.size = [1.6, 0.6, 1.6];
    }
    let broken = acc(&mut s, r15, Vec3::new(0.0, 0.2, -0.75), [255, 120, 0]);
    s.with_mesh(broken, MeshRef { texture: 2299, ..mesh_part(MeshKind::MeshPart, 2001) });
    if let Some(p) = s.parts.iter_mut().find(|p| p.id == broken) {
        p.look.size = [0.6, 0.2, 0.6];
    }
    s.meshes.push((2001, 300.0, Some(torus_mesh())));
    for (k, ch) in [r6, r15].into_iter().enumerate() {
        s.looks.push(fmt::CharLook {
            id: s.chars[ch].id,
            shirt: 2301,
            pants: 2302,
            graphic: if k == 0 { 2303 } else { 0 },
            face: 2304,
            shirt_color: [255; 3],
            pants_color: [255; 3],
            graphic_color: [255; 3],
            face_color: [255; 3],
            face_transparency: 0,
        });
    }
    s.images.push((2301, 400.0, Some(synthetic_shirt())));
    s.images.push((2302, 450.0, Some(synthetic_pants())));
    s.images.push((2303, 500.0, synthetic_graphic().into()));
    s.images.push((2304, 550.0, synthetic_face().into()));
    s.images.push((2201, 600.0, synthetic_checker().into()));
    s.images.push((2299, 650.0, None));
    s.record(4.0, 10.0, 256 * 1024)
}

/// A crowd for measuring what clothing costs: `n` R6 characters walking in
/// circles, each in one of `outfits` outfits (a shirt, pants and a face of its
/// own: 3 images per outfit), or, `dressed` false, the same crowd in plain
/// colours (what the 3D view drew before textures).
pub fn crowd(n: usize, outfits: usize, dressed: bool) -> Recording {
    let mut s = Synth::new(30.0);
    s.lighting.brightness = 2.5;
    s.still("Baseplate", look(Shape::Block, [256.0, 1.0, 256.0], [99, 95, 98], 256), Vec3::new(0.0, -0.5, 0.0));
    let (shirt, pants, face) = (synthetic_shirt(), synthetic_pants(), synthetic_face());
    // Each outfit's images: the shared drawings tinted its own way.
    let tint = |img: &(u32, u32, Vec<u8>), k: usize| -> (u32, u32, Vec<u8>) {
        let mut px = img.2.clone();
        for p in px.chunks_exact_mut(4) {
            p[0] = p[0].wrapping_add((k * 53) as u8);
            p[1] = p[1].wrapping_add((k * 97) as u8);
        }
        (img.0, img.1, px)
    };
    for k in 0..n {
        let ring = 6.0 + (k / 12) as f32 * 4.0;
        let a = (k % 12) as f32 / 12.0 * TAU;
        let ch = s.character(&format!("Crowd_{k}"), "Crowd", k == 0, [255, 255, 255], Path::Circle { centre: Vec3::new(a.cos() * ring, 0.0, a.sin() * ring), radius: 3.0, speed: 6.0, phase: a }, [[245, 205, 48], [13, 105, 172], [75, 151, 75]]);
        if dressed {
            let o = (k % outfits) as u64;
            s.looks.push(fmt::CharLook { id: s.chars[ch].id, shirt: 3000 + o * 3, pants: 3001 + o * 3, face: 3002 + o * 3, shirt_color: [255; 3], pants_color: [255; 3], graphic_color: [255; 3], face_color: [255; 3], ..fmt::CharLook::default() });
        }
    }
    if dressed {
        for o in 0..outfits {
            let at = 200.0 + o as f64 * 10.0;
            s.images.push((3000 + o as u64 * 3, at, Some(tint(&shirt, o))));
            s.images.push((3001 + o as u64 * 3, at, Some(tint(&pants, o))));
            s.images.push((3002 + o as u64 * 3, at, Some(face.clone())));
        }
    }
    s.record(4.0, 10.0, 256 * 1024)
}

/// The fixtures the demo ships: (file name, recording).
/// The outfit scene is not among them: its clothing templates are megabytes of
/// RGBA as JSON lines; the module makes it itself (`synthetic("outfit")`).
pub fn fixtures() -> Vec<(&'static str, Recording)> {
    vec![("showcase.jsonl", showcase()), ("sunset.jsonl", sunset()), ("night.jsonl", night()), ("effects.jsonl", effects())]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_scene_format::Scene;

    fn play(rec: &Recording, until: f64) -> Scene {
        let mut scene = Scene::new();
        for e in &rec.events {
            if e.t() > until {
                break;
            }
            if let Event::Frame { bytes, .. } = e {
                scene.apply(&fmt::decode(bytes).unwrap());
            }
        }
        scene
    }

    #[test]
    fn the_showcase_snapshot_comes_in_parts_and_then_moves() {
        let rec = showcase();
        let frames: Vec<&Event> = rec.events.iter().filter(|e| matches!(e, Event::Frame { .. })).collect();
        let first = fmt::decode(match frames[0] { Event::Frame { bytes, .. } => bytes, _ => unreachable!() }).unwrap();
        assert!(first.reset() && first.more(), "the snapshot is split");
        let scene = play(&rec, 50.0);
        assert!(scene.parts.len() > 60, "{} parts", scene.parts.len());
        assert_eq!(scene.characters.len(), 4);
        assert_eq!(scene.local_character().map(|c| c.name.as_str()), Some("Player1"));
        assert_eq!(scene.mesh_ids(), vec![1001, 1002, 1003, 1004]);
        let later = play(&rec, 5000.0);
        let root = scene.local_character().unwrap().root;
        assert_ne!(scene.parts[&root].pose.position, later.parts[&root].pose.position, "the local character walks");
        assert!(rec.events.iter().any(|e| matches!(e, Event::MeshFailed { id: 1004, .. })));
        assert!(rec.events.iter().any(|e| matches!(e, Event::Mesh { id: 1001, .. })));
    }

    #[test]
    fn fixtures_are_deterministic_and_round_trip_through_jsonl() {
        let a = showcase().to_jsonl(0, "showcase");
        let b = showcase().to_jsonl(0, "showcase");
        assert_eq!(a, b);
        let back = Recording::parse(&a).unwrap();
        assert_eq!(back.events, showcase().events);
        let city = city(6000);
        // The snapshot arrives in parts a few ms apart.
        let scene = play(&city, 50.0);
        assert!(scene.parts.len() >= 5900 && scene.parts.len() <= 6100, "{}", scene.parts.len());
    }

    #[test]
    fn the_night_street_has_every_kind_of_light() {
        let scene = play(&night(), 100.0);
        let kinds: std::collections::HashSet<u8> = scene.lights.values().map(|l| l.kind as u8).collect();
        assert_eq!(kinds.len(), 3);
        assert!(scene.lights.len() > 25);
        assert!(scene.lights.values().any(|l| l.part == 0));
        assert!(scene.lights.values().filter(|l| l.part != 0).all(|l| scene.parts.contains_key(&l.part)));
        assert!(scene.lighting.clock_time < 1.0);
    }

    #[test]
    fn the_effects_scene_carries_every_kind_of_effect() {
        let scene = play(&effects(), 100.0);
        let kinds = |f: fn(&fmt::Effect) -> bool| scene.effects.values().filter(|e| f(e)).count();
        assert_eq!(kinds(|e| matches!(e, fmt::Effect::Emitter(_))), 3);
        assert_eq!(kinds(|e| matches!(e, fmt::Effect::Legacy(_))), 5);
        assert_eq!(kinds(|e| matches!(e, fmt::Effect::Beam(_))), 2);
        assert_eq!(kinds(|e| matches!(e, fmt::Effect::Trail(_))), 3);
        // Every anchor names a part of the scene (or is in the world).
        for e in scene.effects.values() {
            for a in e.anchors().into_iter().flatten() {
                assert!(a.part == 0 || scene.parts.contains_key(&a.part), "{e:?}");
            }
        }
    }

    #[test]
    fn synthetic_meshes_are_valid_rsm1() {
        for m in [torus_mesh(), rock_mesh(), spire_mesh()] {
            let bytes = mesh::encode(&m).unwrap();
            assert_eq!(mesh::decode(&bytes).unwrap().indices.len(), m.indices.len());
        }
    }
}
