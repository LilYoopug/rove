//! # rove-render
//!
//! Rove's 3D view of a client's world, drawn like Roblox Studio's viewport:
//! parts with their shape, size, CFrame, colour, material (approximated),
//! transparency and reflectance; MeshParts and SpecialMeshes with their real
//! meshes; characters with name tags; Lighting (time of day, sun, ambient,
//! fog, Atmosphere) and a procedural sky; soft sun shadows; PointLights,
//! SpotLights and SurfaceLights (`lights.rs`); Neon's glow (bloom on High, a
//! halo around each glowing part below it); BillboardGuis and SurfaceGuis
//! with their frames and text (`gui.rs`).
//!
//! It reads the session worker's live scene stream (`RSC1` frames and `RSM1`
//! meshes, crate `rove-scene-format`) and draws with wgpu:
//!
//! - in the browser (feature `web`, target `wasm32-unknown-unknown`):
//!   WebGPU when it works, else WebGL2 (`web.rs`, the API in
//!   `~/relcheck/features/wave-c-contract.md` section 2);
//! - natively (feature `native`): offscreen to RGBA/PNG on Vulkan, Metal,
//!   DX12 or GL (`native.rs`), for tests and later the desktop app.
//!
//! The pieces: [`SceneView`] keeps the scene, smooth motion, the camera and
//! selection, and builds the frame's draw list on the CPU (no GPU needed:
//! unit-testable); [`Viewer`] adds the GPU device and the renderer.

pub mod camera;
pub mod cull;
pub mod draw;
pub mod fasthash;
pub mod effects;
pub mod gpu;
pub mod gui;
pub mod interp;
pub mod lighting;
pub mod lights;
pub mod materials;
pub mod meshes;
pub mod picking;
pub mod predict;
pub mod recording;
pub mod shadows;
pub mod sky;
pub mod synth;
pub mod terrain;
pub mod textures;

#[cfg(feature = "native")]
pub mod native;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
mod web;

pub use camera::{CameraMode, Pointer, PointerKind};
pub use gpu::Gpu;
pub use rove_scene_format as format;

use draw::{flags, Batch, DrawList, DrawStats, Instance, LineVertex, TexSet, Uniforms};
use fasthash::{FastMap, FastSet};
use format::{part_flags, Record, Shape};
use glam::{Mat4, Quat, Vec3, Vec4};
use meshes::{MeshInfo, MeshKey};
use std::collections::{HashMap, HashSet};

/// How much work each frame does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Quality {
    /// No shadows, no MSAA, no clouds, at most 1 pixel per CSS pixel.
    Low,
    /// 1024 shadow map (4 taps), 4x MSAA, up to 1.5 pixels per CSS pixel.
    Medium,
    /// 2048 shadow map (9 taps), 4x MSAA, clouds, Neon glow, up to 2 pixels per CSS pixel.
    High,
}

/// Neon parts that get a halo (below High) at most, the nearest first.
pub const MAX_HALOS: usize = 256;

impl Quality {
    pub fn parse(s: &str) -> Option<Quality> {
        Some(match s {
            "low" => Quality::Low,
            "medium" => Quality::Medium,
            "high" => Quality::High,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Quality::Low => "low",
            Quality::Medium => "medium",
            Quality::High => "high",
        }
    }
    pub fn shadow_size(self) -> u32 {
        match self {
            Quality::Low => 0,
            Quality::Medium => 1024,
            Quality::High => 2048,
        }
    }
    /// Studs the shadow map covers each side of the camera's focus.
    pub fn shadow_reach(self) -> f32 {
        match self {
            Quality::Low => 0.0,
            Quality::Medium => 110.0,
            Quality::High => 160.0,
        }
    }
    pub fn shadow_taps(self) -> f32 {
        match self {
            Quality::Low => 0.0,
            Quality::Medium => 4.0,
            Quality::High => 9.0,
        }
    }
    /// Local lights (PointLight, SpotLight, SurfaceLight) the shaders draw at most.
    pub fn max_lights(self) -> usize {
        match self {
            Quality::Low => 4,
            Quality::Medium => 12,
            Quality::High => lights::MAX_LIGHTS,
        }
    }
    /// Studs from the camera past which local lights fade out.
    pub fn light_reach(self) -> f32 {
        match self {
            Quality::Low => 140.0,
            Quality::Medium => 220.0,
            Quality::High => 320.0,
        }
    }
    /// Neon's glow: the blurred bloom passes (High), else a cheap halo
    /// sprite around each glowing part (one instanced draw, WebGL2-safe).
    pub fn bloom(self) -> bool {
        self == Quality::High
    }
    pub fn msaa(self) -> bool {
        self >= Quality::Medium
    }
    pub fn clouds(self) -> bool {
        self == Quality::High
    }
    /// The most device pixels per CSS pixel the canvas uses.
    pub fn max_pixel_ratio(self) -> f64 {
        match self {
            Quality::Low => 1.0,
            Quality::Medium => 1.5,
            Quality::High => 2.0,
        }
    }
    /// Parts whose bounding sphere covers less than this radius on screen (CSS
    /// pixels) aren't drawn: distance LOD by screen size, not by count, so a far
    /// bolt goes and a far building stays.
    pub fn lod_pixels(self) -> f32 {
        match self {
            Quality::Low => 1.25,
            Quality::Medium => 0.8,
            Quality::High => 0.5,
        }
    }
    /// Balls and cylinders smaller than this on screen (radius, CSS pixels) are
    /// drawn with fewer facets.
    pub fn low_poly_pixels(self) -> f32 {
        match self {
            Quality::Low => 48.0,
            Quality::Medium => 28.0,
            Quality::High => 16.0,
        }
    }
    /// The parts a view asks its stream for at most (`scene.subscribe`'s
    /// `max_parts`): the screen-size LOD keeps a big place cheap to draw, so
    /// this only bounds memory and the stream's work. Low keeps the stream's
    /// old cap (6000): every frame still walks every part the scene holds, and
    /// Low is the slow device's tier.
    pub fn part_budget(self) -> u32 {
        match self {
            Quality::Low => 6_000,
            Quality::Medium => 24_000,
            Quality::High => 40_000,
        }
    }
    /// How much of the in-world GUIs a frame draws: the nearest GUIs, the
    /// quads (boxes, outlines, glyphs) in all, and whether text outlines are drawn.
    pub fn gui_budget(self) -> gui::Budget {
        match self {
            Quality::Low => gui::Budget { guis: 24, quads: 3_000, strokes: false },
            Quality::Medium => gui::Budget { guis: 64, quads: 10_000, strokes: true },
            Quality::High => gui::Budget { guis: 128, quads: 20_000, strokes: true },
        }
    }
    pub fn lower(self) -> Option<Quality> {
        match self {
            Quality::High => Some(Quality::Medium),
            Quality::Medium => Some(Quality::Low),
            Quality::Low => None,
        }
    }
}

/// How a mesh that arrives comes in: from the loading ghost to solid over this long (ms).
pub const MESH_FADE_MS: f64 = 450.0;
/// A part whose mesh is still coming shows as a faint rounded box this opaque
/// (of the part's own opacity): where it is and how big, clearly not there yet.
pub const GHOST_OPACITY: f32 = 0.2;

/// The view's meshes (`viewer.mesh_progress()`): of the meshes its parts are
/// drawn with now, how many it has, how many can't load (drawn as stand-ins),
/// and how many are still coming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshProgress {
    pub needed: u32,
    pub ready: u32,
    pub failed: u32,
    pub missing: u32,
}

/// What applying one frame did (`viewer.apply_frame`'s answer).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInfo {
    pub reset: bool,
    pub more: bool,
    pub cursor: u64,
    pub generation: u32,
    pub added: u32,
    pub moved: u32,
    pub changed: u32,
    pub removed: u32,
}

/// A name tag over a character, in canvas CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub id: u32,
    pub name: String,
    pub display_name: String,
    pub local: bool,
    pub health: f32,
    pub max_health: f32,
    pub x: f32,
    pub y: f32,
    /// In front of the camera, on screen and near enough to read.
    pub visible: bool,
    pub distance: f32,
}

/// The view's numbers (`viewer.stats()`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub fps: f64,
    /// CPU time of the last frames (build + submit), ms.
    pub frame_ms: f64,
    pub parts: u32,
    pub drawn: u32,
    pub meshes: u32,
    pub meshes_missing: u32,
    /// Images on the GPU, and those the scene draws with that are still coming.
    pub images: u32,
    pub images_missing: u32,
    /// GPU bytes of mesh assets and of images.
    pub mesh_bytes: u64,
    pub image_bytes: u64,
    pub moving: u32,
    pub draw_calls: u32,
    pub triangles: u64,
    /// The CPU time of the last frame's draw list (`SceneView::build`), ms, smoothed.
    pub build_ms: f64,
    /// How long the GPU took with the last frames (submit to done), ms, smoothed;
    /// 0 where the backend can't tell (WebGL2, whose fences only report at the next frame).
    pub gpu_ms: f64,
    /// Parts the last frame left out (outside the view, too small on screen), drew with
    /// fewer facets, and drew into the shadow map.
    pub culled: u32,
    pub lod_dropped: u32,
    pub low_poly: u32,
    pub shadow_casters: u32,
    /// Instance bytes the last frame uploaded (only what changed).
    pub uploaded: u64,
    pub backend: String,
    pub adapter: String,
    pub quality: String,
    pub msaa: u32,
    pub shadow_map: u32,
    /// Local lights in the scene, and drawn this frame (the quality's budget).
    pub lights: u32,
    pub lights_drawn: u32,
    pub width: u32,
    pub height: u32,
    /// Terrain blocks held, regions meshed, and regions in range still to mesh.
    pub terrain_blocks: u32,
    pub terrain_regions: u32,
    pub terrain_waiting: u32,
    /// Effects drawn: emitters running, particles, beams, trails.
    pub effects: effects::EffectStats,
    /// In-world GUIs the scene has, drawn in the last frame, and their quads.
    pub guis: u32,
    pub guis_drawn: u32,
    pub gui_quads: u32,
}

const SELECTION_RGBA: [u8; 4] = [25, 153, 255, 255];

/// The CPU side of the view: the scene as the stream built it, smooth
/// motion, the camera, selection, and the draw list of the next frame.
pub struct SceneView {
    pub scene: format::Scene,
    pub interp: interp::Interp,
    pub camera: camera::Camera,
    mesh_info: FastMap<u64, MeshInfo>,
    failed: FastSet<u64>,
    /// Mesh assets that have simplified triangles for parts small on screen
    /// (`meshes::simplify`, drawn as `MeshKey::AssetLow`).
    lods: FastSet<u64>,
    /// Images the view has (width, height as uploaded) and those it gave up on.
    image_info: HashMap<u64, (u32, u32)>,
    image_failed: HashSet<u64>,
    /// When each mesh arrived (the view's clock, ms): it fades in from there.
    arrived: FastMap<u64, f64>,
    selected: Option<String>,
    selected_part: Option<u32>,
    last_now: Option<f64>,
    started: Option<f64>,
    draw_time: f64,
    prev_more: bool,
    /// The frame being drawn.
    pub list: DrawList,
    picks: Vec<picking::Target>,
    /// Opaque instances by (moving, two-sided, mesh): still parts first, so a
    /// frame where only characters move leaves the start of the instance
    /// buffer as it was (and the renderer uploads only what changed). Each
    /// with how far it is (its sphere's near side) and its id: drawn near to
    /// far, so the depth test skips the shading of what is hidden.
    /// Keyed by their textures too (`TexSet::NONE`: the untextured pipelines).
    buckets: FastMap<(bool, bool, MeshKey, TexSet), Vec<(f32, u32, Instance)>>,
    blend: Vec<(f32, u32, MeshKey, bool, TexSet, Instance)>,
    /// The sun's shadow casters inside the shadow map's box, by mesh.
    shadow_buckets: FastMap<MeshKey, Vec<Instance>>,
    /// What the quarter-size glow image draws: what glows, and the parts big
    /// enough there to hide it.
    glow_buckets: FastMap<(bool, MeshKey), Vec<Instance>>,
    /// The bucket keys of the frame being built, in draw order.
    keys: Vec<(bool, bool, MeshKey, TexSet)>,
    /// Canvas size in CSS pixels (picking and labels).
    pub viewport: (f32, f32),
    /// The driven character, predicted (`predict.rs`).
    pub predictor: predict::Predictor,
    /// The local lights the shaders draw this frame (`lights::select`).
    pub lights: lights::LightUniforms,
    placed: Vec<lights::Placed>,
    halos: Vec<(f32, Instance)>,
    /// What the predictor drew this frame (None: the stream's pose).
    predicted: Option<predict::Root>,
    /// Character parts -> the part each hangs from (by the rig's names), and each
    /// character's parts.
    rig: HashMap<u32, u32>,
    members: HashMap<u32, Vec<u32>>,
    rig_dirty: bool,
    /// Character parts' poses at the draw time (limbs follow their parents), this frame.
    drawn: FastMap<u32, format::Pose>,
    /// The local character's root part id the predictor follows.
    predicted_root: u32,
    /// Don't draw the local character (the camera is inside its head: first person).
    pub hide_local: bool,
    /// The highest material detail level the device gets (`materials::backend_cap`).
    pub material_cap: u8,
    /// Where the local root was drawn when the page set the external pose: the pose
    /// moves with the character from there, so a camera worked out from the last
    /// frame's root doesn't trail the character by a frame.
    external_anchor: Option<Vec3>,
    /// Smooth terrain's meshes (`terrain.rs`).
    pub terrain: terrain::TerrainView,
    /// Particle emitters, beams and trails, simulated here.
    pub effects: effects::Effects,
    /// TextScaled sizes of the GUIs' text, worked out once per box.
    gui_text: gui::ScaledCache,
}

impl Default for SceneView {
    fn default() -> Self {
        SceneView {
            scene: format::Scene::new(),
            interp: interp::Interp::new(),
            camera: camera::Camera::new(),
            mesh_info: FastMap::default(),
            failed: FastSet::default(),
            lods: FastSet::default(),
            image_info: HashMap::new(),
            image_failed: HashSet::new(),
            arrived: FastMap::default(),
            selected: None,
            selected_part: None,
            last_now: None,
            started: None,
            draw_time: 0.0,
            prev_more: false,
            list: DrawList::default(),
            picks: Vec::new(),
            buckets: FastMap::default(),
            blend: Vec::new(),
            shadow_buckets: FastMap::default(),
            glow_buckets: FastMap::default(),
            keys: Vec::new(),
            viewport: (1280.0, 720.0),
            predictor: predict::Predictor::new(),
            lights: lights::LightUniforms::default(),
            placed: Vec::new(),
            halos: Vec::new(),
            predicted: None,
            rig: HashMap::new(),
            members: HashMap::new(),
            rig_dirty: false,
            drawn: FastMap::default(),
            predicted_root: 0,
            hide_local: false,
            material_cap: materials::detail::FULL,
            external_anchor: None,
            terrain: terrain::TerrainView::new(),
            effects: effects::Effects::new(),
            gui_text: gui::ScaledCache::default(),
        }
    }
}

fn quat(r: [f32; 4]) -> Quat {
    Quat::from_array(r).normalize()
}

fn pose_mul(a: &format::Pose, b: &format::Pose) -> format::Pose {
    let qa = quat(a.rotation);
    let p = Vec3::from(a.position) + qa * Vec3::from(b.position);
    format::Pose { position: p.to_array(), rotation: (qa * quat(b.rotation)).normalize().to_array() }
}

/// `b` in `a`'s frame: a⁻¹·b.
fn pose_rel(a: &format::Pose, b: &format::Pose) -> format::Pose {
    let inv = quat(a.rotation).conjugate();
    let p = inv * (Vec3::from(b.position) - Vec3::from(a.position));
    format::Pose { position: p.to_array(), rotation: (inv * quat(b.rotation)).normalize().to_array() }
}

fn pose_differs(a: &format::Pose, b: &format::Pose) -> bool {
    let dp = (0..3).map(|k| (a.position[k] - b.position[k]).abs()).fold(0.0f32, f32::max);
    let dot: f32 = (0..4).map(|k| a.rotation[k] * b.rotation[k]).sum();
    dp > 1e-3 || dot.abs() < 0.999_999
}

/// The body part a character part hangs from (R15 and R6 names): what its pose is kept
/// relative to. Anything else (accessories, tools) hangs from the nearest body part.
pub fn rig_parent(name: &str) -> Option<&'static str> {
    Some(match name {
        "LowerTorso" | "Torso" => "HumanoidRootPart",
        "UpperTorso" | "LeftUpperLeg" | "RightUpperLeg" => "LowerTorso",
        "LeftUpperArm" | "RightUpperArm" => "UpperTorso",
        "LeftLowerArm" => "LeftUpperArm",
        "RightLowerArm" => "RightUpperArm",
        "LeftHand" => "LeftLowerArm",
        "RightHand" => "RightLowerArm",
        "LeftLowerLeg" => "LeftUpperLeg",
        "RightLowerLeg" => "RightUpperLeg",
        "LeftFoot" => "LeftLowerLeg",
        "RightFoot" => "RightLowerLeg",
        "Left Arm" | "Right Arm" | "Left Leg" | "Right Leg" => "Torso",
        _ => return None,
    })
}

fn is_body(name: &str) -> bool {
    name == "HumanoidRootPart" || name == "Head" || rig_parent(name).is_some()
}

/// What a character's part wears, by its name: R6's plain-box body parts
/// (drawn as template boxes), R15's meshes (their own texture coordinates
/// point into the template), and the head (its face).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyRole {
    /// R6 Torso: pants, shirt, T-shirt.
    R6Torso,
    R6RightArm,
    R6LeftArm,
    R6RightLeg,
    R6LeftLeg,
    /// R15 UpperTorso: pants, shirt, T-shirt; LowerTorso: pants, shirt.
    UpperTorso,
    LowerTorso,
    /// R15 arm pieces (shirt) and leg pieces (pants).
    Arm,
    Leg,
    Head,
}

pub fn body_role(name: &str) -> Option<BodyRole> {
    Some(match name {
        "Torso" => BodyRole::R6Torso,
        "Right Arm" => BodyRole::R6RightArm,
        "Left Arm" => BodyRole::R6LeftArm,
        "Right Leg" => BodyRole::R6RightLeg,
        "Left Leg" => BodyRole::R6LeftLeg,
        "UpperTorso" => BodyRole::UpperTorso,
        "LowerTorso" => BodyRole::LowerTorso,
        "LeftUpperArm" | "LeftLowerArm" | "LeftHand" | "RightUpperArm" | "RightLowerArm" | "RightHand" => BodyRole::Arm,
        "LeftUpperLeg" | "LeftLowerLeg" | "LeftFoot" | "RightUpperLeg" | "RightLowerLeg" | "RightFoot" => BodyRole::Leg,
        "Head" => BodyRole::Head,
        _ => return None,
    })
}

/// The images one part is drawn with, of those the view has (`has`), and
/// the mesh it is drawn with then (R6 body boxes become template boxes);
/// `flags` gets the base texture's mode. Nothing it can't draw is named:
/// a missing or failed image leaves the part as it was.
#[allow(clippy::too_many_arguments)]
pub fn textures_of(
    name: &str,
    character: bool,
    mesh: Option<&format::MeshRef>,
    key: MeshKey,
    uvs: bool,
    look: Option<&format::CharLook>,
    has: impl Fn(u64) -> bool,
    flags: &mut u8,
) -> (TexSet, MeshKey) {
    let mut set = TexSet::NONE;
    let mut key_out = key;
    let have = |id: u64| if id != 0 && has(id) { id } else { 0 };
    if let Some(m) = mesh {
        let base = have(m.texture);
        if base != 0 && matches!(key, MeshKey::Asset(_)) && uvs {
            set.base = base;
            match m.kind {
                format::MeshKind::SpecialMesh => *flags |= flags::TEX_MULTIPLY,
                format::MeshKind::MeshPart if m.mesh_type & format::mesh_part::ALPHA_CUTOUT != 0 => *flags |= flags::TEX_CUTOUT,
                _ => {}
            }
        }
    }
    let (Some(look), true) = (look, character) else { return (set, key_out) };
    let Some(role) = body_role(name) else { return (set, key_out) };
    let (shirt, pants, graphic) = (have(look.shirt), have(look.pants), have(look.graphic));
    let r6 = |k: MeshKey, wanted: bool, key_out: &mut MeshKey| {
        // R6 body parts are plain boxes: drawn as boxes that carry the template.
        let plain = key == MeshKey::Block && mesh.is_none_or(|m| m.kind == format::MeshKind::BlockMesh);
        if plain && wanted {
            *key_out = k;
            true
        } else {
            false
        }
    };
    let mesh_uvs = matches!(key, MeshKey::Asset(_)) && uvs;
    match role {
        BodyRole::R6Torso => {
            if r6(MeshKey::R6Torso, shirt | pants | graphic != 0, &mut key_out) {
                (set.pants, set.shirt, set.graphic) = (pants, shirt, graphic);
            }
        }
        BodyRole::R6RightArm | BodyRole::R6LeftArm => {
            let k = if role == BodyRole::R6RightArm { MeshKey::R6RightLimb } else { MeshKey::R6LeftLimb };
            if r6(k, shirt != 0, &mut key_out) {
                set.shirt = shirt;
            }
        }
        BodyRole::R6RightLeg | BodyRole::R6LeftLeg => {
            let k = if role == BodyRole::R6RightLeg { MeshKey::R6RightLimb } else { MeshKey::R6LeftLimb };
            if r6(k, pants != 0, &mut key_out) {
                set.pants = pants;
            }
        }
        BodyRole::UpperTorso if mesh_uvs => (set.pants, set.shirt, set.graphic) = (pants, shirt, graphic),
        BodyRole::LowerTorso if mesh_uvs => (set.pants, set.shirt) = (pants, shirt),
        BodyRole::Arm if mesh_uvs => set.shirt = shirt,
        BodyRole::Leg if mesh_uvs => set.pants = pants,
        BodyRole::Head => {
            // The face, on the front of the head's box (a classic head, a head mesh).
            let shown = look.face_transparency < 250;
            let head_shape = matches!(key, MeshKey::Head | MeshKey::Asset(_) | MeshKey::Block | MeshKey::Ball);
            if shown && head_shape {
                set.face = have(look.face);
            }
        }
        _ => {}
    }
    (set, key_out)
}

impl SceneView {
    pub fn new() -> SceneView {
        SceneView::default()
    }

    /// Applies one RSC1 frame that arrived at `t` (ms, the clock `update` is given).
    pub fn apply_frame_at(&mut self, bytes: &[u8], t: f64) -> Result<FrameInfo, format::Error> {
        let frame = format::decode(bytes)?;
        Ok(self.apply(&frame, t))
    }

    pub fn apply(&mut self, frame: &format::Frame, arrival: f64) -> FrameInfo {
        let reset = frame.reset() || frame.generation != self.scene.generation;
        if reset {
            self.interp.clear();
            self.camera.snap();
            self.selected_part = None;
            self.predictor.forget();
            self.rig.clear();
            self.members.clear();
            self.drawn.clear();
            self.terrain.clear();
        }
        // The worker's clock, when the frame carries it (it comes first).
        let clock = frame.records.iter().find_map(|r| match r {
            Record::Clock { server_us, .. } => Some(*server_us),
            _ => None,
        });
        let t = self.interp.stamp(arrival, clock);
        // Characters whose parts move in this frame, and their parts' poses relative to the
        // part each hangs from, before it.
        let mut touched: HashSet<u32> = HashSet::new();
        for record in &frame.records {
            match record {
                Record::PartNew { id, group, .. } => {
                    self.interp.forget(*id);
                    self.rig_dirty = true;
                    if *group != 0 {
                        touched.insert(*group);
                    }
                }
                Record::PartDel { id } => {
                    self.interp.forget(*id);
                    self.rig_dirty = true;
                }
                Record::Character { .. } | Record::CharacterDel { .. } => self.rig_dirty = true,
                Record::TerrainBlock { key, .. } | Record::TerrainDel { key } => self.terrain.block_changed(*key),
                Record::PartPose { id, pose } if !reset => {
                    if let Some(p) = self.scene.parts.get(id) {
                        if p.group != 0 {
                            touched.insert(p.group);
                        }
                        let old = p.pose;
                        self.interp.moved(*id, t, Some(old), *pose);
                    }
                }
                Record::Camera { pose, .. } => {
                    let old = if reset { None } else { self.scene.camera.map(|c| c.0) };
                    self.interp.camera_moved(t, old, *pose);
                }
                _ => {}
            }
        }
        let mut old_rel: Vec<(u32, format::Pose)> = Vec::new();
        if !reset {
            for g in &touched {
                for &id in self.members.get(g).into_iter().flatten() {
                    if let (Some(&parent), Some(p)) = (self.rig.get(&id), self.scene.parts.get(&id)) {
                        if let Some(pp) = self.scene.parts.get(&parent) {
                            old_rel.push((id, pose_rel(&pp.pose, &p.pose)));
                        }
                    }
                }
            }
        }
        // Learn the pull interval from ordinary pulls (not a snapshot's parts).
        if !frame.more() && !self.prev_more {
            self.interp.frame_arrived(t);
        }
        self.prev_more = frame.more();
        let applied = self.scene.apply(frame);
        if self.rig_dirty {
            self.rebuild_rig();
        }
        // Limbs relative to their parents, after the frame.
        for (id, old) in old_rel {
            let (Some(&parent), Some(p)) = (self.rig.get(&id), self.scene.parts.get(&id)) else { continue };
            let Some(pp) = self.scene.parts.get(&parent) else { continue };
            let new = pose_rel(&pp.pose, &p.pose);
            if pose_differs(&old, &new) || self.interp.rel_pose(id, t).is_some() {
                self.interp.rel_moved(id, t, Some(old), new);
            }
        }
        // The stream's root of the driven character: the prediction reconciles against it.
        if let Some(ch) = self.scene.local_character() {
            let root = ch.root;
            if root != self.predicted_root {
                self.predictor.forget();
                self.predicted_root = root;
            }
            let moved = frame.records.iter().any(|r| matches!(r, Record::PartPose { id, .. } | Record::PartNew { id, .. } if *id == root));
            if let Some(p) = self.scene.parts.get(&root).filter(|_| moved || self.predictor.enabled) {
                let pos = Vec3::from(p.pose.position);
                let yaw = camera::yaw_of(quat(p.pose.rotation));
                let picks = &self.picks;
                let (terrain, ground) = (&self.terrain, &self.scene.terrain);
                let world = |o: Vec3, d: Vec3, max: f32| {
                    let part = picking::clearance(&picking::Ray { origin: o, dir: d }, picks.iter());
                    nearer(part, terrain.raycast(ground, o, d, max)).filter(|h| *h <= max)
                };
                self.predictor.server_sample(t, pos, yaw, &world);
            }
        } else if self.predicted_root != 0 {
            self.predictor.forget();
            self.predicted_root = 0;
        }
        if let Some(cs) = self.scene.char_state {
            self.predictor.params = predict::Params::from_state(&cs);
        }
        FrameInfo {
            reset: applied.reset,
            more: frame.more(),
            cursor: frame.cursor,
            generation: frame.generation,
            added: applied.added,
            moved: applied.moved,
            changed: applied.changed,
            removed: applied.removed,
        }
    }

    /// A mesh asset arrived (decoded RSM1).
    pub fn add_mesh_info(&mut self, id: u64, info: MeshInfo) {
        if self.mesh_info.insert(id, info).is_none() {
            // A mesh new to the view fades in; one it had before (dropped for
            // room, sent again) is simply there.
            if !self.arrived.contains_key(&id) {
                self.arrived.insert(id, self.last_now.unwrap_or(0.0));
            }
        }
        self.failed.remove(&id);
    }

    /// The worker couldn't give this mesh: keep drawing its box.
    pub fn mesh_failed(&mut self, id: u64) {
        self.failed.insert(id);
    }

    pub fn forget_mesh(&mut self, id: u64) {
        self.mesh_info.remove(&id);
        self.lods.remove(&id);
    }

    /// Mesh asset `id` has simplified triangles: parts small on screen draw them.
    pub fn set_mesh_lod(&mut self, id: u64, has: bool) {
        if has {
            self.lods.insert(id);
        } else {
            self.lods.remove(&id);
        }
    }

    /// Mesh asset ids the scene's parts draw with (MeshParts, FileMeshes).
    pub fn needed_meshes(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .scene
            .parts
            .values()
            .filter_map(|p| p.mesh)
            .filter(|m| m.mesh != 0 && (m.kind == format::MeshKind::MeshPart || (m.kind == format::MeshKind::SpecialMesh && m.mesh_type == 5)))
            .map(|m| m.mesh)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Mesh ids the scene needs and the view neither has nor gave up on,
    /// those nearest the camera first (what to ask for first).
    pub fn missing_meshes(&self) -> Vec<u64> {
        let eye = self.camera.eye;
        let mut nearest: HashMap<u64, f32> = HashMap::new();
        for p in self.scene.parts.values() {
            let Some(m) = p.mesh else { continue };
            if m.mesh == 0 || !(m.kind == format::MeshKind::MeshPart || (m.kind == format::MeshKind::SpecialMesh && m.mesh_type == 5)) {
                continue;
            }
            if self.mesh_info.contains_key(&m.mesh) || self.failed.contains(&m.mesh) {
                continue;
            }
            let d = eye.distance_squared(Vec3::from(p.pose.position));
            nearest.entry(m.mesh).and_modify(|e| *e = e.min(d)).or_insert(d);
        }
        let mut ids: Vec<(f32, u64)> = nearest.into_iter().map(|(id, d)| (d, id)).collect();
        ids.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// Of the meshes the scene's parts are drawn with: had, failed, still coming.
    pub fn mesh_progress(&self) -> MeshProgress {
        let mut p = MeshProgress::default();
        for id in self.needed_meshes() {
            p.needed += 1;
            if self.mesh_info.contains_key(&id) {
                p.ready += 1;
            } else if self.failed.contains(&id) {
                p.failed += 1;
            } else {
                p.missing += 1;
            }
        }
        p
    }

    /// Whether the view gave up on this mesh.
    pub fn mesh_has_failed(&self, id: u64) -> bool {
        self.failed.contains(&id)
    }

    pub fn loaded_meshes(&self) -> usize {
        self.mesh_info.len()
    }

    /// An image arrived (its size as uploaded).
    pub fn add_image_info(&mut self, id: u64, width: u32, height: u32) {
        self.image_info.insert(id, (width, height));
        self.image_failed.remove(&id);
    }

    /// The worker (or the browser) couldn't give this image: draw without it.
    pub fn image_failed(&mut self, id: u64) {
        if !self.image_info.contains_key(&id) {
            self.image_failed.insert(id);
        }
    }

    pub fn forget_image(&mut self, id: u64) {
        self.image_info.remove(&id);
    }

    pub fn has_image(&self, id: u64) -> bool {
        self.image_info.contains_key(&id)
    }

    pub fn image_has_failed(&self, id: u64) -> bool {
        self.image_failed.contains(&id)
    }

    pub fn loaded_images(&self) -> usize {
        self.image_info.len()
    }

    /// Each image the scene draws with and the squared distance from the
    /// camera of the nearest part that uses it: mesh textures, and what the
    /// characters in view wear.
    fn image_uses(&self) -> HashMap<u64, f32> {
        let eye = self.camera.eye;
        let mut uses: HashMap<u64, f32> = HashMap::new();
        let mut near_char: HashMap<u32, f32> = HashMap::new();
        for p in self.scene.parts.values() {
            let d = eye.distance_squared(Vec3::from(p.pose.position));
            if let Some(m) = p.mesh {
                if m.texture != 0 && (m.kind == format::MeshKind::MeshPart || (m.kind == format::MeshKind::SpecialMesh && m.mesh_type == 5)) {
                    uses.entry(m.texture).and_modify(|e| *e = e.min(d)).or_insert(d);
                }
            }
            if p.group != 0 {
                near_char.entry(p.group).and_modify(|e| *e = e.min(d)).or_insert(d);
            }
        }
        for (group, d) in near_char {
            if let Some(look) = self.scene.looks.get(&group) {
                for id in look.images() {
                    uses.entry(id).and_modify(|e| *e = e.min(d)).or_insert(d);
                }
            }
        }
        uses
    }

    /// Image ids the scene draws with (each once).
    pub fn needed_images(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.image_uses().into_keys().collect();
        ids.sort_unstable();
        ids
    }

    /// Images the scene needs that the view neither has nor gave up on,
    /// nearest the camera first.
    pub fn missing_images(&self) -> Vec<u64> {
        let mut ids: Vec<(f32, u64)> = self.image_uses().into_iter().filter(|(id, _)| !self.image_info.contains_key(id) && !self.image_failed.contains(id)).map(|(id, d)| (d, id)).collect();
        ids.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// Of the images the scene draws with: had, failed, still coming.
    pub fn image_progress(&self) -> MeshProgress {
        let mut p = MeshProgress::default();
        for id in self.needed_images() {
            p.needed += 1;
            if self.image_info.contains_key(&id) {
                p.ready += 1;
            } else if self.image_failed.contains(&id) {
                p.failed += 1;
            } else {
                p.missing += 1;
            }
        }
        p
    }

    /// Selects the part whose explorer id is `instance` (or nothing).
    pub fn select(&mut self, instance: Option<&str>) {
        self.selected = instance.map(str::to_string);
        self.selected_part = None;
        self.resolve_selection();
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    fn resolve_selection(&mut self) {
        let Some(want) = &self.selected else { return };
        if self.selected_part.is_some_and(|id| self.scene.parts.get(&id).is_some_and(|p| &p.instance == want)) {
            return;
        }
        self.selected_part = self.scene.parts.values().find(|p| &p.instance == want).map(|p| p.id);
    }

    /// A part's pose at the draw time (smoothed while it moves; a character's parts follow
    /// the part they hang from, and the driven character's root is predicted).
    pub fn pose_of(&self, id: u32) -> Option<format::Pose> {
        self.drawn.get(&id).copied().or_else(|| self.interp.pose(id, self.draw_time)).or_else(|| self.scene.parts.get(&id).map(|p| p.pose))
    }

    /// Which part each character part hangs from: the rig's own names (R15, R6), else the
    /// nearest body part (accessories, tools), else the root.
    fn rebuild_rig(&mut self) {
        self.rig_dirty = false;
        self.rig.clear();
        self.members.clear();
        for p in self.scene.parts.values() {
            if p.group != 0 {
                self.members.entry(p.group).or_default().push(p.id);
            }
        }
        for (group, ids) in self.members.iter_mut() {
            ids.sort_unstable();
            let by_name: HashMap<&str, u32> = ids.iter().filter_map(|id| self.scene.parts.get(id).map(|p| (p.name.as_str(), *id))).collect();
            let root = self.scene.characters.get(group).map(|c| c.root).filter(|r| *r != 0 && self.scene.parts.contains_key(r)).or_else(|| by_name.get("HumanoidRootPart").copied());
            let body: Vec<(u32, Vec3)> = ids
                .iter()
                .filter_map(|id| self.scene.parts.get(id))
                .filter(|p| is_body(&p.name) || Some(p.id) == root)
                .map(|p| (p.id, Vec3::from(p.pose.position)))
                .collect();
            for id in ids.iter() {
                let Some(p) = self.scene.parts.get(id) else { continue };
                if Some(*id) == root {
                    continue;
                }
                let parent = match rig_parent(&p.name) {
                    Some(name) => by_name.get(name).copied().or(root),
                    None if p.name == "Head" => by_name.get("UpperTorso").or(by_name.get("Torso")).copied().or(root),
                    None => {
                        let at = Vec3::from(p.pose.position);
                        body.iter().filter(|(b, _)| b != id).min_by(|a, b| a.1.distance_squared(at).total_cmp(&b.1.distance_squared(at))).map(|b| b.0).or(root)
                    }
                };
                if let Some(parent) = parent.filter(|q| q != id) {
                    self.rig.insert(*id, parent);
                }
            }
        }
        // Never a loop (a part named like its own ancestor): drop any edge that closes one.
        let ids: Vec<u32> = self.rig.keys().copied().collect();
        for id in ids {
            let mut at = id;
            for _ in 0..16 {
                match self.rig.get(&at) {
                    Some(&next) if next == id => {
                        self.rig.remove(&id);
                        break;
                    }
                    Some(&next) => at = next,
                    None => break,
                }
            }
        }
    }

    /// The driven character's root, predicted, and every character part at the draw time.
    fn place_characters(&mut self, now: f64) {
        self.drawn.clear();
        let t = self.draw_time;
        // The local root: the prediction, else the stream's.
        self.predicted = None;
        if self.predicted_root != 0 {
            if let Some(p) = self.scene.parts.get(&self.predicted_root) {
                let stream = self.interp.pose(p.id, t).unwrap_or(p.pose);
                let centre = Vec3::from(stream.position);
                let near: Vec<&picking::Target> = self.picks.iter().filter(|k| k.solid && (k.centre - centre).length() < 48.0 + k.half.length()).collect();
                let (terrain, ground) = (&self.terrain, &self.scene.terrain);
                let world = |o: Vec3, d: Vec3, max: f32| {
                    let part = picking::clearance(&picking::Ray { origin: o, dir: d }, near.iter().copied());
                    nearer(part, terrain.raycast(ground, o, d, max)).filter(|h| *h <= max)
                };
                let root = self.predictor.step(now, Some((centre, camera::yaw_of(quat(stream.rotation)))), &world);
                if let Some(r) = root {
                    self.drawn.insert(p.id, format::Pose { position: r.position.to_array(), rotation: self.predictor.rotation().to_array() });
                }
                self.predicted = root;
            }
        }
        // Then each part from its parent (roots first: depth by walking up).
        let mut order: Vec<(u32, u32)> = Vec::with_capacity(self.rig.len());
        for &id in self.rig.keys() {
            let mut depth = 0;
            let mut at = id;
            while let Some(&up) = self.rig.get(&at) {
                depth += 1;
                at = up;
                if depth > 16 {
                    break;
                }
            }
            order.push((depth, id));
        }
        order.sort_unstable();
        for (_, id) in order {
            let parent = self.rig[&id];
            let (Some(p), Some(pp)) = (self.scene.parts.get(&id), self.scene.parts.get(&parent)) else { continue };
            let parent_now = self.drawn.get(&parent).copied().or_else(|| self.interp.pose(parent, t)).unwrap_or(pp.pose);
            let rel = self.interp.rel_pose(id, t).unwrap_or_else(|| pose_rel(&pp.pose, &p.pose));
            self.drawn.insert(id, pose_mul(&parent_now, &rel));
        }
    }

    /// What the predictor draws for the driven character's root, if it predicts now.
    pub fn local_root(&self) -> Option<predict::Root> {
        self.predicted
    }

    /// The local character's root as drawn (predicted or streamed), with its yaw.
    pub fn drawn_local_root(&self) -> Option<(Vec3, f32)> {
        let ch = self.scene.local_character()?;
        let pose = self.pose_of(ch.root).filter(|_| ch.root != 0)?;
        Some((Vec3::from(pose.position), camera::yaw_of(quat(pose.rotation))))
    }

    fn subject(&self) -> camera::Subject {
        let mut s = camera::Subject::default();
        if let Some(ch) = self.scene.local_character() {
            let anchor = [ch.root, ch.head].into_iter().find(|id| *id != 0 && self.scene.parts.contains_key(id));
            if let Some(id) = anchor {
                if let Some(pose) = self.pose_of(id) {
                    let lift = if id == ch.root { 1.5 } else { 0.0 };
                    s.target = Some(Vec3::from(pose.position) + Vec3::Y * lift);
                    s.facing = Some(camera::yaw_of(quat(pose.rotation)));
                    s.moving = self.interp.pose(id, self.draw_time).is_some();
                }
            }
        }
        if s.target.is_none() {
            if let Some((p, _)) = self.scene.focus {
                s.target = Some(Vec3::from(p));
            }
        }
        if s.target.is_none() && !self.scene.parts.is_empty() {
            // Nothing to follow: the middle of what is there.
            let sum: Vec3 = self.scene.parts.values().take(512).map(|p| Vec3::from(p.pose.position)).sum();
            s.target = Some(sum / self.scene.parts.len().min(512) as f32);
        }
        let game = self.interp.camera(self.draw_time).or(self.scene.camera.map(|c| c.0));
        if let (Some(pose), Some((_, fov))) = (game, self.scene.camera) {
            let mut position = Vec3::from(pose.position);
            // The client's camera follows its character: while the view predicts the
            // character, the camera goes with the prediction (by as much as the drawn root is
            // ahead of the stream's).
            if let (Some(r), Some(p)) = (self.predicted, self.scene.parts.get(&self.predicted_root)) {
                let stream = self.interp.pose(p.id, self.draw_time).unwrap_or(p.pose);
                position += r.position - Vec3::from(stream.position);
            }
            s.game = Some((position, quat(pose.rotation), fov));
        }
        s
    }

    /// Advances the clock to `now` (ms) and moves the camera.
    pub fn update(&mut self, now: f64) {
        let dt = self.last_now.map(|l| ((now - l) / 1000.0) as f32).unwrap_or(0.0);
        self.last_now = Some(now);
        self.started.get_or_insert(now);
        self.interp.advance(now);
        self.draw_time = self.interp.draw_time(now);
        self.interp.prune(self.draw_time);
        self.place_characters(now);
        self.resolve_selection();
        let subject = self.subject();
        self.camera.update(dt, now, &subject);
        if self.camera.mode == CameraMode::External {
            if let (Some(anchor), Some((root, _))) = (self.external_anchor, self.drawn_local_root()) {
                let shift = root - anchor;
                if shift.is_finite() && shift.length() < 50.0 {
                    self.camera.eye += shift;
                }
            }
        }
        self.pop_camera();
    }

    /// The External camera's pose, worked out by the page from the local root as
    /// `drawn_local_root` gave it (the last frame's): it moves with the character from there.
    pub fn set_camera_pose(&mut self, eye: Vec3, rotation: Quat, fov_deg: f32) {
        self.external_anchor = self.drawn_local_root().map(|r| r.0);
        self.camera.set_pose(eye, rotation, fov_deg);
    }

    /// The local character's head as drawn (first person and the camera's subject).
    pub fn drawn_local_head(&self) -> Option<Vec3> {
        let ch = self.scene.local_character()?;
        (ch.head != 0).then(|| self.pose_of(ch.head)).flatten().map(|p| Vec3::from(p.position))
    }

    /// Follow comes in front of a wall between the camera and the character, as
    /// Roblox's camera does, instead of looking through it. (Orbit is Studio's
    /// camera: it goes where it is put.)
    fn pop_camera(&mut self) {
        if self.camera.mode != CameraMode::Follow {
            return;
        }
        let (target, eye) = (self.camera.target, self.camera.eye);
        let along = eye - target;
        let dist = along.length();
        if dist < 1.0 {
            return;
        }
        let ray = picking::Ray { origin: target, dir: along / dist };
        if let Some(hit) = nearer(picking::clearance(&ray, &self.picks), self.terrain.raycast(&self.scene.terrain, ray.origin, ray.dir, dist)) {
            if hit < dist {
                self.camera.eye = target + ray.dir * (hit - 0.4).max(0.5);
            }
        }
    }

    /// The clock the view last drew at (ms).
    pub fn now(&self) -> f64 {
        self.last_now.unwrap_or(0.0)
    }

    /// Builds the draw list and the frame's uniforms.
    ///
    /// Every part is a pick target (clicks, the camera's walls and the
    /// prediction see the whole scene), but only what the frame needs is
    /// drawn (`cull.rs`): parts in the camera's view and big enough on screen
    /// for `quality`, round shapes with fewer facets when small, the sun's
    /// shadow casters inside the shadow map's box, and on high quality a glow
    /// image of what glows and what hides it.
    pub fn build(&mut self, quality: Quality, encode_srgb: bool) -> Uniforms {
        let env = lighting::environment(&self.scene.lighting, &self.scene.atmosphere, &self.scene.sky);
        let eye = self.camera.eye;
        let t = self.draw_time;
        let hidden_group = if self.hide_local { self.scene.local_character().map(|c| c.id) } else { None };
        let clock = self.last_now.unwrap_or(0.0);
        self.terrain.step(&self.scene.terrain, eye, quality);
        let view_proj = self.camera.view_projection();
        let shadows_on = env.shadows && quality.shadow_size() > 0;
        let reach = quality.shadow_reach();
        let light = if shadows_on { shadows::light_matrix(self.camera.focus_point(), env.light_dir, reach, quality.shadow_size()) } else { Mat4::IDENTITY };
        let texel = shadows::texel_studs(reach.max(1.0), quality.shadow_size().max(1));
        let cull = cull::Cull::new(view_proj, eye, self.camera.fov_y, self.viewport.1, quality.lod_pixels(), quality.low_poly_pixels(), shadows_on.then_some((light, texel)));
        let glow_pass = quality.bloom();
        let material_detail = materials::quality_level(quality).min(self.material_cap);
        let SceneView { scene, interp, mesh_info, failed, lods, arrived, list, picks, buckets, blend, shadow_buckets, glow_buckets, keys, selected_part, drawn, terrain, placed, halos, effects, image_info, .. } = self;
        list.clear();
        picks.clear();
        blend.clear();
        placed.clear();
        halos.clear();
        let bloom = quality.bloom();
        for b in buckets.values_mut() {
            b.clear();
        }
        for b in glow_buckets.values_mut().chain(shadow_buckets.values_mut()) {
            b.clear();
        }
        let mut glowing = false;
        // In the map's own order: a walk through memory, where looking each id up
        // in turn was a cache miss per part (a third of the frame at 20 000 parts).
        // The draw order doesn't depend on it: batches go by mesh, near to far.
        let nobody_moves = drawn.is_empty() && interp.moving() == 0;
        for p in scene.parts.values() {
            let id = p.id;
            let mut opacity = 1.0 - p.look.transparency as f32 / 255.0;
            let mat = materials::material(p.look.material);
            if opacity < 0.015 && mat.class != materials::class::FORCEFIELD {
                continue;
            }
            if hidden_group.is_some_and(|g| g != 0 && p.group == g) {
                continue;
            }
            let tracked = if nobody_moves { None } else { drawn.get(&id).copied().or_else(|| interp.pose(id, t)) };
            let (pose, moving) = match tracked {
                Some(pose) => (pose, true),
                None => (p.pose, false),
            };
            let mut geo = meshes::geometry(&p.look, p.mesh.as_ref(), |mid| mesh_info.get(&mid).copied());
            // Shadows only from what is really there.
            let mut ghost = false;
            if let Some(waiting) = geo.waiting_for {
                if p.look.flags & part_flags::CHARACTER != 0 && matches!(p.name.as_str(), "Handle" | "Head") {
                    // A character's mesh that isn't here (still coming, or one that
                    // can't load): an accessory shows nothing rather than a box over
                    // the head, and a head shows the classic round head.
                    if p.name == "Handle" {
                        continue;
                    }
                    geo = meshes::head_geometry(Vec3::from(p.look.size));
                } else if failed.contains(&waiting) {
                    // Can't load: a solid rounded stand-in of the part's size and colour.
                    geo.key = MeshKey::Rounded;
                } else {
                    // Still coming: a faint rounded ghost where it will be.
                    geo.key = MeshKey::Rounded;
                    opacity *= GHOST_OPACITY;
                    ghost = true;
                }
            } else if let MeshKey::Asset(mid) = geo.key {
                // Just arrived: it grows from the ghost to solid.
                if let Some(at) = arrived.get(&mid) {
                    let k = ((clock - at) / MESH_FADE_MS).clamp(0.0, 1.0) as f32;
                    if k < 1.0 {
                        let eased = k * k * (3.0 - 2.0 * k);
                        opacity *= GHOST_OPACITY + (1.0 - GHOST_OPACITY) * eased;
                        ghost = k < 0.5;
                    }
                }
            }
            let tint = |c: u8, k: f32| (c as f32 * k).round().clamp(0.0, 255.0) as u8;
            let truss = p.look.shape == Shape::Truss && geo.key == MeshKey::Block;
            let character = p.look.flags & part_flags::CHARACTER != 0;
            let selected = *selected_part == Some(id);
            let mut fl = 0u8;
            if selected {
                fl |= flags::SELECTED;
            }
            if !ghost && p.look.flags & part_flags::CAST_SHADOW != 0 && materials::shadows(&mat, opacity) {
                fl |= flags::CAST_SHADOW;
            }
            if character {
                fl |= flags::CHARACTER;
            }
            if truss {
                fl |= flags::TRUSS;
            }
            // Its images (a mesh's texture, what a character wears), of those the view has.
            let mut tex = TexSet::NONE;
            if geo.key != MeshKey::Rounded {
                let uvs = matches!(geo.key, MeshKey::Asset(mid) if mesh_info.get(&mid).is_some_and(|i| i.uvs));
                let character = character && p.group != 0;
                let look = scene.looks.get(&p.group);
                let (set, key) = textures_of(&p.name, character, p.mesh.as_ref(), geo.key, uvs, look, |id| image_info.contains_key(&id), &mut fl);
                tex = set;
                geo.key = key;
            }
            // A SpecialMesh's texture replaces the part's colour (VertexColor tints it).
            let base = if fl & flags::TEX_MULTIPLY != 0 { [255u8; 3] } else { p.look.color };
            let origin = Vec3::from(pose.position);
            let rotation = quat(pose.rotation);
            picks.push(picking::Target {
                id,
                centre: origin,
                rotation,
                half: Vec3::from(p.look.size) * 0.5,
                ball: geo.key == MeshKey::Ball && p.look.shape == Shape::Ball,
                solid: !ghost && opacity >= 0.5 && !character && mat.class != materials::class::FORCEFIELD,
            });
            if selected {
                selection_box(&mut list.lines, origin, rotation, Vec3::from(p.look.size) * 0.5 + Vec3::splat(0.06));
            }
            // What the frame needs of it: in view and big enough, in the sun's box.
            let info = match geo.key {
                MeshKey::Asset(mid) => mesh_info.get(&mid).copied(),
                _ => None,
            };
            let (lo, hi) = geo.local_bounds(info);
            let (centre, radius) = cull::bounds(origin, rotation, lo, hi);
            let verdict = cull.part(centre, radius, character || selected);
            let blended = materials::blended(&mat, opacity);
            let casts = !blended && fl & flags::CAST_SHADOW != 0 && verdict.in_light;
            if !verdict.visible {
                if verdict.off_screen {
                    list.culled += 1;
                } else {
                    list.lod_dropped += 1;
                }
                if !casts {
                    continue;
                }
            }
            let low_key = match geo.key {
                MeshKey::Asset(mid) if lods.contains(&mid) => MeshKey::AssetLow(mid),
                k => k.low_poly(),
            };
            // A simplified mesh asset loses more than a low-facet ball: it waits
            // until the part is half as big on screen.
            let low = match low_key {
                MeshKey::AssetLow(_) => verdict.pixels < cull.low_poly_pixels * ASSET_LOD_SCALE,
                _ => verdict.low_poly,
            };
            let key = if low { low_key } else { geo.key };
            if key != geo.key && verdict.visible {
                list.low_poly += 1;
            }
            // The shadow map has its own scale: a part off screen but near the
            // camera keeps its full shape there.
            let shadow_key = if cull.shadow_low_poly(if matches!(low_key, MeshKey::AssetLow(_)) { radius / ASSET_LOD_SCALE } else { radius }) { low_key } else { geo.key };
            let inst = Instance {
                rotation: pose.rotation,
                origin: pose.position,
                scale: geo.scale.to_array(),
                offset: geo.offset.to_array(),
                color: [tint(base[0], geo.tint.x), tint(base[1], geo.tint.y), tint(base[2], geo.tint.z), (opacity * 255.0).round() as u8],
                params: [mat.class, p.look.reflectance, fl, mat.pattern],
            };
            if casts {
                shadow_buckets.entry(shadow_key).or_default().push(inst);
            }
            if !verdict.visible {
                continue;
            }
            let two_sided = geo.two_sided || truss;
            if blended {
                blend.push((eye.distance_squared(origin), id, key, two_sided, tex, inst));
                continue;
            }
            let near = ((centre - eye).length() - radius).max(0.0);
            buckets.entry((moving, two_sided, key, tex)).or_default().push((near, id, inst));
            if !bloom && mat.class == materials::class::NEON && !ghost {
                // Below High: a halo sprite around the part's box.
                glowing = true;
                let half = Vec3::from(p.look.size) * 0.5;
                let ball = if p.look.shape == Shape::Ball && geo.key == MeshKey::Ball { 1.0 } else { 0.0 };
                let halo = Instance { scale: half.to_array(), offset: [ball, 0.0, 0.0], ..inst };
                halos.push((eye.distance_squared(origin), halo));
            }
            if glow_pass {
                let glows = mat.class == materials::class::NEON || mat.pattern == materials::pattern::LAVA;
                glowing |= glows;
                // The glow image is a quarter of the frame's size: what is smaller than
                // a pixel there neither glows visibly nor hides a glow.
                if glows || verdict.pixels >= GLOW_OCCLUDER_PIXELS {
                    glow_buckets.entry((two_sided, key)).or_default().push(inst);
                }
            }
        }
        // Terrain: opaque by material, water with the see-through parts. Its
        // regions cast shadows and, on high, hide the glow like any big part.
        terrain.draw(&scene.terrain.look, eye, view_proj, quality, |key, inst, blended, d2| {
            if blended {
                blend.push((d2, u32::MAX, key, true, TexSet::NONE, inst));
                return;
            }
            if inst.params[3] == materials::pattern::LAVA {
                glowing = true;
            }
            if shadows_on {
                shadow_buckets.entry(key).or_default().push(inst);
            }
            buckets.entry((false, false, key, TexSet::NONE)).or_default().push((d2.max(0.0).sqrt(), u32::MAX, inst));
            if glow_pass {
                glow_buckets.entry((false, key)).or_default().push(inst);
            }
        });
        list.glowing = glowing;
        keys.clear();
        keys.extend(buckets.iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| *k));
        keys.sort_unstable();
        for k in keys.iter() {
            let (_, two_sided, key, tex) = k;
            let insts = buckets.get_mut(k).expect("a bucket key");
            insts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let start = list.instances.len() as u32;
            list.instances.extend(insts.iter().map(|e| e.2));
            list.opaque.push(Batch { key: *key, two_sided: *two_sided, tex: *tex, start, count: insts.len() as u32 });
        }
        // Transparent parts: far to near.
        blend.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, _, key, two_sided, tex, inst) in blend.iter() {
            match list.blended.last_mut() {
                Some(b) if b.key == *key && b.two_sided == *two_sided && b.tex == *tex => b.count += 1,
                _ => list.blended.push(Batch { key: *key, two_sided: *two_sided, tex: *tex, start: list.instances.len() as u32, count: 1 }),
            }
            list.instances.push(*inst);
        }
        for (key, insts) in shadow_buckets.iter() {
            push_batches(&mut list.instances, &mut list.shadow, *key, false, insts);
        }
        if glowing {
            for ((two_sided, key), insts) in glow_buckets.iter() {
                push_batches(&mut list.instances, &mut list.glow, *key, *two_sided, insts);
            }
        }
        // Batches in key order, whatever order the map gave the parts in (shadow
        // and glow batches each sort by the key their instances run in).
        list.shadow.sort_by_key(|b| b.key);
        list.glow.sort_by_key(|b| (b.two_sided, b.key));
        buckets.retain(|_, v| !v.is_empty());
        shadow_buckets.retain(|_, v| !v.is_empty());
        glow_buckets.retain(|_, v| !v.is_empty());
        // Effects: simulated to the view's clock around the parts as drawn.
        let pose_of = |id: u32| drawn.get(&id).copied().or_else(|| interp.pose(id, t)).or_else(|| scene.parts.get(&id).map(|p| p.pose));
        effects.frame(scene, &pose_of, clock, eye, quality);
        std::mem::swap(&mut list.particles, &mut effects.particles);
        std::mem::swap(&mut list.ribbons, &mut effects.ribbons);

        // Neon halos, the nearest first, after every other instance.
        if !halos.is_empty() {
            if halos.len() > MAX_HALOS {
                halos.select_nth_unstable_by(MAX_HALOS, |a, b| a.0.total_cmp(&b.0));
                halos.truncate(MAX_HALOS);
            }
            list.halos = Batch { key: MeshKey::Block, two_sided: true, tex: TexSet::NONE, start: list.instances.len() as u32, count: halos.len() as u32 };
            list.instances.extend(halos.iter().map(|h| h.1));
        }
        // Local lights: placed where their part is drawn, the nearest few kept.
        for (&id, light) in scene.lights.iter() {
            let (position, rotation, size) = if light.part != 0 {
                let Some(p) = scene.parts.get(&light.part) else { continue };
                let pose = drawn.get(&light.part).copied().or_else(|| interp.pose(light.part, t)).unwrap_or(p.pose);
                let world = pose_mul(&pose, &light.pose);
                (Vec3::from(world.position), quat(world.rotation), Vec3::from(p.look.size))
            } else {
                (Vec3::from(light.pose.position), quat(light.pose.rotation), Vec3::ZERO)
            };
            if let Some(l) = lights::place(id, light, position, rotation, size) {
                placed.push(l);
            }
        }
        self.lights = lights::select(&mut self.placed, eye, self.camera.look(), view_proj, quality);
        self.build_guis(quality, &env, hidden_group);
        let seconds = ((self.last_now.unwrap_or(0.0) - self.started.unwrap_or(0.0)) / 1000.0) as f32;
        let v4 = |v: Vec3, w: f32| [v.x, v.y, v.z, w];
        Uniforms {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            light_proj: light.to_cols_array_2d(),
            camera: v4(eye, seconds % 3600.0),
            light_dir: v4(env.light_dir, material_detail as f32),
            light_color: v4(env.light_color, if shadows_on { 1.0 } else { 0.0 }),
            ambient: v4(env.ambient, env.env_diffuse),
            outdoor: v4(env.outdoor, env.env_specular),
            fog_color: v4(env.fog_color, env.fog_mode),
            fog: [env.fog_start, env.fog_end, env.density, env.haze],
            zenith: v4(env.zenith, env.day),
            horizon: v4(env.horizon, env.sunset),
            ground: v4(env.ground, if quality.clouds() { 1.0 } else { 0.0 }),
            sun: v4(env.sun_dir, env.sun_cos),
            params: [env.exposure, if encode_srgb { 1.0 } else { 0.0 }, 1.0 / quality.shadow_size().max(1) as f32, quality.shadow_taps()],
            highlight: [0.0, 0.36, 1.0, texel * 1.5],
        }
    }

    /// The in-world GUIs of the frame (`list.gui`), on the parts the view has.
    fn build_guis(&mut self, quality: Quality, env: &lighting::Environment, hidden_group: Option<u32>) {
        let mut list = std::mem::take(&mut self.list.gui);
        list.clear();
        if !self.scene.guis.is_empty() {
            let v = self.camera.view();
            let right = Vec3::new(v.x_axis.x, v.y_axis.x, v.z_axis.x);
            let up = Vec3::new(v.x_axis.y, v.y_axis.y, v.z_axis.y);
            let back = Vec3::new(v.x_axis.z, v.y_axis.z, v.z_axis.z);
            let view = gui::View { eye: self.camera.eye, right, up, forward: -back, fov_y: self.camera.fov_y, viewport_h: self.viewport.1 };
            let mut cache = std::mem::take(&mut self.gui_text);
            let anchor = |id: u32| {
                let p = self.scene.parts.get(&id)?;
                if hidden_group.is_some_and(|g| g != 0 && p.group == g) {
                    return None;
                }
                Some(gui::Anchor { pose: self.pose_of(id)?, size: Vec3::from(p.look.size) })
            };
            gui::build(&self.scene.guis, anchor, &view, env, &quality.gui_budget(), &mut cache, &mut list);
            self.gui_text = cache;
        }
        self.list.gui = list;
    }

    /// Image asset ids the scene's GUIs show (ImageLabel.Image), each once.
    pub fn gui_images(&self) -> Vec<u64> {
        gui::image_ids(&self.scene.guis)
    }

    /// The explorer id of the part under a point of the canvas (CSS pixels).
    pub fn pick(&self, x: f32, y: f32) -> Option<String> {
        let ray = self.screen_ray(x, y)?;
        let (id, _) = picking::nearest(&ray, &self.picks)?;
        self.scene.parts.get(&id).map(|p| p.instance.clone())
    }

    /// Where a click at a point of the canvas (CSS pixels) would walk to: the nearest solid part
    /// the ray through it meets (characters and see-through parts let it pass, as they let the
    /// camera pass) and the point of the world where it meets it.
    pub fn pick_point(&self, x: f32, y: f32) -> Option<(String, Vec3)> {
        let ray = self.screen_ray(x, y)?;
        let part = picking::nearest(&ray, self.picks.iter().filter(|t| t.solid));
        let ground = self.terrain.raycast(&self.scene.terrain, ray.origin, ray.dir, part.map_or(4096.0, |p| p.1));
        if let Some(along) = ground.filter(|g| part.is_none_or(|p| *g < p.1)) {
            return Some((String::new(), ray.origin + ray.dir * along));
        }
        let (id, along) = part?;
        let part = self.scene.parts.get(&id)?;
        Some((part.instance.clone(), ray.origin + ray.dir * along))
    }

    /// The ray from the camera through a point of the canvas (CSS pixels).
    fn screen_ray(&self, x: f32, y: f32) -> Option<picking::Ray> {
        let (w, h) = self.viewport;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        Some(self.camera.ray(2.0 * x / w - 1.0, 1.0 - 2.0 * y / h))
    }

    /// Distance along a ray to the nearest solid part (characters and see-through parts let
    /// it through, as they let the camera through), within `max`.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<f32> {
        let dir = dir.normalize_or_zero();
        if dir == Vec3::ZERO || !origin.is_finite() {
            return None;
        }
        let part = picking::clearance(&picking::Ray { origin, dir }, self.picks.iter());
        nearer(part, self.terrain.raycast(&self.scene.terrain, origin, dir, max)).filter(|d| *d <= max)
    }

    /// A world point on the canvas: CSS pixels and whether it is in front of the camera and on
    /// screen.
    pub fn project(&self, point: Vec3) -> (f32, f32, bool) {
        let clip = self.camera.view_projection() * Vec4::new(point.x, point.y, point.z, 1.0);
        let (w, h) = self.viewport;
        if clip.w <= 0.05 {
            return (0.0, 0.0, false);
        }
        let ndc = clip.truncate() / clip.w;
        ((ndc.x * 0.5 + 0.5) * w, (0.5 - ndc.y * 0.5) * h, ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0)
    }

    /// The client's camera as the Game camera draws it at the draw time: position, rotation,
    /// fov. While the view predicts the driven character the camera goes with the prediction (as
    /// the client's camera follows its character), so a page comparing its own camera with this
    /// one compares them about the same character.
    pub fn stream_camera(&self) -> Option<(Vec3, Quat, f32)> {
        self.subject().game
    }

    /// The client's newest camera pose (not delayed): what the game turns its movement by.
    pub fn stream_camera_latest(&self) -> Option<(Vec3, Quat, f32)> {
        let pose = self.interp.camera_latest().or(self.scene.camera.map(|c| c.0))?;
        Some((Vec3::from(pose.position), quat(pose.rotation), self.scene.camera.map_or(70.0, |c| c.1)))
    }

    /// Name tags for the characters, in canvas CSS pixels.
    pub fn labels(&self) -> Vec<Label> {
        let vp = self.camera.view_projection();
        let (w, h) = self.viewport;
        let mut out: Vec<Label> = Vec::new();
        for c in self.scene.characters.values() {
            let (anchor, lift) = if c.head != 0 && self.scene.parts.contains_key(&c.head) {
                (c.head, self.scene.parts[&c.head].look.size[1] * 0.5 + 1.3)
            } else if c.root != 0 && self.scene.parts.contains_key(&c.root) {
                (c.root, 3.3)
            } else {
                continue;
            };
            let Some(pose) = self.pose_of(anchor) else { continue };
            let top = Vec3::from(pose.position) + Vec3::Y * lift;
            let clip = vp * Vec4::new(top.x, top.y, top.z, 1.0);
            let distance = top.distance(self.camera.eye);
            let (mut x, mut y, mut visible) = (0.0, 0.0, false);
            if clip.w > 0.05 {
                let ndc = clip.truncate() / clip.w;
                x = (ndc.x * 0.5 + 0.5) * w;
                y = (0.5 - ndc.y * 0.5) * h;
                visible = ndc.x.abs() <= 1.05 && ndc.y.abs() <= 1.05 && distance < 250.0;
            }
            out.push(Label { id: c.id, name: c.name.clone(), display_name: c.display_name.clone(), local: c.local, health: c.health, max_health: c.max_health, x, y, visible, distance });
        }
        out.sort_by_key(|l| l.id);
        out
    }

    /// Parts in the scene, and drawn in the last built frame.
    pub fn counts(&self) -> (u32, u32) {
        (self.scene.parts.len() as u32, self.picks.len() as u32)
    }
}

/// Mesh assets draw their simplified triangles below this share of the
/// quality's low-facet size (`Quality::low_poly_pixels`).
const ASSET_LOD_SCALE: f32 = 0.5;

/// Parts smaller than this on screen (radius, CSS pixels) neither glow visibly
/// nor hide a glow in the quarter-size glow image.
const GLOW_OCCLUDER_PIXELS: f32 = 3.0;

/// Appends one batch of `insts` (nothing when empty).
fn push_batches(instances: &mut Vec<Instance>, batches: &mut Vec<Batch>, key: MeshKey, two_sided: bool, insts: &[Instance]) {
    if insts.is_empty() {
        return;
    }
    let start = instances.len() as u32;
    instances.extend_from_slice(insts);
    batches.push(Batch { key, two_sided, tex: TexSet::NONE, start, count: insts.len() as u32 });
}

/// The nearer of two hits.
fn nearer(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn selection_box(lines: &mut Vec<LineVertex>, centre: Vec3, rotation: Quat, half: Vec3) {
    let corner = |sx: f32, sy: f32, sz: f32| centre + rotation * (half * Vec3::new(sx, sy, sz));
    let c = [
        corner(-1.0, -1.0, -1.0),
        corner(1.0, -1.0, -1.0),
        corner(1.0, 1.0, -1.0),
        corner(-1.0, 1.0, -1.0),
        corner(-1.0, -1.0, 1.0),
        corner(1.0, -1.0, 1.0),
        corner(1.0, 1.0, 1.0),
        corner(-1.0, 1.0, 1.0),
    ];
    const EDGES: [(usize, usize); 12] = [(0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 7), (7, 4), (0, 4), (1, 5), (2, 6), (3, 7)];
    for (a, b) in EDGES {
        lines.push(LineVertex { position: c[a].to_array(), color: SELECTION_RGBA });
        lines.push(LineVertex { position: c[b].to_array(), color: SELECTION_RGBA });
    }
}

/// How the quality is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualityChoice {
    /// Start high and step down while frames take too long.
    Auto,
    Fixed(Quality),
}

impl QualityChoice {
    pub fn parse(s: &str) -> Option<QualityChoice> {
        if s == "auto" {
            return Some(QualityChoice::Auto);
        }
        Quality::parse(s).map(QualityChoice::Fixed)
    }
}

/// The meshes in a pushed container (see [`Viewer::add_meshes`]).
pub fn mesh_container(bytes: &[u8]) -> Result<Vec<(u64, &[u8])>, format::Error> {
    let Some(mut rest) = bytes.strip_prefix(b"RMB1") else { return Err(format::Error::BadMagic) };
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.len() < 12 {
            return Err(format::Error::Truncated);
        }
        let id = u64::from_le_bytes(rest[..8].try_into().unwrap());
        let len = u32::from_le_bytes(rest[8..12].try_into().unwrap()) as usize;
        // 12 + len can pass usize::MAX on wasm32 (a damaged length).
        let end = len.checked_add(12).ok_or(format::Error::Truncated)?;
        let blob = rest.get(12..end).ok_or(format::Error::Truncated)?;
        out.push((id, blob));
        rest = &rest[end..];
    }
    Ok(out)
}

/// Mesh assets kept on the GPU beyond what the scene uses (LRU by id): 96 MiB.
const MESH_BUDGET: u64 = 96 * 1024 * 1024;
/// Images kept on the GPU beyond what the scene uses (LRU by id): 64 MiB
/// (a 585 x 559 clothing template with its mip levels takes about 1.7 MiB).
pub const IMAGE_BUDGET: u64 = 64 * 1024 * 1024;

/// The most pixels a side the next image gets with `used` of `budget` taken:
/// the quality's cap while under half the budget, then a half, a quarter and,
/// over the budget, 64. Images come nearest first, so what is near gets the
/// detail and a scene with hundreds of textures (Brookhaven: 170 in view)
/// stays near the budget instead of passing it many times over.
pub fn budget_cap(base: u32, used: u64, budget: u64) -> u32 {
    let floor = 64.min(base);
    if used >= budget {
        floor
    } else if used >= budget / 4 * 3 {
        (base / 4).max(floor)
    } else if used >= budget / 2 {
        (base / 2).max(floor)
    } else {
        base
    }
}

/// Which of the `held` assets (id, GPU bytes, when last drawn) go so that
/// `total` comes down to `budget`: those the scene doesn't use (`needed`),
/// least recently drawn first. What the scene uses stays even over the
/// budget (it would only come straight back).
pub fn evictions(held: &[(u64, u64, f64)], total: u64, budget: u64, needed: &HashSet<u64>) -> Vec<u64> {
    let mut idle: Vec<&(u64, u64, f64)> = held.iter().filter(|(id, _, _)| !needed.contains(id)).collect();
    idle.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));
    let mut total = total;
    let mut out = Vec::new();
    for (id, bytes, _) in idle {
        if total <= budget {
            break;
        }
        total = total.saturating_sub(*bytes);
        out.push(*id);
    }
    out
}

/// The whole view: the scene side plus the GPU.
pub struct Viewer {
    pub view: SceneView,
    pub gpu: Gpu,
    renderer: draw::Renderer,
    quality: Quality,
    auto: bool,
    slow_since: Option<f64>,
    fps: f64,
    cpu_ms: f64,
    last: DrawStats,
    width: u32,
    height: u32,
    mesh_used: HashMap<u64, f64>,
    build_ms: f64,
    /// The newest GPU time (ms, f64 bits; set by the queue's "work done" callback).
    gpu_done: std::sync::Arc<std::sync::atomic::AtomicU64>,
    gpu_ms: f64,
    gpu_waiting: bool,
    image_used: HashMap<u64, f64>,
}

/// A clock in ms for the view's own timings (performance.now() in the browser).
pub fn clock_ms() -> f64 {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    {
        web_sys::window().and_then(|w| w.performance()).map(|p| p.now()).unwrap_or(0.0)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 1000.0
    }
    #[cfg(all(not(feature = "web"), target_arch = "wasm32"))]
    {
        0.0
    }
}

fn smooth(old: f64, new: f64, k: f64) -> f64 {
    if old == 0.0 {
        new
    } else {
        old + (new - old) * k
    }
}

impl Viewer {
    /// A viewer drawing into `format` targets.
    pub fn new(gpu: Gpu, format: wgpu::TextureFormat, choice: QualityChoice) -> Viewer {
        let quality = match choice {
            QualityChoice::Auto => Quality::High,
            QualityChoice::Fixed(q) => q,
        };
        let samples = if quality.msaa() && gpu.msaa { 4 } else { 1 };
        let mut renderer = draw::Renderer::new(&gpu.device, format, samples, quality.shadow_size());
        for key in MeshKey::PRIMITIVES {
            renderer.upload_mesh(&gpu.device, key, &key.primitive().expect("a primitive"));
        }
        let mut view = SceneView::new();
        view.material_cap = materials::adapter_cap(gpu.backend, &gpu.adapter_name);
        renderer.set_detail_cap(&gpu.device, materials::quality_level(quality).min(view.material_cap));
        Viewer {
            view,
            gpu,
            renderer,
            quality,
            auto: choice == QualityChoice::Auto,
            slow_since: None,
            fps: 0.0,
            cpu_ms: 0.0,
            last: DrawStats::default(),
            width: 1,
            height: 1,
            mesh_used: HashMap::new(),
            build_ms: 0.0,
            gpu_done: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            gpu_ms: 0.0,
            gpu_waiting: false,
            image_used: HashMap::new(),
        }
    }

    /// The parts this view's stream should send at most, for its quality now
    /// (the page passes it to `scene.subscribe` as `max_parts`).
    pub fn part_budget(&self) -> u32 {
        self.quality.part_budget()
    }

    pub fn quality(&self) -> Quality {
        self.quality
    }

    pub fn set_quality(&mut self, choice: QualityChoice) {
        self.auto = choice == QualityChoice::Auto;
        let q = match choice {
            QualityChoice::Auto => self.quality,
            QualityChoice::Fixed(q) => q,
        };
        self.apply_quality(q);
    }

    fn apply_quality(&mut self, q: Quality) {
        self.quality = q;
        let samples = if q.msaa() && self.gpu.msaa { 4 } else { 1 };
        self.renderer.set_samples(&self.gpu.device, samples);
        self.renderer.set_shadow_size(&self.gpu.device, q.shadow_size());
        self.renderer.set_detail_cap(&self.gpu.device, materials::quality_level(q).min(self.view.material_cap));
    }

    /// The target's size in pixels and the canvas's in CSS pixels.
    pub fn resize(&mut self, width: u32, height: u32, css_width: f32, css_height: f32) {
        self.width = width.max(1);
        self.height = height.max(1);
        self.view.viewport = (css_width.max(1.0), css_height.max(1.0));
        self.view.camera.aspect = self.width as f32 / self.height as f32;
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn apply_frame_at(&mut self, bytes: &[u8], t: f64) -> Result<FrameInfo, format::Error> {
        self.view.apply_frame_at(bytes, t)
    }

    /// An RSM1 mesh blob for asset `id`.
    pub fn add_mesh(&mut self, id: u64, bytes: &[u8]) -> Result<(), format::Error> {
        let mesh = format::mesh::decode(bytes)?;
        let mut cpu = meshes::from_rsm1(&mesh);
        if cpu.vertices.is_empty() || cpu.indices.is_empty() {
            self.view.mesh_failed(id);
            return Ok(());
        }
        let info = MeshInfo::of(&cpu);
        meshes::normalize(&mut cpu, &info);
        let lod = meshes::simplify(&cpu, meshes::LOD_CELLS);
        self.renderer.upload_mesh_with_lod(&self.gpu.device, MeshKey::Asset(id), &cpu, &lod);
        self.view.add_mesh_info(id, info);
        self.view.set_mesh_lod(id, !lod.is_empty());
        self.mesh_used.insert(id, self.view.now());
        self.evict_meshes();
        Ok(())
    }

    pub fn mesh_failed(&mut self, id: u64) {
        self.view.mesh_failed(id);
    }

    pub fn missing_meshes(&self) -> Vec<u64> {
        self.view.missing_meshes()
    }

    pub fn mesh_progress(&self) -> MeshProgress {
        self.view.mesh_progress()
    }

    /// Meshes that came with a frame (a scene_pull answer's `mesh`): the
    /// container "RMB1" then, per mesh, `id:u64 len:u32 rsm1[len]`. Each is
    /// added (or marked failed when its blob doesn't read); the answer is
    /// how many were added. A damaged container stops at the damage.
    pub fn add_meshes(&mut self, bytes: &[u8]) -> Result<u32, format::Error> {
        let mut added = 0;
        for (id, blob) in mesh_container(bytes)? {
            match self.add_mesh(id, blob) {
                Ok(()) => added += 1,
                Err(_) => self.mesh_failed(id),
            }
        }
        Ok(added)
    }

    /// The most pixels a side an image is uploaded with now (the page may
    /// scale it down that far before handing it over).
    pub fn image_cap(&self) -> u32 {
        let base = textures::cap(self.quality).min(self.gpu.max_texture.max(1));
        budget_cap(base, self.renderer.image_bytes, IMAGE_BUDGET)
    }

    /// The most pixels a side the page should decode image `id` at. A Shirt's or Pants'
    /// template (585 x 559) comes whole: scaling it down before its faces are grown into
    /// the see-through space between them (`textures::pad_template`) would blend that
    /// space into every face's edge (a thin line of skin along sleeves and trouser legs);
    /// `add_image_rgba` scales it to `image_cap` after padding.
    pub fn image_cap_for(&self, id: u64) -> u32 {
        let cap = self.image_cap();
        if self.view.scene.looks.values().any(|l| l.shirt == id || l.pants == id) {
            cap.max(1024).min(self.gpu.max_texture.max(1))
        } else {
            cap
        }
    }

    /// An image's straight (not premultiplied) RGBA pixels for asset `id`,
    /// decoded by the page; scaled down to the cap, uploaded with its mip levels.
    pub fn add_image_rgba(&mut self, id: u64, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
        if id == 0 {
            return Err("An image needs its asset id".into());
        }
        // A Shirt's or Pants' template: its faces grow into the unused space around them first.
        let template = self.view.scene.looks.values().any(|l| l.shirt == id || l.pants == id);
        let padded;
        let rgba = if template && rgba.len() == width as usize * height as usize * 4 {
            let mut copy = rgba.to_vec();
            textures::pad_template(width, height, &mut copy);
            padded = copy;
            &padded[..]
        } else {
            rgba
        };
        // Room first (images the scene no longer draws), then the cap the budget leaves.
        self.evict_images();
        let image = match textures::prepare(width, height, rgba, self.image_cap()) {
            Ok(image) => image,
            Err(e) => {
                self.view.image_failed(id);
                return Err(e);
            }
        };
        self.renderer.upload_image(&self.gpu.device, &self.gpu.queue, id, &image);
        self.view.add_image_info(id, image.width, image.height);
        self.image_used.insert(id, self.view.now());
        self.evict_images();
        Ok(())
    }

    /// An image file (PNG or JPEG, Roblox's own bytes) for asset `id`,
    /// decoded here (native builds; the browser decodes its own).
    #[cfg(feature = "native")]
    pub fn add_image(&mut self, id: u64, bytes: &[u8]) -> Result<(), String> {
        match textures::decode(bytes) {
            Ok((w, h, rgba)) => self.add_image_rgba(id, w, h, &rgba),
            Err(e) => {
                self.view.image_failed(id);
                Err(e)
            }
        }
    }

    /// Images that came with a frame (a pull's `image`, the RIB1 container),
    /// decoded here (native builds). Answers how many were added.
    #[cfg(feature = "native")]
    pub fn add_images(&mut self, bytes: &[u8]) -> Result<u32, format::Error> {
        let mut added = 0;
        for (id, file) in format::image_container(bytes)? {
            if self.add_image(id, file).is_ok() {
                added += 1;
            }
        }
        Ok(added)
    }

    /// The worker or the page couldn't give this image: draw without it.
    pub fn image_failed(&mut self, id: u64) {
        self.view.image_failed(id);
    }

    pub fn missing_images(&self) -> Vec<u64> {
        self.view.missing_images()
    }

    pub fn image_progress(&self) -> MeshProgress {
        self.view.image_progress()
    }

    /// GPU bytes held by images.
    pub fn image_bytes(&self) -> u64 {
        self.renderer.image_bytes
    }

    /// Over budget: drop the images the scene no longer uses, oldest first.
    fn evict_images(&mut self) {
        if self.renderer.image_bytes <= IMAGE_BUDGET {
            return;
        }
        let needed: HashSet<u64> = self.view.needed_images().into_iter().collect();
        let held: Vec<(u64, u64, f64)> = self.renderer.image_sizes().into_iter().map(|(id, bytes)| (id, bytes, self.image_used.get(&id).copied().unwrap_or(0.0))).collect();
        for id in evictions(&held, self.renderer.image_bytes, IMAGE_BUDGET, &needed) {
            self.renderer.remove_image(id);
            self.view.forget_image(id);
            self.image_used.remove(&id);
        }
    }

    /// Over budget: drop the meshes the scene no longer uses, oldest first.
    fn evict_meshes(&mut self) {
        if self.renderer.mesh_bytes <= MESH_BUDGET {
            return;
        }
        let needed: HashSet<u64> = self.view.needed_meshes().into_iter().collect();
        let mut idle: Vec<(f64, u64)> = self.renderer.asset_ids().into_iter().filter(|id| !needed.contains(id)).map(|id| (self.mesh_used.get(&id).copied().unwrap_or(0.0), id)).collect();
        idle.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, id) in idle {
            if self.renderer.mesh_bytes <= MESH_BUDGET {
                break;
            }
            self.renderer.remove_mesh(MeshKey::Asset(id));
            self.view.forget_mesh(id);
            self.mesh_used.remove(&id);
        }
    }

    pub fn set_camera(&mut self, mode: CameraMode) {
        self.view.camera.set_mode(mode);
    }

    pub fn pointer(&mut self, p: &Pointer) {
        let now = self.view.now();
        self.view.camera.pointer(p, now);
    }

    pub fn key(&mut self, code: &str, down: bool) {
        self.view.camera.key(code, down);
    }

    /// Moves the clock to `now` (ms), then draws into `target` (the viewer's format and size).
    pub fn frame(&mut self, now: f64, target: &wgpu::TextureView) {
        if let Some(last) = self.view.last_now {
            let dt = now - last;
            if dt > 0.0 && dt < 1000.0 {
                let fps = 1000.0 / dt;
                self.fps = if self.fps == 0.0 { fps } else { self.fps + (fps - self.fps) * 0.08 };
                self.auto_quality(now);
            }
        }
        self.view.update(now);
        let started = clock_ms();
        let uniforms = self.view.build(self.quality, self.renderer.encode_srgb);
        self.build_ms = smooth(self.build_ms, clock_ms() - started, 0.1);
        for (key, mesh) in self.view.terrain.uploads.drain(..) {
            match mesh {
                Some(mesh) => self.renderer.upload_mesh(&self.gpu.device, key, &mesh),
                None => self.renderer.remove_mesh(key),
            }
        }
        let shadows = uniforms.light_color[3] > 0.5;
        let list = &self.view.list;
        for b in list.opaque.iter().chain(&list.blended).chain(&list.shadow).chain(&list.glow) {
            if let MeshKey::Asset(id) | MeshKey::AssetLow(id) = b.key {
                self.mesh_used.insert(id, now);
            }
            for id in b.tex.ids() {
                if id != 0 {
                    self.image_used.insert(id, now);
                }
            }
        }
        let glow = self.quality.bloom();
        self.last = self.renderer.render(&self.gpu.device, &self.gpu.queue, target, self.width, self.height, &uniforms, &self.view.lights, &self.view.list, shadows, glow);
        self.time_gpu();
    }

    /// How long the GPU takes with a frame: the time from its submit to the
    /// queue's "work done", one frame in flight at a time. WebGL2's fences report
    /// only when polled (the next frame), which would read as the frame interval.
    fn time_gpu(&mut self) {
        use std::sync::atomic::Ordering;
        if self.gpu.backend == "webgl2" || self.gpu.backend == "gl" {
            return;
        }
        let done = f64::from_bits(self.gpu_done.swap(0, Ordering::AcqRel));
        if done > 0.0 {
            self.gpu_ms = smooth(self.gpu_ms, done, 0.1);
            self.gpu_waiting = false;
        }
        if !self.gpu_waiting {
            self.gpu_waiting = true;
            let started = clock_ms();
            let slot = self.gpu_done.clone();
            self.gpu.queue.on_submitted_work_done(move || {
                let ms = (clock_ms() - started).max(0.001);
                slot.store(ms.to_bits(), Ordering::Release);
            });
        }
    }

    /// The platform measured `ms` of CPU time for the last `frame`.
    pub fn record_cpu_ms(&mut self, ms: f64) {
        self.cpu_ms = if self.cpu_ms == 0.0 { ms } else { self.cpu_ms + (ms - self.cpu_ms) * 0.1 };
    }

    fn auto_quality(&mut self, now: f64) {
        if !self.auto {
            return;
        }
        if self.fps >= 20.0 {
            self.slow_since = None;
            return;
        }
        let since = *self.slow_since.get_or_insert(now);
        if now - since >= 2000.0 {
            if let Some(lower) = self.quality.lower() {
                log::info!("rove-render: {:.0} fps for 2 s, quality {} -> {}", self.fps, self.quality.name(), lower.name());
                self.apply_quality(lower);
                self.fps = 0.0;
            }
            self.slow_since = None;
        }
    }

    pub fn pick(&self, x: f32, y: f32) -> Option<String> {
        self.view.pick(x, y)
    }

    pub fn pick_point(&self, x: f32, y: f32) -> Option<(String, [f32; 3])> {
        self.view.pick_point(x, y).map(|(id, at)| (id, at.to_array()))
    }

    pub fn select(&mut self, instance: Option<&str>) {
        self.view.select(instance);
    }

    pub fn focus_point(&self) -> [f32; 3] {
        self.view.camera.focus_point().to_array()
    }

    pub fn labels(&self) -> Vec<Label> {
        self.view.labels()
    }

    pub fn stats(&self) -> Stats {
        let (parts, _) = self.view.counts();
        let list = &self.view.list;
        Stats {
            fps: self.fps,
            frame_ms: self.cpu_ms,
            build_ms: self.build_ms,
            gpu_ms: self.gpu_ms,
            culled: list.culled,
            lod_dropped: list.lod_dropped,
            low_poly: list.low_poly,
            shadow_casters: list.shadow.iter().map(|b| b.count).sum(),
            uploaded: self.last.uploaded,
            parts,
            drawn: list.drawn(),
            meshes: self.view.loaded_meshes() as u32,
            meshes_missing: self.view.missing_meshes().len() as u32,
            images: self.view.loaded_images() as u32,
            images_missing: self.view.missing_images().len() as u32,
            mesh_bytes: self.renderer.mesh_bytes,
            image_bytes: self.renderer.image_bytes,
            moving: self.view.interp.moving() as u32,
            draw_calls: self.last.draw_calls,
            triangles: self.last.triangles,
            backend: self.gpu.backend.to_string(),
            adapter: self.gpu.adapter_name.clone(),
            quality: self.quality.name().to_string(),
            msaa: self.renderer.samples(),
            shadow_map: if self.quality.shadow_size() > 0 { self.renderer.shadow_size() } else { 0 },
            lights: self.view.scene.lights.len() as u32,
            lights_drawn: self.view.lights.count() as u32,
            guis: self.view.scene.guis.len() as u32,
            guis_drawn: self.view.list.gui.drawn,
            gui_quads: self.view.list.gui.quads.len() as u32,
            width: self.width,
            height: self.height,
            terrain_blocks: self.view.terrain.stats.blocks,
            terrain_regions: self.view.terrain.stats.regions,
            terrain_waiting: self.view.terrain.stats.waiting,
            effects: self.view.effects.stats,
        }
    }
}

impl recording::Sink for Viewer {
    fn frame(&mut self, bytes: &[u8], t: f64) {
        if let Err(e) = self.apply_frame_at(bytes, t) {
            log::warn!("rove-render: skipped a frame: {e}");
        }
    }
    fn mesh(&mut self, id: u64, bytes: &[u8]) {
        if self.add_mesh(id, bytes).is_err() {
            self.mesh_failed(id);
        }
    }
    fn mesh_failed(&mut self, id: u64) {
        Viewer::mesh_failed(self, id);
    }
    fn image(&mut self, id: u64, bytes: &[u8]) {
        #[cfg(feature = "native")]
        if let Err(e) = self.add_image(id, bytes) {
            log::warn!("rove-render: image {id}: {e}");
        }
        #[cfg(not(feature = "native"))]
        let _ = (id, bytes);
    }
    fn image_rgba(&mut self, id: u64, width: u32, height: u32, rgba: &[u8]) {
        if let Err(e) = self.add_image_rgba(id, width, height, rgba) {
            log::warn!("rove-render: image {id}: {e}");
        }
    }
    fn image_failed(&mut self, id: u64) {
        Viewer::image_failed(self, id);
    }
}

impl recording::Sink for SceneView {
    fn frame(&mut self, bytes: &[u8], t: f64) {
        let _ = self.apply_frame_at(bytes, t);
    }
    fn mesh(&mut self, id: u64, bytes: &[u8]) {
        match format::mesh::decode(bytes) {
            Ok(m) => {
                let cpu = meshes::from_rsm1(&m);
                self.add_mesh_info(id, MeshInfo::of(&cpu));
                self.set_mesh_lod(id, !meshes::simplify(&cpu, meshes::LOD_CELLS).is_empty());
            }
            Err(_) => self.mesh_failed(id),
        }
    }
    fn mesh_failed(&mut self, id: u64) {
        SceneView::mesh_failed(self, id);
    }
    fn image(&mut self, id: u64, bytes: &[u8]) {
        if textures::sniff(bytes).is_some() {
            self.add_image_info(id, 0, 0);
        } else {
            SceneView::image_failed(self, id);
        }
    }
    fn image_rgba(&mut self, id: u64, width: u32, height: u32, _rgba: &[u8]) {
        self.add_image_info(id, width, height);
    }
    fn image_failed(&mut self, id: u64) {
        SceneView::image_failed(self, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use format::{encode, Frame, Look, Pose, FLAG_RESET};

    fn part(id: u32, x: f32, transparency: u8, material: u16) -> Record {
        Record::PartNew {
            id,
            look: Look { shape: Shape::Block, flags: part_flags::CAST_SHADOW, size: [2.0; 3], color: [200, 100, 50], transparency, reflectance: 0, material },
            pose: Pose { position: [x, 1.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] },
            group: 0,
            name: format!("P{id}"),
            instance: format!("i{id}"),
        }
    }

    fn view_with(records: Vec<Record>) -> SceneView {
        let mut v = SceneView::new();
        let bytes = encode(&Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records });
        v.apply_frame_at(&bytes, 0.0).unwrap();
        v.update(16.0);
        v
    }

    #[test]
    fn opaque_parts_batch_by_mesh_and_transparent_ones_sort_far_to_near() {
        let mut v = view_with(vec![part(1, 0.0, 0, 256), part(2, 4.0, 0, 256), part(3, -50.0, 128, 256), part(4, 50.0, 128, 256), part(5, 8.0, 255, 256), part(6, 9.0, 0, 1584)]);
        v.camera.set_mode(CameraMode::Fly);
        // Looking at the middle of the row from (45, 1, 60): every part is in view.
        v.camera.yaw = 45f32.atan2(60.0);
        v.camera.pitch = 0.0;
        v.update(32.0);
        v.camera.eye = Vec3::new(45.0, 1.0, 60.0);
        v.update(48.0);
        v.camera.eye = Vec3::new(45.0, 1.0, 60.0);
        let u = v.build(Quality::High, true);
        // Two opaque blocks in one batch; the invisible part isn't drawn.
        assert_eq!(v.list.opaque, vec![Batch { key: MeshKey::Block, two_sided: false, tex: TexSet::NONE, start: 0, count: 2 }]);
        // Transparent: part 3 (far) first, then the force field (6), then 4 (near).
        assert_eq!(v.list.blended.iter().map(|b| b.count).sum::<u32>(), 3);
        let order: Vec<f32> = v.list.instances[2..5].iter().map(|i| i.origin[0]).collect();
        assert_eq!(order, vec![-50.0, 9.0, 50.0]);
        assert_eq!(v.counts(), (6, 5));
        assert_eq!(u.params[1], 1.0, "the shader encodes sRGB");
        assert_eq!(u.light_color[3], 1.0, "shadows on at high quality");
        let low = v.build(Quality::Low, false);
        assert_eq!((low.light_color[3], low.params[3]), (0.0, 0.0));
    }

    fn sized(id: u32, at: [f32; 3], size: f32, shape: Shape, material: u16) -> Record {
        Record::PartNew {
            id,
            look: Look { shape, flags: part_flags::CAST_SHADOW, size: [size; 3], color: [200, 100, 50], transparency: 0, reflectance: 0, material },
            pose: Pose { position: at, rotation: [0.0, 0.0, 0.0, 1.0] },
            group: 0,
            name: format!("P{id}"),
            instance: format!("i{id}"),
        }
    }

    /// A view looking down -Z from (0, 1, 0), 1280 x 720.
    fn looking_north(records: Vec<Record>) -> SceneView {
        let mut v = view_with(records);
        v.camera.set_mode(CameraMode::Fly);
        v.camera.eye = Vec3::new(0.0, 1.0, 0.0);
        v.camera.yaw = 0.0;
        v.camera.pitch = 0.0;
        v.viewport = (1280.0, 720.0);
        v.update(32.0);
        v.camera.eye = Vec3::new(0.0, 1.0, 0.0);
        v
    }

    fn drawn_ids(v: &SceneView, batches: &[Batch]) -> Vec<f32> {
        let mut xs: Vec<f32> = batches.iter().flat_map(|b| v.list.instances[b.start as usize..(b.start + b.count) as usize].iter().map(|i| i.origin[2])).collect();
        xs.sort_by(f32::total_cmp);
        xs
    }

    #[test]
    fn parts_behind_the_camera_are_not_drawn_but_still_stop_rays_and_clicks() {
        let mut v = looking_north(vec![sized(1, [0.0, 1.0, -20.0], 2.0, Shape::Block, 256), sized(2, [0.0, 1.0, 20.0], 2.0, Shape::Block, 256)]);
        v.build(Quality::Low, true);
        assert_eq!(drawn_ids(&v, &v.list.opaque), vec![-20.0], "only the part in front");
        assert_eq!((v.list.culled, v.list.lod_dropped), (1, 0));
        // Both are still in the world the camera and the prediction see.
        assert_eq!(v.counts(), (2, 2));
        assert!(v.raycast(Vec3::new(0.0, 1.0, 0.0), Vec3::Z, 100.0).is_some(), "the part behind stops a ray");
    }

    #[test]
    fn small_far_parts_drop_by_screen_size_first_on_low_quality() {
        // On a 720-pixel view a 1-stud block 500 studs away is about 0.9 pixels across
        // its radius: drawn on medium and high, left out on low; a 0.1-stud bolt there is
        // left out everywhere, and a 40-stud tower there is drawn everywhere.
        let mut v = looking_north(vec![
            sized(1, [0.0, 1.0, -500.0], 1.0, Shape::Block, 256),
            sized(2, [3.0, 1.0, -500.0], 0.1, Shape::Block, 256),
            sized(3, [-60.0, 20.0, -500.0], 40.0, Shape::Block, 256),
        ]);
        let mut drawn = Vec::new();
        for q in [Quality::High, Quality::Medium, Quality::Low] {
            v.build(q, true);
            drawn.push((v.list.drawn(), v.list.lod_dropped));
        }
        assert_eq!(drawn, vec![(2, 1), (2, 1), (1, 2)]);
        // The selection is drawn whatever its size.
        v.select(Some("i2"));
        v.build(Quality::Low, true);
        assert_eq!(v.list.drawn(), 2);
    }

    #[test]
    fn far_balls_and_cylinders_draw_with_fewer_facets() {
        let mut v = looking_north(vec![sized(1, [0.0, 1.0, -8.0], 2.0, Shape::Ball, 256), sized(2, [0.0, 1.0, -300.0], 2.0, Shape::Ball, 256), sized(3, [4.0, 1.0, -300.0], 2.0, Shape::Cylinder, 256)]);
        v.build(Quality::High, true);
        let mut keys: Vec<(MeshKey, u32)> = v.list.opaque.iter().map(|b| (b.key, b.count)).collect();
        keys.sort();
        assert_eq!(keys, vec![(MeshKey::Ball, 1), (MeshKey::BallLow, 1), (MeshKey::CylinderXLow, 1)]);
        assert_eq!(v.list.low_poly, 2);
    }

    #[test]
    fn far_mesh_parts_draw_their_simplified_triangles_when_the_mesh_has_them() {
        let mesh = |id: u64| format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: 0, mesh: id, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let mut v = looking_north(vec![
            sized(1, [0.0, 1.0, -8.0], 2.0, Shape::Block, 256),
            Record::PartMesh { id: 1, mesh: mesh(70) },
            sized(2, [0.0, 1.0, -300.0], 2.0, Shape::Block, 256),
            Record::PartMesh { id: 2, mesh: mesh(70) },
            sized(3, [3.0, 1.0, -300.0], 2.0, Shape::Block, 256),
            Record::PartMesh { id: 3, mesh: mesh(71) },
        ]);
        let info = MeshInfo { min: Vec3::splat(-1.0), max: Vec3::splat(1.0), vertices: 3, triangles: 1, uvs: false };
        v.add_mesh_info(70, info);
        v.add_mesh_info(71, info);
        v.set_mesh_lod(70, true);
        v.update(32.0 + MESH_FADE_MS + 1.0);
        v.camera.eye = Vec3::new(0.0, 1.0, 0.0);
        v.build(Quality::High, true);
        let mut keys: Vec<(MeshKey, u32)> = v.list.opaque.iter().map(|b| (b.key, b.count)).collect();
        keys.sort();
        // The near one whole, the far one simplified; 71 has no simplified triangles.
        assert_eq!(keys, vec![(MeshKey::Asset(70), 1), (MeshKey::Asset(71), 1), (MeshKey::AssetLow(70), 1)]);
        assert_eq!(v.list.low_poly, 1);
        v.forget_mesh(70);
        v.add_mesh_info(70, info);
        v.build(Quality::High, true);
        assert!(v.list.opaque.iter().all(|b| !matches!(b.key, MeshKey::AssetLow(_))), "forgotten with its mesh");
    }

    #[test]
    fn the_shadow_pass_draws_only_casters_in_the_suns_box_even_off_screen() {
        let mut v = looking_north(vec![
            sized(1, [0.0, 1.0, -20.0], 2.0, Shape::Block, 256),
            // Behind the camera, near: casts into the view.
            sized(2, [0.0, 1.0, 20.0], 2.0, Shape::Block, 256),
            // Far beyond the shadow map's reach (160 studs on high).
            sized(3, [0.0, 1.0, -900.0], 30.0, Shape::Block, 256),
            // A part that doesn't cast shadows (CastShadow off).
            Record::PartNew {
                id: 4,
                look: Look { shape: Shape::Block, flags: 0, size: [2.0; 3], color: [9; 3], transparency: 0, reflectance: 0, material: 256 },
                pose: Pose { position: [2.0, 1.0, -20.0], rotation: [0.0, 0.0, 0.0, 1.0] },
                group: 0,
                name: "NoShadow".into(),
                instance: "i4".into(),
            },
        ]);
        v.build(Quality::High, true);
        assert_eq!(drawn_ids(&v, &v.list.shadow), vec![-20.0, 20.0]);
        assert!(v.list.shadow.iter().all(|b| b.count > 0));
        assert_eq!(drawn_ids(&v, &v.list.opaque), vec![-900.0, -20.0, -20.0]);
        v.build(Quality::Low, true);
        assert!(v.list.shadow.is_empty(), "no shadow map on low quality");
    }

    #[test]
    fn the_glow_image_draws_what_glows_and_what_is_big_enough_to_hide_it() {
        let neon = sized(1, [0.0, 1.0, -30.0], 2.0, Shape::Block, 288);
        let wall = sized(2, [0.0, 1.0, -10.0], 8.0, Shape::Block, 256);
        let pebble = sized(3, [6.0, 1.0, -200.0], 0.5, Shape::Block, 256);
        let mut v = looking_north(vec![neon, wall, pebble]);
        v.build(Quality::High, true);
        assert!(v.list.glowing);
        assert_eq!(drawn_ids(&v, &v.list.glow), vec![-30.0, -10.0]);
        v.build(Quality::Medium, true);
        assert!(v.list.glow.is_empty(), "no glow below high quality");
        // Nothing glows: no glow image at all.
        let mut plain = looking_north(vec![sized(2, [0.0, 1.0, -10.0], 8.0, Shape::Block, 256)]);
        plain.build(Quality::High, true);
        assert!(!plain.list.glowing && plain.list.glow.is_empty());
    }

    #[test]
    fn moving_parts_come_after_still_ones_so_a_still_world_uploads_nothing_new() {
        let mut v = looking_north(vec![sized(1, [0.0, 1.0, -20.0], 2.0, Shape::Block, 256), sized(2, [3.0, 1.0, -20.0], 2.0, Shape::Block, 256), sized(3, [-3.0, 1.0, -20.0], 2.0, Shape::Block, 256)]);
        v.interp.fixed_delay = Some(100.0);
        let moved = encode(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::PartPose { id: 1, pose: Pose { position: [0.0, 4.0, -20.0], rotation: [0.0, 0.0, 0.0, 1.0] } }] });
        v.apply_frame_at(&moved, 1000.0).unwrap();
        v.update(1050.0);
        v.build(Quality::Low, true);
        // Two batches of blocks: the still pair first, then the mover.
        assert_eq!(v.list.opaque.iter().map(|b| (b.key, b.count)).collect::<Vec<_>>(), vec![(MeshKey::Block, 2), (MeshKey::Block, 1)]);
        let still: Vec<[f32; 3]> = v.list.instances[..2].iter().map(|i| i.origin).collect();
        v.update(1070.0);
        v.build(Quality::Low, true);
        assert_eq!(v.list.instances[..2].iter().map(|i| i.origin).collect::<Vec<_>>(), still, "the still parts' instances stay put");
        let a = bytemuck::cast_slice::<Instance, u8>(&v.list.instances).to_vec();
        v.update(1090.0);
        v.build(Quality::Low, true);
        let b = bytemuck::cast_slice::<Instance, u8>(&v.list.instances).to_vec();
        let changed: usize = draw::changed_ranges(&a, &b, 60).iter().map(|r| r.len()).sum();
        assert!(changed <= 60, "only the mover's instance changed: {changed} bytes");
    }

    #[test]
    fn part_budgets_and_lod_follow_the_quality() {
        assert!(Quality::Low.part_budget() < Quality::Medium.part_budget() && Quality::Medium.part_budget() < Quality::High.part_budget());
        assert!(Quality::Low.lod_pixels() > Quality::Medium.lod_pixels() && Quality::Medium.lod_pixels() > Quality::High.lod_pixels());
        assert!(Quality::Low.low_poly_pixels() > Quality::High.low_poly_pixels());
        // Brookhaven's 19 500 parts in view (26 Dec 2026) fit every tier but low's.
        assert!(Quality::Medium.part_budget() >= 20_000);
    }

    #[test]
    fn material_detail_follows_quality_and_the_device_cap() {
        let mut v = view_with(vec![part(1, 0.0, 0, 512), part(2, 4.0, 0, 1056)]);
        v.camera.set_mode(CameraMode::Fly);
        v.camera.eye = Vec3::new(0.0, 4.0, 12.0);
        let level = |v: &mut SceneView, q| v.build(q, true).light_dir[3];
        assert_eq!(level(&mut v, Quality::High), materials::detail::FULL as f32);
        assert_eq!(level(&mut v, Quality::Medium), materials::detail::PATTERNS as f32);
        assert_eq!(level(&mut v, Quality::Low), materials::detail::FLAT as f32);
        // A WebGL2 device stops at patterns, whatever the quality.
        v.material_cap = materials::backend_cap("webgl2");
        assert_eq!(level(&mut v, Quality::High), materials::detail::PATTERNS as f32);
        assert_eq!(level(&mut v, Quality::Low), materials::detail::FLAT as f32);
        // The instances still carry each part's pattern for the shader.
        let pats: Vec<u8> = v.list.instances.iter().map(|i| i.params[3]).collect();
        assert!(pats.contains(&materials::pattern::WOOD) && pats.contains(&materials::pattern::DIAMOND), "{pats:?}");
        // The light direction itself is untouched.
        let u = v.build(Quality::High, true);
        assert!((Vec3::new(u.light_dir[0], u.light_dir[1], u.light_dir[2]).length() - 1.0).abs() < 1e-3);
    }

    fn light(part: u32, kind: format::LightKind, at: [f32; 3]) -> format::Light {
        format::Light { kind, flags: 0, part, pose: Pose { position: at, rotation: [0.0, 0.0, 0.0, 1.0] }, color: [255, 200, 150], brightness: 2.0, range: 12.0, angle: 90.0, face: 1 }
    }

    #[test]
    fn lights_follow_their_part_as_drawn_and_stand_alone_in_the_world() {
        let mut v = view_with(vec![
            part(1, 0.0, 0, 256),
            Record::Light { id: 10, light: light(1, format::LightKind::PointLight, [0.0, 2.0, 0.0]) },
            Record::Light { id: 11, light: light(0, format::LightKind::SpotLight, [30.0, 8.0, 0.0]) },
            Record::Light { id: 12, light: light(77, format::LightKind::PointLight, [0.0; 3]) },
            Record::Light { id: 13, light: format::Light { face: 2, ..light(1, format::LightKind::SurfaceLight, [0.0; 3]) } },
        ]);
        v.camera.set_mode(CameraMode::Fly);
        v.camera.eye = Vec3::new(10.0, 10.0, 60.0);
        v.camera.update(0.0, 16.0, &camera::Subject::default());
        v.build(Quality::High, true);
        // The part's light, the world light and the surface light; not the one whose part isn't here.
        assert_eq!(v.lights.count(), 3);
        let at = |v: &SceneView, kind: f32| v.lights.items[..v.lights.count()].iter().find(|l| l.color_kind[3] == kind).copied().unwrap();
        let point = at(&v, 0.0);
        assert_eq!(&point.pos_range[..3], &[0.0, 3.0, 0.0], "the part (at y 1) plus the light's own offset");
        assert_eq!(point.pos_range[3], 12.0);
        let spot = at(&v, 1.0);
        assert_eq!(&spot.pos_range[..3], &[30.0, 8.0, 0.0]);
        assert!((spot.dir_cos[1] - 1.0).abs() < 1e-5, "Top: shines up");
        // The SurfaceLight on the part's Back face (+Z): its centre 1 stud out (the part is 2 studs).
        let surface = at(&v, 2.0);
        assert!((Vec3::from_slice(&surface.pos_range[..3]) - Vec3::new(0.0, 1.0, 1.0)).length() < 1e-5);
        assert!((Vec3::from_slice(&surface.dir_cos[..3]) - Vec3::Z).length() < 1e-5);
        // Its colour is linear Color * Brightness.
        assert!((point.color_kind[0] - 2.0).abs() < 1e-4 && point.color_kind[2] < point.color_kind[0]);

        // The part moves: its light goes with it. Off: gone.
        let moved = encode(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::PartPose { id: 1, pose: Pose { position: [5.0, 1.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] } }, Record::LightDel { id: 11 }] });
        v.apply_frame_at(&moved, 20.0).unwrap();
        v.update(2000.0);
        v.build(Quality::High, true);
        assert_eq!(v.lights.count(), 2);
        assert_eq!(&at(&v, 0.0).pos_range[..3], &[5.0, 3.0, 0.0]);
    }

    #[test]
    fn the_light_budget_and_neon_glow_degrade_with_the_quality() {
        let mut records = vec![];
        for i in 0..40u32 {
            records.push(part(i + 1, i as f32 * 3.0, 0, 288));
            records.push(Record::Light { id: 100 + i, light: light(i + 1, format::LightKind::PointLight, [0.0, 1.0, 0.0]) });
        }
        let mut v = view_with(records);
        v.camera.set_mode(CameraMode::Fly);
        v.camera.eye = Vec3::new(-20.0, 30.0, 90.0);
        v.camera.update(0.0, 16.0, &camera::Subject::default());
        // Neon parts in the main pass (the shadow and glow passes have their own instances).
        let neon = |v: &SceneView| v.list.opaque.iter().flat_map(|b| &v.list.instances[b.start as usize..(b.start + b.count) as usize]).filter(|i| i.params[0] == materials::class::NEON).count();
        v.build(Quality::High, true);
        assert_eq!(v.lights.count(), Quality::High.max_lights());
        assert!(v.list.glowing);
        assert_eq!(v.list.halos.count, 0, "High blooms instead");
        // Every Neon part is drawn but the ones outside the view (culled).
        let shown = neon(&v);
        assert!(shown >= 30, "{shown}");
        assert_eq!(shown as u32 + v.list.culled + v.list.lod_dropped, 40);
        v.build(Quality::Medium, true);
        assert_eq!(v.lights.count(), Quality::Medium.max_lights());
        assert_eq!(v.list.halos.count as usize, shown, "one halo per Neon part in view");
        v.build(Quality::Low, false);
        assert!(v.lights.count() <= Quality::Low.max_lights());
        assert_eq!(v.lights.info[1], 0.0, "no highlights from lights on Low");
        let h = v.list.halos;
        assert_eq!(h.count as usize, shown);
        // The halos are the Neon parts' boxes (half size), after every other instance.
        assert_eq!(h.start + h.count, v.list.instances.len() as u32);
        assert_eq!(v.list.instances[h.start as usize].scale, [1.0; 3]);
    }

    #[test]
    fn meshes_are_missing_until_they_arrive_or_fail() {
        let mesh = format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: 0, mesh: 42, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let file = format::MeshRef { kind: format::MeshKind::SpecialMesh, mesh_type: 5, mesh: 43, ..mesh };
        let brick = format::MeshRef { kind: format::MeshKind::SpecialMesh, mesh_type: 6, mesh: 44, ..mesh };
        let mut v = view_with(vec![part(1, 0.0, 0, 256), Record::PartMesh { id: 1, mesh }, part(2, 0.0, 0, 256), Record::PartMesh { id: 2, mesh: file }, part(3, 0.0, 0, 256), Record::PartMesh { id: 3, mesh: brick }]);
        assert_eq!(v.missing_meshes(), vec![42, 43]);
        v.add_mesh_info(42, MeshInfo { min: Vec3::splat(-1.0), max: Vec3::splat(1.0), vertices: 3, triangles: 1, uvs: false });
        v.mesh_failed(43);
        assert!(v.missing_meshes().is_empty());
        assert_eq!(v.mesh_progress(), MeshProgress { needed: 2, ready: 1, failed: 1, missing: 0 });
        // Past the fade-in.
        v.update(1000.0);
        v.build(Quality::Low, true);
        let keys: Vec<MeshKey> = v.list.opaque.iter().map(|b| b.key).collect();
        assert!(keys.contains(&MeshKey::Asset(42)));
        assert!(!keys.contains(&MeshKey::Asset(43)));
        assert!(keys.contains(&MeshKey::Rounded), "a failed mesh draws as a rounded stand-in");
    }

    #[test]
    fn moving_parts_are_smoothed_and_picking_finds_the_part_under_the_cursor() {
        let mut v = view_with(vec![part(1, 0.0, 0, 256), part(2, 30.0, 0, 256)]);
        v.interp.fixed_delay = Some(100.0);
        let moved = encode(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::PartPose { id: 1, pose: Pose { position: [10.0, 1.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] } }] });
        v.apply_frame_at(&moved, 1000.0).unwrap();
        v.update(1050.0);
        let x = v.pose_of(1).unwrap().position[0];
        assert!(x > 0.0 && x < 10.0, "between the two poses: {x}");
        v.update(1200.0);
        assert_eq!(v.pose_of(1).unwrap().position[0], 10.0);

        v.camera.set_mode(CameraMode::Fly);
        v.camera.eye = Vec3::new(10.0, 1.0, 20.0);
        v.camera.yaw = 0.0;
        v.camera.pitch = 0.0;
        v.update(1216.0);
        v.viewport = (800.0, 600.0);
        v.build(Quality::Low, true);
        assert_eq!(v.pick(400.0, 300.0).as_deref(), Some("i1"));
        assert_eq!(v.pick(5.0, 5.0), None);
        // The point a click meets: the near face of the 2-stud block at (10, 1, 0).
        let (id, at) = v.pick_point(400.0, 300.0).unwrap();
        assert_eq!(id, "i1");
        assert!(at.distance(Vec3::new(10.0, 1.0, 1.0)) < 1e-3, "on the block's near face: {at}");
        assert_eq!(v.pick_point(5.0, 5.0), None);
        v.select(Some("i1"));
        v.build(Quality::Low, true);
        assert_eq!(v.list.lines.len(), 24, "a selection box");
        let sel = v.list.instances.iter().find(|i| i.origin[0] == 10.0).unwrap();
        assert_eq!(sel.params[2] & flags::SELECTED, flags::SELECTED);
    }

    #[test]
    fn the_external_camera_follows_the_root_and_rays_stop_at_walls() {
        let mut root = part(10, 0.0, 0, 256);
        let mut head = part(11, 0.0, 0, 256);
        for (r, y) in [(&mut root, 3.0), (&mut head, 4.5)] {
            if let Record::PartNew { group, pose, look, .. } = r {
                *group = 20;
                pose.position = [0.0, y, 0.0];
                look.flags |= part_flags::CHARACTER;
            }
        }
        let me = Record::Character { id: 20, local: true, root: 10, head: 11, health: 100.0, max_health: 100.0, team_color: [0; 3], name: "me".into(), display_name: "me".into() };
        // A wall 10 studs behind the character (+Z).
        let wall = Record::PartNew {
            id: 2,
            look: Look { shape: Shape::Block, flags: 0, size: [40.0, 40.0, 1.0], color: [9; 3], transparency: 0, reflectance: 0, material: 256 },
            pose: Pose { position: [0.0, 3.0, 10.0], rotation: [0.0, 0.0, 0.0, 1.0] },
            group: 0,
            name: "Wall".into(),
            instance: "i2".into(),
        };
        let mut v = view_with(vec![root, head, me, wall]);
        v.interp.fixed_delay = Some(0.0);
        let (r, _) = v.drawn_local_root().expect("the local root");
        assert!((r - Vec3::new(0.0, 3.0, 0.0)).length() < 1e-5);
        assert!((v.drawn_local_head().unwrap() - Vec3::new(0.0, 4.5, 0.0)).length() < 1e-5);
        v.build(Quality::Low, true);
        // The wall stops a ray going back; characters don't (it starts in the root).
        let hit = v.raycast(Vec3::new(0.0, 4.5, 0.0), Vec3::Z, 100.0).expect("the wall");
        assert!((hit - 9.5).abs() < 1e-3, "{hit}");
        assert_eq!(v.raycast(Vec3::new(0.0, 4.5, 0.0), Vec3::NEG_Z, 100.0), None);
        assert_eq!(v.raycast(Vec3::new(0.0, 4.5, 0.0), Vec3::Z, 5.0), None, "farther than max");
        // The page sets a pose from this root; the root moves before the frame: the pose moves with it.
        v.camera.set_mode(CameraMode::External);
        v.set_camera_pose(Vec3::new(0.0, 6.0, 8.0), Quat::IDENTITY, 70.0);
        let moved = encode(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::PartPose { id: 10, pose: Pose { position: [2.0, 3.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] } }] });
        v.apply_frame_at(&moved, 100.0).unwrap();
        v.update(200.0);
        assert!((v.camera.eye - Vec3::new(2.0, 6.0, 8.0)).length() < 1e-4, "{}", v.camera.eye);
        v.viewport = (800.0, 600.0);
        let (x, _, visible) = v.project(Vec3::new(2.0, 6.0, 0.0));
        assert!(visible && (x - 400.0).abs() < 1.0, "{x}");
        assert!(!v.project(Vec3::new(2.0, 6.0, 20.0)).2, "behind the camera");
        // First person: the local character isn't drawn.
        v.build(Quality::Low, true);
        let drawn = v.counts().1;
        v.hide_local = true;
        v.build(Quality::Low, true);
        assert_eq!(v.counts().1, drawn - 2);
    }

    #[test]
    fn a_click_walks_through_glass_to_the_part_behind_it() {
        // A see-through pane (transparency 200 of 255) in front of a block.
        let pane = Record::PartNew {
            id: 2,
            look: Look { shape: Shape::Block, flags: 0, size: [6.0, 6.0, 0.2], color: [200, 220, 255], transparency: 200, reflectance: 0, material: 256 },
            pose: Pose { position: [0.0, 1.0, 6.0], rotation: [0.0, 0.0, 0.0, 1.0] },
            group: 0,
            name: "Pane".into(),
            instance: "i2".into(),
        };
        let mut v = view_with(vec![part(1, 0.0, 0, 256), pane]);
        v.camera.set_mode(CameraMode::Fly);
        v.camera.eye = Vec3::new(0.0, 1.0, 20.0);
        v.camera.yaw = 0.0;
        v.camera.pitch = 0.0;
        v.update(16.0);
        v.viewport = (800.0, 600.0);
        v.build(Quality::Low, true);
        assert_eq!(v.pick(400.0, 300.0).as_deref(), Some("i2"), "a click selects the pane");
        let (id, at) = v.pick_point(400.0, 300.0).unwrap();
        assert_eq!(id, "i1", "a walk goes through it");
        assert!(at.distance(Vec3::new(0.0, 1.0, 1.0)) < 1e-3, "{at}");
    }

    #[test]
    fn follow_frames_the_local_character_and_labels_sit_over_heads() {
        let rec = synth::showcase();
        let mut v = SceneView::new();
        rec.play(0, 3000.0, &mut v);
        v.viewport = (1280.0, 720.0);
        v.update(3000.0);
        v.update(3016.0);
        let local = v.scene.local_character().unwrap().clone();
        let root = Vec3::from(v.pose_of(local.root).unwrap().position);
        assert!((v.camera.focus_point() - root).length() < 3.0, "the camera looks at the local character");
        let labels = v.labels();
        assert_eq!(labels.len(), 4);
        let mine = labels.iter().find(|l| l.local).unwrap();
        assert!(mine.visible, "{mine:?}");
        assert!(mine.x > 300.0 && mine.x < 980.0 && mine.y > 0.0 && mine.y < 360.0, "{mine:?}");
        v.build(Quality::Medium, true);
        assert!(v.list.opaque.len() >= 5, "{:?}", v.list.opaque);
        assert!(v.list.culled > 0, "the showcase behind the camera isn't drawn");
    }

    #[test]
    fn in_world_guis_draw_within_each_quality_and_low_drops_text_outlines() {
        let (low, mid, high) = (Quality::Low.gui_budget(), Quality::Medium.gui_budget(), Quality::High.gui_budget());
        assert!(low.guis <= mid.guis && mid.guis <= high.guis);
        assert!(low.quads <= mid.quads && mid.quads <= high.quads);
        assert!(!low.strokes && high.strokes);
        let rec = synth::guis();
        let mut v = SceneView::new();
        rec.play(0, 3000.0, &mut v);
        v.viewport = (1280.0, 720.0);
        v.update(3000.0);
        v.update(3016.0);
        assert!(!v.scene.guis.is_empty());
        let mut quads = Vec::new();
        for q in [Quality::Low, Quality::Medium, Quality::High] {
            v.build(q, true);
            let list = &v.list.gui;
            assert!(list.drawn > 0 && list.drawn as usize <= q.gui_budget().guis, "{q:?}: {}", list.drawn);
            assert!(list.quads.len() <= q.gui_budget().quads);
            quads.push(list.quads.len());
        }
        // Low leaves the text outlines out: fewer quads than Medium.
        assert!(quads[0] < quads[1], "{quads:?}");
        // A new generation forgets them.
        v.apply(&Frame { flags: FLAG_RESET, generation: 99, cursor: 1, records: vec![] }, 3100.0);
        v.build(Quality::High, true);
        assert!(v.scene.guis.is_empty() && v.list.gui.quads.is_empty());
    }

    #[test]
    fn follow_comes_in_front_of_a_wall_behind_the_character() {
        let wall = Record::PartNew {
            id: 9,
            look: Look { shape: Shape::Block, flags: 0, size: [40.0, 40.0, 1.0], color: [9, 9, 9], transparency: 0, reflectance: 0, material: 256 },
            pose: Pose { position: [0.0, 10.0, 8.0], rotation: [0.0, 0.0, 0.0, 1.0] },
            group: 0,
            name: "Wall".into(),
            instance: "w".into(),
        };
        let mut v = view_with(vec![wall]);
        v.camera.set_mode(CameraMode::Orbit);
        v.camera.orbit_centre = Some(Vec3::new(0.0, 2.0, 0.0));
        v.camera.yaw = 0.0;
        v.camera.pitch = 0.0;
        v.camera.distance = 20.0;
        v.build(Quality::Low, true);
        v.update(32.0);
        assert!(v.camera.eye.z > 19.0, "orbit goes where it is put: {}", v.camera.eye);
        v.camera.set_mode(CameraMode::Follow);
        v.update(48.0);
        // Following, it stops just in front of the wall's near face (z = 7.5).
        assert!(v.camera.eye.z < 7.5 && v.camera.eye.z > 6.0, "{}", v.camera.eye);
    }

    #[test]
    fn character_meshes_that_are_missing_hide_hats_and_round_heads() {
        let mesh = |id| format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: 0, mesh: id, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let char_part = |id: u32, name: &str| Record::PartNew {
            id,
            look: Look { shape: Shape::Mesh, flags: part_flags::CHARACTER, size: [1.2, 1.2, 1.2], color: [200; 3], transparency: 0, reflectance: 0, material: 256 },
            pose: Pose::IDENTITY,
            group: 1,
            name: name.into(),
            instance: format!("c{id}"),
        };
        let mut v = view_with(vec![char_part(1, "Handle"), Record::PartMesh { id: 1, mesh: mesh(50) }, char_part(2, "Head"), Record::PartMesh { id: 2, mesh: mesh(51) }, part(3, 5.0, 0, 256), Record::PartMesh { id: 3, mesh: mesh(52) }]);
        v.mesh_failed(50);
        v.mesh_failed(51);
        v.mesh_failed(52);
        v.build(Quality::Low, true);
        let keys: Vec<(MeshKey, u32)> = v.list.opaque.iter().map(|b| (b.key, b.count)).collect();
        // The hat is gone, the head is round, a world part gets its rounded stand-in.
        assert_eq!(keys, vec![(MeshKey::Head, 1), (MeshKey::Rounded, 1)]);
    }

    #[test]
    fn a_mesh_still_coming_is_a_faint_ghost_and_fades_in_when_it_arrives() {
        let mesh = format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: 0, mesh: 7, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let mut v = view_with(vec![part(1, 0.0, 0, 256), Record::PartMesh { id: 1, mesh }]);
        v.update(100.0);
        v.build(Quality::High, true);
        // Loading: no solid box, a faint rounded ghost that casts no shadow and stops no click.
        assert!(v.list.opaque.is_empty());
        let ghost = v.list.instances[v.list.blended[0].start as usize];
        assert_eq!(v.list.blended[0].key, MeshKey::Rounded);
        assert_eq!(ghost.color[3], (GHOST_OPACITY * 255.0).round() as u8);
        assert_eq!(ghost.params[2] & draw::flags::CAST_SHADOW, 0);
        assert_eq!(v.mesh_progress(), MeshProgress { needed: 1, ready: 0, failed: 0, missing: 1 });
        // It arrives at 100 ms: half-way through the fade it is the mesh, part see-through.
        v.add_mesh_info(7, MeshInfo { min: Vec3::splat(-1.0), max: Vec3::splat(1.0), vertices: 3, triangles: 1, uvs: false });
        v.update(100.0 + MESH_FADE_MS / 2.0);
        v.build(Quality::High, true);
        let b = v.list.blended[0];
        assert_eq!(b.key, MeshKey::Asset(7));
        let a = v.list.instances[b.start as usize].color[3];
        assert!(a > 100 && a < 255, "{a}");
        // Then solid.
        v.update(100.0 + MESH_FADE_MS + 1.0);
        v.build(Quality::High, true);
        assert!(v.list.blended.is_empty());
        assert_eq!(v.list.opaque[0].key, MeshKey::Asset(7));
        assert_ne!(v.list.instances[v.list.opaque[0].start as usize].params[2] & draw::flags::CAST_SHADOW, 0);
        assert_eq!(v.mesh_progress(), MeshProgress { needed: 1, ready: 1, failed: 0, missing: 0 });
        // Dropped for room and sent again: no second fade.
        v.forget_mesh(7);
        v.add_mesh_info(7, MeshInfo { min: Vec3::splat(-1.0), max: Vec3::splat(1.0), vertices: 3, triangles: 1, uvs: false });
        v.build(Quality::High, true);
        assert!(v.list.blended.is_empty());
    }

    #[test]
    fn missing_meshes_come_nearest_the_camera_first() {
        let mesh = |id| format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: 0, mesh: id, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let mut v = view_with(vec![
            part(1, 300.0, 0, 256), Record::PartMesh { id: 1, mesh: mesh(1) },
            part(2, 5.0, 0, 256), Record::PartMesh { id: 2, mesh: mesh(99) },
            part(3, 60.0, 0, 256), Record::PartMesh { id: 3, mesh: mesh(50) },
            part(4, 2.0, 0, 256), Record::PartMesh { id: 4, mesh: mesh(1) },
        ]);
        v.camera.eye = Vec3::ZERO;
        // 1 is used by the nearest part (x 2), then 99 (x 5), then 50 (x 60).
        assert_eq!(v.missing_meshes(), vec![1, 99, 50]);
    }

    #[test]
    fn pushed_mesh_containers_read_or_fail_without_panicking() {
        let blob = format::mesh::encode(&format::mesh::Mesh { positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], normals: vec![], uvs: vec![], indices: vec![0, 1, 2] }).unwrap();
        let mut c = b"RMB1".to_vec();
        for id in [5u64, 6] {
            c.extend_from_slice(&id.to_le_bytes());
            c.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            c.extend_from_slice(&blob);
        }
        let got = mesh_container(&c).unwrap();
        assert_eq!(got.iter().map(|(id, b)| (*id, b.len())).collect::<Vec<_>>(), vec![(5, blob.len()), (6, blob.len())]);
        assert!(mesh_container(b"RMB1").unwrap().is_empty());
        assert!(mesh_container(b"XXXX").is_err());
        for cut in 4..c.len() {
            let _ = mesh_container(&c[..cut]);
        }
        let mut huge = b"RMB1".to_vec();
        huge.extend_from_slice(&1u64.to_le_bytes());
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(mesh_container(&huge).is_err());
    }

    #[test]
    fn damaged_frames_and_meshes_never_panic() {
        // Bytes flipped in real frames and meshes, and plain noise: each is refused
        // with an error or drawn as whatever it decodes to, never a panic.
        let rec = synth::showcase();
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut v = SceneView::new();
        let mut t = 0.0;
        for round in 0..3 {
            for e in &rec.events {
                let (bytes, is_mesh) = match e {
                    recording::Event::Frame { bytes, .. } => (bytes.clone(), false),
                    recording::Event::Mesh { bytes, .. } => (bytes.clone(), true),
                    _ => continue,
                };
                let mut damaged = bytes.clone();
                for _ in 0..(1 + next() % 6) {
                    let i = (next() % damaged.len() as u64) as usize;
                    damaged[i] = next() as u8;
                }
                if next() % 5 == 0 {
                    damaged.truncate((next() % damaged.len() as u64) as usize);
                }
                t += 37.0;
                if is_mesh {
                    recording::Sink::mesh(&mut v, next() % 8, &damaged);
                } else {
                    let _ = v.apply_frame_at(&damaged, t);
                    let _ = v.apply_frame_at(&bytes, t);
                }
                let noise: Vec<u8> = (0..(next() % 300)).map(|_| next() as u8).collect();
                let _ = v.apply_frame_at(&noise, t);
                if round == 0 || next() % 4 == 0 {
                    v.update(t + 16.0);
                    v.build(Quality::High, true);
                    let _ = v.labels();
                    let _ = v.pick(640.0, 360.0);
                }
            }
        }
    }

    #[test]
    fn a_new_generation_drops_motion_and_selection() {
        let mut v = view_with(vec![part(1, 0.0, 0, 256)]);
        v.select(Some("i1"));
        v.build(Quality::Low, true);
        assert!(!v.list.lines.is_empty());
        let other = encode(&Frame { flags: 0, generation: 2, cursor: 1, records: vec![part(7, 0.0, 0, 256)] });
        let info = v.apply_frame_at(&other, 100.0).unwrap();
        assert!(info.reset);
        v.update(116.0);
        v.build(Quality::Low, true);
        assert!(v.list.lines.is_empty(), "the old selection is gone");
        assert_eq!(v.scene.parts.len(), 1);
    }

    fn worn(id: u32, name: &str, group: u32, mesh: Option<format::MeshRef>) -> Vec<Record> {
        let shape = if mesh.is_some_and(|m| m.kind == format::MeshKind::MeshPart) { Shape::Mesh } else { Shape::Block };
        let mut out = vec![Record::PartNew {
            id,
            look: Look { shape, flags: part_flags::CHARACTER, size: [1.0, 2.0, 1.0], color: [245, 205, 48], transparency: 0, reflectance: 0, material: 256 },
            pose: Pose { position: [id as f32 * 3.0, 3.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] },
            group,
            name: name.into(),
            instance: format!("w{id}"),
        }];
        if let Some(mesh) = mesh {
            out.push(Record::PartMesh { id, mesh });
        }
        out
    }

    fn outfit(group: u32, shirt: u64) -> Record {
        Record::CharLook(format::CharLook { id: group, shirt, pants: 102, graphic: 103, face: 104, ..format::CharLook::default() })
    }

    fn character(id: u32) -> Record {
        Record::Character { id, local: false, root: 0, head: 0, health: 100.0, max_health: 100.0, team_color: [255; 3], name: format!("c{id}"), display_name: String::new() }
    }

    fn file_mesh(id: u64, texture: u64) -> format::MeshRef {
        format::MeshRef { kind: format::MeshKind::SpecialMesh, mesh_type: 5, mesh: id, texture, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [0.5, 1.0, 1.0] }
    }

    fn tex_of(v: &SceneView, x: f32) -> Option<(MeshKey, TexSet, u8, [u8; 4])> {
        let list = &v.list;
        for b in list.opaque.iter().chain(&list.blended) {
            for i in &list.instances[b.start as usize..(b.start + b.count) as usize] {
                if (i.origin[0] - x).abs() < 1e-3 {
                    return Some((b.key, b.tex, i.params[2], i.color));
                }
            }
        }
        None
    }

    #[test]
    fn r6_body_parts_wear_the_templates_by_role_and_the_head_its_face() {
        let mut records = vec![character(7), outfit(7, 101)];
        for (id, name) in [(1, "Torso"), (2, "Left Arm"), (3, "Right Arm"), (4, "Left Leg"), (5, "Right Leg"), (6, "HumanoidRootPart")] {
            records.extend(worn(id, name, 7, None));
        }
        let head_mesh = format::MeshRef { kind: format::MeshKind::SpecialMesh, mesh_type: 0, mesh: 0, texture: 0, scale: [1.25; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        records.extend(worn(8, "Head", 7, Some(head_mesh)));
        let mut v = view_with(records);
        // Nothing loaded yet: drawn as today (plain boxes, no images), and every image is wanted.
        v.build(Quality::High, true);
        assert_eq!(tex_of(&v, 3.0).map(|t| (t.0, t.1)), Some((MeshKey::Block, TexSet::NONE)));
        assert_eq!(v.missing_images(), vec![101, 102, 103, 104]);
        for id in [101, 102, 103, 104] {
            v.add_image_info(id, 585, 559);
        }
        v.build(Quality::High, true);
        let torso = TexSet { pants: 102, shirt: 101, graphic: 103, ..TexSet::NONE };
        assert_eq!(tex_of(&v, 3.0).map(|t| (t.0, t.1)), Some((MeshKey::R6Torso, torso)));
        assert_eq!(tex_of(&v, 6.0).map(|t| (t.0, t.1)), Some((MeshKey::R6LeftLimb, TexSet { shirt: 101, ..TexSet::NONE })));
        assert_eq!(tex_of(&v, 9.0).map(|t| (t.0, t.1)), Some((MeshKey::R6RightLimb, TexSet { shirt: 101, ..TexSet::NONE })));
        assert_eq!(tex_of(&v, 12.0).map(|t| (t.0, t.1)), Some((MeshKey::R6LeftLimb, TexSet { pants: 102, ..TexSet::NONE })));
        assert_eq!(tex_of(&v, 15.0).map(|t| (t.0, t.1)), Some((MeshKey::R6RightLimb, TexSet { pants: 102, ..TexSet::NONE })));
        assert_eq!(tex_of(&v, 24.0).map(|t| (t.0, t.1)), Some((MeshKey::Head, TexSet { face: 104, ..TexSet::NONE })));
        // The skin stays the part's colour (it shows where the clothes are see-through).
        assert_eq!(tex_of(&v, 3.0).unwrap().3, [245, 205, 48, 255]);
        assert_eq!(v.image_progress(), MeshProgress { needed: 4, ready: 4, failed: 0, missing: 0 });
        // A hidden face (Transparency 1) isn't drawn.
        let hidden = format::CharLook { face_transparency: 255, ..match outfit(7, 101) { Record::CharLook(l) => l, _ => unreachable!() } };
        v.apply(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::CharLook(hidden)] }, 20.0);
        v.build(Quality::High, true);
        assert_eq!(tex_of(&v, 24.0).map(|t| t.1), Some(TexSet::NONE));
    }

    #[test]
    fn r15_meshes_wear_the_templates_with_their_own_coordinates() {
        let mp = |id: u64| format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: 0, mesh: id, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let mut records = vec![character(9), outfit(9, 101)];
        for (id, name) in [(1, "UpperTorso"), (2, "LowerTorso"), (3, "LeftLowerArm"), (4, "RightFoot")] {
            records.extend(worn(id, name, 9, Some(mp(500 + id as u64))));
        }
        let mut v = view_with(records);
        for id in [101, 102, 103] {
            v.add_image_info(id, 585, 559);
        }
        let with_uvs = MeshInfo { min: Vec3::splat(-0.5), max: Vec3::splat(0.5), vertices: 3, triangles: 1, uvs: true };
        for id in [501, 502, 503] {
            v.add_mesh_info(id, with_uvs);
        }
        // A mesh without texture coordinates can't wear anything.
        v.add_mesh_info(504, MeshInfo { uvs: false, ..with_uvs });
        v.build(Quality::High, true);
        assert_eq!(tex_of(&v, 3.0).map(|t| t.1), Some(TexSet { pants: 102, shirt: 101, graphic: 103, ..TexSet::NONE }));
        assert_eq!(tex_of(&v, 6.0).map(|t| t.1), Some(TexSet { pants: 102, shirt: 101, ..TexSet::NONE }));
        assert_eq!(tex_of(&v, 9.0).map(|t| t.1), Some(TexSet { shirt: 101, ..TexSet::NONE }));
        assert_eq!(tex_of(&v, 12.0).map(|t| t.1), Some(TexSet::NONE));
        assert_eq!(tex_of(&v, 3.0).map(|t| t.0), Some(MeshKey::Asset(501)), "R15 keeps its own meshes");
    }

    #[test]
    fn mesh_textures_draw_with_their_mode_and_a_failed_image_leaves_the_plain_colour() {
        let mut records = Vec::new();
        records.extend(worn(1, "Handle", 0, Some(file_mesh(700, 801))));
        records.extend(worn(2, "Handle", 0, Some(file_mesh(700, 802))));
        let sa = format::MeshRef { kind: format::MeshKind::MeshPart, mesh_type: format::mesh_part::SURFACE_APPEARANCE | format::mesh_part::ALPHA_CUTOUT, mesh: 700, texture: 803, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        records.extend(worn(3, "Hair", 0, Some(sa)));
        let mut v = view_with(records);
        v.add_mesh_info(700, MeshInfo { min: Vec3::splat(-1.0), max: Vec3::splat(1.0), vertices: 3, triangles: 1, uvs: true });
        v.add_image_info(801, 64, 64);
        v.image_failed(802);
        v.add_image_info(803, 64, 64);
        v.build(Quality::High, true);
        // A SpecialMesh's texture replaces the colour; VertexColor (0.5, 1, 1) tints it.
        let (key, set, fl, color) = tex_of(&v, 3.0).unwrap();
        assert_eq!((key, set.base), (MeshKey::Asset(700), 801));
        assert!(fl & flags::TEX_MULTIPLY != 0);
        assert_eq!(&color[..3], &[128, 255, 255]);
        // Its image failed: today's look (the part's colour times VertexColor), no textures.
        let (_, set, fl, color) = tex_of(&v, 6.0).unwrap();
        assert!(set.is_none() && fl & (flags::TEX_MULTIPLY | flags::TEX_CUTOUT) == 0);
        assert_eq!(&color[..3], &[123, 205, 48]);
        assert_eq!(v.image_progress(), MeshProgress { needed: 3, ready: 2, failed: 1, missing: 0 });
        assert!(v.missing_images().is_empty(), "a failed image isn't asked for again");
        // A SurfaceAppearance in Transparency mode cuts out.
        let (_, set, fl, _) = tex_of(&v, 9.0).unwrap();
        assert_eq!(set.base, 803);
        assert!(fl & flags::TEX_CUTOUT != 0);
        // An image that arrives after failing is used.
        v.add_image_info(802, 64, 64);
        v.build(Quality::High, true);
        assert_eq!(tex_of(&v, 6.0).unwrap().1.base, 802);
    }

    #[test]
    fn parts_batch_by_texture_set() {
        let mut records = vec![character(1), character(2), character(3), outfit(1, 101), outfit(2, 101), outfit(3, 111)];
        records.extend(worn(1, "Torso", 1, None));
        records.extend(worn(2, "Torso", 2, None));
        records.extend(worn(3, "Torso", 3, None));
        let mut v = view_with(records);
        for id in [101, 102, 103, 111] {
            v.add_image_info(id, 585, 559);
        }
        v.build(Quality::High, true);
        // The same outfit shares one batch; another outfit gets its own.
        let torsos: Vec<(TexSet, u32)> = v.list.opaque.iter().filter(|b| b.key == MeshKey::R6Torso).map(|b| (b.tex, b.count)).collect();
        assert_eq!(torsos.len(), 2, "{torsos:?}");
        assert!(torsos.contains(&(TexSet { pants: 102, shirt: 101, graphic: 103, ..TexSet::NONE }, 2)));
        assert!(torsos.contains(&(TexSet { pants: 102, shirt: 111, graphic: 103, ..TexSet::NONE }, 1)));
    }

    #[test]
    fn images_over_the_budget_go_least_recently_drawn_first_but_never_ones_in_use() {
        let mib = 1024 * 1024;
        let held = [(1, 30 * mib, 100.0), (2, 30 * mib, 50.0), (3, 30 * mib, 10.0), (4, 30 * mib, 5.0)];
        let needed: HashSet<u64> = [4].into_iter().collect();
        // 120 MiB held, 64 allowed: 3 (oldest idle) then 2 go; 4 is in use, 1 is newest.
        assert_eq!(evictions(&held, 120 * mib, 64 * mib, &needed), vec![3, 2]);
        assert!(evictions(&held, 60 * mib, 64 * mib, &needed).is_empty());
        // Everything in use: nothing goes, even over the budget.
        let all: HashSet<u64> = [1, 2, 3, 4].into_iter().collect();
        assert!(evictions(&held, 120 * mib, 64 * mib, &all).is_empty());
    }

    #[test]
    fn images_get_smaller_as_the_budget_fills() {
        let mib = 1024 * 1024;
        assert_eq!(budget_cap(1024, 0, 64 * mib), 1024);
        assert_eq!(budget_cap(1024, 32 * mib, 64 * mib), 512);
        assert_eq!(budget_cap(1024, 48 * mib, 64 * mib), 256);
        assert_eq!(budget_cap(1024, 64 * mib, 64 * mib), 64);
        assert_eq!(budget_cap(256, 60 * mib, 64 * mib), 64);
        assert_eq!(budget_cap(32, 100 * mib, 64 * mib), 32);
        // 200 textures of 1024 x 1024 (5.3 MiB each with mips at full size): the total stays
        // within about 1.5 times the budget.
        let mut used = 0u64;
        for _ in 0..200 {
            let side = budget_cap(1024, used, 64 * mib) as u64;
            used += side * side * 4 * 4 / 3;
        }
        assert!(used < 96 * mib, "{} MiB", used / mib);
    }

    #[test]
    fn the_outfit_scene_loads_its_images_and_one_fails() {
        let rec = synth::outfit();
        let mut v = SceneView::new();
        rec.play(0, f64::INFINITY, &mut v);
        v.update(5000.0);
        v.build(Quality::High, true);
        assert_eq!(v.image_progress(), MeshProgress { needed: 6, ready: 5, failed: 1, missing: 0 });
        let textured = v.list.opaque.iter().filter(|b| !b.tex.is_none()).count();
        assert!(textured >= 8, "{textured} textured batches");
        assert!(v.list.opaque.iter().any(|b| b.key == MeshKey::R6Torso));
    }

    fn body(id: u32, name: &str, at: [f32; 3], rotation: [f32; 4]) -> Record {
        Record::PartNew {
            id,
            look: Look { shape: Shape::Block, flags: part_flags::CHARACTER | part_flags::LOCAL_CHARACTER, size: [1.0, 2.0, 1.0], color: [200, 200, 200], transparency: 0, reflectance: 0, material: 256 },
            pose: Pose { position: at, rotation },
            group: 50,
            name: name.into(),
            instance: format!("c{id}"),
        }
    }

    fn me() -> Record {
        Record::Character { id: 50, local: true, root: 1, head: 0, health: 100.0, max_health: 100.0, team_color: [255; 3], name: "tester".into(), display_name: "Tester".into() }
    }

    fn clocked(cursor: u64, server_ms: u64, mut records: Vec<Record>) -> Vec<u8> {
        records.insert(0, Record::Clock { server_us: server_ms * 1000, frame: cursor as u32 });
        encode(&Frame { flags: 0, generation: 1, cursor, records })
    }

    /// A leg hanging 1 stud below a hip at `hip`, swung `deg` about X.
    fn leg(hip: Vec3, deg: f32) -> Pose {
        let q = Quat::from_rotation_x(deg.to_radians());
        Pose { position: (hip + q * Vec3::new(0.0, -1.0, 0.0)).to_array(), rotation: q.to_array() }
    }

    #[test]
    fn limbs_hang_from_their_parents_and_swing_on_the_arc_of_the_joint() {
        let id = [0.0, 0.0, 0.0, 1.0];
        let l0 = leg(Vec3::new(0.0, 2.0, 0.0), -40.0);
        let mut v = view_with(vec![
            body(1, "HumanoidRootPart", [0.0, 3.0, 0.0], id),
            body(2, "LowerTorso", [0.0, 2.0, 0.0], id),
            body(3, "LeftUpperLeg", l0.position, l0.rotation),
            body(4, "Hat", [0.0, 5.5, 0.0], id),
            body(5, "UpperTorso", [0.0, 3.5, 0.0], id),
            body(6, "Head", [0.0, 5.0, 0.0], id),
            me(),
        ]);
        v.interp.fixed_delay = Some(100.0);
        assert_eq!(v.rig.get(&2), Some(&1));
        assert_eq!(v.rig.get(&3), Some(&2));
        assert_eq!(v.rig.get(&6), Some(&5));
        assert_eq!(v.rig.get(&4), Some(&6), "an accessory hangs from the nearest body part");
        assert!(!v.rig.contains_key(&1));
        // The worker read 100 ms later: the root walked 2 studs along -Z, the leg swung forward.
        let hip = Vec3::new(0.0, 2.0, -2.0);
        let l1 = leg(hip, 40.0);
        let f1 = clocked(2, 1_000, vec![
            Record::PartPose { id: 1, pose: Pose { position: [0.0, 3.0, -2.0], rotation: id } },
            Record::PartPose { id: 2, pose: Pose { position: hip.to_array(), rotation: id } },
            Record::PartPose { id: 3, pose: l1 },
            Record::PartPose { id: 4, pose: Pose { position: [0.0, 5.5, -2.0], rotation: id } },
            Record::PartPose { id: 5, pose: Pose { position: [0.0, 3.5, -2.0], rotation: id } },
            Record::PartPose { id: 6, pose: Pose { position: [0.0, 5.0, -2.0], rotation: id } },
        ]);
        v.apply_frame_at(&clocked(1, 900, vec![]), 950.0).unwrap();
        v.apply_frame_at(&f1, 1050.0).unwrap();
        assert!(v.interp.clocked());
        // Halfway between the two reads (stamps 950 and 1050 on the page's clock).
        v.update(1100.0);
        let root = Vec3::from(v.pose_of(1).unwrap().position);
        assert!((root.z + 1.0).abs() < 1e-3, "{root:?}");
        let thigh = Vec3::from(v.pose_of(3).unwrap().position);
        let hip_now = Vec3::from(v.pose_of(2).unwrap().position);
        // The leg's middle stays a stud from the hip and hangs straight down halfway through.
        assert!((thigh.distance(hip_now) - 1.0).abs() < 1e-3, "{thigh:?} {hip_now:?}");
        assert!((thigh.z - hip_now.z).abs() < 1e-3);
        // The hat rides with the head.
        let hat = Vec3::from(v.pose_of(4).unwrap().position);
        assert!((hat - Vec3::new(0.0, 5.5, -1.0)).length() < 1e-3, "{hat:?}");
    }

    #[test]
    fn the_driven_character_moves_at_once_and_its_limbs_and_the_game_camera_go_with_it() {
        let id = [0.0, 0.0, 0.0, 1.0];
        let mut v = SceneView::new();
        let floor = Record::PartNew {
            id: 9,
            look: Look { shape: Shape::Block, flags: part_flags::ANCHORED, size: [200.0, 1.0, 200.0], color: [90; 3], transparency: 0, reflectance: 0, material: 256 },
            pose: Pose { position: [0.0, -0.5, 0.0], rotation: id },
            group: 0,
            name: "Baseplate".into(),
            instance: "floor".into(),
        };
        let cam = Record::Camera { pose: Pose { position: [0.0, 6.0, 12.0], rotation: id }, fov: 70.0 };
        let first = encode(&Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records: vec![Record::Clock { server_us: 0, frame: 0 }, floor, body(1, "HumanoidRootPart", [0.0, 3.0, 0.0], id), body(2, "LowerTorso", [0.0, 2.0, 0.0], id), me(), cam] });
        v.apply_frame_at(&first, 0.0).unwrap();
        v.camera.set_mode(CameraMode::Game);
        let mut t = 16.0;
        while t < 200.0 {
            v.update(t);
            v.build(Quality::Low, true);
            t += 16.0;
        }
        assert!(v.local_root().is_none(), "nothing predicted until the page drives");
        v.predictor.enabled = true;
        v.predictor.set_move(0.0, -1.0, 1.0, false, t);
        v.update(t + 16.0);
        v.update(t + 32.0);
        let r = v.local_root().expect("predicted");
        assert!(r.predicted && r.position.z < -0.2, "{r:?}");
        assert!((r.position.y - 3.0).abs() < 0.05, "stands on the floor: {r:?}");
        let torso = Vec3::from(v.pose_of(2).unwrap().position);
        assert!((torso - (r.position - Vec3::Y)).length() < 1e-3, "the torso follows the predicted root");
        // The game's camera goes with the predicted character.
        assert!((v.camera.eye.z - 12.0) < -0.05, "{:?}", v.camera.eye);
        // Labels and picking use the drawn poses: the stream itself is untouched.
        assert_eq!(v.scene.parts[&1].pose.position, [0.0, 3.0, 0.0]);
    }
}
