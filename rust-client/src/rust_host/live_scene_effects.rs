//! The scene stream's effects (caps `effects`): ParticleEmitters, Fire,
//! Smoke, Sparkles, Beams and Trails on parts the tracker knows, as
//! `Emitter`, `Legacy`, `Beam` and `Trail` records. Only their properties go
//! out (the viewer simulates the particles); like the rest of the stream,
//! everything is read straight from the world, never through Luau.
//!
//! The instances are listed twice a second (class lists, parents and
//! attachment refs, no property reads). An effect's properties are read when it
//! comes into view and again about once a second, a few per pull, and its
//! `Enabled` on every pull, so a muzzle flash that toggles shows at once.
use super::*;

/// Effects a view sends at most (the nearest).
pub(super) const MAX_EFFECTS: usize = 256;
/// Effects listed at most (a place with more lists the first ones).
const MAX_LISTED: usize = 4096;
const LIST_EVERY: Duration = Duration::from_millis(500);
const READ_EVERY: Duration = Duration::from_millis(1000);
/// Properties of effects new to the view read per pull, and of ones already in it.
const NEW_READS: usize = 48;
const OLD_READS: usize = 12;

const CLASSES: [(&str, Kind); 6] =
    [("ParticleEmitter", Kind::Emitter), ("Fire", Kind::Fire), ("Smoke", Kind::Smoke), ("Sparkles", Kind::Sparkles), ("Beam", Kind::Beam), ("Trail", Kind::Trail)];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Emitter,
    Fire,
    Smoke,
    Sparkles,
    Beam,
    Trail,
}

impl Kind {
    fn ribbon(self) -> bool {
        matches!(self, Kind::Beam | Kind::Trail)
    }
}

/// Where one end of an effect is: a tracker slot (with its uid) and the Attachment, if any.
#[derive(Clone, Debug, PartialEq)]
struct End {
    slot: u32,
    uid: u64,
    attachment: Option<Box<str>>,
}

#[derive(Clone, Debug)]
struct Found {
    id: Box<str>,
    kind: Kind,
    ends: [Option<End>; 2],
}

/// An effect's record as read, its anchors left to fill in, and the attachments' CFrames.
#[derive(Clone, Debug)]
struct Read {
    record: Record,
    offsets: [Pose; 2],
    at: Instant,
}

/// What a view holds of an effect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ShownEffect {
    pub eid: u32,
    /// The record with part-less anchors' poses left out.
    pub hash: u64,
    /// Those poses.
    pub pose: u64,
}

#[derive(Default)]
pub(super) struct EffectScan {
    listed_at: Option<Instant>,
    found: Vec<Found>,
    read: HashMap<Box<str>, Read>,
    /// Stream ids of effects in view (or about to be), kept so a frame without room keeps them.
    eids: HashMap<Box<str>, u32>,
    next_eid: u32,
}

fn sequence(v: &Json) -> Vec<format::NumberKey> {
    if let Some(n) = number(v) {
        return vec![format::NumberKey { time: 0.0, value: n as f32, envelope: 0.0 }];
    }
    let Some(rows) = v.get("$number_sequence").and_then(Json::as_array) else { return Vec::new() };
    rows.iter()
        .filter_map(|row| {
            let k = row.get("$number_keypoint")?;
            Some(format::NumberKey { time: number(&k[0])? as f32, value: number(&k[1])? as f32, envelope: k.get(2).and_then(number).unwrap_or(0.0) as f32 })
        })
        .take(format::MAX_KEYS)
        .collect()
}

fn color_sequence(v: &Json) -> Vec<format::ColorKey> {
    if let Some(c) = color_of(v) {
        return vec![format::ColorKey { time: 0.0, color: rgb8(c) }];
    }
    let Some(rows) = v.get("$color_sequence").and_then(Json::as_array) else { return Vec::new() };
    rows.iter()
        .filter_map(|row| {
            let k = row.get("$color_keypoint")?;
            Some(format::ColorKey { time: number(&k[0])? as f32, color: rgb8(color_of(&k[1])?) })
        })
        .take(format::MAX_KEYS)
        .collect()
}

fn range(w: &World, id: &str, key: &str, default: [f32; 2]) -> [f32; 2] {
    let Some(v) = prop(w, id, key) else { return default };
    if let Some(n) = number(&v) {
        return [n as f32; 2];
    }
    let r = v.get("$number_range").unwrap_or(&v);
    match (r.get(0).and_then(number), r.get(1).and_then(number)) {
        (Some(a), Some(b)) => [a as f32, b as f32],
        _ => default,
    }
}

fn vec2(w: &World, id: &str, key: &str) -> [f32; 2] {
    let Some(v) = prop(w, id, key) else { return [0.0; 2] };
    let a = v.get("$vector2").unwrap_or(&v);
    [a.get(0).and_then(number).unwrap_or(0.0) as f32, a.get(1).and_then(number).unwrap_or(0.0) as f32]
}

fn seq(w: &World, id: &str, key: &str, default: f32) -> Vec<format::NumberKey> {
    let keys = prop(w, id, key).map(|v| sequence(&v)).unwrap_or_default();
    if keys.is_empty() {
        vec![format::NumberKey { time: 0.0, value: default, envelope: 0.0 }]
    } else {
        keys
    }
}

fn colors(w: &World, id: &str, key: &str) -> Vec<format::ColorKey> {
    let keys = prop(w, id, key).map(|v| color_sequence(&v)).unwrap_or_default();
    if keys.is_empty() {
        vec![format::ColorKey { time: 0.0, color: [255; 3] }]
    } else {
        keys
    }
}

fn enum8(w: &World, id: &str, key: &str, default: u8) -> u8 {
    read_enum(w, id, key).map_or(default, |v| v.clamp(0, 255) as u8)
}

/// The image an effect draws with: its asset id, and what the viewer draws until it can.
fn texture(w: &World, id: &str) -> (u64, u8) {
    let mut address = read_text(w, id, "TextureContent");
    if address.is_empty() {
        address = read_text(w, id, "Texture");
    }
    let asset = asset_id(&address);
    let lower = address.to_ascii_lowercase();
    let sprite = if asset != 0 {
        format::sprite::ROUND
    } else if lower.trim().is_empty() {
        format::sprite::SQUARE
    } else if lower.contains("sparkle") {
        format::sprite::SPARKLE
    } else if lower.contains("fire") || lower.contains("flame") {
        format::sprite::FIRE
    } else if lower.contains("smoke") {
        format::sprite::SMOKE
    } else {
        format::sprite::ROUND
    };
    (asset, sprite)
}

fn flag(on: bool, bit: u16) -> u16 {
    if on {
        bit
    } else {
        0
    }
}

/// An attachment's CFrame relative to its part (identity when the effect is in the part).
fn offset(w: &World, end: &Option<End>) -> Pose {
    let Some(att) = end.as_ref().and_then(|e| e.attachment.as_deref()) else { return Pose::IDENTITY };
    prop(w, att, "CFrame").as_ref().and_then(frame_of).and_then(|(p, r)| pose_from(p, r)).map_or(Pose::IDENTITY, |(position, rotation)| Pose { position, rotation })
}

fn read(w: &World, f: &Found, now: Instant) -> Option<Read> {
    let id = &*f.id;
    let enabled = read_bool(w, id, "Enabled").unwrap_or(true);
    let anchor = format::Anchor::default();
    let point = f.ends[0].as_ref().is_some_and(|e| e.attachment.is_some());
    let record = match f.kind {
        Kind::Emitter => {
            let (texture, sprite) = texture(w, id);
            Record::Emitter(format::Emitter {
                id: 0,
                anchor,
                flags: flag(enabled, format::effect_flags::ENABLED)
                    | flag(point, format::effect_flags::POINT)
                    | flag(read_bool(w, id, "LockedToPart").unwrap_or(false), format::effect_flags::LOCKED)
                    | flag(read_enum(w, id, "ShapeStyle") == Some(1), format::effect_flags::SURFACE),
                rate: read_f32(w, id, "Rate").unwrap_or(20.0),
                lifetime: range(w, id, "Lifetime", [5.0, 10.0]),
                speed: range(w, id, "Speed", [5.0, 5.0]),
                spread: vec2(w, id, "SpreadAngle"),
                rotation: range(w, id, "Rotation", [0.0, 0.0]),
                rot_speed: range(w, id, "RotSpeed", [0.0, 0.0]),
                acceleration: read_vec3(w, id, "Acceleration").unwrap_or([0.0; 3]),
                drag: read_f32(w, id, "Drag").unwrap_or(0.0),
                light_emission: read_f32(w, id, "LightEmission").unwrap_or(0.0),
                light_influence: read_f32(w, id, "LightInfluence").unwrap_or(0.0),
                brightness: read_f32(w, id, "Brightness").unwrap_or(1.0),
                time_scale: read_f32(w, id, "TimeScale").unwrap_or(1.0),
                z_offset: read_f32(w, id, "ZOffset").unwrap_or(0.0),
                shape_partial: read_f32(w, id, "ShapePartial").unwrap_or(1.0),
                direction: enum8(w, id, "EmissionDirection", 1),
                shape: enum8(w, id, "Shape", 0),
                shape_in_out: enum8(w, id, "ShapeInOut", 0),
                orientation: enum8(w, id, "Orientation", 0),
                sprite,
                texture,
                size: seq(w, id, "Size", 1.0),
                transparency: seq(w, id, "Transparency", 0.0),
                color: colors(w, id, "Color"),
            })
        }
        Kind::Fire | Kind::Smoke | Kind::Sparkles => {
            let kind = match f.kind {
                Kind::Fire => format::LegacyKind::Fire,
                Kind::Smoke => format::LegacyKind::Smoke,
                _ => format::LegacyKind::Sparkles,
            };
            let rgb = |key: &str, d: [f32; 3]| rgb8(read_color(w, id, key).unwrap_or(d));
            Record::Legacy(format::Legacy {
                id: 0,
                kind,
                anchor,
                enabled,
                color: match kind {
                    format::LegacyKind::Fire => rgb("Color", [0.925, 0.545, 0.275]),
                    format::LegacyKind::Smoke => rgb("Color", [1.0, 1.0, 1.0]),
                    format::LegacyKind::Sparkles => rgb("SparkleColor", [0.565, 0.098, 1.0]),
                },
                secondary: if kind == format::LegacyKind::Fire { rgb("SecondaryColor", [0.545, 0.314, 0.216]) } else { [0; 3] },
                size: match kind {
                    format::LegacyKind::Fire => read_f32(w, id, "Size").unwrap_or(5.0),
                    format::LegacyKind::Smoke => read_f32(w, id, "Size").unwrap_or(1.0),
                    format::LegacyKind::Sparkles => 0.0,
                },
                heat: match kind {
                    format::LegacyKind::Fire => read_f32(w, id, "Heat").unwrap_or(9.0),
                    format::LegacyKind::Smoke => read_f32(w, id, "RiseVelocity").unwrap_or(1.0),
                    format::LegacyKind::Sparkles => 0.0,
                },
                opacity: if kind == format::LegacyKind::Smoke { read_f32(w, id, "Opacity").unwrap_or(0.5) } else { 0.0 },
                time_scale: read_f32(w, id, "TimeScale").unwrap_or(1.0),
            })
        }
        Kind::Beam => {
            let (texture, _) = texture(w, id);
            Record::Beam(format::Beam {
                id: 0,
                a0: anchor,
                a1: anchor,
                flags: flag(enabled, format::effect_flags::ENABLED)
                    | flag(read_bool(w, id, "FaceCamera").unwrap_or(false), format::effect_flags::FACE_CAMERA)
                    | flag(matches!(read_enum(w, id, "TextureMode"), Some(1 | 2)), format::effect_flags::WRAP),
                width: [read_f32(w, id, "Width0").unwrap_or(1.0), read_f32(w, id, "Width1").unwrap_or(1.0)],
                curve: [read_f32(w, id, "CurveSize0").unwrap_or(0.0), read_f32(w, id, "CurveSize1").unwrap_or(0.0)],
                segments: read_f32(w, id, "Segments").unwrap_or(10.0).clamp(1.0, 1000.0) as u16,
                light_emission: read_f32(w, id, "LightEmission").unwrap_or(0.0),
                light_influence: read_f32(w, id, "LightInfluence").unwrap_or(0.0),
                brightness: read_f32(w, id, "Brightness").unwrap_or(1.0),
                texture_speed: read_f32(w, id, "TextureSpeed").unwrap_or(1.0),
                texture_length: read_f32(w, id, "TextureLength").unwrap_or(1.0),
                z_offset: read_f32(w, id, "ZOffset").unwrap_or(0.0),
                texture,
                color: colors(w, id, "Color"),
                transparency: seq(w, id, "Transparency", 0.5),
            })
        }
        Kind::Trail => {
            let (texture, _) = texture(w, id);
            Record::Trail(format::Trail {
                id: 0,
                a0: anchor,
                a1: anchor,
                flags: flag(enabled, format::effect_flags::ENABLED)
                    | flag(read_bool(w, id, "FaceCamera").unwrap_or(false), format::effect_flags::FACE_CAMERA)
                    | flag(matches!(read_enum(w, id, "TextureMode"), Some(1 | 2)), format::effect_flags::WRAP),
                lifetime: read_f32(w, id, "Lifetime").unwrap_or(2.0),
                min_length: read_f32(w, id, "MinLength").unwrap_or(0.1),
                max_length: read_f32(w, id, "MaxLength").unwrap_or(0.0),
                light_emission: read_f32(w, id, "LightEmission").unwrap_or(0.0),
                light_influence: read_f32(w, id, "LightInfluence").unwrap_or(0.0),
                brightness: read_f32(w, id, "Brightness").unwrap_or(1.0),
                texture_length: read_f32(w, id, "TextureLength").unwrap_or(1.0),
                texture,
                color: colors(w, id, "Color"),
                transparency: seq(w, id, "Transparency", 0.5),
                width_scale: seq(w, id, "WidthScale", 1.0),
            })
        }
    };
    Some(Read { record, offsets: [offset(w, &f.ends[0]), offset(w, &f.ends[1])], at: now })
}

fn set_enabled(record: &mut Record, on: bool) {
    let bits = |f: &mut u16| *f = (*f & !format::effect_flags::ENABLED) | flag(on, format::effect_flags::ENABLED);
    match record {
        Record::Emitter(e) => bits(&mut e.flags),
        Record::Legacy(l) => l.enabled = on,
        Record::Beam(b) => bits(&mut b.flags),
        Record::Trail(t) => bits(&mut t.flags),
        _ => {}
    }
}

fn anchors_mut(record: &mut Record) -> [Option<&mut format::Anchor>; 2] {
    match record {
        Record::Emitter(e) => [Some(&mut e.anchor), None],
        Record::Legacy(l) => [Some(&mut l.anchor), None],
        Record::Beam(b) => [Some(&mut b.a0), Some(&mut b.a1)],
        Record::Trail(t) => [Some(&mut t.a0), Some(&mut t.a1)],
        _ => [None, None],
    }
}

fn set_id(record: &mut Record, eid: u32) {
    match record {
        Record::Emitter(e) => e.id = eid,
        Record::Legacy(l) => l.id = eid,
        Record::Beam(b) => b.id = eid,
        Record::Trail(t) => t.id = eid,
        _ => {}
    }
}

fn compose(slot: &Slot, offset: &Pose) -> Pose {
    let pose = Pose { position: slot.position, rotation: slot.rotation };
    let q = |r: [f32; 4]| glam_free::Quat(r);
    let (position, rotation) = glam_free::mul(pose.position, q(pose.rotation), offset.position, q(offset.rotation));
    Pose { position, rotation }
}

/// Just enough quaternion arithmetic for `compose` (rust-client has no glam).
mod glam_free {
    #[derive(Clone, Copy)]
    pub struct Quat(pub [f32; 4]);

    fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
        let [x, y, z, w] = q;
        let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
        [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
    }

    /// (pa, qa) * (pb, qb).
    pub fn mul(pa: [f32; 3], qa: Quat, pb: [f32; 3], qb: Quat) -> ([f32; 3], [f32; 4]) {
        let r = rotate(qa.0, pb);
        let [ax, ay, az, aw] = qa.0;
        let [bx, by, bz, bw] = qb.0;
        let q = [aw * bx + ax * bw + ay * bz - az * by, aw * by - ax * bz + ay * bw + az * bx, aw * bz + ax * by - ay * bx + az * bw, aw * bw - ax * bx - ay * by - az * bz];
        ([pa[0] + r[0], pa[1] + r[1], pa[2] + r[2]], crate::scene_format::quat::normalize(q))
    }
}

impl EffectScan {
    /// Lists the world's effects on parts the tracker knows (no property reads).
    fn list(&mut self, w: &World, tracker: &Tracker) {
        self.found.clear();
        let end_of = |part: &str, attachment: Option<&str>| -> Option<End> {
            let slot = *tracker.index.get(part)?;
            let uid = tracker.slots[slot as usize].uid;
            Some(End { slot, uid, attachment: attachment.map(Into::into) })
        };
        // The part an effect (or an attachment) hangs from: its parent, or an Attachment's.
        let hang = |parent: &str| -> Option<End> {
            if tracker.index.contains_key(parent) {
                return end_of(parent, None);
            }
            let class = w.nodes.live_class_name(parent)?;
            if class != "Attachment" && class != "Bone" {
                return None;
            }
            let part = w.nodes.live_parent_str(parent)?;
            end_of(&part, Some(parent))
        };
        for (class, kind) in CLASSES {
            for id in w.nodes.live_class_ids(class) {
                if self.found.len() >= MAX_LISTED {
                    return;
                }
                let ends = if kind.ribbon() {
                    let at = |key: &str| read_ref(w, id, key).and_then(|a| {
                        if w.nodes.live_class_name(&a).is_some_and(|c| c == "Attachment" || c == "Bone") {
                            let part = w.nodes.live_parent_str(&a)?;
                            end_of(&part, Some(&a))
                        } else {
                            None
                        }
                    });
                    match (at("Attachment0"), at("Attachment1")) {
                        (Some(a), Some(b)) => [Some(a), Some(b)],
                        _ => continue,
                    }
                } else {
                    let Some(parent) = w.nodes.live_parent_str(id) else { continue };
                    match hang(&parent) {
                        Some(end) => [Some(end), None],
                        None => continue,
                    }
                };
                self.found.push(Found { id: id.into(), kind, ends });
            }
        }
    }
}

impl View {
    /// The effects part of a frame: what entered, changed or left the view.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_effects(
        &mut self,
        tracker: &Tracker,
        w: &World,
        writer: &mut Writer,
        pending: &mut Pending,
        sent_parts: &HashMap<u32, u32>,
        focus: [f32; 3],
        now: Instant,
    ) {
        let scan = &mut self.effects;
        if scan.listed_at.is_none_or(|at| now.duration_since(at) >= LIST_EVERY) {
            scan.list(w, tracker);
            scan.listed_at = Some(now);
        }
        let radius = self.settings.radius;
        // In view: every end on a live part, the first near the focus; the nearest first.
        let mut near: Vec<(f32, usize)> = Vec::new();
        for (i, f) in scan.found.iter().enumerate() {
            let live = w.nodes.is_live(&f.id) && f.ends.iter().flatten().all(|e| tracker.slots.get(e.slot as usize).is_some_and(|s| s.uid == e.uid && s.known));
            if !live {
                continue;
            }
            let s = &tracker.slots[f.ends[0].as_ref().unwrap().slot as usize];
            let d = (0..3).map(|k| (s.position[k] - focus[k]).powi(2)).sum::<f32>().sqrt() - s.radius;
            let shown = self.committed.effects.contains_key(&f.id);
            if d <= if shown { radius * STAY } else { radius } {
                near.push((if shown { d * 0.95 } else { d }, i));
            }
        }
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.truncate(MAX_EFFECTS);
        let wanted: HashSet<&str> = near.iter().map(|&(_, i)| &*scan.found[i].id).collect();

        // What left.
        let mut gone: Vec<(Box<str>, u32)> = self.committed.effects.iter().filter(|(k, _)| !wanted.contains(&***k)).map(|(k, s)| (k.clone(), s.eid)).collect();
        gone.sort_by_key(|g| g.1);
        for (key, eid) in gone {
            if !writer.push(&Record::EffectDel { id: eid }) {
                return;
            }
            pending.ops.push(Op::Effect(key, None));
        }
        scan.eids.retain(|k, _| wanted.contains(&**k) || self.committed.effects.contains_key(k));

        // Properties: new ones first, then the oldest reads, a few per pull; Enabled every pull.
        let (mut fresh, mut stale) = (0usize, 0usize);
        for &(_, i) in &near {
            let f = &scan.found[i];
            let due = match scan.read.get(&f.id) {
                None => {
                    fresh += 1;
                    fresh <= NEW_READS
                }
                Some(r) if now.duration_since(r.at) >= READ_EVERY => {
                    stale += 1;
                    stale <= OLD_READS
                }
                Some(_) => false,
            };
            if due {
                if let Some(r) = read(w, f, now) {
                    scan.read.insert(f.id.clone(), r);
                }
            } else if let Some(r) = scan.read.get_mut(&f.id) {
                let on = read_bool(w, &f.id, "Enabled").unwrap_or(true);
                set_enabled(&mut r.record, on);
            }
        }
        if scan.read.len() > 4 * MAX_EFFECTS {
            let keep: HashSet<Box<str>> = near.iter().map(|&(_, i)| scan.found[i].id.clone()).collect();
            scan.read.retain(|k, _| keep.contains(k));
        }

        // The records: anchors on parts the viewer has (as of this frame) move with them; a part
        // leaving in this frame isn't one to anchor to.
        let leaving: HashSet<u32> = pending.ops.iter().filter_map(|op| if let Op::Part(s, None) = op { Some(*s) } else { None }).collect();
        let committed_parts = &self.committed.parts;
        let has = |slot: u32, uid: u64| -> Option<u32> {
            if leaving.contains(&slot) {
                return None;
            }
            sent_parts.get(&slot).copied().or_else(|| committed_parts.get(&slot).filter(|p| p.uid == uid).map(|p| p.eid))
        };
        let mut bytes = Vec::with_capacity(512);
        for &(_, i) in &near {
            let f = &scan.found[i];
            let Some(r) = scan.read.get(&f.id) else { continue };
            let mut record = r.record.clone();
            let mut poses = [Pose::IDENTITY; 2];
            let mut free = false;
            for (k, anchor) in anchors_mut(&mut record).into_iter().enumerate() {
                let (Some(anchor), Some(end)) = (anchor, f.ends[k].as_ref()) else { continue };
                let s = &tracker.slots[end.slot as usize];
                anchor.size = s.half.map(|h| h * 2.0);
                match has(end.slot, end.uid) {
                    Some(eid) => {
                        anchor.part = eid;
                        anchor.offset = r.offsets[k];
                    }
                    None => {
                        anchor.part = 0;
                        poses[k] = compose(s, &r.offsets[k]);
                        free = true;
                    }
                }
            }
            format::payload_bytes(&record, &mut bytes);
            let hash = hash_of(&bytes);
            let pose = if free {
                let (a, b) = (packed_pose(poses[0].position, poses[0].rotation), packed_pose(poses[1].position, poses[1].rotation));
                hash_of((a.0.map(|v| (v * 100.0) as i64), a.1, b.0.map(|v| (v * 100.0) as i64), b.1))
            } else {
                0
            };
            let shown = self.committed.effects.get(&f.id).copied();
            if shown.is_some_and(|s| s.hash == hash && s.pose == pose) {
                continue;
            }
            let eid = match (shown, scan.eids.get(&f.id)) {
                (Some(s), _) => s.eid,
                (None, Some(&eid)) => eid,
                (None, None) => {
                    scan.next_eid += 1;
                    scan.eids.insert(f.id.clone(), scan.next_eid);
                    scan.next_eid
                }
            };
            set_id(&mut record, eid);
            if shown.is_some_and(|s| s.hash == hash) {
                // Only a part-less anchor moved.
                if !writer.push(&Record::EffectPose { id: eid, a0: poses[0], a1: poses[1] }) {
                    return;
                }
            } else {
                for (k, anchor) in anchors_mut(&mut record).into_iter().enumerate() {
                    if let Some(anchor) = anchor.filter(|a| a.part == 0) {
                        anchor.offset = poses[k];
                    }
                }
                if !writer.push(&record) {
                    return;
                }
            }
            pending.ops.push(Op::Effect(f.id.clone(), Some(ShownEffect { eid, hash, pose })));
        }
    }
}
