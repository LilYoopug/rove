//! Smooth terrain: the stream's voxel blocks (`format::terrain`) meshed on
//! the CPU and drawn with the parts' pipeline.
//!
//! Blocks are grouped into regions of 2 x 2 x 2 blocks (32 voxels, 128 studs
//! a side, like Roblox's own terrain chunks). A region is meshed with surface
//! nets on the voxels' solid occupancy (the surface where it crosses one
//! half, so a full voxel beside air ends at the voxel's face and a lone voxel
//! is a 4-stud blob, as Roblox draws them), with smooth normals from the
//! occupancy's gradient. Faces take the material of the voxel they belong
//! to, except where a material edge cuts a quad's corner: that triangle takes
//! the corner's material, so edges across the voxel grid follow the
//! triangles' diagonals instead of stepping (`paint_quad`); a region becomes one
//! mesh per material, drawn as an instance with that material's `Terrain.MaterialColors` colour and the parts'
//! procedural pattern for it. Water is a separate mesh: where a wet voxel
//! meets air, drawn see-through with `WaterColor` and `WaterTransparency`,
//! its normals rippled (and, above Low, its surface moved) by waves of
//! `WaterWaveSize` and `WaterWaveSpeed` in the shader (`CLASS_WATER`).
//!
//! The work is bounded per frame: the nearest regions that changed (or came
//! into range) are meshed first, a few each frame by quality; regions beyond
//! the quality's draw distance are dropped from the GPU and meshed again if
//! they come back. Rays (the camera, click-to-walk, the predicted character's
//! ground) stop at the terrain's surface (`raycast`).

use crate::draw::Instance;
use crate::materials;
use crate::meshes::{CpuMesh, MeshKey, Vertex};
use crate::Quality;
use glam::Vec3;
use rove_scene_format::terrain::{self as ft, TerrainLook, TerrainState, Voxel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Blocks per region side.
pub const REGION_BLOCKS: i32 = 2;
/// Voxels per region side.
pub const REGION: usize = ft::BLOCK * REGION_BLOCKS as usize;
/// Studs per region side.
pub const REGION_STUDS: f32 = ft::VOXEL_STUDS * REGION as f32;
/// The lighting class water is drawn with (the shader's `CLASS_WATER`).
pub const CLASS_WATER: u8 = 8;
/// The material index water meshes are keyed by.
const WATER_MESH: u8 = ft::WATER;
/// Decoded blocks kept for meshing and rays.
const CACHE_BLOCKS: usize = 160;
/// Occupancy where the surface is.
const ISO: f32 = 0.5;
/// The least water (of 255) a ground voxel needs for the water's surface to
/// go over it. Small on purpose: the water then reaches just as far as the
/// ground stays under its level, so the shore is where the two surfaces cross
/// (a smooth line) rather than the edge of the last voxel of open water.
const SHORE_WATER: u8 = 4;

/// What each quality does with terrain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    /// Regions meshed per frame at most.
    pub regions_per_frame: usize,
    /// Studs from the camera terrain is drawn to.
    pub distance: f32,
    /// Water surfaces move (else only their normals ripple).
    pub moving_water: bool,
}

pub fn budget(quality: Quality) -> Budget {
    match quality {
        Quality::Low => Budget { regions_per_frame: 1, distance: 512.0, moving_water: false },
        Quality::Medium => Budget { regions_per_frame: 2, distance: 1024.0, moving_water: true },
        Quality::High => Budget { regions_per_frame: 4, distance: 2048.0, moving_water: true },
    }
}

/// The region a block is in.
pub fn region_of(block: [i32; 3]) -> [i32; 3] {
    block.map(|v| v.div_euclid(REGION_BLOCKS))
}

/// A region's corner, studs.
pub fn region_origin(region: [i32; 3]) -> Vec3 {
    Vec3::new(region[0] as f32, region[1] as f32, region[2] as f32) * REGION_STUDS
}

/// The mesh key of one region's material.
pub fn mesh_key(region: [i32; 3], material: u8) -> MeshKey {
    let p = |v: i32| (v as i64 as u64) & 0x7ffff;
    MeshKey::Terrain((p(region[0]) << 43) | (p(region[1]) << 24) | (p(region[2]) << 5) | (material as u64 & 0x1f))
}

/// The view's numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerrainStats {
    pub blocks: u32,
    pub regions: u32,
    /// Regions still to mesh in range.
    pub waiting: u32,
    pub triangles: u64,
    /// CPU bytes of the meshes on the GPU (vertices + indices).
    pub bytes: u64,
}

#[derive(Clone, Debug, Default)]
struct Region {
    /// (material index, mesh key, triangles, bytes)
    parts: Vec<(u8, MeshKey, u32, u64)>,
}

/// Decoded blocks, by key (cleared whole when full).
#[derive(Default)]
struct Cache {
    blocks: HashMap<[i32; 3], Rc<[Voxel]>>,
}

impl Cache {
    fn get(&mut self, state: &TerrainState, key: [i32; 3]) -> Option<Rc<[Voxel]>> {
        if let Some(b) = self.blocks.get(&key) {
            return Some(b.clone());
        }
        let runs = state.blocks.get(&key)?;
        let mut voxels = vec![Voxel::AIR; ft::BLOCK_VOXELS];
        ft::decode_runs(runs, &mut voxels);
        if self.blocks.len() >= CACHE_BLOCKS {
            self.blocks.clear();
        }
        let rc: Rc<[Voxel]> = voxels.into();
        self.blocks.insert(key, rc.clone());
        Some(rc)
    }

    /// One voxel in world voxel coordinates (air where no block is).
    fn voxel(&mut self, state: &TerrainState, v: [i32; 3]) -> Voxel {
        let b = ft::BLOCK as i32;
        let key = v.map(|c| c.div_euclid(b));
        match self.get(state, key) {
            Some(block) => {
                let l = v.map(|c| c.rem_euclid(b) as usize);
                block[ft::index(l[0], l[1], l[2])]
            }
            None => Voxel::AIR,
        }
    }
}

/// The CPU side of the terrain: which regions are meshed, which need it,
/// and the GPU changes the next frame makes.
#[derive(Default)]
pub struct TerrainView {
    regions: HashMap<[i32; 3], Region>,
    /// Regions with blocks whose mesh is stale or missing.
    dirty: HashSet<[i32; 3]>,
    /// Mesh uploads (Some) and removals (None) for the renderer.
    pub uploads: Vec<(MeshKey, Option<CpuMesh>)>,
    cache: RefCell<Cache>,
    pub stats: TerrainStats,
}

fn solid_of(v: Voxel) -> f32 {
    if v.material == ft::AIR || v.material == ft::WATER {
        0.0
    } else {
        v.solid as f32 / 255.0
    }
}

fn wet_of(v: Voxel) -> f32 {
    v.water as f32 / 255.0
}

impl TerrainView {
    pub fn new() -> Self {
        TerrainView::default()
    }

    /// Everything goes (a reset): the meshes leave the GPU.
    pub fn clear(&mut self) {
        for (_, r) in self.regions.drain() {
            for (_, key, _, _) in r.parts {
                self.uploads.push((key, None));
            }
        }
        self.dirty.clear();
        self.cache.borrow_mut().blocks.clear();
        self.stats = TerrainStats::default();
    }

    /// A block changed (arrived, replaced or left): its region and the
    /// regions whose meshes read its voxels need meshing again.
    pub fn block_changed(&mut self, key: [i32; 3]) {
        self.cache.borrow_mut().blocks.remove(&key);
        for dy in -1..=1 {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.dirty.insert(region_of([key[0] + dx, key[1] + dy, key[2] + dz]));
                }
            }
        }
    }

    fn drop_region(&mut self, region: [i32; 3]) {
        if let Some(r) = self.regions.remove(&region) {
            for (_, key, _, _) in r.parts {
                self.uploads.push((key, None));
            }
        }
    }

    /// Whether a region has faces to draw: blocks of its own, or on its high
    /// sides (it draws the faces between its voxels and those).
    fn has_blocks(state: &TerrainState, region: [i32; 3]) -> bool {
        let base = region.map(|v| v * REGION_BLOCKS);
        let r = 0..=REGION_BLOCKS;
        r.clone().any(|y| r.clone().any(|z| r.clone().any(|x| state.blocks.contains_key(&[base[0] + x, base[1] + y, base[2] + z]))))
    }

    /// One frame's meshing: the nearest stale regions within the quality's
    /// distance of `eye`, a few at most; and regions beyond it leave.
    pub fn step(&mut self, state: &TerrainState, eye: Vec3, quality: Quality) {
        let budget = budget(quality);
        let centre = |r: [i32; 3]| region_origin(r) + Vec3::splat(REGION_STUDS * 0.5);
        let reach = budget.distance + REGION_STUDS;
        // Out of range: off the GPU, meshed again when it comes back.
        let far: Vec<[i32; 3]> = self.regions.keys().filter(|r| centre(**r).distance(eye) > reach * 1.2).copied().collect();
        for r in far {
            self.drop_region(r);
            self.dirty.insert(r);
        }
        let mut todo: Vec<(f32, [i32; 3])> = self.dirty.iter().map(|r| (centre(*r).distance(eye), *r)).filter(|(d, _)| *d <= reach).collect();
        todo.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.stats.waiting = todo.len().saturating_sub(budget.regions_per_frame) as u32;
        for (_, region) in todo.into_iter().take(budget.regions_per_frame) {
            self.dirty.remove(&region);
            self.drop_region(region);
            if !Self::has_blocks(state, region) {
                continue;
            }
            let meshes = self.mesh_region(state, region);
            let mut r = Region::default();
            for (material, mesh) in meshes {
                let key = mesh_key(region, material);
                let bytes = (mesh.vertices.len() * std::mem::size_of::<Vertex>() + mesh.indices.len() * 4) as u64;
                r.parts.push((material, key, mesh.triangles() as u32, bytes));
                self.uploads.push((key, Some(mesh)));
            }
            self.regions.insert(region, r);
        }
        self.stats.blocks = state.blocks.len() as u32;
        self.stats.regions = self.regions.len() as u32;
        self.stats.triangles = self.regions.values().flat_map(|r| r.parts.iter()).map(|p| p.2 as u64).sum();
        self.stats.bytes = self.regions.values().flat_map(|r| r.parts.iter()).map(|p| p.3).sum();
    }

    /// The voxels a region's mesh reads: its own and one more on every side,
    /// `(REGION + 2)^3`, index `(x + 1) + n * ((z + 1) + n * (y + 1))`.
    fn gather(&self, state: &TerrainState, region: [i32; 3]) -> Vec<Voxel> {
        const N: usize = REGION + 2;
        let mut out = vec![Voxel::AIR; N * N * N];
        let mut cache = self.cache.borrow_mut();
        let b = ft::BLOCK as i32;
        let base = region.map(|v| v * REGION as i32 - 1);
        let first = base.map(|v| v.div_euclid(b));
        let last = base.map(|v| (v + N as i32 - 1).div_euclid(b));
        for by in first[1]..=last[1] {
            for bz in first[2]..=last[2] {
                for bx in first[0]..=last[0] {
                    let Some(block) = cache.get(state, [bx, by, bz]) else { continue };
                    let origin = [bx * b, by * b, bz * b];
                    let lo = [0, 1, 2].map(|k| (base[k] - origin[k]).max(0));
                    let hi = [0, 1, 2].map(|k| (base[k] + N as i32 - origin[k]).min(b));
                    for y in lo[1]..hi[1] {
                        for z in lo[2]..hi[2] {
                            for x in lo[0]..hi[0] {
                                let g = [origin[0] + x - base[0], origin[1] + y - base[1], origin[2] + z - base[2]];
                                out[g[0] as usize + N * (g[2] as usize + N * g[1] as usize)] = block[ft::index(x as usize, y as usize, z as usize)];
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// A region's meshes, by material index (water as `ft::WATER`), in studs
    /// from the region's corner.
    pub fn mesh_region(&self, state: &TerrainState, region: [i32; 3]) -> Vec<(u8, CpuMesh)> {
        let voxels = self.gather(state, region);
        mesh_voxels(&voxels)
    }

    /// The instances the frame draws: each meshed region within the
    /// quality's distance and in view (or near enough to cast a shadow into
    /// it), `emit(key, instance, blended, distance²)`.
    pub fn draw(&self, look: &TerrainLook, eye: Vec3, view_proj: glam::Mat4, quality: Quality, mut emit: impl FnMut(MeshKey, Instance, bool, f32)) {
        let budget = budget(quality);
        let planes = frustum(view_proj);
        let half = Vec3::splat(REGION_STUDS * 0.5);
        let waves = if budget.moving_water { 1.0 } else { 0.0 };
        for (region, r) in &self.regions {
            let corner = region_origin(*region);
            let centre = corner + half;
            let d = centre.distance(eye);
            if d > budget.distance + REGION_STUDS {
                continue;
            }
            let visible = planes.iter().all(|p| p.dot(centre.extend(1.0)) >= -half.length());
            if !visible && d > quality.shadow_reach() + REGION_STUDS {
                continue;
            }
            for &(material, key, _, _) in &r.parts {
                let (inst, blended) = instance(look, material, corner, waves);
                emit(key, inst, blended, eye.distance_squared(centre));
            }
        }
    }

    /// Distance along a ray to the terrain's surface, within `max` studs.
    pub fn raycast(&self, state: &TerrainState, origin: Vec3, dir: Vec3, max: f32) -> Option<f32> {
        if state.blocks.is_empty() || !origin.is_finite() || !dir.is_finite() || dir == Vec3::ZERO {
            return None;
        }
        let dir = dir.normalize();
        let max = max.min(4096.0);
        let mut cache = self.cache.borrow_mut();
        let mut density = |p: Vec3| sample(&mut cache, state, p);
        let b = ft::BLOCK_STUDS;
        let step = 1.0;
        let mut t = 0.0f32;
        if density(origin) >= ISO {
            return Some(0.0);
        }
        let mut prev_t = 0.0;
        while t < max {
            let p = origin + dir * t;
            let key = (p / b).floor();
            let k = [key.x as i32, key.y as i32, key.z as i32];
            // Far from any block: skip to where this block ends.
            let near = (-1..=1).any(|dy| (-1..=1).any(|dz| (-1..=1).any(|dx| state.blocks.contains_key(&[k[0] + dx, k[1] + dy, k[2] + dz]))));
            if !near {
                let lo = key * b;
                let mut exit = f32::INFINITY;
                for a in 0..3 {
                    if dir[a].abs() > 1e-6 {
                        let edge = if dir[a] > 0.0 { lo[a] + b } else { lo[a] };
                        exit = exit.min((edge - origin[a]) / dir[a]);
                    }
                }
                t = exit.max(t) + 0.01;
                prev_t = t;
                continue;
            }
            t += step;
            let t1 = t.min(max);
            let d = density(origin + dir * t1);
            if d >= ISO {
                // Between the last outside sample and this one.
                let (mut lo, mut hi) = (prev_t, t1);
                for _ in 0..6 {
                    let mid = 0.5 * (lo + hi);
                    if density(origin + dir * mid) >= ISO {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                return Some(hi);
            }
            prev_t = t1;
        }
        None
    }
}

/// Solid occupancy at a point (trilinear between voxel centres).
fn sample(cache: &mut Cache, state: &TerrainState, p: Vec3) -> f32 {
    let g = p / ft::VOXEL_STUDS - Vec3::splat(0.5);
    let base = g.floor();
    let f = g - base;
    let b = [base.x as i32, base.y as i32, base.z as i32];
    let mut sum = 0.0;
    for w in [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)].iter() {
        let weight = (if w.0 == 1 { f.x } else { 1.0 - f.x }) * (if w.1 == 1 { f.y } else { 1.0 - f.y }) * (if w.2 == 1 { f.z } else { 1.0 - f.z });
        if weight > 0.0 {
            sum += weight * solid_of(cache.voxel(state, [b[0] + w.0, b[1] + w.1, b[2] + w.2]));
        }
    }
    sum
}

/// The six planes of a view-projection (reversed depth, near and far both
/// kept), each `(n, d)` with `n·p + d >= 0` inside, `n` unit length.
fn frustum(m: glam::Mat4) -> [glam::Vec4; 5] {
    let r = |i: usize| m.row(i);
    let planes = [r(3) + r(0), r(3) - r(0), r(3) + r(1), r(3) - r(1), r(3) - r(2)];
    planes.map(|p| {
        let len = p.truncate().length();
        if len > 0.0 {
            p / len
        } else {
            glam::Vec4::new(0.0, 0.0, 0.0, 1.0)
        }
    })
}

/// How one region's material is drawn.
pub fn instance(look: &TerrainLook, material: u8, corner: Vec3, waves: f32) -> (Instance, bool) {
    let (value, _) = ft::MATERIALS[(material as usize).min(ft::MATERIAL_COUNT - 1)];
    // The mesh is in studs from the region's corner; the corner goes in the
    // offset so the shader's part-space position is the world position and
    // the procedural patterns run on across regions.
    let base = Instance { rotation: [0.0, 0.0, 0.0, 1.0], origin: [0.0; 3], scale: [1.0; 3], offset: corner.to_array(), color: [0; 4], params: [0; 4] };
    if material == WATER_MESH {
        let c = look.water_color;
        // Roblox's water is never fully clear: depth and its surface tint it.
        let alpha = (255 - look.water_transparency).max(64);
        (Instance { color: [c[0], c[1], c[2], alpha], params: [CLASS_WATER, look.water_reflectance, 0, wave_param(look.wave_size * waves, look.wave_speed)], ..base }, true)
    } else {
        let mat = materials::material(value);
        let c = look.colors[(material as usize).min(ft::MATERIAL_COUNT - 1)];
        (Instance { color: [c[0], c[1], c[2], 255], params: [mat.class, 0, crate::draw::flags::CAST_SHADOW, mat.pattern], ..base }, false)
    }
}

/// Water's waves for the shader: size in the high nibble (sixteenths of a
/// stud, up to 1), speed in the low one (0..100 in steps of 1/15). Never 15
/// (the glow pass reads 15 as cracked lava).
pub fn wave_param(size: f32, speed: f32) -> u8 {
    let s = (size.clamp(0.0, 1.0) * 15.0).round() as u8;
    let v = (speed.clamp(0.0, 100.0) / 100.0 * 15.0).round() as u8;
    let p = (s << 4) | v;
    if p == 15 {
        14
    } else {
        p
    }
}

/// Surface nets over a gathered region (`(REGION + 2)^3` voxels, see
/// `gather`): one mesh per solid material and one for water, positions in
/// studs from the region's corner.
///
/// The solid surface is one net (its vertices shared by every material, so
/// meshes of different materials meet without cracks). Each vertex leans to
/// the material most of the surface voxels around it hold (`cell_material`)
/// and each quad is split and painted from its corners' (`paint_quad`), so a
/// boundary between two materials that runs across the voxel grid follows
/// the triangles' diagonals instead of stepping 4 studs at a time, nearer
/// Roblox's blended material edges.
pub fn mesh_voxels(voxels: &[Voxel]) -> Vec<(u8, CpuMesh)> {
    const N: usize = REGION + 2;
    debug_assert_eq!(voxels.len(), N * N * N);
    let at = |x: usize, y: usize, z: usize| x + N * (z + N * y);
    let solid: Vec<f32> = voxels.iter().map(|v| solid_of(*v)).collect();
    // Water's field: how full each voxel is, ground and water together (a
    // shoreline voxel holds both), so a lake's surface meets its shore.
    let mut wet: Vec<f32> = voxels.iter().map(|v| (solid_of(*v) + wet_of(*v)).min(1.0)).collect();
    // The water's surface carries on, level, one voxel into dry ground beside
    // it (`shore`), under the ground where that rises above it: the visible
    // shoreline is then where the two surfaces cross (smooth) rather than the
    // edge of the last wet voxel (steps). A second ring only shapes the far
    // edge of that strip (kept level too) and draws nothing.
    let holds_water = |v: Voxel| v.material == ft::WATER || v.water >= SHORE_WATER;
    let dry = |v: Voxel| v.material != ft::AIR && !holds_water(v);
    let mut shore = vec![false; N * N * N];
    let mut ring = vec![false; N * N * N];
    let spread = |from: &dyn Fn(usize) -> bool, wet: &[f32], x: usize, y: usize, z: usize| -> Option<f32> {
        let mut level: Option<f32> = None;
        for (dx, dz) in [(1isize, 0isize), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x as isize + dx, z as isize + dz);
            if !(0..N as isize).contains(&nx) || !(0..N as isize).contains(&nz) {
                continue;
            }
            let j = at(nx as usize, y, nz as usize);
            if from(j) && wet[j] >= ISO {
                level = Some(level.map_or(wet[j], |l: f32| l.max(wet[j])));
            }
        }
        level
    };
    let mut level1 = vec![0.0f32; N * N * N];
    for y in 0..N {
        for z in 0..N {
            for x in 0..N {
                let i = at(x, y, z);
                if dry(voxels[i]) {
                    if let Some(l) = spread(&|j| holds_water(voxels[j]), &wet, x, y, z) {
                        shore[i] = true;
                        level1[i] = l;
                    }
                }
            }
        }
    }
    for y in 0..N {
        for z in 0..N {
            for x in 0..N {
                let i = at(x, y, z);
                if dry(voxels[i]) && !shore[i] {
                    if let Some(l) = spread(&|j| shore[j], &level1, x, y, z) {
                        ring[i] = true;
                        wet[i] = l;
                    }
                }
            }
        }
    }
    for i in 0..N * N * N {
        if shore[i] {
            wet[i] = level1[i];
        }
    }
    // Whether the water may draw a face of voxel `i` across `axis`: not the
    // second ring, and the shore strip only its top.
    let water_face = |i: usize, axis: usize| !ring[i] && (!shore[i] || axis == 1);
    // Ground voxels on the surface (a face-neighbour is not ground): the ones
    // whose material shows, for the triangles' vote.
    let mut surface = vec![false; N * N * N];
    for y in 0..N {
        for z in 0..N {
            for x in 0..N {
                let i = at(x, y, z);
                if solid[i] < ISO {
                    continue;
                }
                let open = |dx: isize, dy: isize, dz: isize| {
                    let (nx, ny, nz) = (x as isize + dx, y as isize + dy, z as isize + dz);
                    let inside = |v: isize| (0..N as isize).contains(&v);
                    inside(nx) && inside(ny) && inside(nz) && solid[at(nx as usize, ny as usize, nz as usize)] < ISO
                };
                surface[i] = open(1, 0, 0) || open(-1, 0, 0) || open(0, 1, 0) || open(0, -1, 0) || open(0, 0, 1) || open(0, 0, -1);
            }
        }
    }
    let mut out: Vec<(u8, CpuMesh)> = Vec::new();
    let mut ground = Builder::default();
    let mut by_material: HashMap<u8, Vec<u32>> = HashMap::new();
    // Each ground vertex's material (`None`: its cell is evenly split).
    let mut vertex_material: Vec<Option<Option<u8>>> = Vec::new();
    let mut water = Builder::default();
    // Edges from voxel p to p + axis, p in the region (gathered 1..=REGION).
    for y in 1..=REGION {
        for z in 1..=REGION {
            for x in 1..=REGION {
                let p = at(x, y, z);
                for axis in 0..3 {
                    let q = match axis {
                        0 => at(x + 1, y, z),
                        1 => at(x, y + 1, z),
                        _ => at(x, y, z + 1),
                    };
                    let (sp, sq) = (solid[p] >= ISO, solid[q] >= ISO);
                    if sp != sq {
                        let inner = if sp { p } else { q };
                        let fallback = voxels[inner].material;
                        let (ids, out_dir) = ground.quad_corners(&solid, [x, y, z], axis, sp);
                        let corners = ids.map(|i| {
                            let i = i as usize;
                            if vertex_material.len() <= i {
                                vertex_material.resize(i + 1, None);
                            }
                            *vertex_material[i].get_or_insert_with(|| cell_material(voxels, &solid, &surface, ground.cell[i]))
                        });
                        let flatness = ground.diagonals(ids);
                        let (tris, mats) = paint_quad(corners.map(|m| m.unwrap_or(fallback)), fallback, flatness);
                        let tris = ground.split(ids, out_dir, tris);
                        for (tri, material) in tris.into_iter().zip(mats) {
                            by_material.entry(material).or_default().extend_from_slice(&tri);
                        }
                        // A shoreline: the ground's voxel holds water too and
                        // the other side is open air. The water's surface goes
                        // over it (above the ground's: the field is fuller), so
                        // a lake ends where the ground rises out of it rather
                        // than at the voxels' edges.
                        let outer = if sp { q } else { p };
                        if (voxels[inner].water >= SHORE_WATER || (shore[inner] && axis == 1)) && wet[outer] < ISO && wet[inner] >= ISO {
                            water.quad(&wet, [x, y, z], axis, sp);
                        }
                        continue;
                    }
                    if sp {
                        continue;
                    }
                    let (wp, wq) = (wet[p] >= ISO, wet[q] >= ISO);
                    if wp != wq && water_face(if wp { p } else { q }, axis) {
                        water.quad(&wet, [x, y, z], axis, wp);
                    }
                }
            }
        }
    }
    let mut materials: Vec<u8> = by_material.keys().copied().collect();
    materials.sort_unstable();
    for m in materials {
        let indices = by_material.remove(&m).unwrap();
        if !indices.is_empty() {
            out.push((m, ground.extract(&indices)));
        }
    }
    if !water.mesh.indices.is_empty() {
        out.push((WATER_MESH, water.mesh));
    }
    out
}

/// The material a ground vertex leans to: of the ground voxels on the
/// surface in its cell (2 x 2 x 2 voxels), the material with the most
/// occupancy; `None` when two tie (or there are none), so the quads around
/// it keep their own voxel's material there.
fn cell_material(voxels: &[Voxel], solid: &[f32], surface: &[bool], c: [usize; 3]) -> Option<u8> {
    const N: usize = REGION + 2;
    let mut votes: [(u8, f32); 8] = [(0, 0.0); 8];
    let mut n = 0usize;
    for d in 0..8 {
        let (x, y, z) = (c[0] + (d & 1), c[1] + ((d >> 1) & 1), c[2] + ((d >> 2) & 1));
        if x >= N || y >= N || z >= N {
            continue;
        }
        let i = x + N * (z + N * y);
        if !surface[i] {
            continue;
        }
        let m = voxels[i].material;
        match votes[..n].iter_mut().find(|v| v.0 == m) {
            Some(v) => v.1 += solid[i],
            None => {
                votes[n] = (m, solid[i]);
                n += 1;
            }
        }
    }
    let votes = &mut votes[..n];
    votes.sort_by(|a, b| b.1.total_cmp(&a.1));
    match votes {
        [] => None,
        [one] => Some(one.0),
        [first, second, ..] => (first.1 > second.1 + 1e-4).then_some(first.0),
    }
}

/// How a ground quad is split and painted, from its corners' materials (in
/// order around it, ties already given the quad's own voxel's material
/// `fallback`) and `diagonals` (its 0-2 and 1-3 diagonals' squared lengths):
/// which diagonal (`true`: 0-2) and each triangle's material.
///
/// One corner unlike the other three is a material edge cutting the quad's
/// corner: the quad splits along the diagonal that cuts that corner off and
/// the corner's triangle takes its material, so an edge running across the
/// voxel grid becomes a line of 45-degree cuts rather than 4-stud steps (on
/// quads flat enough for either diagonal; a steep one keeps its shorter
/// diagonal, its shape matters more). Corners all alike paint the quad with
/// their material (a lone voxel of one material in another's field blends
/// away, as in Roblox); anything else (an edge straight through the quad) is
/// painted with `fallback`, so straight edges along the grid stay straight.
/// Both split along the shorter diagonal.
fn paint_quad(m: [u8; 4], fallback: u8, diagonals: (f32, f32)) -> (bool, [u8; 2]) {
    let shorter_first = diagonals.0 <= diagonals.1;
    if m.iter().all(|&x| x == m[0]) {
        return (shorter_first, [m[0]; 2]);
    }
    let either = (diagonals.0 - diagonals.1).abs() <= 0.35 * diagonals.0.max(diagonals.1);
    if either {
        for odd in 0..4 {
            let rest = [m[(odd + 1) % 4], m[(odd + 2) % 4], m[(odd + 3) % 4]];
            if rest.iter().all(|&x| x == rest[0]) && rest[0] != m[odd] {
                // Cut corner `odd` off: split along the other diagonal. `split`
                // makes [a, b, c], [a, c, d] from (0,1,2,3) or (1,2,3,0); the
                // triangle without the diagonal's start holds b.
                let first = odd % 2 == 1;
                // first (0-2): triangles {0,1,2} and {0,2,3}: corner 1 in the first, 3 in the second.
                // !first (1-3): triangles {1,2,3} and {1,3,0}: corner 2 in the first, 0 in the second.
                let odd_in_first = matches!((first, odd), (true, 1) | (false, 2));
                let mats = if odd_in_first { [m[odd], rest[0]] } else { [rest[0], m[odd]] };
                return (first, mats);
            }
        }
    }
    (shorter_first, [fallback; 2])
}

/// One mesh being built: a vertex per surface cell (cells by their lowest
/// gathered voxel), shared by the quads around it.
#[derive(Default)]
struct Builder {
    mesh: CpuMesh,
    cells: HashMap<u32, u32>,
    /// Each vertex's cell (its lowest gathered voxel).
    cell: Vec<[usize; 3]>,
}

impl Builder {
    /// The vertex of the cell whose lowest corner is gathered voxel `c`.
    fn vertex(&mut self, field: &[f32], c: [usize; 3]) -> u32 {
        const N: usize = REGION + 2;
        let id = (c[0] + N * (c[2] + N * c[1])) as u32;
        if let Some(&i) = self.cells.get(&id) {
            return i;
        }
        let d = |dx: usize, dy: usize, dz: usize| field[(c[0] + dx) + N * ((c[2] + dz) + N * (c[1] + dy))];
        let corners = [d(0, 0, 0), d(1, 0, 0), d(0, 1, 0), d(1, 1, 0), d(0, 0, 1), d(1, 0, 1), d(0, 1, 1), d(1, 1, 1)];
        let pos_of = |i: usize| Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32);
        const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
        let mut sum = Vec3::ZERO;
        let mut n = 0.0;
        for (a, b) in EDGES {
            let (da, db) = (corners[a], corners[b]);
            if (da >= ISO) != (db >= ISO) {
                let t = ((ISO - da) / (db - da)).clamp(0.0, 1.0);
                sum += pos_of(a).lerp(pos_of(b), t);
                n += 1.0;
            }
        }
        let f = if n > 0.0 { sum / n } else { Vec3::splat(0.5) };
        // The occupancy's gradient at the vertex (trilinear): the surface's normal points down it.
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let gx = lerp(lerp(corners[1] - corners[0], corners[3] - corners[2], f.y), lerp(corners[5] - corners[4], corners[7] - corners[6], f.y), f.z);
        let gy = lerp(lerp(corners[2] - corners[0], corners[3] - corners[1], f.x), lerp(corners[6] - corners[4], corners[7] - corners[5], f.x), f.z);
        let gz = lerp(lerp(corners[4] - corners[0], corners[5] - corners[1], f.x), lerp(corners[6] - corners[2], corners[7] - corners[3], f.x), f.y);
        let normal = (-Vec3::new(gx, gy, gz)).normalize_or_zero();
        // Gathered voxel g has its centre at (g - 1 + 0.5) voxels from the region's corner.
        let position = (Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) - Vec3::splat(0.5) + f) * ft::VOXEL_STUDS;
        let normal = if normal == Vec3::ZERO { Vec3::Y } else { normal };
        self.mesh.vertices.push(Vertex { position: position.to_array(), normal: normal.to_array(), uv: [0.0; 2] });
        self.cell.push(c);
        let i = (self.mesh.vertices.len() - 1) as u32;
        self.cells.insert(id, i);
        i
    }

    /// The quad across the edge from gathered voxel `p` along `axis`;
    /// `inside_first`: `p` is the inside one (the face looks along +axis).
    fn quad(&mut self, field: &[f32], p: [usize; 3], axis: usize, inside_first: bool) {
        for tri in self.quad_triangles(field, p, axis, inside_first) {
            self.mesh.indices.extend_from_slice(&tri);
        }
    }

    /// `quad`'s two triangles (wound to face out), without adding them.
    fn quad_triangles(&mut self, field: &[f32], p: [usize; 3], axis: usize, inside_first: bool) -> [[u32; 3]; 2] {
        let (ids, out_dir) = self.quad_corners(field, p, axis, inside_first);
        let (a, b) = self.diagonals(ids);
        self.split(ids, out_dir, a <= b)
    }

    /// The four corner vertices of the quad across the edge from gathered
    /// voxel `p` along `axis`, in order around it, and the way it faces.
    fn quad_corners(&mut self, field: &[f32], p: [usize; 3], axis: usize, inside_first: bool) -> ([u32; 4], Vec3) {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let cell = |du: usize, dv: usize| {
            let mut c = p;
            c[u] -= du;
            c[v] -= dv;
            c
        };
        let ids = [self.vertex(field, cell(0, 0)), self.vertex(field, cell(1, 0)), self.vertex(field, cell(1, 1)), self.vertex(field, cell(0, 1))];
        let mut out_dir = Vec3::ZERO;
        out_dir[axis] = if inside_first { 1.0 } else { -1.0 };
        (ids, out_dir)
    }

    /// The squared lengths of the quad's 0-2 and 1-3 diagonals.
    fn diagonals(&self, ids: [u32; 4]) -> (f32, f32) {
        let pos = |i: u32| Vec3::from(self.mesh.vertices[i as usize].position);
        (pos(ids[0]).distance_squared(pos(ids[2])), pos(ids[1]).distance_squared(pos(ids[3])))
    }

    /// The quad's two triangles split along its 0-2 diagonal (`first`) or
    /// its 1-3 one, wound to face along `out_dir`.
    fn split(&self, ids: [u32; 4], out_dir: Vec3, first: bool) -> [[u32; 3]; 2] {
        let pos = |i: u32| Vec3::from(self.mesh.vertices[i as usize].position);
        let (a, b, c, d) = if first { (ids[0], ids[1], ids[2], ids[3]) } else { (ids[1], ids[2], ids[3], ids[0]) };
        [[a, b, c], [a, c, d]].map(|tri| {
            let n = (pos(tri[1]) - pos(tri[0])).cross(pos(tri[2]) - pos(tri[0]));
            if n.dot(out_dir) >= 0.0 {
                tri
            } else {
                [tri[0], tri[2], tri[1]]
            }
        })
    }

    /// A mesh of just these triangles of the shared net (its vertices
    /// renumbered, in first-use order).
    fn extract(&self, indices: &[u32]) -> CpuMesh {
        let mut map: HashMap<u32, u32> = HashMap::new();
        let mut mesh = CpuMesh { vertices: Vec::new(), indices: Vec::with_capacity(indices.len()) };
        for &i in indices {
            let j = *map.entry(i).or_insert_with(|| {
                mesh.vertices.push(self.mesh.vertices[i as usize]);
                (mesh.vertices.len() - 1) as u32
            });
            mesh.indices.push(j);
        }
        mesh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_scene_format::terrain::encode_runs;

    fn block(f: impl Fn(usize, usize, usize) -> Voxel) -> Vec<u8> {
        let mut v = vec![Voxel::AIR; ft::BLOCK_VOXELS];
        for y in 0..ft::BLOCK {
            for z in 0..ft::BLOCK {
                for x in 0..ft::BLOCK {
                    v[ft::index(x, y, z)] = f(x, y, z);
                }
            }
        }
        encode_runs(&v)
    }

    const GRASS: Voxel = Voxel { material: 2, solid: 255, water: 0 };
    const ROCK: Voxel = Voxel { material: 8, solid: 255, water: 0 };
    const WATER: Voxel = Voxel { material: 1, solid: 0, water: 255 };

    /// Flat ground: voxels below y = 8 solid, in the 2 x 2 blocks of one region.
    fn flat() -> TerrainState {
        let mut s = TerrainState::default();
        for x in 0..2 {
            for z in 0..2 {
                s.blocks.insert([x, 0, z], block(|_, y, _| if y < 8 { GRASS } else { Voxel::AIR }));
            }
        }
        s
    }

    #[test]
    fn flat_ground_meshes_to_a_flat_surface_at_the_voxels_top_with_upward_normals() {
        let state = flat();
        let view = TerrainView::new();
        let meshes = view.mesh_region(&state, [0, 0, 0]);
        assert_eq!(meshes.len(), 1);
        let (material, mesh) = &meshes[0];
        assert_eq!(*material, 2);
        // The top of 8 voxels: 32 studs. Inside the region (edges with
        // neighbours that hold nothing show the ground's sides too).
        let top: Vec<&Vertex> = mesh.vertices.iter().filter(|v| v.normal[1] > 0.99).collect();
        assert!(top.len() > 900, "{}", top.len());
        for v in &top {
            assert!((v.position[1] - 32.0).abs() < 1e-3, "{v:?}");
        }
        // Counter-clockwise from above: the top faces' winding agrees with their normals.
        for tri in mesh.indices.chunks(3) {
            let p = |i: u32| Vec3::from(mesh.vertices[i as usize].position);
            let n = (p(tri[1]) - p(tri[0])).cross(p(tri[2]) - p(tri[0]));
            let vn = Vec3::from(mesh.vertices[tri[0] as usize].normal) + Vec3::from(mesh.vertices[tri[1] as usize].normal) + Vec3::from(mesh.vertices[tri[2] as usize].normal);
            assert!(n.dot(vn) > 0.0, "a face looks into the ground");
        }
    }

    #[test]
    fn partial_occupancy_lowers_the_surface_and_materials_split_meshes() {
        let mut s = TerrainState::default();
        // Top layer at half occupancy (0.5 -> right at the surface) and rock under grass by x.
        s.blocks.insert([0, 0, 0], block(|x, y, _| match y {
            0..=6 => if x < 8 { GRASS } else { ROCK },
            7 => Voxel { material: if x < 8 { 2 } else { 8 }, solid: 191, water: 0 },
            _ => Voxel::AIR,
        }));
        let view = TerrainView::new();
        let meshes = view.mesh_region(&s, [0, 0, 0]);
        let mats: Vec<u8> = meshes.iter().map(|m| m.0).collect();
        assert_eq!(mats, vec![2, 8]);
        // 0.75 occupancy over air: the surface sits where the occupancy, falling
        // linearly to the air's centre, crosses one half (a third of a voxel up).
        let (_, grass) = &meshes[0];
        let o = 191.0 / 255.0;
        let top = grass.vertices.iter().filter(|v| v.normal[1] > 0.99 && v.position[0] > 6.0 && v.position[0] < 26.0 && v.position[2] > 6.0 && v.position[2] < 56.0).map(|v| v.position[1]).fold(f32::NAN, f32::max);
        assert!((top - (7.5 + (o - 0.5) / o) * 4.0).abs() < 0.05, "{top}");
        assert!(top < 32.0 - 0.5, "{top}");
    }

    #[test]
    fn water_draws_only_where_it_meets_air() {
        let mut s = TerrainState::default();
        // Ground to y = 4, water to y = 10 in half the block, air above.
        s.blocks.insert([0, 0, 0], block(|x, y, _| if y < 4 { ROCK } else if y < 10 && x < 8 { WATER } else { Voxel::AIR }));
        let view = TerrainView::new();
        let meshes = view.mesh_region(&s, [0, 0, 0]);
        let water = &meshes.iter().find(|m| m.0 == ft::WATER).expect("water").1;
        // Its top at 40 studs; nothing where it touches the ground.
        assert!(water.vertices.iter().all(|v| v.position[1] > 4.0 * 4.0 - 0.01));
        assert!(water.vertices.iter().any(|v| (v.position[1] - 40.0).abs() < 1e-3 && v.normal[1] > 0.99));
        // The rock under the water is still drawn (its top meets water, not air).
        assert!(meshes.iter().any(|m| m.0 == 8));
    }

    #[test]
    fn shoreline_water_covers_ground_that_holds_water_and_stays_above_it() {
        let mut s = TerrainState::default();
        // Rock below y = 4; at y = 4 open water for x < 8 and sand that holds water beside it.
        s.blocks.insert([0, 0, 0], block(|x, y, _| match y {
            0..=3 => ROCK,
            4 if x < 8 => Voxel { material: 1, solid: 0, water: 230 },
            4 => Voxel { material: 6, solid: 140, water: 90 },
            _ => Voxel::AIR,
        }));
        let view = TerrainView::new();
        let meshes = view.mesh_region(&s, [0, 0, 0]);
        let water = &meshes.iter().find(|m| m.0 == ft::WATER).expect("water").1;
        let sand = &meshes.iter().find(|m| m.0 == 6).expect("sand").1;
        let top = |m: &CpuMesh, x: f32| m.vertices.iter().filter(|v| v.normal[1] > 0.9 && (v.position[0] - x).abs() < 2.1 && v.position[2] > 8.0 && v.position[2] < 56.0).map(|v| v.position[1]).fold(f32::NAN, f32::max);
        // Over the sand, well inside it, the water's surface is there and above the sand's.
        let (w, g) = (top(water, 50.0), top(sand, 50.0));
        assert!(w.is_finite() && g.is_finite(), "{w} {g}");
        assert!(w > g + 0.5, "water {w} sand {g}");
        // Dry ground (no water in its voxels) gets no water over it.
        let mut dry = TerrainState::default();
        dry.blocks.insert([0, 0, 0], block(|x, y, _| match y {
            0..=3 => ROCK,
            4 if x < 8 => Voxel { material: 1, solid: 0, water: 230 },
            4 => Voxel { material: 6, solid: 140, water: 0 },
            _ => Voxel::AIR,
        }));
        let meshes = TerrainView::new().mesh_region(&dry, [0, 0, 0]);
        let water = &meshes.iter().find(|m| m.0 == ft::WATER).expect("water").1;
        assert!(top(water, 50.0).is_nan());
        // But the water's surface goes on, level, over the first dry voxel (under
        // the ground where it is higher), so the shore is where the surfaces cross.
        let open = top(water, 20.0);
        let over_first = water.vertices.iter().filter(|v| v.normal[1] > 0.9 && v.position[0] > 33.0 && v.position[0] < 37.0 && v.position[2] > 8.0 && v.position[2] < 56.0).map(|v| v.position[1]).collect::<Vec<_>>();
        assert!(!over_first.is_empty() && over_first.iter().all(|y| (y - open).abs() < 0.05), "{open} {over_first:?}");
        assert!(water.vertices.iter().all(|v| v.position[0] < 41.0), "water past the first dry voxel");
        // No water walls on the strip's sides.
        assert!(water.vertices.iter().all(|v| v.normal[1] > 0.0 || v.position[0] < 33.0));
    }

    #[test]
    fn regions_mesh_nearest_first_within_the_budget_and_far_ones_leave() {
        let mut s = TerrainState::default();
        let mut view = TerrainView::new();
        for x in -6..6 {
            s.blocks.insert([x * 2, 0, 0], block(|_, y, _| if y < 8 { GRASS } else { Voxel::AIR }));
            view.block_changed([x * 2, 0, 0]);
        }
        view.step(&s, Vec3::new(64.0, 30.0, 64.0), Quality::Low);
        // Low meshes one region a frame: the one under the eye.
        let meshed: Vec<[i32; 3]> = view.regions.keys().copied().collect();
        assert_eq!(meshed, vec![[0, 0, 0]]);
        assert!(view.uploads.iter().all(|(k, m)| *k == mesh_key([0, 0, 0], 2) && m.is_some()));
        view.uploads.clear();
        for _ in 0..20 {
            view.step(&s, Vec3::new(0.0, 30.0, 0.0), Quality::High);
        }
        assert_eq!(view.stats.waiting, 0);
        assert!(view.stats.triangles > 0);
        // Within High's 2048 studs: the 12 regions with ground in them, the
        // one below and one behind each (they draw the ground's bottom and back
        // faces, between their voxels and the block's), and the one past the
        // low end (the first block's side).
        assert_eq!(view.regions.values().filter(|r| !r.parts.is_empty()).count(), 12 * 3 + 1);
        view.uploads.clear();
        // Low from far away: everything leaves the GPU.
        view.step(&s, Vec3::new(50_000.0, 30.0, 0.0), Quality::Low);
        assert!(view.regions.is_empty());
        assert!(view.uploads.iter().all(|(_, m)| m.is_none()) && !view.uploads.is_empty());
        // A changed block marks its region and the neighbours that read it.
        view.dirty.clear();
        view.block_changed([1, 0, 1]);
        assert!(view.dirty.contains(&[0, 0, 0]) && view.dirty.contains(&[1, 0, 1]) && view.dirty.len() == 8);
    }

    #[test]
    fn material_edges_follow_triangle_diagonals_and_share_their_vertices() {
        // Flat ground, sand where x + z < 16 voxels, grass beyond: a diagonal edge.
        let mut s = TerrainState::default();
        s.blocks.insert([0, 0, 0], block(|x, y, z| match y {
            0..=7 => Voxel { material: if x + z < 16 { 6 } else { 2 }, solid: 255, water: 0 },
            _ => Voxel::AIR,
        }));
        let meshes = TerrainView::new().mesh_region(&s, [0, 0, 0]);
        let get = |m: u8| &meshes.iter().find(|x| x.0 == m).expect("material").1;
        let (sand, grass) = (get(6), get(2));
        let tops = |m: &CpuMesh| -> Vec<(Vec3, [i32; 2])> {
            m.indices.chunks(3).filter_map(|t| {
                let p: Vec<Vec3> = t.iter().map(|&i| Vec3::from(m.vertices[i as usize].position)).collect();
                let c = (p[0] + p[1] + p[2]) / 3.0;
                // Top faces inside the block, away from its sides.
                (p.iter().all(|v| (v.y - 32.0).abs() < 1e-3) && c.x > 4.0 && c.z > 4.0 && c.x < 60.0 && c.z < 60.0)
                    .then(|| (c, [(c.x / 4.0 - 0.5).round() as i32, (c.z / 4.0 - 0.5).round() as i32]))
            }).collect()
        };
        let (st, gt) = (tops(sand), tops(grass));
        // Each side of the line keeps its material.
        assert!(st.iter().all(|(c, _)| c.x + c.z < 16.0 * 4.0 + 6.0), "sand past the edge");
        assert!(gt.iter().all(|(c, _)| c.x + c.z > 16.0 * 4.0 - 6.0), "grass past the edge");
        // Along the edge, quads split between the two: one triangle sand, the other grass
        // (a stepped edge would give whole quads to one material).
        let split = st.iter().filter(|(_, q)| gt.iter().any(|(_, g)| g == q)).count();
        assert!(split >= 8, "{split} split quads");
        // The meshes meet on shared positions (no cracks): every grass vertex on the
        // edge is also a sand vertex.
        let key = |v: &Vertex| [(v.position[0] * 16.0) as i32, (v.position[1] * 16.0) as i32, (v.position[2] * 16.0) as i32];
        let sand_keys: HashSet<[i32; 3]> = sand.vertices.iter().map(key).collect();
        let shared = grass.vertices.iter().filter(|v| sand_keys.contains(&key(v))).count();
        assert!(shared >= 16, "{shared}");
        // A straight edge stays straight.
        let mut s = TerrainState::default();
        s.blocks.insert([0, 0, 0], block(|x, y, _| match y {
            0..=7 => if x < 8 { GRASS } else { ROCK },
            _ => Voxel::AIR,
        }));
        let meshes = TerrainView::new().mesh_region(&s, [0, 0, 0]);
        let grass = &meshes.iter().find(|x| x.0 == 2).unwrap().1;
        let rock = &meshes.iter().find(|x| x.0 == 8).unwrap().1;
        assert!(tops(grass).iter().all(|(c, _)| c.x < 8.0 * 4.0 + 2.5), "grass over the rock");
        assert!(tops(rock).iter().all(|(c, _)| c.x > 8.0 * 4.0 - 2.5), "rock over the grass");
    }

    #[test]
    fn quads_cut_off_an_odd_corner_and_keep_straight_edges() {
        let flat = (32.0, 32.0);
        // One grass corner of four: split so the corner's triangle is alone.
        for odd in 0..4 {
            let mut m = [6u8; 4];
            m[odd] = 2;
            let (first, mats) = paint_quad(m, 6, flat);
            assert_eq!(first, odd % 2 == 1, "corner {odd}");
            let tris: [[usize; 3]; 2] = if first { [[0, 1, 2], [0, 2, 3]] } else { [[1, 2, 3], [1, 3, 0]] };
            for (t, mat) in tris.iter().zip(mats) {
                assert_eq!(mat, if t.contains(&odd) && !(t.contains(&((odd + 2) % 4))) { 2 } else { 6 }, "corner {odd} {t:?}");
            }
            // A steep quad keeps its shorter diagonal and its own material.
            assert_eq!(paint_quad(m, 6, (16.0, 64.0)), (true, [6, 6]));
        }
        // Straight edge through the quad, or a checkerboard: the voxel's own material.
        assert_eq!(paint_quad([6, 6, 2, 2], 2, flat).1, [2, 2]);
        assert_eq!(paint_quad([6, 2, 6, 2], 6, flat).1, [6, 6]);
        assert_eq!(paint_quad([8, 8, 8, 8], 6, flat).1, [8, 8]);
    }

    #[test]
    fn rays_stop_at_the_surface() {
        let s = flat();
        let view = TerrainView::new();
        let hit = view.raycast(&s, Vec3::new(40.0, 100.0, 40.0), Vec3::NEG_Y, 500.0).unwrap();
        assert!((hit - 68.0).abs() < 0.1, "{hit}");
        assert_eq!(view.raycast(&s, Vec3::new(40.0, 100.0, 40.0), Vec3::Y, 500.0), None);
        // From far away along a long empty stretch.
        let hit = view.raycast(&s, Vec3::new(-3000.0, 20.0, 40.0), Vec3::X, 4000.0).unwrap();
        assert!((hit - 3000.0).abs() < 0.1, "{hit}");
        assert_eq!(view.raycast(&TerrainState::default(), Vec3::ZERO, Vec3::X, 10.0), None);
    }

    #[test]
    fn waves_pack_into_a_byte_the_glow_pass_ignores() {
        assert_eq!(wave_param(0.0, 0.0), 0);
        assert_eq!(wave_param(1.0, 100.0), 0xff);
        assert_eq!(wave_param(0.0, 100.0), 14);
        assert_eq!(wave_param(0.15, 10.0) >> 4, 2);
        let look = TerrainLook::default();
        let (water, blended) = instance(&look, ft::WATER, Vec3::ZERO, 1.0);
        assert!(blended && water.params[0] == CLASS_WATER && water.color[3] >= 64);
        let (grass, blended) = instance(&look, 2, Vec3::new(128.0, 0.0, 0.0), 1.0);
        assert!(!blended);
        assert_eq!(grass.color, [106, 127, 63, 255]);
        assert_eq!(grass.offset, [128.0, 0.0, 0.0]);
        assert_eq!(grass.params[3], materials::pattern::GRASS);
    }
}
