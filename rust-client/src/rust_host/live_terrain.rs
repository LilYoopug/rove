//! Smooth terrain for the live 3D view (`caps: ["terrain"]`, record layouts
//! in render/format/src/terrain.rs).
//!
//! The server replicates Workspace.Terrain as cluster packets (id 141), which
//! the session keeps as received (`save_game::terrain`, the same packets
//! `saveinstance` writes Terrain.SmoothGrid from). `Feed` reads them in
//! order, a bounded slice per pull, into blocks of 16^3 voxels (64 studs a
//! side) kept as the stream's runs; `TerrainView` sends each subscription the
//! blocks around its focus, nearest first, within a share of the frame's byte
//! budget, and drops the ones that left its range. Nothing here runs Luau or
//! touches what a game can see: the packets are only read.
//!
//! What isn't drawn: coarse LOD chunks (streaming games send far terrain as
//! level-3 chunks; only full-resolution chunks are kept), grids sent as
//! voxel-grid fragments (`save_game::terrain` doesn't decode them), packets
//! past the session's store limit, and terrain a LocalScript edits on the
//! client (Terrain:FillBlock and the like write the script-side grid, not the
//! replicated one).
use super::world::World;
use crate::save_game::terrain as store;
use crate::scene_format::{terrain as ft, Record, Writer};
use std::collections::HashMap;
use std::time::Instant;

/// Packets read per slice (each is decoded at once).
const PACKETS_PER_SLICE: usize = 8;
/// Runs bytes the feed holds at most; past it new blocks are left out.
const FEED_LIMIT: usize = 48 * 1024 * 1024;
/// Terrain is sent this far from the focus: twice the part radius, within
/// these bounds (studs).
const MIN_RADIUS: f32 = 512.0;
const MAX_RADIUS: f32 = 2048.0;
/// A block in view leaves only beyond this many times the radius.
const STAY: f32 = 1.15;
/// The share of a frame's bytes terrain may take.
const FRAME_SHARE: usize = 3;

#[derive(Clone, Debug)]
struct Block {
    /// The feed's revision when it last changed.
    rev: u64,
    /// Empty: the block is all air now (kept so views drop it).
    runs: Box<[u8]>,
}

/// What the feed has read, for `scene.pull`'s stats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FeedStats {
    pub packets: u64,
    pub failed: u64,
    pub chunks: u64,
    pub blocks: usize,
    pub bytes: usize,
    pub over_limit: u64,
}

/// The session's terrain as blocks, read from the kept cluster packets.
#[derive(Default)]
pub(crate) struct Feed {
    epoch: u64,
    next: usize,
    blocks: HashMap<[i32; 3], Block>,
    rev: u64,
    pub(crate) stats: FeedStats,
}

fn convert(v: store::Voxel) -> ft::Voxel {
    // Custom material slots (23-63) are variants of a base material the
    // stream doesn't know: draw them as Grass, as the legacy voxel view reads them.
    let material = if v.material as usize >= ft::MATERIAL_COUNT { 2 } else { v.material };
    ft::Voxel { material, solid: v.solid, water: v.water }.normal()
}

impl Feed {
    pub(crate) fn new() -> Self {
        Feed::default()
    }

    /// The feed's revision: it goes up whenever a block changes.
    pub(crate) fn revision(&self) -> u64 {
        self.rev
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Reads packets that arrived since the last call until `deadline`.
    /// True when it read them all.
    pub(crate) fn advance(&mut self, deadline: Instant) -> bool {
        loop {
            let (epoch, from, packets) = store::packets_since(self.epoch, self.next, PACKETS_PER_SLICE);
            if epoch != self.epoch {
                // A new session's store (a teleport): start over.
                self.epoch = epoch;
                self.next = from;
                if !self.blocks.is_empty() {
                    self.rev += 1;
                    let rev = self.rev;
                    for b in self.blocks.values_mut() {
                        b.runs = Box::new([]);
                        b.rev = rev;
                    }
                }
                self.stats.bytes = 0;
            }
            if packets.is_empty() {
                return true;
            }
            for packet in &packets {
                self.next += 1;
                self.apply_packet(packet);
            }
            if Instant::now() >= deadline {
                return false;
            }
        }
    }

    pub(crate) fn apply_packet(&mut self, packet: &[u8]) {
        self.stats.packets += 1;
        match store::cluster_chunks(packet) {
            Ok(chunks) => {
                for (log2, position, cells) in chunks {
                    self.stats.chunks += 1;
                    self.apply_chunk(log2, position, cells.as_deref());
                }
            }
            Err(_) => self.stats.failed += 1,
        }
        self.stats.blocks = self.blocks.values().filter(|b| !b.runs.is_empty()).count();
    }

    fn put(&mut self, key: [i32; 3], voxels: &[ft::Voxel]) {
        let air = voxels.iter().all(|v| *v == ft::Voxel::AIR);
        let runs: Box<[u8]> = if air { Box::new([]) } else { ft::encode_runs(voxels).into_boxed_slice() };
        let old = self.blocks.get(&key).map_or(0, |b| b.runs.len());
        if old == 0 && air && !self.blocks.contains_key(&key) {
            return;
        }
        if old == 0 && !air && self.stats.bytes + runs.len() > FEED_LIMIT {
            self.stats.over_limit += 1;
            return;
        }
        if self.blocks.get(&key).is_some_and(|b| b.runs == runs) {
            return;
        }
        self.stats.bytes = self.stats.bytes + runs.len() - old;
        self.rev += 1;
        self.blocks.insert(key, Block { rev: self.rev, runs });
    }

    fn voxels_of(&self, key: [i32; 3]) -> Vec<ft::Voxel> {
        let mut out = vec![ft::Voxel::AIR; ft::BLOCK_VOXELS];
        if let Some(b) = self.blocks.get(&key).filter(|b| !b.runs.is_empty()) {
            ft::decode_runs(&b.runs, &mut out);
        }
        out
    }

    /// One chunk of `2^log2` voxels a side at `position` (units of its side).
    fn apply_chunk(&mut self, log2: u8, position: [i32; 3], cells: Option<&[store::Voxel]>) {
        let side = 1i64 << log2;
        let origin = position.map(|c| i64::from(c) * side);
        let b = ft::BLOCK as i64;
        if side >= b {
            // Whole blocks (aligned: a chunk's side is a power of two).
            let per = side / b;
            for by in 0..per {
                for bz in 0..per {
                    for bx in 0..per {
                        let base = [origin[0] + bx * b, origin[1] + by * b, origin[2] + bz * b];
                        let key = base.map(|v| v.div_euclid(b) as i32);
                        let mut voxels = vec![ft::Voxel::AIR; ft::BLOCK_VOXELS];
                        if let Some(cells) = cells {
                            for y in 0..b {
                                for z in 0..b {
                                    for x in 0..b {
                                        let (cx, cy, cz) = (bx * b + x, by * b + y, bz * b + z);
                                        let i = (cx + side * (cz + side * cy)) as usize;
                                        voxels[ft::index(x as usize, y as usize, z as usize)] = convert(cells[i]);
                                    }
                                }
                            }
                        }
                        self.put(key, &voxels);
                    }
                }
            }
            return;
        }
        // Part of one block: patch it.
        let key = origin.map(|v| v.div_euclid(b) as i32);
        let local = origin.map(|v| v.rem_euclid(b) as usize);
        let mut voxels = self.voxels_of(key);
        let s = side as usize;
        for y in 0..s {
            for z in 0..s {
                for x in 0..s {
                    let v = cells.map_or(ft::Voxel::AIR, |c| convert(c[x + s * (z + s * y)]));
                    voxels[ft::index(local[0] + x, local[1] + y, local[2] + z)] = v;
                }
            }
        }
        self.put(key, &voxels);
    }
}

/// `Terrain`'s look, read from the world (never Luau).
pub(crate) fn look(w: &World) -> Option<ft::TerrainLook> {
    let workspace = w.services.get("Workspace")?;
    let id = w.first_child_of_class(workspace, "Terrain")?;
    let mut look = ft::TerrainLook::default();
    let prop = |key: &str| super::world::get_property_from_world(w, &id, key).ok().filter(|v| !v.is_null());
    let num = |key: &str| prop(key).and_then(|v| v.as_f64()).filter(|n| n.is_finite()).map(|n| n as f32);
    let unit = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some(c) = prop("WaterColor").and_then(|v| {
        let a = v.get("$color3")?.as_array()?.clone();
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    }) {
        look.water_color = c.map(|v| unit(v as f32));
    }
    if let Some(v) = num("WaterTransparency") {
        look.water_transparency = unit(v);
    }
    if let Some(v) = num("WaterReflectance") {
        look.water_reflectance = unit(v);
    }
    look.wave_size = num("WaterWaveSize").map_or(look.wave_size, |v| v.clamp(0.0, 1.0));
    look.wave_speed = num("WaterWaveSpeed").map_or(look.wave_speed, |v| v.clamp(0.0, 100.0));
    if let Some(bytes) = prop("MaterialColors").as_ref().and_then(super::saved_properties::bytes_of).filter(|b| b.len() == 3 * ft::MATERIAL_COUNT) {
        for (i, c) in look.colors.iter_mut().enumerate().skip(2) {
            c.copy_from_slice(&bytes[3 * i..3 * i + 3]);
        }
    }
    Some(look)
}

fn look_hash(l: &ft::TerrainLook) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (l.water_color, l.water_transparency, l.water_reflectance, l.wave_size.to_bits(), l.wave_speed.to_bits(), l.colors).hash(&mut h);
    h.finish()
}

/// The studs from `point` to a block's box.
fn block_distance(key: [i32; 3], point: [f32; 3]) -> f32 {
    let mut d2 = 0.0;
    for k in 0..3 {
        let lo = key[k] as f32 * ft::BLOCK_STUDS;
        let hi = lo + ft::BLOCK_STUDS;
        let d = if point[k] < lo { lo - point[k] } else if point[k] > hi { point[k] - hi } else { 0.0 };
        d2 += d * d;
    }
    d2.sqrt()
}

pub(crate) fn radius_for(part_radius: f32) -> f32 {
    (part_radius * 2.0).clamp(MIN_RADIUS, MAX_RADIUS)
}

/// One subscription's terrain: what the viewer holds (as of the frame it
/// acknowledged) and what the frame on its way changes.
#[derive(Default)]
pub(crate) struct TerrainView {
    committed: HashMap<[i32; 3], u64>,
    look: Option<u64>,
    pending: Vec<([i32; 3], Option<u64>)>,
    pending_look: Option<u64>,
    /// The last build sent everything in range at this feed revision and
    /// focus: nothing to do until either moves.
    settled: Option<(u64, [f32; 3], f32)>,
}

/// What one build did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sent {
    pub blocks: usize,
    pub deleted: usize,
    pub bytes: usize,
    /// Blocks in range still to send (they didn't fit).
    pub waiting: usize,
}

impl TerrainView {
    pub(crate) fn restart(&mut self) {
        *self = TerrainView::default();
    }

    pub(crate) fn commit(&mut self) {
        for (key, rev) in self.pending.drain(..) {
            match rev {
                Some(rev) => self.committed.insert(key, rev),
                None => self.committed.remove(&key),
            };
        }
        if self.pending_look.is_some() {
            self.look = self.pending_look.take();
        }
    }

    /// The frame on its way was lost: forget what it carried.
    pub(crate) fn drop_pending(&mut self) {
        self.pending.clear();
        self.pending_look = None;
        self.settled = None;
    }

    pub(crate) fn held(&self) -> usize {
        self.committed.len()
    }

    /// Writes the records that bring the viewer's terrain to the feed's
    /// around `focus`, within a third of the frame's budget (at least one
    /// block). The answer's `waiting` asks for another pull.
    pub(crate) fn build(&mut self, feed: &Feed, look: Option<ft::TerrainLook>, writer: &mut Writer, focus: [f32; 3], radius: f32, full: &mut bool) -> Sent {
        let mut sent = Sent::default();
        self.pending.clear();
        self.pending_look = None;
        if let Some(look) = look {
            let hash = look_hash(&look);
            if self.look != Some(hash) {
                if writer.push(&Record::Terrain(look)) {
                    self.pending_look = Some(hash);
                } else {
                    *full = true;
                }
            }
        }
        let rev = feed.revision();
        if let Some((r, f, rad)) = self.settled {
            let moved = (0..3).any(|k| (f[k] - focus[k]).abs() > 16.0);
            if r == rev && !moved && rad == radius {
                return sent;
            }
        }
        let start = writer.len();
        let share = (writer.len() + writer.room()) / FRAME_SHARE;
        // Blocks the viewer drops: gone, emptied, or out of range.
        let mut gone: Vec<[i32; 3]> = self
            .committed
            .keys()
            .filter(|key| {
                let b = feed.blocks.get(*key);
                b.is_none_or(|b| b.runs.is_empty()) || block_distance(**key, focus) > radius * STAY
            })
            .copied()
            .collect();
        gone.sort_unstable();
        for key in gone {
            if !writer.push(&Record::TerrainDel { key }) {
                *full = true;
                sent.waiting += 1;
                break;
            }
            self.pending.push((key, None));
            sent.deleted += 1;
        }
        // Blocks in range the viewer lacks or holds an older copy of, nearest first.
        let mut want: Vec<(f32, [i32; 3])> = feed
            .blocks
            .iter()
            .filter(|(key, b)| !b.runs.is_empty() && self.committed.get(*key) != Some(&b.rev))
            .filter_map(|(key, _)| {
                let d = block_distance(*key, focus);
                let held = self.committed.contains_key(key);
                (d <= if held { radius * STAY } else { radius }).then_some((d, *key))
            })
            .collect();
        want.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (n, (_, key)) in want.iter().enumerate() {
            let b = &feed.blocks[key];
            let over = writer.len() - start + b.runs.len() + 15 > share && sent.blocks > 0;
            if *full || over || !writer.push(&Record::TerrainBlock { key: *key, runs: b.runs.to_vec() }) {
                *full = *full || !over;
                sent.waiting = want.len() - n;
                break;
            }
            self.pending.push((*key, Some(b.rev)));
            sent.blocks += 1;
        }
        sent.bytes = writer.len() - start;
        self.settled = (sent.waiting == 0).then_some((rev, focus, radius));
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_format::{self as format, Frame, Scene};

    /// A non-streaming cluster packet holding `raw` chunk entries.
    fn packet(raw: &[u8]) -> Vec<u8> {
        let frame = zstd::bulk::compress(raw, 3).unwrap();
        let mut out = vec![0x8d, 0x01, 0x49, 0xe1, 0x09, 0x00];
        out.extend((frame.len() as u32).to_le_bytes());
        out.extend((raw.len() as u32).to_le_bytes());
        out.extend(frame);
        out
    }

    /// One entry: `2^log2` voxels a side at chunk position `pos`, every voxel
    /// `material` at `occupancy` (None: an empty chunk), no change boxes.
    fn entry(raw: &mut Vec<u8>, last: &mut [i32; 3], log2: u8, pos: [i32; 3], fill: Option<(u8, u8)>) {
        raw.push(log2 | (2 << 4));
        for k in 0..3 {
            raw.extend((pos[k] - last[k]).to_le_bytes());
        }
        *last = pos;
        match fill {
            None => raw.push(1),
            Some((material, occupancy)) => {
                raw.push(0);
                let mut left = 1usize << (3 * log2 as usize);
                while left > 0 {
                    let n = left.min(256);
                    let mut flag = material;
                    if occupancy != 255 {
                        flag |= 0x40;
                    }
                    if n > 1 {
                        flag |= 0x80;
                    }
                    raw.push(flag);
                    if occupancy != 255 {
                        raw.push(occupancy);
                    }
                    if n > 1 {
                        raw.push((n - 1) as u8);
                    }
                    left -= n;
                }
            }
        }
        raw.push(0);
    }

    fn view_frame(view: &mut TerrainView, feed: &Feed, focus: [f32; 3], limit: usize) -> (Frame, Sent) {
        let mut writer = Writer::new(0, 1, 1, limit);
        let mut full = false;
        let sent = view.build(feed, Some(ft::TerrainLook::default()), &mut writer, focus, 600.0, &mut full);
        (format::decode(&writer.finish()).unwrap(), sent)
    }

    #[test]
    fn cluster_chunks_become_blocks_and_small_edits_patch_them() {
        let mut feed = Feed::new();
        let mut raw = Vec::new();
        let mut last = [0; 3];
        // Two 16^3 chunks of rock, one 32^3 of grass (8 blocks), and an empty one.
        entry(&mut raw, &mut last, 4, [0, 0, 0], Some((8, 255)));
        entry(&mut raw, &mut last, 4, [1, 0, 0], Some((8, 128)));
        entry(&mut raw, &mut last, 5, [2, -1, 2], Some((2, 255)));
        entry(&mut raw, &mut last, 4, [9, 9, 9], None);
        feed.apply_packet(&packet(&raw));
        assert_eq!((feed.stats.packets, feed.stats.failed, feed.stats.blocks), (1, 0, 10));
        let mut v = vec![ft::Voxel::AIR; ft::BLOCK_VOXELS];
        assert!(ft::decode_runs(&feed.blocks[&[1, 0, 0]].runs, &mut v));
        assert!(v.iter().all(|v| *v == ft::Voxel { material: 8, solid: 128, water: 0 }));
        assert!(feed.blocks.contains_key(&[5, -2, 5]));
        // A 2^3 edit of air inside block (0,0,0) at voxel (6,6,6).
        let rev = feed.revision();
        let mut raw = Vec::new();
        let mut last = [0; 3];
        entry(&mut raw, &mut last, 1, [3, 3, 3], None);
        feed.apply_packet(&packet(&raw));
        assert!(feed.revision() > rev);
        assert!(ft::decode_runs(&feed.blocks[&[0, 0, 0]].runs, &mut v));
        assert_eq!(v[ft::index(6, 6, 6)], ft::Voxel::AIR);
        assert_eq!(v[ft::index(5, 6, 6)].material, 8);
        // Clearing a whole block leaves a tombstone (views drop it).
        let mut raw = Vec::new();
        let mut last = [0; 3];
        entry(&mut raw, &mut last, 4, [1, 0, 0], None);
        feed.apply_packet(&packet(&raw));
        assert!(feed.blocks[&[1, 0, 0]].runs.is_empty());
        assert_eq!(feed.stats.blocks, 9);
        // Damaged packets are counted, not fatal.
        feed.apply_packet(&[141, 0, 1, 2]);
        assert_eq!(feed.stats.failed, 1);
    }

    #[test]
    fn views_get_the_nearest_blocks_first_within_their_share_and_drop_what_leaves() {
        let mut feed = Feed::new();
        let mut raw = Vec::new();
        let mut last = [0; 3];
        for x in -8..8 {
            for z in -8..8 {
                entry(&mut raw, &mut last, 4, [x, -1, z], Some(((2 + (x + z).rem_euclid(5)) as u8, 200)));
            }
        }
        feed.apply_packet(&packet(&raw));
        assert_eq!(feed.stats.blocks, 256);
        let mut view = TerrainView::default();
        let mut scene = Scene::new();
        // A small frame: a third of it for terrain, so it takes several pulls.
        let (frame, sent) = view_frame(&mut view, &feed, [0.0, 0.0, 0.0], 4096);
        assert!(sent.blocks >= 1 && sent.waiting > 0, "{sent:?}");
        assert!(sent.bytes <= 4096 / 3 + 64);
        scene.apply(&frame);
        // The nearest came first: no block left behind is nearer than one sent.
        let sent_far = scene.terrain.blocks.keys().map(|k| block_distance(*k, [0.0; 3])).fold(0.0f32, f32::max);
        let unsent_near = feed.blocks.keys().filter(|k| !scene.terrain.blocks.contains_key(*k)).map(|k| block_distance(*k, [0.0; 3])).fold(f32::INFINITY, f32::min);
        assert!(sent_far <= unsent_near, "sent up to {sent_far}, left one at {unsent_near}");
        assert!(scene.terrain.blocks.keys().any(|k| block_distance(*k, [0.0; 3]) < 1.0));
        view.commit();
        let mut pulls = 1;
        loop {
            let (frame, sent) = view_frame(&mut view, &feed, [0.0, 0.0, 0.0], 64 * 1024);
            scene.apply(&frame);
            view.commit();
            pulls += 1;
            if sent.waiting == 0 {
                break;
            }
            assert!(pulls < 100);
        }
        // Everything within 600 studs of the origin, nothing beyond.
        let expect = feed.blocks.keys().filter(|k| block_distance(**k, [0.0; 3]) <= 600.0).count();
        assert_eq!(scene.terrain.blocks.len(), expect);
        assert_eq!(view.held(), expect);
        // Settled: the next build writes nothing but the look (already held).
        let (frame, sent) = view_frame(&mut view, &feed, [0.0, 0.0, 0.0], 64 * 1024);
        assert_eq!((frame.records.len(), sent), (0, Sent::default()));
        // Far away: the old blocks leave.
        let (frame, sent) = view_frame(&mut view, &feed, [5000.0, 0.0, 0.0], 64 * 1024);
        scene.apply(&frame);
        view.commit();
        assert_eq!(sent.deleted, expect);
        assert!(scene.terrain.blocks.is_empty());
    }

    #[test]
    fn a_lost_frame_is_sent_again_and_an_emptied_block_leaves() {
        let mut feed = Feed::new();
        let mut raw = Vec::new();
        let mut last = [0; 3];
        entry(&mut raw, &mut last, 4, [0, 0, 0], Some((6, 255)));
        feed.apply_packet(&packet(&raw));
        let mut view = TerrainView::default();
        let (frame, _) = view_frame(&mut view, &feed, [0.0; 3], 64 * 1024);
        assert_eq!(frame.records.len(), 2);
        // Lost: nothing was committed; the next build sends it again.
        view.drop_pending();
        let (frame, _) = view_frame(&mut view, &feed, [0.0; 3], 64 * 1024);
        assert!(frame.records.iter().any(|r| matches!(r, Record::TerrainBlock { .. })));
        view.commit();
        let mut raw = Vec::new();
        let mut last = [0; 3];
        entry(&mut raw, &mut last, 4, [0, 0, 0], None);
        feed.apply_packet(&packet(&raw));
        let (frame, sent) = view_frame(&mut view, &feed, [0.0; 3], 64 * 1024);
        assert_eq!(sent.deleted, 1);
        assert_eq!(frame.records, vec![Record::TerrainDel { key: [0, 0, 0] }]);
    }
}
