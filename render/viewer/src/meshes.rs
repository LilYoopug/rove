//! The shapes parts are drawn with: Roblox's primitives (block, wedge, corner
//! wedge, the X-axis cylinder, ball, SpecialMesh head and Y cylinder) built
//! here, and mesh assets that arrive as `RSM1` blobs (decoded from Roblox's
//! own mesh files by the session worker). Plus the rule that turns a part's
//! look and mesh record into "which mesh, scaled and offset how".

use glam::Vec3;
use rove_scene_format::{mesh, Look, MeshKind, MeshRef, Shape};

/// One vertex as the GPU reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Texture coordinates (0, 0 = the image's top left), as Roblox's meshes
    /// carry them; the R6 body boxes' point into the clothing template.
    pub uv: [f32; 2],
}

/// A mesh on the CPU: triangles with counter-clockwise front faces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl CpuMesh {
    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        let mut it = self.vertices.iter();
        let Some(first) = it.next() else { return (Vec3::ZERO, Vec3::ZERO) };
        let (mut lo, mut hi) = (Vec3::from(first.position), Vec3::from(first.position));
        for v in it {
            lo = lo.min(Vec3::from(v.position));
            hi = hi.max(Vec3::from(v.position));
        }
        (lo, hi)
    }

    fn push(&mut self, position: Vec3, normal: Vec3) -> u32 {
        self.push_uv(position, normal, [0.0; 2])
    }

    fn push_uv(&mut self, position: Vec3, normal: Vec3, uv: [f32; 2]) -> u32 {
        self.vertices.push(Vertex { position: position.to_array(), normal: normal.to_array(), uv });
        (self.vertices.len() - 1) as u32
    }

    /// A flat convex polygon (its points in any winding; the face is turned
    /// to point away from `inside`).
    fn polygon(&mut self, points: &[Vec3], inside: Vec3) {
        let centre = points.iter().copied().sum::<Vec3>() / points.len() as f32;
        let mut normal = (points[1] - points[0]).cross(points[2] - points[0]).normalize_or_zero();
        let mut order: Vec<Vec3> = points.to_vec();
        if normal.dot(centre - inside) < 0.0 {
            normal = -normal;
            order.reverse();
        }
        let base = self.vertices.len() as u32;
        for p in &order {
            self.push(*p, normal);
        }
        for i in 1..order.len() as u32 - 1 {
            self.indices.extend([base, base + i, base + i + 1]);
        }
    }

    /// Turns every triangle so its front face agrees with its vertex normals
    /// (generated shapes and decoded meshes then share one winding rule).
    fn orient(&mut self) {
        for tri in self.indices.chunks_exact_mut(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| self.vertices[i as usize]);
            let face = (Vec3::from(b.position) - Vec3::from(a.position)).cross(Vec3::from(c.position) - Vec3::from(a.position));
            let normals = Vec3::from(a.normal) + Vec3::from(b.normal) + Vec3::from(c.normal);
            if face.dot(normals) < 0.0 {
                tri.swap(1, 2);
            }
        }
    }
}

/// Which mesh a part is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MeshKey {
    Block,
    Wedge,
    CornerWedge,
    /// Roblox's part cylinder: its axis is X.
    CylinderX,
    /// SpecialMesh / CylinderMesh cylinders stand on Y.
    CylinderY,
    Ball,
    /// SpecialMesh MeshType Head: a cylinder with rounded edges.
    Head,
    /// A box with rounded edges: the stand-in for a mesh that can't load
    /// (it reads as "a thing this big" rather than as a brick).
    Rounded,
    /// R6 body parts with classic clothing: unit boxes whose faces carry
    /// the 585 x 559 template's torso, right limb and left limb layout
    /// (`textures::template`), generated here.
    R6Torso,
    R6RightLimb,
    R6LeftLimb,
    /// A mesh asset (RSM1), by Roblox asset id.
    Asset(u64),
    /// Fewer facets of the round shapes, for parts small on screen (`cull.rs`):
    /// a far ball or pole looks the same with an eighth of the triangles.
    BallLow,
    CylinderXLow,
    CylinderYLow,
    /// A mesh asset's simplified triangles (`simplify`), for parts small on
    /// screen: the same vertices, a fraction of the triangles.
    AssetLow(u64),
    /// One region's terrain of one material (`terrain::mesh_key`).
    Terrain(u64),
}

impl MeshKey {
    pub const PRIMITIVES: [MeshKey; 14] = [
        MeshKey::Block,
        MeshKey::Wedge,
        MeshKey::CornerWedge,
        MeshKey::CylinderX,
        MeshKey::CylinderY,
        MeshKey::Ball,
        MeshKey::Head,
        MeshKey::Rounded,
        MeshKey::BallLow,
        MeshKey::CylinderXLow,
        MeshKey::CylinderYLow,
        MeshKey::R6Torso,
        MeshKey::R6RightLimb,
        MeshKey::R6LeftLimb,
    ];

    /// The shape drawn for a part this key draws when it is small on screen:
    /// the round shapes with fewer facets, the rounded stand-in as a plain box.
    pub fn low_poly(self) -> MeshKey {
        match self {
            MeshKey::Ball => MeshKey::BallLow,
            MeshKey::CylinderX => MeshKey::CylinderXLow,
            MeshKey::CylinderY => MeshKey::CylinderYLow,
            MeshKey::Rounded => MeshKey::Block,
            other => other,
        }
    }

    /// The CPU mesh of a primitive (`None` for assets).
    pub fn primitive(self) -> Option<CpuMesh> {
        Some(match self {
            MeshKey::Block => block(),
            MeshKey::Wedge => wedge(),
            MeshKey::CornerWedge => corner_wedge(),
            MeshKey::CylinderX => cylinder(true, 32),
            MeshKey::CylinderY => cylinder(false, 32),
            MeshKey::Ball => sphere(32, 20),
            MeshKey::Head => head(28),
            MeshKey::Rounded => rounded_box(0.18, 4),
            MeshKey::BallLow => sphere(12, 8),
            MeshKey::CylinderXLow => cylinder(true, 12),
            MeshKey::CylinderYLow => cylinder(false, 12),
            MeshKey::R6Torso => template_box(crate::textures::template::TORSO),
            MeshKey::R6RightLimb => template_box(crate::textures::template::RIGHT_LIMB),
            MeshKey::R6LeftLimb => template_box(crate::textures::template::LEFT_LIMB),
            MeshKey::Asset(_) | MeshKey::AssetLow(_) | MeshKey::Terrain(_) => return None,
        })
    }
}

/// A unit cube centred on the origin.
pub fn block() -> CpuMesh {
    let mut m = CpuMesh::default();
    let axes = [
        (Vec3::X, Vec3::Y, Vec3::Z),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::Z, Vec3::X),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::Y, Vec3::X),
    ];
    for (n, u, v) in axes {
        let c = n * 0.5;
        let (u, v) = (u * 0.5, v * 0.5);
        m.polygon(&[c - u - v, c + u - v, c + u + v, c - u + v], Vec3::ZERO);
    }
    // Each face 0..1 across (a SpecialMesh Brick's texture covers every face).
    for (i, vert) in m.vertices.iter_mut().enumerate() {
        vert.uv = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]][i % 4];
    }
    m
}

/// A unit box whose six faces show the rectangles of a clothing template
/// region (`rects`: pixels of the 585 x 559 template), each face seen from
/// outside upright (the top's lower edge meets the front, the bottom's upper
/// edge too), as Roblox's classic R6 body parts wear a Shirt or Pants.
pub fn template_box(region: crate::textures::template::Region) -> CpuMesh {
    use crate::textures::template;
    let mut m = CpuMesh::default();
    // (outward normal, the face's "right" as seen from outside, its "down", its rectangle)
    let faces = [
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::NEG_Y, region.front),
        (Vec3::Z, Vec3::X, Vec3::NEG_Y, region.back),
        (Vec3::X, Vec3::NEG_Z, Vec3::NEG_Y, region.right),
        (Vec3::NEG_X, Vec3::Z, Vec3::NEG_Y, region.left),
        // Top: seen from above with the front at the bottom of the picture.
        (Vec3::Y, Vec3::NEG_X, Vec3::NEG_Z, region.top),
        // Bottom: seen from below with the front at the top of the picture.
        (Vec3::NEG_Y, Vec3::NEG_X, Vec3::Z, region.bottom),
    ];
    for (n, right, down, rect) in faces {
        let base = m.vertices.len() as u32;
        let c = n * 0.5;
        for (a, b) in [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            let p = c + right * (a - 0.5) + down * (b - 0.5);
            m.push_uv(p, n, template::uv(rect, a, b));
        }
        m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    m.orient();
    m
}

/// A unit cube with edges rounded at `radius` (of 0.5), each face a grid
/// whose rim bends round: every point of a subdivided cube pulled onto the
/// rounded surface (`steps` grid cells across each bend).
pub fn rounded_box(radius: f32, steps: u32) -> CpuMesh {
    let r = radius.clamp(0.01, 0.5);
    let inner = 0.5 - r;
    // Grid coordinates along one face edge: dense at the bends, one span across the flat middle.
    let mut ticks: Vec<f32> = Vec::new();
    for k in 0..=steps {
        ticks.push(-0.5 + r * k as f32 / steps as f32);
    }
    for k in 0..=steps {
        ticks.push(inner + r * k as f32 / steps as f32);
    }
    ticks.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let n = ticks.len() as u32;
    let mut m = CpuMesh::default();
    let axes = [
        (Vec3::X, Vec3::Y, Vec3::Z),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::Z, Vec3::X),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::Y, Vec3::X),
    ];
    for (face, u, v) in axes {
        let base = m.vertices.len() as u32;
        for &b in &ticks {
            for &a in &ticks {
                let on_cube = face * 0.5 + u * a + v * b;
                let core = on_cube.clamp(Vec3::splat(-inner), Vec3::splat(inner));
                let normal = (on_cube - core).normalize_or(face);
                m.push(core + normal * r, normal);
            }
        }
        for j in 0..n - 1 {
            for i in 0..n - 1 {
                let a = base + j * n + i;
                m.indices.extend([a, a + 1, a + n + 1, a, a + n + 1, a + n]);
            }
        }
    }
    m.orient();
    m
}

/// Roblox's WedgePart: full height at the back (+Z), sloping down to the front (-Z).
pub fn wedge() -> CpuMesh {
    let p = [
        Vec3::new(-0.5, -0.5, -0.5),
        Vec3::new(0.5, -0.5, -0.5),
        Vec3::new(0.5, -0.5, 0.5),
        Vec3::new(-0.5, -0.5, 0.5),
        Vec3::new(-0.5, 0.5, 0.5),
        Vec3::new(0.5, 0.5, 0.5),
    ];
    let inside = Vec3::new(0.0, -0.2, 0.15);
    let mut m = CpuMesh::default();
    m.polygon(&[p[0], p[1], p[2], p[3]], inside);
    m.polygon(&[p[3], p[2], p[5], p[4]], inside);
    m.polygon(&[p[0], p[1], p[5], p[4]], inside);
    m.polygon(&[p[0], p[3], p[4]], inside);
    m.polygon(&[p[1], p[2], p[5]], inside);
    m
}

/// Roblox's CornerWedgePart: a pyramid over the bottom face with its top at
/// the (+X, +Y, -Z) corner.
pub fn corner_wedge() -> CpuMesh {
    let p = [
        Vec3::new(-0.5, -0.5, -0.5),
        Vec3::new(0.5, -0.5, -0.5),
        Vec3::new(0.5, -0.5, 0.5),
        Vec3::new(-0.5, -0.5, 0.5),
        Vec3::new(0.5, 0.5, -0.5),
    ];
    let inside = Vec3::new(0.2, -0.3, -0.2);
    let mut m = CpuMesh::default();
    m.polygon(&[p[0], p[1], p[2], p[3]], inside);
    m.polygon(&[p[1], p[2], p[4]], inside);
    m.polygon(&[p[0], p[1], p[4]], inside);
    m.polygon(&[p[0], p[3], p[4]], inside);
    m.polygon(&[p[3], p[2], p[4]], inside);
    m
}

/// A unit cylinder (diameter 1, length 1), along X (`x_axis`) or Y.
pub fn cylinder(x_axis: bool, segments: u32) -> CpuMesh {
    let mut m = CpuMesh::default();
    // Built along Y, then turned.
    let ring = |i: u32| {
        let a = i as f32 / segments as f32 * std::f32::consts::TAU;
        (a.cos() * 0.5, a.sin() * 0.5)
    };
    for i in 0..segments {
        let (x0, z0) = ring(i);
        let (x1, z1) = ring(i + 1);
        let n0 = Vec3::new(x0, 0.0, z0).normalize();
        let n1 = Vec3::new(x1, 0.0, z1).normalize();
        let a = m.push(Vec3::new(x0, -0.5, z0), n0);
        let b = m.push(Vec3::new(x1, -0.5, z1), n1);
        let c = m.push(Vec3::new(x1, 0.5, z1), n1);
        let d = m.push(Vec3::new(x0, 0.5, z0), n0);
        m.indices.extend([a, b, c, a, c, d]);
    }
    for (y, n) in [(0.5f32, Vec3::Y), (-0.5, Vec3::NEG_Y)] {
        let centre = m.push(Vec3::new(0.0, y, 0.0), n);
        for i in 0..segments {
            let (x0, z0) = ring(i);
            let (x1, z1) = ring(i + 1);
            let a = m.push(Vec3::new(x0, y, z0), n);
            let b = m.push(Vec3::new(x1, y, z1), n);
            m.indices.extend([centre, a, b]);
        }
    }
    if x_axis {
        // Y -> X: (x, y, z) -> (y, -x, z) keeps it right-handed.
        for v in &mut m.vertices {
            let [x, y, z] = v.position;
            v.position = [y, -x, z];
            let [nx, ny, nz] = v.normal;
            v.normal = [ny, -nx, nz];
        }
    }
    m.orient();
    m
}

/// A unit sphere (diameter 1).
pub fn sphere(segments: u32, rings: u32) -> CpuMesh {
    let mut m = CpuMesh::default();
    for r in 0..=rings {
        let phi = r as f32 / rings as f32 * std::f32::consts::PI;
        for s in 0..=segments {
            let theta = s as f32 / segments as f32 * std::f32::consts::TAU;
            let n = Vec3::new(phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin());
            m.push(n * 0.5, n);
        }
    }
    let row = segments + 1;
    for r in 0..rings {
        for s in 0..segments {
            let a = r * row + s;
            let b = a + row;
            m.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    m.orient();
    m
}

/// The classic head (SpecialMesh MeshType Head): a Y cylinder with rounded rims.
pub fn head(segments: u32) -> CpuMesh {
    // The profile from the bottom centre to the top centre: (radius, height, normal r, normal y).
    let e = 0.22f32;
    let mut profile: Vec<(f32, f32, f32, f32)> = vec![(0.0, -0.5, 0.0, -1.0)];
    let arc = |profile: &mut Vec<(f32, f32, f32, f32)>, cy: f32, from: f32, to: f32| {
        for k in 0..=5 {
            let a = from + (to - from) * k as f32 / 5.0;
            profile.push((0.5 - e + e * a.cos(), cy + e * a.sin(), a.cos(), a.sin()));
        }
    };
    arc(&mut profile, -0.5 + e, -std::f32::consts::FRAC_PI_2, 0.0);
    arc(&mut profile, 0.5 - e, 0.0, std::f32::consts::FRAC_PI_2);
    profile.push((0.0, 0.5, 0.0, 1.0));
    let mut m = CpuMesh::default();
    let row = segments + 1;
    for &(r, y, nr, ny) in &profile {
        for s in 0..=segments {
            let a = s as f32 / segments as f32 * std::f32::consts::TAU;
            let n = Vec3::new(nr * a.cos(), ny, nr * a.sin()).normalize_or_zero();
            m.push(Vec3::new(r * a.cos(), y, r * a.sin()), if n == Vec3::ZERO { Vec3::Y } else { n });
        }
    }
    for p in 0..profile.len() as u32 - 1 {
        for s in 0..segments {
            let a = p * row + s;
            let b = a + row;
            m.indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    // Drop the zero-area triangles at the poles.
    let mut kept = Vec::with_capacity(m.indices.len());
    for tri in m.indices.chunks_exact(3) {
        let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| Vec3::from(m.vertices[i as usize].position));
        if (b - a).cross(c - a).length_squared() > 1e-12 {
            kept.extend_from_slice(tri);
        }
    }
    m.indices = kept;
    m.orient();
    m
}

/// A decoded `RSM1` mesh as the GPU wants it (normals made when the blob has none).
pub fn from_rsm1(mesh: &mesh::Mesh) -> CpuMesh {
    let n = mesh.positions.len();
    let mut out = CpuMesh { vertices: Vec::with_capacity(n), indices: mesh.indices.clone() };
    let normals: Vec<Vec3> = if mesh.normals.len() == n {
        mesh.normals.iter().map(|v| Vec3::from(*v).normalize_or(Vec3::Y)).collect()
    } else {
        smooth_normals(&mesh.positions, &mesh.indices)
    };
    let uvs = mesh.uvs.len() == n;
    for (i, (p, nrm)) in mesh.positions.iter().zip(normals).enumerate() {
        let uv = if uvs { mesh.uvs[i].map(|c| if c.is_finite() { c } else { 0.0 }) } else { [0.0; 2] };
        out.vertices.push(Vertex { position: *p, normal: nrm.to_array(), uv });
    }
    out
}

/// A mesh asset's box: its centre and its size (an axis with no extent counts as 1).
pub fn unit_frame(info: &MeshInfo) -> (Vec3, Vec3) {
    let extent = info.max - info.min;
    let e = Vec3::new(fit_axis(1.0, extent.x).recip(), fit_axis(1.0, extent.y).recip(), fit_axis(1.0, extent.z).recip());
    ((info.min + info.max) * 0.5, e)
}

/// Moves a mesh asset into a unit box centred on the origin, as the
/// primitives are (`geometry` places it with that in mind): the vertex shader
/// then knows where on the part's box every point lies (a face decal is
/// projected onto the box's front). Normals keep pointing the same way.
pub fn normalize(mesh: &mut CpuMesh, info: &MeshInfo) {
    let (centre, extent) = unit_frame(info);
    for v in &mut mesh.vertices {
        v.position = ((Vec3::from(v.position) - centre) / extent).to_array();
        v.normal = (Vec3::from(v.normal) * extent).normalize_or(Vec3::Y).to_array();
    }
}

/// Whether a decoded RSM1 mesh carries texture coordinates worth drawing a
/// texture with (not all zero).
pub fn has_uvs(mesh: &mesh::Mesh) -> bool {
    mesh.uvs.len() == mesh.positions.len() && mesh.uvs.iter().any(|uv| uv[0] != 0.0 || uv[1] != 0.0)
}

/// Area-weighted vertex normals.
pub fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<Vec3> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| i as usize);
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        let (pa, pb, pc) = (Vec3::from(positions[a]), Vec3::from(positions[b]), Vec3::from(positions[c]));
        let face = (pb - pa).cross(pc - pa);
        acc[a] += face;
        acc[b] += face;
        acc[c] += face;
    }
    acc.into_iter().map(|v| v.normalize_or(Vec3::Y)).collect()
}

/// Grid cells along a mesh's longest side when it is simplified for parts
/// small on screen (at most ~48 pixels across on low quality, 16 on high).
pub const LOD_CELLS: u32 = 14;
/// Meshes with fewer triangles than this are drawn whole at any size.
pub const LOD_MIN_TRIANGLES: usize = 192;

/// A mesh's triangles simplified by vertex clustering: the vertices in each
/// cell of a grid with `cells` cells along the mesh's longest side become the
/// cell's first vertex; triangles that collapse, and repeats, go. The indices
/// refer to the mesh's own vertices (no new vertex data: the GPU keeps one
/// vertex buffer and draws either index range). Empty when it saves little
/// (under a third of the triangles) or the mesh is too small to bother.
pub fn simplify(mesh: &CpuMesh, cells: u32) -> Vec<u32> {
    if mesh.triangles() < LOD_MIN_TRIANGLES || cells == 0 {
        return Vec::new();
    }
    let (lo, hi) = mesh.bounds();
    let extent = (hi - lo).max_element();
    if !(extent > 0.0) || !extent.is_finite() {
        return Vec::new();
    }
    let step = extent / cells as f32;
    let span = cells + 1;
    let mut reps: crate::fasthash::FastMap<u32, u32> = Default::default();
    let rep: Vec<u32> = mesh
        .vertices
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let c = ((Vec3::from(v.position) - lo) / step).floor().clamp(Vec3::ZERO, Vec3::splat(cells as f32));
            let cell = (c.x as u32 * span + c.y as u32) * span + c.z as u32;
            *reps.entry(cell).or_insert(i as u32)
        })
        .collect();
    let mut seen: crate::fasthash::FastSet<(u32, u32, u32)> = Default::default();
    let mut out = Vec::new();
    for tri in mesh.indices.chunks_exact(3) {
        let (Some(&a), Some(&b), Some(&c)) = (rep.get(tri[0] as usize), rep.get(tri[1] as usize), rep.get(tri[2] as usize)) else { continue };
        if a == b || b == c || a == c {
            continue;
        }
        // The same triangle with the same winding, whichever corner it starts at.
        let key = if a < b && a < c { (a, b, c) } else if b < c { (b, c, a) } else { (c, a, b) };
        if seen.insert(key) {
            out.extend_from_slice(&[a, b, c]);
        }
    }
    if out.is_empty() || out.len() * 3 > mesh.indices.len() * 2 {
        return Vec::new();
    }
    out
}

/// What the view knows about a loaded mesh asset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshInfo {
    pub min: Vec3,
    pub max: Vec3,
    pub vertices: u32,
    pub triangles: u32,
    /// It has texture coordinates (a texture can be drawn on it).
    pub uvs: bool,
}

impl MeshInfo {
    pub fn of(mesh: &CpuMesh) -> MeshInfo {
        let (min, max) = mesh.bounds();
        let uvs = mesh.vertices.iter().any(|v| v.uv != [0.0; 2]);
        MeshInfo { min, max, vertices: mesh.vertices.len() as u32, triangles: mesh.triangles() as u32, uvs }
    }
}

/// How one part is drawn: a mesh, placed in the part's space by
/// `vertex * scale + offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub key: MeshKey,
    pub scale: Vec3,
    pub offset: Vec3,
    /// A colour multiplier (SpecialMesh.VertexColor).
    pub tint: Vec3,
    /// Draw both faces (mesh assets: their winding isn't ours to trust).
    pub two_sided: bool,
    /// The mesh asset this part wants but the view doesn't have yet (drawn as its box).
    pub waiting_for: Option<u64>,
}

impl Geometry {
    fn primitive(key: MeshKey, scale: Vec3) -> Geometry {
        Geometry { key, scale, offset: Vec3::ZERO, tint: Vec3::ONE, two_sided: false, waiting_for: None }
    }

    /// The box this geometry fills in its part's space (`vertex * scale + offset`):
    /// a primitive is a unit shape; a mesh asset spans `info` (its own bounds).
    pub fn local_bounds(&self, info: Option<MeshInfo>) -> (Vec3, Vec3) {
        let (lo, hi) = match (self.key, info) {
            (MeshKey::Asset(_), Some(i)) => {
                // In the unit box the mesh is uploaded in (`normalize`).
                let (centre, extent) = unit_frame(&i);
                ((i.min - centre) / extent, (i.max - centre) / extent)
            }
            _ => (Vec3::splat(-0.5), Vec3::splat(0.5)),
        };
        let (a, b) = (lo * self.scale + self.offset, hi * self.scale + self.offset);
        (a.min(b), a.max(b))
    }
}

/// The geometry of a part: its shape and size, changed by its mesh (MeshPart
/// mesh, SpecialMesh, BlockMesh, CylinderMesh). `loaded` says what the view
/// knows about a mesh asset (`None` = not loaded, or failed: drawn as the box).
pub fn geometry(look: &Look, mesh: Option<&MeshRef>, loaded: impl Fn(u64) -> Option<MeshInfo>) -> Geometry {
    let size = Vec3::from(look.size).max(Vec3::splat(0.0));
    let boxed = Geometry::primitive(MeshKey::Block, size);
    if let Some(mesh) = mesh {
        let scale = Vec3::from(mesh.scale);
        let offset = Vec3::from(mesh.offset);
        let with = |key: MeshKey, s: Vec3| Geometry { key, scale: s, offset, tint: Vec3::ONE, two_sided: false, waiting_for: None };
        match mesh.kind {
            MeshKind::BlockMesh => return with(MeshKey::Block, size * scale),
            MeshKind::CylinderMesh => return with(MeshKey::CylinderY, size * scale),
            MeshKind::SpecialMesh => {
                let tint = Vec3::from(mesh.vertex_color).clamp(Vec3::ZERO, Vec3::splat(2.0));
                let mut g = match mesh.mesh_type {
                    0 => {
                        // The head keeps its round shape: as wide as the part's smaller side.
                        let w = size.x.min(size.z);
                        with(MeshKey::Head, Vec3::new(w, size.y, w) * scale)
                    }
                    2 | 7 | 9 | 10 => with(MeshKey::Wedge, size * scale),
                    3 => with(MeshKey::Ball, size * scale),
                    4 => with(MeshKey::CylinderY, size * scale),
                    8 | 11 => with(MeshKey::CornerWedge, size * scale),
                    5 => {
                        // FileMesh: the mesh at its own size times Scale (not the part's size).
                        if mesh.mesh != 0 {
                            if let Some(info) = loaded(mesh.mesh) {
                                // In the unit box the mesh is uploaded in (`normalize`).
                                let (centre, extent) = unit_frame(&info);
                                Geometry { key: MeshKey::Asset(mesh.mesh), scale: scale * extent, offset: offset + centre * scale, tint: Vec3::ONE, two_sided: true, waiting_for: None }
                            } else {
                                Geometry { waiting_for: Some(mesh.mesh), ..boxed }
                            }
                        } else {
                            boxed
                        }
                    }
                    _ => with(MeshKey::Block, size * scale),
                };
                g.tint = tint;
                return g;
            }
            MeshKind::MeshPart => {
                if mesh.mesh != 0 {
                    return match loaded(mesh.mesh) {
                        Some(info) => {
                            // Roblox scales a MeshPart's mesh by Size / MeshSize (the stream's
                            // `scale`), centred on the mesh's own box. An axis of 0 means the
                            // worker didn't know MeshSize: fit the mesh's box to the Size then.
                            let extent = info.max - info.min;
                            let fit = Vec3::new(fit_axis(size.x, extent.x), fit_axis(size.y, extent.y), fit_axis(size.z, extent.z));
                            let given = Vec3::from(mesh.scale);
                            let scale = if given.is_finite() && given.min_element() > 0.0 { given } else { fit };
                            // Uploaded centred in a unit box (`normalize`): the box's centre
                            // lands on the part's.
                            let (_, extent) = unit_frame(&info);
                            Geometry { key: MeshKey::Asset(mesh.mesh), scale: scale * extent, offset: Vec3::ZERO, tint: Vec3::ONE, two_sided: true, waiting_for: None }
                        }
                        None => Geometry { waiting_for: Some(mesh.mesh), ..boxed },
                    };
                }
                return boxed;
            }
        }
    }
    match look.shape {
        Shape::Block | Shape::Truss | Shape::Union | Shape::Mesh => boxed,
        Shape::Ball => Geometry::primitive(MeshKey::Ball, Vec3::splat(size.min_element())),
        Shape::Cylinder => {
            let d = size.y.min(size.z);
            Geometry::primitive(MeshKey::CylinderX, Vec3::new(size.x, d, d))
        }
        Shape::Wedge => Geometry::primitive(MeshKey::Wedge, size),
        Shape::CornerWedge => Geometry::primitive(MeshKey::CornerWedge, size),
    }
}

/// The classic rounded head filling a part of `size` (a character's Head whose
/// own mesh isn't here: better than its box).
pub fn head_geometry(size: Vec3) -> Geometry {
    let w = size.x.min(size.z).max(0.0);
    Geometry::primitive(MeshKey::Head, Vec3::new(w, size.y.max(0.0), w))
}

fn fit_axis(size: f32, extent: f32) -> f32 {
    if extent > 1e-5 { size / extent } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed_and_outward(m: &CpuMesh) {
        assert!(m.triangles() > 0);
        let (lo, hi) = m.bounds();
        let centre = (lo + hi) * 0.5;
        // Every face points away from the centre (convex shapes), and the
        // triangles' winding agrees with their normals.
        for tri in m.indices.chunks_exact(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| Vec3::from(m.vertices[i as usize].position));
            let face = (b - a).cross(c - a);
            assert!(face.dot((a + b + c) / 3.0 - centre) > -1e-6, "a face points inward");
        }
        // Signed volume > 0 means a closed, outward-facing surface.
        let volume: f32 = m
            .indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(m.vertices[i as usize].position));
                a.dot(b.cross(c)) / 6.0
            })
            .sum();
        assert!(volume > 0.0, "volume {volume}");
    }

    #[test]
    fn a_detailed_mesh_simplifies_to_a_fraction_of_its_triangles_on_its_own_vertices() {
        // A 64 x 40 sphere (5 000 triangles) on a 14-cell grid.
        let ball = sphere(64, 40);
        let lod = simplify(&ball, LOD_CELLS);
        assert!(!lod.is_empty());
        let (full, low) = (ball.triangles(), lod.len() / 3);
        assert!(low * 3 < full, "{low} of {full}");
        assert!(low > 100, "still a ball: {low}");
        assert!(lod.iter().all(|&i| (i as usize) < ball.vertices.len()), "indices into the same vertices");
        // No collapsed or repeated triangles.
        let mut seen = std::collections::HashSet::new();
        for t in lod.chunks_exact(3) {
            assert!(t[0] != t[1] && t[1] != t[2] && t[0] != t[2]);
            let k = if t[0] < t[1] && t[0] < t[2] { (t[0], t[1], t[2]) } else if t[1] < t[2] { (t[1], t[2], t[0]) } else { (t[2], t[0], t[1]) };
            assert!(seen.insert(k));
        }
        // It still spans the same box (a far part keeps its size and place).
        let used: Vec<Vec3> = lod.iter().map(|&i| Vec3::from(ball.vertices[i as usize].position)).collect();
        let (lo, hi) = used.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), p| (a.min(*p), b.max(*p)));
        assert!((hi - lo - Vec3::ONE).abs().max_element() < 0.1, "{lo} {hi}");
        // Small meshes, and meshes the grid can't shrink much, are drawn whole.
        assert!(simplify(&MeshKey::Block.primitive().unwrap(), LOD_CELLS).is_empty());
        assert!(simplify(&sphere(64, 40), 1000).is_empty(), "a fine grid saves too little");
        assert!(simplify(&CpuMesh::default(), LOD_CELLS).is_empty());
    }

    #[test]
    fn primitives_are_closed_unit_shapes_facing_out() {
        let block = block();
        assert_eq!((block.vertices.len(), block.triangles()), (24, 12));
        assert_eq!(block.bounds(), (Vec3::splat(-0.5), Vec3::splat(0.5)));
        for key in MeshKey::PRIMITIVES {
            let m = key.primitive().unwrap();
            closed_and_outward(&m);
            let (lo, hi) = m.bounds();
            assert!((hi - lo - Vec3::ONE).abs().max_element() < 1e-4, "{key:?} is a unit shape: {lo} {hi}");
        }
        assert!(MeshKey::Asset(5).primitive().is_none());
        // The low-facet shapes have far fewer triangles; everything else draws as itself.
        for (full, low) in [(MeshKey::Ball, MeshKey::BallLow), (MeshKey::CylinderX, MeshKey::CylinderXLow), (MeshKey::CylinderY, MeshKey::CylinderYLow)] {
            assert_eq!(full.low_poly(), low);
            assert!(low.primitive().unwrap().triangles() * 2 < full.primitive().unwrap().triangles(), "{low:?}");
        }
        assert_eq!(MeshKey::Rounded.low_poly(), MeshKey::Block);
        assert_eq!(MeshKey::Asset(5).low_poly(), MeshKey::Asset(5));
        assert_eq!(MeshKey::Wedge.low_poly(), MeshKey::Wedge);
    }

    #[test]
    fn the_wedge_is_tall_at_the_back_and_the_corner_wedge_peaks_at_plus_x_minus_z() {
        let w = wedge();
        let top: Vec<Vec3> = w.vertices.iter().map(|v| Vec3::from(v.position)).filter(|p| p.y > 0.4).collect();
        assert!(!top.is_empty() && top.iter().all(|p| p.z > 0.4));
        let c = corner_wedge();
        let apex: Vec<Vec3> = c.vertices.iter().map(|v| Vec3::from(v.position)).filter(|p| p.y > 0.4).collect();
        assert!(!apex.is_empty() && apex.iter().all(|p| (*p - Vec3::new(0.5, 0.5, -0.5)).length() < 1e-5));
    }

    #[test]
    fn the_part_cylinder_lies_along_x_and_the_mesh_cylinder_stands_on_y() {
        let x = cylinder(true, 16);
        let caps_x = x.vertices.iter().filter(|v| v.normal == [1.0, 0.0, 0.0] || v.normal == [-1.0, 0.0, 0.0]).count();
        assert!(caps_x > 0);
        let y = cylinder(false, 16);
        assert!(y.vertices.iter().any(|v| v.normal == [0.0, 1.0, 0.0]));
    }

    fn look(shape: Shape, size: [f32; 3]) -> Look {
        Look { shape, flags: 0, size, color: [200; 3], transparency: 0, reflectance: 0, material: 256 }
    }

    fn mesh_ref(kind: MeshKind, mesh_type: u8, id: u64, scale: [f32; 3]) -> MeshRef {
        MeshRef { kind, mesh_type, mesh: id, texture: 0, scale, offset: [0.0, 0.5, 0.0], vertex_color: [1.0; 3] }
    }

    #[test]
    fn shapes_and_meshes_pick_their_geometry() {
        let none = |_: u64| None;
        let g = geometry(&look(Shape::Ball, [4.0, 3.0, 5.0]), None, none);
        assert_eq!((g.key, g.scale), (MeshKey::Ball, Vec3::splat(3.0)));
        let g = geometry(&look(Shape::Cylinder, [6.0, 2.0, 3.0]), None, none);
        assert_eq!((g.key, g.scale), (MeshKey::CylinderX, Vec3::new(6.0, 2.0, 2.0)));
        let g = geometry(&look(Shape::Truss, [2.0, 2.0, 10.0]), None, none);
        assert_eq!(g.key, MeshKey::Block);

        // A MeshPart waits for its mesh as a box, then draws it at Size / MeshSize.
        let part = look(Shape::Mesh, [4.0, 2.0, 2.0]);
        let mp = mesh_ref(MeshKind::MeshPart, 0, 77, [2.0, 1.0, 0.5]);
        let g = geometry(&part, Some(&mp), none);
        assert_eq!((g.key, g.waiting_for), (MeshKey::Block, Some(77)));
        let info = MeshInfo { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 2.0, 1.0), vertices: 3, triangles: 1, uvs: false };
        let g = geometry(&part, Some(&mp), |id| (id == 77).then_some(info));
        assert_eq!(g.key, MeshKey::Asset(77));
        // The mesh is drawn from its unit box (2 x 2 x 2 here): Size / MeshSize times that,
        // and the box's centre lands on the part's.
        assert_eq!(g.scale, Vec3::new(4.0, 2.0, 1.0));
        assert_eq!(g.offset, Vec3::ZERO);
        assert!(g.two_sided);
        // A point of the original mesh ends up where Size / MeshSize puts it.
        let mut cpu = CpuMesh { vertices: vec![Vertex { position: [1.0, 2.0, -1.0], normal: [0.0, 1.0, 0.0], uv: [0.0; 2] }], indices: vec![] };
        normalize(&mut cpu, &info);
        let drawn = Vec3::from(cpu.vertices[0].position) * g.scale + g.offset;
        assert!((drawn - (Vec3::new(1.0, 2.0, -1.0) - Vec3::new(0.0, 1.0, 0.0)) * Vec3::new(2.0, 1.0, 0.5)).length() < 1e-5, "{drawn}");
        assert_eq!(cpu.vertices[0].normal, [0.0, 1.0, 0.0]);
        // MeshSize unknown (an axis of 0): the mesh's box fills the Size.
        let unknown = mesh_ref(MeshKind::MeshPart, 0, 77, [0.0; 3]);
        let g = geometry(&part, Some(&unknown), |_| Some(info));
        assert_eq!(g.scale, Vec3::new(4.0, 2.0, 2.0));

        // A FileMesh keeps its own size times Scale, plus Offset.
        let fm = mesh_ref(MeshKind::SpecialMesh, 5, 9, [2.0, 2.0, 2.0]);
        let g = geometry(&part, Some(&fm), |_| Some(info));
        assert_eq!((g.key, g.scale), (MeshKey::Asset(9), Vec3::splat(4.0)));
        // Its centre (0, 1, 0) times Scale, plus Offset (0, 0.5, 0).
        assert_eq!(g.offset, Vec3::new(0.0, 2.5, 0.0));
        // Other SpecialMesh types scale the part's size.
        let head = mesh_ref(MeshKind::SpecialMesh, 0, 0, [1.25; 3]);
        let g = geometry(&look(Shape::Block, [2.0, 1.0, 1.0]), Some(&head), none);
        assert_eq!((g.key, g.scale), (MeshKey::Head, Vec3::splat(1.25)));
        let sphere = mesh_ref(MeshKind::SpecialMesh, 3, 0, [1.0, 0.5, 1.0]);
        let g = geometry(&look(Shape::Block, [2.0, 2.0, 2.0]), Some(&sphere), none);
        assert_eq!((g.key, g.scale), (MeshKey::Ball, Vec3::new(2.0, 1.0, 2.0)));
        let cyl = mesh_ref(MeshKind::CylinderMesh, 0, 0, [1.0; 3]);
        assert_eq!(geometry(&look(Shape::Block, [1.0, 3.0, 1.0]), Some(&cyl), none).key, MeshKey::CylinderY);
    }

    #[test]
    fn r6_template_boxes_put_each_face_of_the_template_where_roblox_does() {
        use crate::textures::template::{self, LEFT_LIMB, RIGHT_LIMB, TORSO};
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5;
        for (key, region) in [(MeshKey::R6Torso, TORSO), (MeshKey::R6RightLimb, RIGHT_LIMB), (MeshKey::R6LeftLimb, LEFT_LIMB)] {
            let m = key.primitive().unwrap();
            assert_eq!((m.vertices.len(), m.triangles()), (24, 12));
            let uv_at = |p: [f32; 3], n: [f32; 3]| m.vertices.iter().find(|v| v.position == p && v.normal == n).map(|v| v.uv).unwrap();
            // Front (-Z): its top left, seen from the front, is the character's right (+X) shoulder.
            assert!(near(uv_at([0.5, 0.5, -0.5], [0.0, 0.0, -1.0]), template::uv(region.front, 0.0, 0.0)));
            assert!(near(uv_at([-0.5, -0.5, -0.5], [0.0, 0.0, -1.0]), template::uv(region.front, 1.0, 1.0)));
            // Back (+Z): seen from behind, its top left is the character's left (-X).
            assert!(near(uv_at([-0.5, 0.5, 0.5], [0.0, 0.0, 1.0]), template::uv(region.back, 0.0, 0.0)));
            // Right side (+X): its left edge meets the back, its right edge the front.
            assert!(near(uv_at([0.5, 0.5, 0.5], [1.0, 0.0, 0.0]), template::uv(region.right, 0.0, 0.0)));
            assert!(near(uv_at([0.5, 0.5, -0.5], [1.0, 0.0, 0.0]), template::uv(region.right, 1.0, 0.0)));
            // Left side (-X): its left edge meets the front.
            assert!(near(uv_at([-0.5, 0.5, -0.5], [-1.0, 0.0, 0.0]), template::uv(region.left, 0.0, 0.0)));
            // Top: its lower edge meets the front's upper edge; bottom: its upper edge the front's lower.
            assert!(near(uv_at([0.5, 0.5, -0.5], [0.0, 1.0, 0.0]), template::uv(region.top, 0.0, 1.0)));
            assert!(near(uv_at([0.5, -0.5, -0.5], [0.0, -1.0, 0.0]), template::uv(region.bottom, 0.0, 0.0)));
            // Every UV lies in its face's rectangle.
            for v in &m.vertices {
                let px = [v.uv[0] * template::WIDTH, v.uv[1] * template::HEIGHT];
                assert!(template::all().iter().any(|r| px[0] >= r[0] && px[0] <= r[0] + r[2] && px[1] >= r[1] && px[1] <= r[1] + r[3]), "{px:?}");
            }
        }
        // The wrap is continuous round the torso: R, F, L, B left to right in the template.
        assert_eq!(TORSO.right[0] + TORSO.right[2] + 2.0, TORSO.front[0]);
        assert_eq!(TORSO.front[0] + TORSO.front[2] + 2.0, TORSO.left[0]);
    }

    #[test]
    fn decoded_meshes_keep_their_texture_coordinates() {
        let m = mesh::Mesh { positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]], normals: vec![], uvs: vec![[0.0, 0.0], [1.0, 0.0], [f32::NAN, 1.0]], indices: vec![0, 1, 2] };
        assert!(has_uvs(&m));
        let cpu = from_rsm1(&m);
        assert_eq!(cpu.vertices[1].uv, [1.0, 0.0]);
        assert_eq!(cpu.vertices[2].uv, [0.0, 1.0], "a broken coordinate reads as 0");
        assert!(MeshInfo::of(&cpu).uvs);
        let none = mesh::Mesh { uvs: vec![], ..m };
        assert!(!has_uvs(&none) && !MeshInfo::of(&from_rsm1(&none)).uvs);
    }

    #[test]
    fn decoded_meshes_get_normals_when_the_blob_has_none() {
        let m = mesh::Mesh { positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]], normals: vec![], uvs: vec![], indices: vec![0, 1, 2] };
        let cpu = from_rsm1(&m);
        for v in &cpu.vertices {
            assert!((Vec3::from(v.normal) - Vec3::Y).length() < 1e-5, "{:?}", v.normal);
        }
        let info = MeshInfo::of(&cpu);
        assert_eq!((info.vertices, info.triangles), (3, 1));
    }
}
