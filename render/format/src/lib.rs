//! Rove's live 3D scene stream (`RSC1` frames) and mesh blobs (`RSM1`).
//!
//! The session worker (rust-client `live_ops::scene`, features wave C) writes
//! these frames from the client's own world; the renderer (`render/viewer`,
//! compiled to WebAssembly for the browser and natively for the desktop app)
//! reads them. This crate is the whole contract between the two: it has no
//! dependencies and no I/O, so both sides use the same code.
//!
//! A frame is what one `scene.pull` returns: every change since the cursor the
//! viewer acknowledged, as records. All numbers are little-endian.
//!
//! ```text
//! frame   = "RSC1" version:u8 flags:u8 reserved:u16 generation:u32 cursor:u64 count:u32 record*
//! record  = tag:u8 len:u16 payload[len]
//! ```
//!
//! A reader skips records whose tag it does not know (their length says how
//! far), so new record kinds can be added without a new version. A change to
//! an existing payload's layout needs a new `VERSION`.
//!
//! Identities: `id` in part records is the stream's own small number for a
//! part (stable for a subscription's life, never reused within a generation);
//! `instance` is the instance id the engine uses (the explorer's id, so a click
//! in the view can select the part in the explorer). `generation` changes when
//! the client's world is replaced (a teleport, a rejoin): every id from an
//! older generation is gone, and the frame carries `FLAG_RESET`.
#![forbid(unsafe_code)]

pub use gui::{Gui, GuiElement, GuiKind, UDim2};
pub use state::{Applied, CharState, Effect, Scene, SceneCharacter, ScenePart};

pub mod terrain;

/// The first bytes of every frame.
pub const MAGIC: [u8; 4] = *b"RSC1";
/// The payload layouts below. Readers refuse other versions.
pub const VERSION: u8 = 1;
/// Bytes before the first record.
pub const HEADER_BYTES: usize = 24;
/// The most records one frame may hold (a reader refuses more).
pub const MAX_RECORDS: u32 = 1_000_000;
/// Longest string in a record (names and instance ids are cut to this, on a
/// character boundary).
pub const MAX_STRING: usize = 255;

/// Drop everything you have before applying this frame (a new subscription,
/// a new generation, or the worker lost the viewer's state).
pub const FLAG_RESET: u8 = 1;
/// The worker has more for this cursor (a large first snapshot is sent in
/// parts): pull again at once instead of waiting for the next tick.
pub const FLAG_MORE: u8 = 2;
/// A "hot" frame: only the characters, the client's camera and the clock,
/// sent between full diffs while someone drives (no new parts, no looks).
/// It is still an ordinary frame with its own cursor.
pub const FLAG_HOT: u8 = 4;

/// What a viewer can read beyond version 1's records. The worker sends the
/// newer records only to a subscription that listed them in `caps`, so a
/// viewer from before them gets exactly what it got before.
pub mod caps {
    /// `Record::Clock` at the start of every frame.
    pub const CLOCK: &str = "clock";
    /// `Record::CharState` for the local character.
    pub const CHAR_STATE: &str = "char_state";
    /// `Record::Terrain`, `TerrainBlock` and `TerrainDel` (smooth terrain, `terrain.rs`).
    pub const TERRAIN: &str = "terrain";
    /// `Record::Light` / `Record::LightDel`: PointLights, SpotLights and SurfaceLights.
    pub const LIGHTS: &str = "lights";
    /// `Record::Emitter`, `Legacy`, `Beam`, `Trail` and `EffectDel`: the
    /// world's particle emitters, Fire / Smoke / Sparkles, beams and trails.
    pub const EFFECTS: &str = "effects";
    /// `Record::Gui` / `Record::GuiDel`: BillboardGuis and SurfaceGuis on the
    /// parts in view.
    pub const GUIS: &str = "guis";
    /// `Record::CharLook` for every character (clothing and face).
    pub const CHAR_LOOK: &str = "char_look";
    /// Texture images (PNG/JPEG, Roblox's own bytes) come with the frames
    /// (a pull's `image` field: see [`image_container`]).
    pub const IMAGES: &str = "images";
}

/// Record tags.
pub mod tag {
    pub const PART_NEW: u8 = 0x01;
    pub const PART_POSE: u8 = 0x02;
    pub const PART_LOOK: u8 = 0x03;
    pub const PART_MESH: u8 = 0x04;
    pub const PART_DEL: u8 = 0x05;
    pub const CHARACTER: u8 = 0x10;
    pub const CHARACTER_DEL: u8 = 0x11;
    /// The local character's movement parameters (prediction).
    pub const CHAR_STATE: u8 = 0x12;
    /// Reserved: a character's Motor6D rig (C0/C1 per joint), sent once.
    pub const CHAR_RIG: u8 = 0x13;
    /// Reserved: a character's joint transforms, every frame.
    pub const CHAR_JOINTS: u8 = 0x14;
    /// What a character wears: its Shirt, Pants, ShirtGraphic and face images.
    pub const CHAR_LOOK: u8 = 0x15;
    pub const LIGHTING: u8 = 0x20;
    pub const SKY: u8 = 0x21;
    pub const ATMOSPHERE: u8 = 0x22;
    pub const CAMERA: u8 = 0x30;
    pub const FOCUS: u8 = 0x31;
    /// When the worker built the frame (its own clock).
    pub const CLOCK: u8 = 0x40;
    /// Terrain's water and material colours.
    pub const TERRAIN: u8 = 0x50;
    /// One 16^3 block of terrain voxels.
    pub const TERRAIN_BLOCK: u8 = 0x51;
    /// A block of terrain left the view (or is all air now).
    pub const TERRAIN_DEL: u8 = 0x52;
    /// A light (cap `lights`).
    pub const LIGHT: u8 = 0x60;
    pub const LIGHT_DEL: u8 = 0x61;
    /// A ParticleEmitter (caps `effects`).
    pub const EMITTER: u8 = 0x70;
    /// A Fire, Smoke or Sparkles (caps `effects`).
    pub const LEGACY: u8 = 0x71;
    /// A Beam (caps `effects`).
    pub const BEAM: u8 = 0x72;
    /// A Trail (caps `effects`).
    pub const TRAIL: u8 = 0x73;
    /// An effect left the view.
    pub const EFFECT_DEL: u8 = 0x74;
    /// Where the anchors of an effect on a part the stream doesn't send are now.
    pub const EFFECT_POSE: u8 = 0x75;
    /// A BillboardGui or SurfaceGui on a part in view, with its elements.
    pub const GUI: u8 = 0x80;
    pub const GUI_DEL: u8 = 0x81;
}

/// `Light::flags` bits.
pub mod light_flags {
    /// `Light.Shadows` (the view doesn't cast light shadows yet; kept for when it does).
    pub const SHADOWS: u8 = 1 << 0;
}

/// Which kind of `Light` instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LightKind {
    PointLight = 0,
    SpotLight = 1,
    SurfaceLight = 2,
}

impl LightKind {
    pub fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::PointLight,
            1 => Self::SpotLight,
            2 => Self::SurfaceLight,
            _ => return None,
        })
    }
}

/// A PointLight, SpotLight or SurfaceLight that is on (`Enabled`, a part
/// to sit in). Lights that are off are not sent (or are deleted).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub kind: LightKind,
    /// `light_flags` bits.
    pub flags: u8,
    /// The part (stream id) it lights from, 0 when that part isn't in the
    /// stream (an invisible lamp part): then `pose` is in world space.
    pub part: u32,
    /// Relative to `part` (an Attachment's CFrame, or identity), or the
    /// world pose when `part` is 0.
    pub pose: Pose,
    /// `Light.Color`, 0..255.
    pub color: [u8; 3],
    pub brightness: f32,
    /// Studs.
    pub range: f32,
    /// SpotLight / SurfaceLight `Angle`, degrees (the whole cone).
    pub angle: f32,
    /// SpotLight / SurfaceLight `Face` (`Enum.NormalId`: Right 0, Top 1,
    /// Back 2, Left 3, Bottom 4, Front 5).
    pub face: u8,
}

/// `Record::CharState` flag bits.
pub mod char_flags {
    /// `Humanoid.UseJumpPower` (else JumpHeight is the jump).
    pub const USE_JUMP_POWER: u16 = 1 << 0;
    /// The root part is anchored.
    pub const ANCHORED: u16 = 1 << 1;
    /// `Humanoid.PlatformStand`.
    pub const PLATFORM_STAND: u16 = 1 << 2;
    /// `Humanoid.Sit` (or a seat holds it).
    pub const SEATED: u16 = 1 << 3;
    /// The server moves this character, not the client (server authority,
    /// a server-owned root).
    pub const SERVER_AUTHORITY: u16 = 1 << 4;
    /// Health is 0 or the Humanoid is Dead.
    pub const DEAD: u16 = 1 << 5;
    /// `Humanoid.AutoRotate`.
    pub const AUTO_ROTATE: u16 = 1 << 6;
}

/// `Look::flags` bits.
pub mod part_flags {
    /// `BasePart.CastShadow`.
    pub const CAST_SHADOW: u16 = 1 << 0;
    /// Part of a character (any player's or an NPC's Humanoid model).
    pub const CHARACTER: u16 = 1 << 1;
    /// Part of this client's own character.
    pub const LOCAL_CHARACTER: u16 = 1 << 2;
    /// `BasePart.Anchored` (the renderer may batch it as static).
    pub const ANCHORED: u16 = 1 << 3;
    /// The part has Decals or Textures (sent later; reserved in version 1).
    pub const HAS_DECALS: u16 = 1 << 4;
}

/// What a part looks like before its mesh is known. `Mesh` and `Union` parts
/// are drawn as their box until a `PartMesh` record and the mesh data arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Shape {
    Block = 0,
    Ball = 1,
    /// Roblox's cylinder: its axis is the part's X axis.
    Cylinder = 2,
    Wedge = 3,
    CornerWedge = 4,
    Truss = 5,
    /// A MeshPart (see `PartMesh`).
    Mesh = 6,
    /// A UnionOperation (CSG); drawn as its box in version 1.
    Union = 7,
}

impl Shape {
    pub fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Block,
            1 => Self::Ball,
            2 => Self::Cylinder,
            3 => Self::Wedge,
            4 => Self::CornerWedge,
            5 => Self::Truss,
            6 => Self::Mesh,
            7 => Self::Union,
            _ => return None,
        })
    }
}

/// Where a part is: its CFrame. `rotation` is a unit quaternion (x, y, z, w);
/// on the wire each component is an i16 (see `quat`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
}

impl Pose {
    pub const IDENTITY: Pose = Pose { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0] };

    /// From a Roblox CFrame's components: position and the row-major 3x3
    /// rotation (R00 R01 R02 R10 R11 R12 R20 R21 R22).
    pub fn from_cframe(position: [f32; 3], rotation: [f32; 9]) -> Self {
        Pose { position, rotation: quat::from_matrix(rotation) }
    }
}

/// A part's appearance: everything but its mesh and pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub shape: Shape,
    /// `part_flags` bits.
    pub flags: u16,
    /// `BasePart.Size`, studs.
    pub size: [f32; 3],
    /// `BasePart.Color`, 0..255 per channel.
    pub color: [u8; 3],
    /// `Transparency` (with `LocalTransparencyModifier` applied) * 255.
    pub transparency: u8,
    /// `Reflectance` * 255.
    pub reflectance: u8,
    /// `Enum.Material` value (Plastic 256, SmoothPlastic 272, Neon 288,
    /// Glass 1568, ForceField 1584, ...), as Roblox numbers them.
    pub material: u16,
}

/// Which instance gives a part its mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MeshKind {
    /// `MeshPart.MeshId` (or `MeshContent`); `scale` is Size / MeshSize per
    /// axis (the mesh's own units to the part's size, centred on the mesh's
    /// bounds). An axis of 0 means the stream doesn't know MeshSize: fit the
    /// mesh's bounds (RSM1 `bounds_min`/`bounds_max`) to the part's Size.
    MeshPart = 0,
    /// A `SpecialMesh` child: `mesh_type` is its `Enum.MeshType`; `scale`,
    /// `offset` and `vertex_color` are its own properties.
    SpecialMesh = 1,
    /// A `BlockMesh` child (scale and offset only).
    BlockMesh = 2,
    /// A `CylinderMesh` child (scale and offset only).
    CylinderMesh = 3,
}

impl MeshKind {
    pub fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::MeshPart,
            1 => Self::SpecialMesh,
            2 => Self::BlockMesh,
            3 => Self::CylinderMesh,
            _ => return None,
        })
    }
}

/// `MeshRef::mesh_type` bits for a MeshPart (its mesh type is otherwise 0):
/// how its texture (`MeshRef::texture`) meets the part's colour.
pub mod mesh_part {
    /// The texture is a `SurfaceAppearance.ColorMap` (it overrides `TextureID`).
    pub const SURFACE_APPEARANCE: u8 = 1;
    /// Its alpha cuts the surface out (`SurfaceAppearance.AlphaMode`
    /// Transparency) instead of showing the part's colour through
    /// (`TextureID`, AlphaMode Overlay).
    pub const ALPHA_CUTOUT: u8 = 2;
}

/// What a character wears (`Record::CharLook`): image asset ids (0 = none,
/// or a local `rbxasset://` file such as the default face) and their tints.
/// The body's skin is the parts' own colour (BodyColors paints the parts).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct CharLook {
    /// The `Character` record's id.
    pub id: u32,
    /// `Shirt.ShirtTemplate`: Roblox's 585 x 559 clothing template.
    pub shirt: u64,
    /// `Pants.PantsTemplate`: the same template layout.
    pub pants: u64,
    /// `ShirtGraphic.Graphic`: the T-shirt image on the torso's front.
    pub graphic: u64,
    /// The head's front Decal (`face`): its `Texture`.
    pub face: u64,
    pub shirt_color: [u8; 3],
    pub pants_color: [u8; 3],
    pub graphic_color: [u8; 3],
    pub face_color: [u8; 3],
    /// The face Decal's `Transparency` * 255.
    pub face_transparency: u8,
}

impl CharLook {
    /// The image ids it uses (each non-zero one once).
    pub fn images(&self) -> impl Iterator<Item = u64> {
        let all = [self.shirt, self.pants, self.graphic, self.face];
        let mut out = [0u64; 4];
        let mut n = 0;
        for id in all {
            if id != 0 && !out[..n].contains(&id) {
                out[n] = id;
                n += 1;
            }
        }
        out.into_iter().take(n)
    }
}

/// The images that come with a pull (its `image` field, base64): "RIB1",
/// then per image `id:u64 len:u32 bytes[len]` (little-endian), the bytes
/// being Roblox's own PNG or JPEG file. Answers each image, or an error when
/// the container is damaged.
pub fn image_container(bytes: &[u8]) -> Result<Vec<(u64, &[u8])>, Error> {
    let Some(mut rest) = bytes.strip_prefix(IMAGE_MAGIC) else { return Err(Error::BadMagic) };
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.len() < 12 {
            return Err(Error::Truncated);
        }
        let id = u64::from_le_bytes(rest[..8].try_into().unwrap());
        let len = u32::from_le_bytes(rest[8..12].try_into().unwrap()) as usize;
        let end = len.checked_add(12).ok_or(Error::Truncated)?;
        let blob = rest.get(12..end).ok_or(Error::Truncated)?;
        out.push((id, blob));
        rest = &rest[end..];
    }
    Ok(out)
}

/// The first bytes of an image container.
pub const IMAGE_MAGIC: &[u8; 4] = b"RIB1";

/// Appends one image to a container (`out` empty: the magic first).
pub fn push_image(out: &mut Vec<u8>, id: u64, bytes: &[u8]) {
    if out.is_empty() {
        out.extend_from_slice(IMAGE_MAGIC);
    }
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// A part's mesh. Asset ids are Roblox asset ids (`rbxassetid://N`); 0 = none.
/// Local `rbxasset://` meshes are not streamed in version 1 (id 0), and a
/// client in lightweight mode has no mesh ids at all (every mesh is 0): draw
/// the part's primitive or box. A part that loses its mesh is sent again as
/// a `PartNew` (which carries no mesh).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshRef {
    pub kind: MeshKind,
    /// `Enum.MeshType` for SpecialMesh (Head 0, Torso 1, Wedge 2, Sphere 3,
    /// Cylinder 4, FileMesh 5, Brick 6, ...); for a MeshPart the
    /// [`mesh_part`] bits (0 = TextureID over the part's colour).
    pub mesh_type: u8,
    pub mesh: u64,
    /// The image drawn on the mesh with its texture coordinates
    /// (`MeshPart.TextureID` or a SurfaceAppearance's ColorMap,
    /// `SpecialMesh.TextureId`).
    pub texture: u64,
    pub scale: [f32; 3],
    pub offset: [f32; 3],
    pub vertex_color: [f32; 3],
}

/// `Lighting`'s values the view uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lighting {
    pub clock_time: f32,
    /// Toward the sun, a unit vector (the engine's own sun position).
    pub sun_direction: [f32; 3],
    pub brightness: f32,
    pub ambient: [f32; 3],
    pub outdoor_ambient: [f32; 3],
    pub color_shift_top: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    pub fog_color: [f32; 3],
    pub exposure_compensation: f32,
    pub environment_diffuse_scale: f32,
    pub environment_specular_scale: f32,
    pub global_shadows: bool,
    /// `Enum.Technology` value.
    pub technology: u8,
}

impl Default for Lighting {
    /// Roblox's defaults for a new place.
    fn default() -> Self {
        Lighting {
            clock_time: 14.0,
            sun_direction: [0.0, 1.0, 0.0],
            brightness: 2.0,
            ambient: [0.27, 0.27, 0.27],
            outdoor_ambient: [0.5, 0.5, 0.5],
            color_shift_top: [0.0; 3],
            fog_start: 0.0,
            fog_end: 100_000.0,
            fog_color: [0.75, 0.75, 0.75],
            exposure_compensation: 0.0,
            environment_diffuse_scale: 1.0,
            environment_specular_scale: 1.0,
            global_shadows: true,
            technology: 3,
        }
    }
}

/// A `Sky` in Lighting. Asset ids; 0 = Roblox's default for that slot.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Sky {
    pub present: bool,
    /// SkyboxBk, SkyboxDn, SkyboxFt, SkyboxLf, SkyboxRt, SkyboxUp.
    pub faces: [u64; 6],
    pub sun_texture: u64,
    pub moon_texture: u64,
    pub sun_angular_size: f32,
    pub moon_angular_size: f32,
    pub star_count: u16,
    pub celestial_bodies_shown: bool,
}

/// An `Atmosphere` in Lighting.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Atmosphere {
    pub present: bool,
    pub density: f32,
    pub offset: f32,
    pub color: [f32; 3],
    pub decay: [f32; 3],
    pub glare: f32,
    pub haze: f32,
}

/// `Emitter::flags`, `Beam::flags` and `Trail::flags` bits.
pub mod effect_flags {
    /// `Enabled`.
    pub const ENABLED: u16 = 1 << 0;
    /// The emitter is in an Attachment: it emits from a point, not the part's shape.
    pub const POINT: u16 = 1 << 1;
    /// `LockedToPart`: its particles move with it.
    pub const LOCKED: u16 = 1 << 2;
    /// `ShapeStyle` Surface (else Volume).
    pub const SURFACE: u16 = 1 << 3;
    /// `FaceCamera` (beams and trails).
    pub const FACE_CAMERA: u16 = 1 << 4;
    /// `TextureMode` Wrap (else Stretch; Tile is sent as Wrap).
    pub const WRAP: u16 = 1 << 5;
}

/// What an emitter's particles look like until its image can be drawn: the
/// view draws a shape of its own for each (no Roblox image is shipped).
pub mod sprite {
    /// A soft round puff (an image from an asset, not drawn yet).
    pub const ROUND: u8 = 0;
    /// Roblox's default particle (`rbxasset://textures/particles/sparkles_main.dds`): a four-point star.
    pub const SPARKLE: u8 = 1;
    /// A flame tongue (Fire, and the built-in fire images).
    pub const FIRE: u8 = 2;
    /// A smoke puff (Smoke, and the built-in smoke images).
    pub const SMOKE: u8 = 3;
    /// No image at all (`Texture` empty): Roblox draws a plain square.
    pub const SQUARE: u8 = 4;
}

/// A `NumberSequence` keypoint.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct NumberKey {
    pub time: f32,
    pub value: f32,
    pub envelope: f32,
}

/// A `ColorSequence` keypoint (sRGB, 0..255).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ColorKey {
    pub time: f32,
    pub color: [u8; 3],
}

/// Keypoints a sequence carries at most (Roblox allows 20).
pub const MAX_KEYS: usize = 20;

/// Where an effect is: an Attachment's (or the parent part's) CFrame. With
/// `part` a part of the stream, `offset` is relative to that part, so the
/// effect moves with the part as drawn; with `part` 0 (no anchor, or a part
/// the stream doesn't send, an invisible one), `offset` is in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub part: u32,
    pub offset: Pose,
    /// The part's size (an emitter in a part emits from its shape).
    pub size: [f32; 3],
}

impl Default for Anchor {
    fn default() -> Self {
        Anchor { part: 0, offset: Pose::IDENTITY, size: [0.0; 3] }
    }
}

/// A `ParticleEmitter`'s properties (Roblox's names and units: studs,
/// seconds, degrees).
#[derive(Clone, Debug, PartialEq)]
pub struct Emitter {
    pub id: u32,
    pub anchor: Anchor,
    /// `effect_flags` bits.
    pub flags: u16,
    pub rate: f32,
    pub lifetime: [f32; 2],
    pub speed: [f32; 2],
    pub spread: [f32; 2],
    pub rotation: [f32; 2],
    pub rot_speed: [f32; 2],
    pub acceleration: [f32; 3],
    pub drag: f32,
    pub light_emission: f32,
    pub light_influence: f32,
    pub brightness: f32,
    pub time_scale: f32,
    pub z_offset: f32,
    pub shape_partial: f32,
    /// `Enum.NormalId`: Right 0, Top 1, Back 2, Left 3, Bottom 4, Front 5.
    pub direction: u8,
    /// `Enum.ParticleEmitterShape`: Box 0, Sphere 1, Cylinder 2, Disc 3.
    pub shape: u8,
    /// `Enum.ParticleEmitterShapeInOut`: Outward 0, Inward 1, InAndOut 2.
    pub shape_in_out: u8,
    /// `Enum.ParticleOrientation`: FacingCamera 0, FacingCameraWorldUp 1,
    /// VelocityParallel 2, VelocityPerpendicular 3.
    pub orientation: u8,
    /// `sprite` value: what to draw until the texture can be.
    pub sprite: u8,
    /// `Texture` asset id (0 = none or a built-in one).
    pub texture: u64,
    pub size: Vec<NumberKey>,
    pub transparency: Vec<NumberKey>,
    pub color: Vec<ColorKey>,
}

/// Which legacy effect a `Legacy` record is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LegacyKind {
    Fire = 0,
    Smoke = 1,
    Sparkles = 2,
}

impl LegacyKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Fire,
            1 => Self::Smoke,
            2 => Self::Sparkles,
            _ => return None,
        })
    }
}

/// A `Fire`, `Smoke` or `Sparkles`: their own few properties (the view
/// turns them into particles the way Roblox draws them).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Legacy {
    pub id: u32,
    pub kind: LegacyKind,
    pub anchor: Anchor,
    pub enabled: bool,
    /// Fire `Color`, Smoke `Color`, Sparkles `SparkleColor`.
    pub color: [u8; 3],
    /// Fire `SecondaryColor`.
    pub secondary: [u8; 3],
    /// Fire and Smoke `Size`.
    pub size: f32,
    /// Fire `Heat`, Smoke `RiseVelocity`.
    pub heat: f32,
    /// Smoke `Opacity`.
    pub opacity: f32,
    pub time_scale: f32,
}

/// A `Beam` between two attachments.
#[derive(Clone, Debug, PartialEq)]
pub struct Beam {
    pub id: u32,
    pub a0: Anchor,
    pub a1: Anchor,
    /// `effect_flags` bits (ENABLED, FACE_CAMERA, WRAP).
    pub flags: u16,
    pub width: [f32; 2],
    pub curve: [f32; 2],
    pub segments: u16,
    pub light_emission: f32,
    pub light_influence: f32,
    pub brightness: f32,
    pub texture_speed: f32,
    pub texture_length: f32,
    pub z_offset: f32,
    pub texture: u64,
    pub color: Vec<ColorKey>,
    pub transparency: Vec<NumberKey>,
}

/// A `Trail` drawn behind two attachments as they move.
#[derive(Clone, Debug, PartialEq)]
pub struct Trail {
    pub id: u32,
    pub a0: Anchor,
    pub a1: Anchor,
    /// `effect_flags` bits (ENABLED, FACE_CAMERA, WRAP).
    pub flags: u16,
    pub lifetime: f32,
    pub min_length: f32,
    pub max_length: f32,
    pub light_emission: f32,
    pub light_influence: f32,
    pub brightness: f32,
    pub texture_length: f32,
    pub texture: u64,
    pub color: Vec<ColorKey>,
    pub transparency: Vec<NumberKey>,
    pub width_scale: Vec<NumberKey>,
}

/// One change in the scene.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    /// A part enters the view (or the view starts over). `group` is the
    /// character id (`Character` records) the part belongs to, 0 if none.
    PartNew { id: u32, look: Look, pose: Pose, group: u32, name: String, instance: String },
    /// A part moved.
    PartPose { id: u32, pose: Pose },
    /// A part's size, colour, material, transparency or flags changed.
    PartLook { id: u32, look: Look },
    /// A part's mesh is known (or changed).
    PartMesh { id: u32, mesh: MeshRef },
    /// A part left the view: destroyed, culled by distance, or over the budget.
    PartDel { id: u32 },
    /// A character (a model with a Humanoid) is in view or changed. `root`
    /// and `head` are part ids (0 while not in view).
    Character {
        id: u32,
        local: bool,
        root: u32,
        head: u32,
        health: f32,
        max_health: f32,
        team_color: [u8; 3],
        name: String,
        display_name: String,
    },
    CharacterDel { id: u32 },
    Lighting(Lighting),
    Sky(Sky),
    Atmosphere(Atmosphere),
    /// The client's own camera (`Workspace.CurrentCamera`), for the
    /// "game camera" view.
    Camera { pose: Pose, fov: f32 },
    /// The point the stream culls around and its radius, studs.
    Focus { position: [f32; 3], radius: f32 },
    /// The worker's clock when it read the world for this frame
    /// (microseconds on its own monotonic clock) and its frame counter.
    /// Viewers time motion by it instead of by when the frame arrived.
    Clock { server_us: u64, frame: u32 },
    /// The local character's movement, for a viewer that predicts it: the
    /// `Character` id, `char_flags` bits, the `Enum.HumanoidStateType` value
    /// (255 = unknown) and the Humanoid's and Workspace's numbers.
    CharState {
        id: u32,
        flags: u16,
        state: u8,
        walk_speed: f32,
        jump_power: f32,
        jump_height: f32,
        gravity: f32,
        hip_height: f32,
    },
    /// Terrain's water and material colours (`terrain::TerrainLook`).
    Terrain(terrain::TerrainLook),
    /// One block of terrain voxels (block coordinates: voxel / 16), as runs
    /// (`terrain::encode_runs`). Replaces what the viewer held there.
    TerrainBlock { key: [i32; 3], runs: Vec<u8> },
    /// A block of terrain the viewer drops.
    TerrainDel { key: [i32; 3] },
    /// A light is on (or changed). `id` is the stream's own number for it.
    Light { id: u32, light: Light },
    /// A light went off or out of view.
    LightDel { id: u32 },
    /// A ParticleEmitter is in view or changed (caps `effects`).
    Emitter(Emitter),
    /// A Fire, Smoke or Sparkles is in view or changed (caps `effects`).
    Legacy(Legacy),
    /// A Beam is in view or changed (caps `effects`).
    Beam(Beam),
    /// A Trail is in view or changed (caps `effects`).
    Trail(Trail),
    /// An effect left the view (its part did, it was destroyed, or it's over the budget).
    EffectDel { id: u32 },
    /// The world poses of an effect's anchors that have no part of the stream
    /// (`Anchor::part` 0): the anchor moved. `a1` is unused by emitters.
    EffectPose { id: u32, a0: Pose, a1: Pose },
    /// A BillboardGui or SurfaceGui on a part in view (caps `guis`): sent
    /// whole when it appears or anything in it changes.
    Gui(Box<gui::Gui>),
    /// A GUI left the view (or its part did, or it was disabled).
    GuiDel { id: u32 },
    /// What a character wears (caps `char_look`): sent after its
    /// `Character` record, and again when it changes.
    CharLook(CharLook),
    /// A record this version doesn't know (kept so a frame can be passed on).
    Unknown { tag: u8, payload: Vec<u8> },
}

/// One pull's worth of records.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Frame {
    pub flags: u8,
    pub generation: u32,
    pub cursor: u64,
    pub records: Vec<Record>,
}

impl Frame {
    pub fn reset(&self) -> bool {
        self.flags & FLAG_RESET != 0
    }
    pub fn more(&self) -> bool {
        self.flags & FLAG_MORE != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The bytes end inside the header or a record.
    Truncated,
    /// Not a scene frame (or a mesh blob, for `mesh::decode`).
    BadMagic,
    /// A version this reader doesn't know.
    Version(u8),
    /// A known record whose payload is malformed (its tag).
    BadRecord(u8),
    /// More records or vertices than a reader accepts.
    TooLarge,
    /// A mesh blob whose counts or indices don't add up.
    BadMesh,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated => f.write_str("scene data ends early"),
            Error::BadMagic => f.write_str("not Rove scene data"),
            Error::Version(v) => write!(f, "scene data version {v} is not supported"),
            Error::BadRecord(t) => write!(f, "malformed scene record 0x{t:02x}"),
            Error::TooLarge => f.write_str("scene data is too large"),
            Error::BadMesh => f.write_str("malformed mesh data"),
        }
    }
}

impl std::error::Error for Error {}

// ---------------------------------------------------------------- writing

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_f32(out: &mut Vec<u8>, v: f32) {
    let v = if v.is_finite() { v } else { 0.0 };
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_vec3(out: &mut Vec<u8>, v: [f32; 3]) {
    for c in v {
        put_f32(out, c);
    }
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    let mut end = s.len().min(MAX_STRING);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8);
    out.extend_from_slice(&s.as_bytes()[..end]);
}
fn put_pose(out: &mut Vec<u8>, pose: &Pose) {
    put_vec3(out, pose.position);
    for c in quat::pack(pose.rotation) {
        out.extend_from_slice(&c.to_le_bytes());
    }
}
fn put_look(out: &mut Vec<u8>, look: &Look) {
    out.push(look.shape as u8);
    put_u16(out, look.flags);
    put_vec3(out, look.size);
    out.extend_from_slice(&look.color);
    out.push(look.transparency);
    out.push(look.reflectance);
    put_u16(out, look.material);
}

fn put_numbers(out: &mut Vec<u8>, keys: &[NumberKey]) {
    let keys = &keys[..keys.len().min(MAX_KEYS)];
    out.push(keys.len() as u8);
    for k in keys {
        put_f32(out, k.time);
        put_f32(out, k.value);
        put_f32(out, k.envelope);
    }
}
fn put_colors(out: &mut Vec<u8>, keys: &[ColorKey]) {
    let keys = &keys[..keys.len().min(MAX_KEYS)];
    out.push(keys.len() as u8);
    for k in keys {
        put_f32(out, k.time);
        out.extend_from_slice(&k.color);
    }
}
fn put_range(out: &mut Vec<u8>, r: [f32; 2]) {
    put_f32(out, r[0]);
    put_f32(out, r[1]);
}
fn put_anchor(out: &mut Vec<u8>, a: &Anchor) {
    put_u32(out, a.part);
    put_pose(out, &a.offset);
    put_vec3(out, a.size);
}

fn tag_of(record: &Record) -> u8 {
    match record {
        Record::PartNew { .. } => tag::PART_NEW,
        Record::PartPose { .. } => tag::PART_POSE,
        Record::PartLook { .. } => tag::PART_LOOK,
        Record::PartMesh { .. } => tag::PART_MESH,
        Record::PartDel { .. } => tag::PART_DEL,
        Record::Character { .. } => tag::CHARACTER,
        Record::CharacterDel { .. } => tag::CHARACTER_DEL,
        Record::Lighting(_) => tag::LIGHTING,
        Record::Sky(_) => tag::SKY,
        Record::Atmosphere(_) => tag::ATMOSPHERE,
        Record::Camera { .. } => tag::CAMERA,
        Record::Focus { .. } => tag::FOCUS,
        Record::Clock { .. } => tag::CLOCK,
        Record::CharState { .. } => tag::CHAR_STATE,
        Record::Terrain(_) => tag::TERRAIN,
        Record::TerrainBlock { .. } => tag::TERRAIN_BLOCK,
        Record::TerrainDel { .. } => tag::TERRAIN_DEL,
        Record::Light { .. } => tag::LIGHT,
        Record::LightDel { .. } => tag::LIGHT_DEL,
        Record::Emitter(_) => tag::EMITTER,
        Record::Legacy(_) => tag::LEGACY,
        Record::Beam(_) => tag::BEAM,
        Record::Trail(_) => tag::TRAIL,
        Record::EffectDel { .. } => tag::EFFECT_DEL,
        Record::EffectPose { .. } => tag::EFFECT_POSE,
        Record::Gui(_) => tag::GUI,
        Record::GuiDel { .. } => tag::GUI_DEL,
        Record::CharLook(_) => tag::CHAR_LOOK,
        Record::Unknown { tag, .. } => *tag,
    }
}

fn payload(record: &Record, out: &mut Vec<u8>) {
    match record {
        Record::PartNew { id, look, pose, group, name, instance } => {
            put_u32(out, *id);
            put_look(out, look);
            put_pose(out, pose);
            put_u32(out, *group);
            put_str(out, name);
            put_str(out, instance);
        }
        Record::PartPose { id, pose } => {
            put_u32(out, *id);
            put_pose(out, pose);
        }
        Record::PartLook { id, look } => {
            put_u32(out, *id);
            put_look(out, look);
        }
        Record::PartMesh { id, mesh } => {
            put_u32(out, *id);
            out.push(mesh.kind as u8);
            out.push(mesh.mesh_type);
            put_u64(out, mesh.mesh);
            put_u64(out, mesh.texture);
            put_vec3(out, mesh.scale);
            put_vec3(out, mesh.offset);
            put_vec3(out, mesh.vertex_color);
        }
        Record::PartDel { id } | Record::CharacterDel { id } | Record::LightDel { id } | Record::GuiDel { id } => put_u32(out, *id),
        Record::Light { id, light } => {
            put_u32(out, *id);
            out.push(light.kind as u8);
            out.push(light.flags);
            put_u32(out, light.part);
            put_pose(out, &light.pose);
            out.extend_from_slice(&light.color);
            put_f32(out, light.brightness);
            put_f32(out, light.range);
            put_f32(out, light.angle);
            out.push(light.face);
        }
        Record::Gui(g) => gui::put(out, g),
        Record::Character { id, local, root, head, health, max_health, team_color, name, display_name } => {
            put_u32(out, *id);
            out.push(u8::from(*local));
            put_u32(out, *root);
            put_u32(out, *head);
            put_f32(out, *health);
            put_f32(out, *max_health);
            out.extend_from_slice(team_color);
            put_str(out, name);
            put_str(out, display_name);
        }
        Record::Lighting(l) => {
            put_f32(out, l.clock_time);
            put_vec3(out, l.sun_direction);
            put_f32(out, l.brightness);
            put_vec3(out, l.ambient);
            put_vec3(out, l.outdoor_ambient);
            put_vec3(out, l.color_shift_top);
            put_f32(out, l.fog_start);
            put_f32(out, l.fog_end);
            put_vec3(out, l.fog_color);
            put_f32(out, l.exposure_compensation);
            put_f32(out, l.environment_diffuse_scale);
            put_f32(out, l.environment_specular_scale);
            out.push(u8::from(l.global_shadows));
            out.push(l.technology);
        }
        Record::Sky(s) => {
            out.push(u8::from(s.present));
            for face in s.faces {
                put_u64(out, face);
            }
            put_u64(out, s.sun_texture);
            put_u64(out, s.moon_texture);
            put_f32(out, s.sun_angular_size);
            put_f32(out, s.moon_angular_size);
            put_u16(out, s.star_count);
            out.push(u8::from(s.celestial_bodies_shown));
        }
        Record::Atmosphere(a) => {
            out.push(u8::from(a.present));
            put_f32(out, a.density);
            put_f32(out, a.offset);
            put_vec3(out, a.color);
            put_vec3(out, a.decay);
            put_f32(out, a.glare);
            put_f32(out, a.haze);
        }
        Record::Camera { pose, fov } => {
            put_pose(out, pose);
            put_f32(out, *fov);
        }
        Record::Focus { position, radius } => {
            put_vec3(out, *position);
            put_f32(out, *radius);
        }
        Record::Clock { server_us, frame } => {
            put_u64(out, *server_us);
            put_u32(out, *frame);
        }
        Record::CharState { id, flags, state, walk_speed, jump_power, jump_height, gravity, hip_height } => {
            put_u32(out, *id);
            put_u16(out, *flags);
            out.push(*state);
            put_f32(out, *walk_speed);
            put_f32(out, *jump_power);
            put_f32(out, *jump_height);
            put_f32(out, *gravity);
            put_f32(out, *hip_height);
        }
        Record::Terrain(t) => {
            out.extend_from_slice(&t.water_color);
            out.push(t.water_transparency);
            out.push(t.water_reflectance);
            put_f32(out, t.wave_size);
            put_f32(out, t.wave_speed);
            for c in &t.colors {
                out.extend_from_slice(c);
            }
        }
        Record::TerrainBlock { key, runs } => {
            for k in key {
                out.extend_from_slice(&k.to_le_bytes());
            }
            out.extend_from_slice(&runs[..runs.len().min(terrain::MAX_RUN_BYTES)]);
        }
        Record::TerrainDel { key } => {
            for k in key {
                out.extend_from_slice(&k.to_le_bytes());
            }
        }
        Record::Emitter(e) => {
            put_u32(out, e.id);
            put_anchor(out, &e.anchor);
            put_u16(out, e.flags);
            put_f32(out, e.rate);
            for r in [e.lifetime, e.speed, e.spread, e.rotation, e.rot_speed] {
                put_range(out, r);
            }
            put_vec3(out, e.acceleration);
            for v in [e.drag, e.light_emission, e.light_influence, e.brightness, e.time_scale, e.z_offset, e.shape_partial] {
                put_f32(out, v);
            }
            out.extend_from_slice(&[e.direction, e.shape, e.shape_in_out, e.orientation, e.sprite]);
            put_u64(out, e.texture);
            put_numbers(out, &e.size);
            put_numbers(out, &e.transparency);
            put_colors(out, &e.color);
        }
        Record::Legacy(l) => {
            put_u32(out, l.id);
            out.push(l.kind as u8);
            put_anchor(out, &l.anchor);
            out.push(u8::from(l.enabled));
            out.extend_from_slice(&l.color);
            out.extend_from_slice(&l.secondary);
            for v in [l.size, l.heat, l.opacity, l.time_scale] {
                put_f32(out, v);
            }
        }
        Record::Beam(b) => {
            put_u32(out, b.id);
            put_anchor(out, &b.a0);
            put_anchor(out, &b.a1);
            put_u16(out, b.flags);
            put_range(out, b.width);
            put_range(out, b.curve);
            put_u16(out, b.segments);
            for v in [b.light_emission, b.light_influence, b.brightness, b.texture_speed, b.texture_length, b.z_offset] {
                put_f32(out, v);
            }
            put_u64(out, b.texture);
            put_colors(out, &b.color);
            put_numbers(out, &b.transparency);
        }
        Record::Trail(t) => {
            put_u32(out, t.id);
            put_anchor(out, &t.a0);
            put_anchor(out, &t.a1);
            put_u16(out, t.flags);
            for v in [t.lifetime, t.min_length, t.max_length, t.light_emission, t.light_influence, t.brightness, t.texture_length] {
                put_f32(out, v);
            }
            put_u64(out, t.texture);
            put_colors(out, &t.color);
            put_numbers(out, &t.transparency);
            put_numbers(out, &t.width_scale);
        }
        Record::EffectDel { id } => put_u32(out, *id),
        Record::EffectPose { id, a0, a1 } => {
            put_u32(out, *id);
            put_pose(out, a0);
            put_pose(out, a1);
        }
        Record::CharLook(l) => {
            put_u32(out, l.id);
            for id in [l.shirt, l.pants, l.graphic, l.face] {
                put_u64(out, id);
            }
            for c in [l.shirt_color, l.pants_color, l.graphic_color, l.face_color] {
                out.extend_from_slice(&c);
            }
            out.push(l.face_transparency);
        }
        Record::Unknown { payload, .. } => out.extend_from_slice(&payload[..payload.len().min(u16::MAX as usize)]),
    }
}

/// A record's payload bytes (what `Writer::push` writes after the tag and length):
/// a cheap way for a writer to tell whether a record changed.
pub fn payload_bytes(record: &Record, out: &mut Vec<u8>) {
    out.clear();
    payload(record, out);
}

/// The bytes one record takes in a frame (tag, length and payload).
pub fn record_len(record: &Record) -> usize {
    let mut scratch = Vec::with_capacity(64);
    payload(record, &mut scratch);
    3 + scratch.len()
}

/// Builds one frame within a byte budget.
pub struct Writer {
    buf: Vec<u8>,
    count: u32,
    limit: usize,
    scratch: Vec<u8>,
}

impl Writer {
    /// A frame of at most `limit` bytes (never less than the header).
    pub fn new(flags: u8, generation: u32, cursor: u64, limit: usize) -> Self {
        let mut buf = Vec::with_capacity(limit.clamp(HEADER_BYTES, 64 * 1024));
        buf.extend_from_slice(&MAGIC);
        buf.push(VERSION);
        buf.push(flags);
        put_u16(&mut buf, 0);
        put_u32(&mut buf, generation);
        put_u64(&mut buf, cursor);
        put_u32(&mut buf, 0);
        Writer { buf, count: 0, limit: limit.max(HEADER_BYTES), scratch: Vec::with_capacity(128) }
    }

    /// Appends `record`, or returns false (and writes nothing) when it would
    /// take the frame over its budget.
    pub fn push(&mut self, record: &Record) -> bool {
        self.scratch.clear();
        payload(record, &mut self.scratch);
        let len = self.scratch.len().min(u16::MAX as usize);
        if self.buf.len() + 3 + len > self.limit || self.count >= MAX_RECORDS {
            return false;
        }
        self.buf.push(tag_of(record));
        put_u16(&mut self.buf, len as u16);
        self.buf.extend_from_slice(&self.scratch[..len]);
        self.count += 1;
        true
    }

    pub fn count(&self) -> u32 {
        self.count
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
    /// Bytes still free in the budget.
    pub fn room(&self) -> usize {
        self.limit.saturating_sub(self.buf.len())
    }
    pub fn set_flags(&mut self, flags: u8) {
        self.buf[5] = flags;
    }
    pub fn set_cursor(&mut self, cursor: u64) {
        self.buf[12..20].copy_from_slice(&cursor.to_le_bytes());
    }

    pub fn finish(mut self) -> Vec<u8> {
        let count = self.count.to_le_bytes();
        self.buf[20..24].copy_from_slice(&count);
        self.buf
    }
}

/// The bytes of `frame` (no budget).
pub fn encode(frame: &Frame) -> Vec<u8> {
    let mut w = Writer::new(frame.flags, frame.generation, frame.cursor, usize::MAX);
    for record in &frame.records {
        w.push(record);
    }
    w.finish()
}

// ---------------------------------------------------------------- reading

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, at: 0 }
    }
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.bytes.len()).ok_or(Error::Truncated)?;
        let s = &self.bytes[self.at..end];
        self.at = end;
        Ok(s)
    }
    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub(crate) fn i16(&mut self) -> Result<i16, Error> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub(crate) fn f32(&mut self) -> Result<f32, Error> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().unwrap());
        Ok(if v.is_finite() { v } else { 0.0 })
    }
    pub(crate) fn vec3(&mut self) -> Result<[f32; 3], Error> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    pub(crate) fn rgb(&mut self) -> Result<[u8; 3], Error> {
        let s = self.take(3)?;
        Ok([s[0], s[1], s[2]])
    }
    pub(crate) fn str(&mut self) -> Result<String, Error> {
        let n = self.u8()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn pose(&mut self) -> Result<Pose, Error> {
        let position = self.vec3()?;
        let packed = [self.i16()?, self.i16()?, self.i16()?, self.i16()?];
        Ok(Pose { position, rotation: quat::unpack(packed) })
    }
    fn look(&mut self, tag: u8) -> Result<Look, Error> {
        let shape = Shape::from_u8(self.u8()?).ok_or(Error::BadRecord(tag))?;
        Ok(Look {
            shape,
            flags: self.u16()?,
            size: self.vec3()?,
            color: self.rgb()?,
            transparency: self.u8()?,
            reflectance: self.u8()?,
            material: self.u16()?,
        })
    }
    fn range(&mut self) -> Result<[f32; 2], Error> {
        Ok([self.f32()?, self.f32()?])
    }
    fn numbers(&mut self) -> Result<Vec<NumberKey>, Error> {
        let n = self.u8()? as usize;
        if n > MAX_KEYS {
            return Err(Error::TooLarge);
        }
        (0..n).map(|_| Ok(NumberKey { time: self.f32()?, value: self.f32()?, envelope: self.f32()? })).collect()
    }
    fn colors(&mut self) -> Result<Vec<ColorKey>, Error> {
        let n = self.u8()? as usize;
        if n > MAX_KEYS {
            return Err(Error::TooLarge);
        }
        (0..n).map(|_| Ok(ColorKey { time: self.f32()?, color: self.rgb()? })).collect()
    }
    fn anchor(&mut self) -> Result<Anchor, Error> {
        Ok(Anchor { part: self.u32()?, offset: self.pose()?, size: self.vec3()? })
    }
    pub(crate) fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
}

fn record(tag: u8, payload: &[u8]) -> Result<Record, Error> {
    let mut r = Reader::new(payload);
    let bad = |_: Error| Error::BadRecord(tag);
    let record = (|| -> Result<Record, Error> {
        Ok(match tag {
            tag::PART_NEW => Record::PartNew {
                id: r.u32()?,
                look: r.look(tag)?,
                pose: r.pose()?,
                group: r.u32()?,
                name: r.str()?,
                instance: r.str()?,
            },
            tag::PART_POSE => Record::PartPose { id: r.u32()?, pose: r.pose()? },
            tag::PART_LOOK => Record::PartLook { id: r.u32()?, look: r.look(tag)? },
            tag::PART_MESH => Record::PartMesh {
                id: r.u32()?,
                mesh: MeshRef {
                    kind: MeshKind::from_u8(r.u8()?).ok_or(Error::BadRecord(tag))?,
                    mesh_type: r.u8()?,
                    mesh: r.u64()?,
                    texture: r.u64()?,
                    scale: r.vec3()?,
                    offset: r.vec3()?,
                    vertex_color: r.vec3()?,
                },
            },
            tag::PART_DEL => Record::PartDel { id: r.u32()? },
            tag::CHARACTER => Record::Character {
                id: r.u32()?,
                local: r.u8()? != 0,
                root: r.u32()?,
                head: r.u32()?,
                health: r.f32()?,
                max_health: r.f32()?,
                team_color: r.rgb()?,
                name: r.str()?,
                display_name: r.str()?,
            },
            tag::CHARACTER_DEL => Record::CharacterDel { id: r.u32()? },
            tag::LIGHTING => Record::Lighting(Lighting {
                clock_time: r.f32()?,
                sun_direction: r.vec3()?,
                brightness: r.f32()?,
                ambient: r.vec3()?,
                outdoor_ambient: r.vec3()?,
                color_shift_top: r.vec3()?,
                fog_start: r.f32()?,
                fog_end: r.f32()?,
                fog_color: r.vec3()?,
                exposure_compensation: r.f32()?,
                environment_diffuse_scale: r.f32()?,
                environment_specular_scale: r.f32()?,
                global_shadows: r.u8()? != 0,
                technology: r.u8()?,
            }),
            tag::SKY => Record::Sky(Sky {
                present: r.u8()? != 0,
                faces: [r.u64()?, r.u64()?, r.u64()?, r.u64()?, r.u64()?, r.u64()?],
                sun_texture: r.u64()?,
                moon_texture: r.u64()?,
                sun_angular_size: r.f32()?,
                moon_angular_size: r.f32()?,
                star_count: r.u16()?,
                celestial_bodies_shown: r.u8()? != 0,
            }),
            tag::ATMOSPHERE => Record::Atmosphere(Atmosphere {
                present: r.u8()? != 0,
                density: r.f32()?,
                offset: r.f32()?,
                color: r.vec3()?,
                decay: r.vec3()?,
                glare: r.f32()?,
                haze: r.f32()?,
            }),
            tag::CAMERA => Record::Camera { pose: r.pose()?, fov: r.f32()? },
            tag::FOCUS => Record::Focus { position: r.vec3()?, radius: r.f32()? },
            tag::CLOCK => Record::Clock { server_us: r.u64()?, frame: r.u32()? },
            tag::CHAR_STATE => Record::CharState {
                id: r.u32()?,
                flags: r.u16()?,
                state: r.u8()?,
                walk_speed: r.f32()?,
                jump_power: r.f32()?,
                jump_height: r.f32()?,
                gravity: r.f32()?,
                hip_height: r.f32()?,
            },
            tag::TERRAIN => {
                let water_color = r.rgb()?;
                let water_transparency = r.u8()?;
                let water_reflectance = r.u8()?;
                let wave_size = r.f32()?;
                let wave_speed = r.f32()?;
                let mut colors = [[0u8; 3]; terrain::MATERIAL_COUNT];
                for c in colors.iter_mut() {
                    *c = r.rgb()?;
                }
                Record::Terrain(terrain::TerrainLook { water_color, water_transparency, water_reflectance, wave_size, wave_speed, colors })
            }
            tag::TERRAIN_BLOCK => {
                let key = [r.u32()? as i32, r.u32()? as i32, r.u32()? as i32];
                let rest = payload.len() - 12;
                if rest > terrain::MAX_RUN_BYTES {
                    return Err(Error::BadRecord(tag));
                }
                Record::TerrainBlock { key, runs: r.take(rest)?.to_vec() }
            }
            tag::TERRAIN_DEL => Record::TerrainDel { key: [r.u32()? as i32, r.u32()? as i32, r.u32()? as i32] },
            tag::LIGHT => Record::Light {
                id: r.u32()?,
                light: Light {
                    kind: LightKind::from_u8(r.u8()?).ok_or(Error::BadRecord(tag))?,
                    flags: r.u8()?,
                    part: r.u32()?,
                    pose: r.pose()?,
                    color: r.rgb()?,
                    brightness: r.f32()?,
                    range: r.f32()?,
                    angle: r.f32()?,
                    face: r.u8()?,
                },
            },
            tag::LIGHT_DEL => Record::LightDel { id: r.u32()? },
            tag::EMITTER => Record::Emitter(Emitter {
                id: r.u32()?,
                anchor: r.anchor()?,
                flags: r.u16()?,
                rate: r.f32()?,
                lifetime: r.range()?,
                speed: r.range()?,
                spread: r.range()?,
                rotation: r.range()?,
                rot_speed: r.range()?,
                acceleration: r.vec3()?,
                drag: r.f32()?,
                light_emission: r.f32()?,
                light_influence: r.f32()?,
                brightness: r.f32()?,
                time_scale: r.f32()?,
                z_offset: r.f32()?,
                shape_partial: r.f32()?,
                direction: r.u8()?,
                shape: r.u8()?,
                shape_in_out: r.u8()?,
                orientation: r.u8()?,
                sprite: r.u8()?,
                texture: r.u64()?,
                size: r.numbers()?,
                transparency: r.numbers()?,
                color: r.colors()?,
            }),
            tag::LEGACY => Record::Legacy(Legacy {
                id: r.u32()?,
                kind: LegacyKind::from_u8(r.u8()?).ok_or(Error::BadRecord(tag))?,
                anchor: r.anchor()?,
                enabled: r.u8()? != 0,
                color: r.rgb()?,
                secondary: r.rgb()?,
                size: r.f32()?,
                heat: r.f32()?,
                opacity: r.f32()?,
                time_scale: r.f32()?,
            }),
            tag::BEAM => Record::Beam(Beam {
                id: r.u32()?,
                a0: r.anchor()?,
                a1: r.anchor()?,
                flags: r.u16()?,
                width: r.range()?,
                curve: r.range()?,
                segments: r.u16()?,
                light_emission: r.f32()?,
                light_influence: r.f32()?,
                brightness: r.f32()?,
                texture_speed: r.f32()?,
                texture_length: r.f32()?,
                z_offset: r.f32()?,
                texture: r.u64()?,
                color: r.colors()?,
                transparency: r.numbers()?,
            }),
            tag::TRAIL => Record::Trail(Trail {
                id: r.u32()?,
                a0: r.anchor()?,
                a1: r.anchor()?,
                flags: r.u16()?,
                lifetime: r.f32()?,
                min_length: r.f32()?,
                max_length: r.f32()?,
                light_emission: r.f32()?,
                light_influence: r.f32()?,
                brightness: r.f32()?,
                texture_length: r.f32()?,
                texture: r.u64()?,
                color: r.colors()?,
                transparency: r.numbers()?,
                width_scale: r.numbers()?,
            }),
            tag::EFFECT_DEL => Record::EffectDel { id: r.u32()? },
            tag::EFFECT_POSE => Record::EffectPose { id: r.u32()?, a0: r.pose()?, a1: r.pose()? },
            tag::GUI => Record::Gui(Box::new(gui::read(&mut r)?)),
            tag::GUI_DEL => Record::GuiDel { id: r.u32()? },
            tag::CHAR_LOOK => Record::CharLook(CharLook {
                id: r.u32()?,
                shirt: r.u64()?,
                pants: r.u64()?,
                graphic: r.u64()?,
                face: r.u64()?,
                shirt_color: r.rgb()?,
                pants_color: r.rgb()?,
                graphic_color: r.rgb()?,
                face_color: r.rgb()?,
                face_transparency: r.u8()?,
            }),
            other => return Ok(Record::Unknown { tag: other, payload: payload.to_vec() }),
        })
    })()
    .map_err(bad)?;
    // A known record carries exactly its payload: anything after it means a
    // writer and reader disagree on the layout.
    if !matches!(record, Record::Unknown { .. }) && !r.done() {
        return Err(Error::BadRecord(tag));
    }
    Ok(record)
}

/// Reads one frame.
pub fn decode(bytes: &[u8]) -> Result<Frame, Error> {
    let mut r = Reader::new(bytes);
    if r.take(4).map_err(|_| Error::BadMagic)? != MAGIC {
        return Err(Error::BadMagic);
    }
    let version = r.u8()?;
    if version != VERSION {
        return Err(Error::Version(version));
    }
    let flags = r.u8()?;
    let _reserved = r.u16()?;
    let generation = r.u32()?;
    let cursor = r.u64()?;
    let count = r.u32()?;
    if count > MAX_RECORDS {
        return Err(Error::TooLarge);
    }
    let mut records = Vec::with_capacity((count as usize).min(bytes.len() / 7 + 1));
    for _ in 0..count {
        let tag = r.u8()?;
        let len = r.u16()? as usize;
        records.push(record(tag, r.take(len)?)?);
    }
    if !r.done() {
        return Err(Error::Truncated);
    }
    Ok(Frame { flags, generation, cursor, records })
}

// ---------------------------------------------------------------- rotations

pub mod quat {
    //! Rotations on the wire: a unit quaternion (x, y, z, w), each component an
    //! i16 scaled by 32767. About 3e-5 per component, far below a pixel at any
    //! distance the view draws.

    /// The quaternion of a row-major 3x3 rotation matrix (Roblox's CFrame
    /// components R00 R01 R02 R10 R11 R12 R20 R21 R22). A matrix that isn't a
    /// rotation (zero, scaled, NaN) still gives a unit quaternion.
    pub fn from_matrix(m: [f32; 9]) -> [f32; 4] {
        let [m00, m01, m02, m10, m11, m12, m20, m21, m22] = m.map(|v| if v.is_finite() { v as f64 } else { 0.0 });
        // No rotation to read (a zero or broken matrix): the identity.
        if [m00, m11, m22, m01, m02, m10, m12, m20, m21].iter().all(|v| v.abs() < 1e-9) {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let trace = m00 + m11 + m22;
        let q = if trace > 0.0 {
            let s = (trace + 1.0).sqrt() * 2.0;
            [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s]
        } else if m00 > m11 && m00 > m22 {
            let s = (1.0 + m00 - m11 - m22).max(0.0).sqrt() * 2.0;
            [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
        } else if m11 > m22 {
            let s = (1.0 + m11 - m00 - m22).max(0.0).sqrt() * 2.0;
            [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
        } else {
            let s = (1.0 + m22 - m00 - m11).max(0.0).sqrt() * 2.0;
            [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
        };
        normalize(q.map(|v| v as f32))
    }

    /// The row-major 3x3 matrix of a quaternion.
    pub fn to_matrix(q: [f32; 4]) -> [f32; 9] {
        let [x, y, z, w] = normalize(q);
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ]
    }

    /// A unit quaternion; the identity for anything that can't be normalized.
    pub fn normalize(q: [f32; 4]) -> [f32; 4] {
        // The length in f64: squares of large finite components (a scaled
        // matrix's, up to f32::MAX) overflow f32 and would leave all zeros.
        let q = q.map(|v| if v.is_finite() { v as f64 } else { 0.0 });
        let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !(1e-6..=f64::MAX).contains(&len) {
            return [0.0, 0.0, 0.0, 1.0];
        }
        // One sign for each rotation (w >= 0), so equal poses pack equally.
        let sign = if q[3] < 0.0 { -1.0 } else { 1.0 };
        q.map(|v| (v * sign / len) as f32)
    }

    pub fn pack(q: [f32; 4]) -> [i16; 4] {
        normalize(q).map(|v| (v * 32767.0).round().clamp(-32767.0, 32767.0) as i16)
    }

    pub fn unpack(p: [i16; 4]) -> [f32; 4] {
        normalize(p.map(|v| v as f32 / 32767.0))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn near(a: [f32; 9], b: [f32; 9]) -> bool {
            a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3)
        }

        #[test]
        fn rotations_survive_matrix_quaternion_and_packing() {
            let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
            assert_eq!(from_matrix(identity), [0.0, 0.0, 0.0, 1.0]);
            // 90 degrees about Y, 180 about X, and an arbitrary one.
            let (s, c) = (0.6f32.sin(), 0.6f32.cos());
            let (s2, c2) = (1.1f32.sin(), 1.1f32.cos());
            let about_z_then_x = {
                let rz = [c, -s, 0.0, s, c, 0.0, 0.0, 0.0, 1.0];
                let rx = [1.0, 0.0, 0.0, 0.0, c2, -s2, 0.0, s2, c2];
                let mut m = [0.0f32; 9];
                for i in 0..3 {
                    for j in 0..3 {
                        m[i * 3 + j] = (0..3).map(|k| rx[i * 3 + k] * rz[k * 3 + j]).sum();
                    }
                }
                m
            };
            for m in [[0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, -1.0], about_z_then_x] {
                let q = from_matrix(m);
                assert!(near(to_matrix(q), m), "{m:?}");
                assert!(near(to_matrix(unpack(pack(q))), m), "{m:?} packed");
            }
        }

        #[test]
        fn broken_input_still_gives_a_unit_quaternion() {
            assert_eq!(from_matrix([0.0; 9]), [0.0, 0.0, 0.0, 1.0]);
            assert_eq!(from_matrix([f32::NAN; 9]), [0.0, 0.0, 0.0, 1.0]);
            assert_eq!(normalize([f32::NAN, 0.0, 0.0, 0.0]), [0.0, 0.0, 0.0, 1.0]);
            assert_eq!(pack([0.0, 0.0, 0.0, -2.0]), [0, 0, 0, 32767]);
        }
    }
}

// ---------------------------------------------------------------- meshes

/// Mesh blobs (`RSM1`): one decoded mesh asset as the renderer uploads it.
///
/// ```text
/// "RSM1" version:u8 flags:u8 reserved:u16 vertices:u32 indices:u32
/// bounds_min:f32x3 bounds_max:f32x3 positions:f32x3[vertices]
/// normals:i8x3[vertices] (flag 1)  uvs:f32x2[vertices] (flag 2)  indices:u16|u32[indices] (flag 4 = u32)
/// ```
///
/// Positions are in the mesh's own units (studs for Roblox meshes); the
/// bounds let the renderer scale a MeshPart's mesh to its Size.
pub mod mesh {
    use super::{Error, Reader};

    pub const MAGIC: [u8; 4] = *b"RSM1";
    pub const VERSION: u8 = 1;
    pub const MAX_VERTICES: u32 = 200_000;
    pub const MAX_INDICES: u32 = 1_200_000;
    pub const FLAG_NORMALS: u8 = 1;
    pub const FLAG_UVS: u8 = 2;
    pub const FLAG_U32: u8 = 4;

    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Mesh {
        pub positions: Vec<[f32; 3]>,
        /// Empty, or one per position (unit vectors; 1/127 precision on the wire).
        pub normals: Vec<[f32; 3]>,
        /// Empty, or one per position.
        pub uvs: Vec<[f32; 2]>,
        /// Triangles: three per face, each < positions.len().
        pub indices: Vec<u32>,
    }

    impl Mesh {
        /// The smallest box holding every position (zero for an empty mesh).
        pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
            let mut it = self.positions.iter();
            let Some(first) = it.next() else { return ([0.0; 3], [0.0; 3]) };
            let (mut lo, mut hi) = (*first, *first);
            for p in it {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            (lo, hi)
        }

        pub fn triangles(&self) -> usize {
            self.indices.len() / 3
        }

        fn check(&self) -> Result<(), Error> {
            let n = self.positions.len();
            if n > MAX_VERTICES as usize || self.indices.len() > MAX_INDICES as usize {
                return Err(Error::TooLarge);
            }
            let ok = self.indices.len() % 3 == 0
                && (self.normals.is_empty() || self.normals.len() == n)
                && (self.uvs.is_empty() || self.uvs.len() == n)
                && self.indices.iter().all(|i| (*i as usize) < n)
                && self.positions.iter().flatten().all(|v| v.is_finite());
            if ok { Ok(()) } else { Err(Error::BadMesh) }
        }
    }

    pub fn encode(mesh: &Mesh) -> Result<Vec<u8>, Error> {
        mesh.check()?;
        let n = mesh.positions.len();
        let wide = n > u16::MAX as usize + 1;
        let mut flags = 0;
        if !mesh.normals.is_empty() {
            flags |= FLAG_NORMALS;
        }
        if !mesh.uvs.is_empty() {
            flags |= FLAG_UVS;
        }
        if wide {
            flags |= FLAG_U32;
        }
        let mut out = Vec::with_capacity(36 + n * 23 + mesh.indices.len() * if wide { 4 } else { 2 });
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(flags);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(n as u32).to_le_bytes());
        out.extend_from_slice(&(mesh.indices.len() as u32).to_le_bytes());
        let (lo, hi) = mesh.bounds();
        for v in lo.iter().chain(hi.iter()) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for p in &mesh.positions {
            for v in p {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for nrm in &mesh.normals {
            for v in nrm {
                let v = if v.is_finite() { *v } else { 0.0 };
                out.push(((v.clamp(-1.0, 1.0) * 127.0).round() as i8) as u8);
            }
        }
        for uv in &mesh.uvs {
            for v in uv {
                let v = if v.is_finite() { *v } else { 0.0 };
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for i in &mesh.indices {
            if wide {
                out.extend_from_slice(&i.to_le_bytes());
            } else {
                out.extend_from_slice(&(*i as u16).to_le_bytes());
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Mesh, Error> {
        let mut r = Reader::new(bytes);
        if r.take(4).map_err(|_| Error::BadMagic)? != MAGIC {
            return Err(Error::BadMagic);
        }
        let version = r.u8()?;
        if version != VERSION {
            return Err(Error::Version(version));
        }
        let flags = r.u8()?;
        let _reserved = r.u16()?;
        let n = r.u32()?;
        let m = r.u32()?;
        if n > MAX_VERTICES || m > MAX_INDICES {
            return Err(Error::TooLarge);
        }
        let (n, m) = (n as usize, m as usize);
        let _bounds = (r.vec3()?, r.vec3()?);
        let mut mesh = Mesh::default();
        mesh.positions.reserve(n.min(bytes.len() / 12));
        for _ in 0..n {
            mesh.positions.push(r.vec3()?);
        }
        if flags & FLAG_NORMALS != 0 {
            for _ in 0..n {
                let s = r.take(3)?;
                mesh.normals.push([s[0] as i8 as f32 / 127.0, s[1] as i8 as f32 / 127.0, s[2] as i8 as f32 / 127.0]);
            }
        }
        if flags & FLAG_UVS != 0 {
            for _ in 0..n {
                mesh.uvs.push([r.f32()?, r.f32()?]);
            }
        }
        mesh.indices.reserve(m.min(bytes.len() / 2));
        for _ in 0..m {
            mesh.indices.push(if flags & FLAG_U32 != 0 { r.u32()? } else { r.u16()? as u32 });
        }
        if !r.done() {
            return Err(Error::Truncated);
        }
        mesh.check()?;
        Ok(mesh)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn quad() -> Mesh {
            Mesh {
                positions: vec![[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [1.0, 0.5, 1.0], [-1.0, 0.0, 1.0]],
                normals: vec![[0.0, 1.0, 0.0]; 4],
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                indices: vec![0, 1, 2, 0, 2, 3],
            }
        }

        #[test]
        fn meshes_round_trip_with_and_without_optional_streams() {
            let mesh = quad();
            assert_eq!(mesh.bounds(), ([-1.0, 0.0, -1.0], [1.0, 0.5, 1.0]));
            assert_eq!(decode(&encode(&mesh).unwrap()).unwrap(), mesh);
            let bare = Mesh { normals: vec![], uvs: vec![], ..quad() };
            assert_eq!(decode(&encode(&bare).unwrap()).unwrap(), bare);
        }

        #[test]
        fn big_meshes_switch_to_32_bit_indices() {
            let n = 70_000u32;
            let mesh = Mesh {
                positions: (0..n).map(|i| [i as f32, 0.0, 0.0]).collect(),
                indices: vec![0, 1, n - 1],
                ..Mesh::default()
            };
            let bytes = encode(&mesh).unwrap();
            assert_eq!(bytes[5] & FLAG_U32, FLAG_U32);
            assert_eq!(decode(&bytes).unwrap().indices, vec![0, 1, n - 1]);
        }

        #[test]
        fn broken_meshes_are_refused() {
            let mut bad = quad();
            bad.indices.push(9);
            assert_eq!(encode(&bad), Err(Error::BadMesh));
            let mut bytes = encode(&quad()).unwrap();
            bytes.pop();
            assert_eq!(decode(&bytes), Err(Error::Truncated));
            let mut out_of_range = encode(&Mesh { normals: vec![], uvs: vec![], ..quad() }).unwrap();
            let last = out_of_range.len() - 2;
            out_of_range[last] = 200;
            assert_eq!(decode(&out_of_range), Err(Error::BadMesh));
            assert_eq!(decode(b"RSC1"), Err(Error::BadMagic));
        }
    }
}

// ---------------------------------------------------------------- in-world GUIs

/// In-world GUIs (`Record::Gui`, caps `guis`): a BillboardGui or SurfaceGui
/// on a part in view and its GuiObjects, flattened.
///
/// ```text
/// gui     = id:u32 kind:u8 flags:u8 part:u32 offset:f32x3 size:udim2
///           studs_offset:f32x3 studs_offset_world:f32x3 extents_offset:f32x3
///           extents_offset_world:f32x3 size_offset:f32x2 max_distance:f32
///           light_influence:f32 brightness:f32 face:u8 canvas_size:f32x2
///           pixels_per_stud:f32 sizing_mode:u8 z_offset:f32
///           count:u8 element[count]
/// udim2   = x_scale:f32 x_offset:f32 y_scale:f32 y_offset:f32
/// element = parent:u8 kind:u8 flags:u16 z_index:i16 position:udim2 size:udim2
///           anchor:f32x2 background:u8x4 border:u8x4 border_size:u8
///           corner:f32x2 text_color:u8x4 stroke:u8x4 stroke_size:u8
///           text_size:u8 max_text_size:u8 align:u8 layout:u8 layout_align:u8
///           layout_padding:f32x2 layout_index:u8 image:u64 image_color:u8x4
///           text:str
/// ```
///
/// Colours are sRGB bytes with the alpha byte the object's opacity
/// ((1 - Transparency) * 255). Elements come parents first, each sibling
/// group in Roblox's draw order (ZIndex, then tree order), so drawing them
/// in order draws them as Roblox does with `ZIndexBehavior.Sibling`; a GUI
/// with [`flags::GLOBAL_Z`] sorts them by `z_index` first.
pub mod gui {
    use super::{put_f32, put_str, put_u16, put_u32, put_u64, put_vec3, Error, Reader};

    /// `GuiElement::layout`: how a UIListLayout child places its siblings.
    pub mod layout {
        pub const NONE: u8 = 0;
        /// Top to bottom (`FillDirection.Vertical`).
        pub const VERTICAL: u8 = 1;
        /// Left to right (`FillDirection.Horizontal`).
        pub const HORIZONTAL: u8 = 2;
    }

    /// `GuiElement::layout_index` of an element its parent doesn't lay out.
    pub const UNLISTED: u8 = 255;

    /// Elements one GUI carries at most (the rest are not sent): the record
    /// stays far below a record's 64 KiB.
    pub const MAX_ELEMENTS: usize = 64;
    /// `GuiElement::parent` of a top-level element (its parent is the GUI).
    pub const ROOT: u8 = 255;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
    #[repr(u8)]
    pub enum GuiKind {
        /// A `BillboardGui`: faces the camera over its part.
        #[default]
        Billboard = 0,
        /// A `SurfaceGui`: lies on one face of its part.
        Surface = 1,
    }

    /// `Gui::flags` bits.
    pub mod flags {
        /// `AlwaysOnTop`: drawn over the world.
        pub const ALWAYS_ON_TOP: u8 = 1;
        /// `ClipsDescendants`: nothing is drawn outside the GUI's canvas.
        pub const CLIPS: u8 = 2;
        /// `ZIndexBehavior.Global`.
        pub const GLOBAL_Z: u8 = 4;
    }

    /// What an element draws.
    pub mod kind {
        /// A Frame (and ScrollingFrame, CanvasGroup, ViewportFrame): its box.
        pub const FRAME: u8 = 0;
        /// A TextLabel, TextButton or TextBox: its box and its text.
        pub const TEXT: u8 = 1;
        /// An ImageLabel or ImageButton: its box and its image.
        pub const IMAGE: u8 = 2;
    }

    /// `GuiElement::flags` bits.
    pub mod element_flags {
        pub const TEXT_SCALED: u16 = 1 << 0;
        pub const TEXT_WRAPPED: u16 = 1 << 1;
        /// `ClipsDescendants`.
        pub const CLIPS: u16 = 1 << 2;
        /// The font is bold (`FontFace.Weight` 600 or more, or a bold `Font`).
        pub const BOLD: u16 = 1 << 3;
        pub const ITALIC: u16 = 1 << 4;
        /// A UICorner child: `corner` is its CornerRadius.
        pub const CORNER: u16 = 1 << 5;
        /// A UIStroke child with ApplyStrokeMode Border: `stroke` outlines the box.
        pub const STROKE_BORDER: u16 = 1 << 6;
        /// A monospaced font (Code, RobotoMono, ...).
        pub const MONO: u16 = 1 << 7;
    }

    /// A Roblox UDim2: per axis a scale (of the parent's size) and an offset (pixels).
    #[derive(Clone, Copy, Debug, PartialEq, Default)]
    pub struct UDim2 {
        pub scale: [f32; 2],
        pub offset: [f32; 2],
    }

    impl UDim2 {
        pub const fn new(xs: f32, xo: f32, ys: f32, yo: f32) -> Self {
            UDim2 { scale: [xs, ys], offset: [xo, yo] }
        }
        /// Pixels along both axes inside a parent `parent` pixels big.
        pub fn resolve(&self, parent: [f32; 2]) -> [f32; 2] {
            [self.scale[0] * parent[0] + self.offset[0], self.scale[1] * parent[1] + self.offset[1]]
        }
    }

    /// One GuiObject.
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct GuiElement {
        /// The element it is inside (an earlier index), or [`ROOT`].
        pub parent: u8,
        /// [`kind`].
        pub kind: u8,
        /// [`element_flags`].
        pub flags: u16,
        pub z_index: i16,
        pub position: UDim2,
        pub size: UDim2,
        pub anchor: [f32; 2],
        /// `BackgroundColor3`, alpha = 1 - BackgroundTransparency.
        pub background: [u8; 4],
        /// `BorderColor3` (or a Border UIStroke's colour), alpha = the box's opacity.
        pub border: [u8; 4],
        /// `BorderSizePixel` (or the Border UIStroke's Thickness).
        pub border_size: u8,
        /// UICorner `CornerRadius` (scale of the box's shorter side, pixels).
        pub corner: [f32; 2],
        /// `TextColor3`, alpha = 1 - TextTransparency.
        pub text_color: [u8; 4],
        /// The text's outline: `TextStrokeColor3` / a Contextual UIStroke; alpha 0 = none.
        pub stroke: [u8; 4],
        /// The outline's thickness, pixels.
        pub stroke_size: u8,
        pub text_size: u8,
        /// UITextSizeConstraint `MaxTextSize` (0 = none).
        pub max_text_size: u8,
        /// `TextXAlignment` (Left 0, Right 1, Center 2) | `TextYAlignment` (Top 0, Center 1, Bottom 2) << 4.
        pub align: u8,
        /// A UIListLayout child: [`layout`] direction of this element's children.
        pub layout: u8,
        /// The list's alignment: horizontal (Left 0, Center 1, Right 2) | vertical (Top 0, Center 1, Bottom 2) << 4.
        pub layout_align: u8,
        /// The list's `Padding` between children (scale of the parent's size along the list, pixels).
        pub layout_padding: [f32; 2],
        /// Its place in its parent's list (by LayoutOrder or Name), or [`UNLISTED`].
        pub layout_index: u8,
        /// The image's asset id (0 = none): `ImageLabel.Image`.
        pub image: u64,
        /// `ImageColor3`, alpha = 1 - ImageTransparency.
        pub image_color: [u8; 4],
        /// The text as shown (RichText tags taken out), at most 255 bytes.
        pub text: String,
    }

    /// A BillboardGui or SurfaceGui.
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Gui {
        pub id: u32,
        pub kind: GuiKind,
        /// [`flags`].
        pub flags: u8,
        /// The part it is drawn on (stream id): its Adornee, else its parent.
        pub part: u32,
        /// Where on the part, in the part's frame (an Attachment adornee's position).
        pub offset: [f32; 3],
        /// BillboardGui `Size`: scale in studs, offset in pixels.
        pub size: UDim2,
        pub studs_offset: [f32; 3],
        pub studs_offset_world: [f32; 3],
        pub extents_offset: [f32; 3],
        pub extents_offset_world: [f32; 3],
        pub size_offset: [f32; 2],
        /// Studs from the camera beyond which it isn't drawn (0 = no limit).
        pub max_distance: f32,
        pub light_influence: f32,
        pub brightness: f32,
        /// SurfaceGui `Face` (`Enum.NormalId`: Right 0, Top 1, Back 2, Left 3, Bottom 4, Front 5).
        pub face: u8,
        pub canvas_size: [f32; 2],
        pub pixels_per_stud: f32,
        /// `SurfaceGuiSizingMode`: FixedSize 0, PixelsPerStud 1.
        pub sizing_mode: u8,
        pub z_offset: f32,
        pub elements: Vec<GuiElement>,
    }

    fn put_udim2(out: &mut Vec<u8>, u: &UDim2) {
        put_f32(out, u.scale[0]);
        put_f32(out, u.offset[0]);
        put_f32(out, u.scale[1]);
        put_f32(out, u.offset[1]);
    }

    fn put_vec2(out: &mut Vec<u8>, v: [f32; 2]) {
        put_f32(out, v[0]);
        put_f32(out, v[1]);
    }

    pub(crate) fn put(out: &mut Vec<u8>, g: &Gui) {
        put_u32(out, g.id);
        out.push(g.kind as u8);
        out.push(g.flags);
        put_u32(out, g.part);
        put_vec3(out, g.offset);
        put_udim2(out, &g.size);
        put_vec3(out, g.studs_offset);
        put_vec3(out, g.studs_offset_world);
        put_vec3(out, g.extents_offset);
        put_vec3(out, g.extents_offset_world);
        put_vec2(out, g.size_offset);
        put_f32(out, g.max_distance);
        put_f32(out, g.light_influence);
        put_f32(out, g.brightness);
        out.push(g.face);
        put_vec2(out, g.canvas_size);
        put_f32(out, g.pixels_per_stud);
        out.push(g.sizing_mode);
        put_f32(out, g.z_offset);
        let n = g.elements.len().min(MAX_ELEMENTS);
        out.push(n as u8);
        for (i, e) in g.elements[..n].iter().enumerate() {
            // A parent must come first: anything else hangs from the GUI.
            out.push(if (e.parent as usize) < i { e.parent } else { ROOT });
            out.push(e.kind);
            put_u16(out, e.flags);
            out.extend_from_slice(&e.z_index.to_le_bytes());
            put_udim2(out, &e.position);
            put_udim2(out, &e.size);
            put_vec2(out, e.anchor);
            out.extend_from_slice(&e.background);
            out.extend_from_slice(&e.border);
            out.push(e.border_size);
            put_vec2(out, e.corner);
            out.extend_from_slice(&e.text_color);
            out.extend_from_slice(&e.stroke);
            out.push(e.stroke_size);
            out.push(e.text_size);
            out.push(e.max_text_size);
            out.push(e.align);
            out.push(e.layout);
            out.push(e.layout_align);
            put_vec2(out, e.layout_padding);
            out.push(e.layout_index);
            put_u64(out, e.image);
            out.extend_from_slice(&e.image_color);
            put_str(out, &e.text);
        }
    }

    fn udim2(r: &mut Reader) -> Result<UDim2, Error> {
        let (xs, xo, ys, yo) = (r.f32()?, r.f32()?, r.f32()?, r.f32()?);
        Ok(UDim2::new(xs, xo, ys, yo))
    }

    fn vec2(r: &mut Reader) -> Result<[f32; 2], Error> {
        Ok([r.f32()?, r.f32()?])
    }

    fn rgba(r: &mut Reader) -> Result<[u8; 4], Error> {
        let s = r.take(4)?;
        Ok([s[0], s[1], s[2], s[3]])
    }

    pub(crate) fn read(r: &mut Reader) -> Result<Gui, Error> {
        let id = r.u32()?;
        let kind = match r.u8()? {
            0 => GuiKind::Billboard,
            1 => GuiKind::Surface,
            _ => return Err(Error::BadRecord(super::tag::GUI)),
        };
        let mut g = Gui {
            id,
            kind,
            flags: r.u8()?,
            part: r.u32()?,
            offset: r.vec3()?,
            size: udim2(r)?,
            studs_offset: r.vec3()?,
            studs_offset_world: r.vec3()?,
            extents_offset: r.vec3()?,
            extents_offset_world: r.vec3()?,
            size_offset: vec2(r)?,
            max_distance: r.f32()?,
            light_influence: r.f32()?,
            brightness: r.f32()?,
            face: r.u8()?,
            canvas_size: vec2(r)?,
            pixels_per_stud: r.f32()?,
            sizing_mode: r.u8()?,
            z_offset: r.f32()?,
            elements: Vec::new(),
        };
        let n = r.u8()? as usize;
        if n > MAX_ELEMENTS {
            return Err(Error::TooLarge);
        }
        g.elements.reserve(n);
        for i in 0..n {
            let parent = r.u8()?;
            let e = GuiElement {
                parent: if (parent as usize) < i { parent } else { ROOT },
                kind: r.u8()?,
                flags: r.u16()?,
                z_index: r.i16()?,
                position: udim2(r)?,
                size: udim2(r)?,
                anchor: vec2(r)?,
                background: rgba(r)?,
                border: rgba(r)?,
                border_size: r.u8()?,
                corner: vec2(r)?,
                text_color: rgba(r)?,
                stroke: rgba(r)?,
                stroke_size: r.u8()?,
                text_size: r.u8()?,
                max_text_size: r.u8()?,
                align: r.u8()?,
                layout: r.u8()?,
                layout_align: r.u8()?,
                layout_padding: vec2(r)?,
                layout_index: r.u8()?,
                image: r.u64()?,
                image_color: rgba(r)?,
                text: r.str()?,
            };
            g.elements.push(e);
        }
        Ok(g)
    }

    #[cfg(test)]
    mod tests {
        use super::super::*;
        use super::*;

        pub(crate) fn sample() -> Gui {
            let label = GuiElement {
                parent: 0,
                kind: kind::TEXT,
                flags: element_flags::TEXT_SCALED | element_flags::BOLD,
                z_index: 2,
                position: UDim2::new(0.0, 4.0, 0.5, 0.0),
                size: UDim2::new(1.0, -8.0, 0.5, 0.0),
                anchor: [0.0, 0.5],
                background: [0, 0, 0, 0],
                border: [27, 42, 53, 255],
                border_size: 0,
                corner: [0.0, 0.0],
                text_color: [255, 255, 255, 255],
                stroke: [0, 0, 0, 128],
                stroke_size: 1,
                text_size: 14,
                max_text_size: 40,
                align: 2 | (1 << 4),
                layout: 0,
                layout_align: 0,
                layout_padding: [0.0, 0.0],
                layout_index: 1,
                image: 0,
                image_color: [255, 255, 255, 255],
                text: "Shop ✓".into(),
            };
            let frame = GuiElement { parent: ROOT, kind: kind::FRAME, flags: element_flags::CORNER, background: [40, 40, 40, 200], corner: [0.0, 8.0], size: UDim2::new(1.0, 0.0, 1.0, 0.0), layout: layout::VERTICAL, layout_align: 1 | (1 << 4), layout_padding: [0.0, 4.0], layout_index: UNLISTED, ..label.clone() };
            Gui {
                id: 7,
                kind: GuiKind::Billboard,
                flags: flags::ALWAYS_ON_TOP,
                part: 3,
                offset: [0.0, 1.0, 0.0],
                size: UDim2::new(4.0, 0.0, 0.0, 50.0),
                studs_offset: [0.0, 2.5, 0.0],
                max_distance: 100.0,
                light_influence: 0.0,
                brightness: 1.0,
                face: 5,
                canvas_size: [800.0, 600.0],
                pixels_per_stud: 50.0,
                elements: vec![frame, label],
                ..Gui::default()
            }
        }

        #[test]
        fn a_gui_survives_a_round_trip_and_the_scene_keeps_it() {
            let mut surface = sample();
            surface.id = 8;
            surface.kind = GuiKind::Surface;
            surface.face = 1;
            surface.sizing_mode = 1;
            let frame = Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records: vec![Record::Gui(Box::new(sample())), Record::Gui(Box::new(surface.clone()))] };
            let back = decode(&encode(&frame)).unwrap();
            assert_eq!(back.records, frame.records);
            let mut scene = Scene::new();
            let done = scene.apply(&back);
            assert_eq!(done.added, 2);
            assert_eq!(scene.guis[&8], surface);
            let done = scene.apply(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::GuiDel { id: 7 }, Record::GuiDel { id: 99 }] });
            assert_eq!(done.removed, 1);
            assert_eq!(scene.guis.keys().copied().collect::<Vec<_>>(), vec![8]);
            // A reset forgets them.
            scene.apply(&Frame { flags: FLAG_RESET, generation: 1, cursor: 3, records: vec![] });
            assert!(scene.guis.is_empty());
        }

        #[test]
        fn elements_past_the_cap_or_with_a_later_parent_are_kept_in_shape() {
            let mut g = sample();
            g.elements[0].parent = 5; // a parent after it: hangs from the GUI
            let one = g.elements[1].clone();
            g.elements.extend(std::iter::repeat_n(one, 100));
            let Record::Gui(back) = &decode(&encode(&Frame { records: vec![Record::Gui(Box::new(g))], ..Frame::default() })).unwrap().records[0] else { panic!() };
            assert_eq!(back.elements.len(), MAX_ELEMENTS);
            assert_eq!(back.elements[0].parent, ROOT);
            assert_eq!(back.elements[1].parent, 0);
            // The biggest GUI (every text at the longest) still fits one record.
            let mut big = sample();
            big.elements = vec![GuiElement { text: "W".repeat(300), ..GuiElement::default() }; MAX_ELEMENTS];
            assert!(record_len(&Record::Gui(Box::new(big))) < u16::MAX as usize);
        }

        #[test]
        fn a_damaged_gui_is_refused() {
            let rec = Record::Gui(Box::new(sample()));
            let mut payload = Vec::new();
            super::super::payload(&rec, &mut payload);
            for cut in [1, 10, payload.len() - 1] {
                let mut w = Writer::new(0, 0, 0, usize::MAX);
                assert!(w.push(&Record::Unknown { tag: tag::GUI, payload: payload[..cut].to_vec() }));
                assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag::GUI)));
            }
            let mut bad_kind = payload.clone();
            bad_kind[4] = 9;
            let mut w = Writer::new(0, 0, 0, usize::MAX);
            assert!(w.push(&Record::Unknown { tag: tag::GUI, payload: bad_kind }));
            assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag::GUI)));
        }
    }
}

// ---------------------------------------------------------------- what a viewer keeps

mod state {
    use super::*;
    use std::collections::HashMap;

    /// A part as the viewer holds it.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ScenePart {
        pub id: u32,
        pub look: Look,
        pub pose: Pose,
        pub mesh: Option<MeshRef>,
        pub group: u32,
        pub name: String,
        pub instance: String,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct SceneCharacter {
        pub id: u32,
        pub local: bool,
        pub root: u32,
        pub head: u32,
        pub health: f32,
        pub max_health: f32,
        pub team_color: [u8; 3],
        pub name: String,
        pub display_name: String,
    }

    /// What one `apply` changed.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Applied {
        pub reset: bool,
        pub added: u32,
        pub moved: u32,
        pub changed: u32,
        pub removed: u32,
    }

    /// The scene a viewer keeps: frames applied in order.
    #[derive(Clone, Debug, Default)]
    pub struct Scene {
        pub generation: u32,
        pub cursor: u64,
        pub parts: HashMap<u32, ScenePart>,
        pub characters: HashMap<u32, SceneCharacter>,
        pub lighting: Lighting,
        pub sky: Sky,
        pub atmosphere: Atmosphere,
        /// The client's camera and field of view, once sent.
        pub camera: Option<(Pose, f32)>,
        /// The stream's culling centre and radius, once sent.
        pub focus: Option<([f32; 3], f32)>,
        /// Goes up with every frame that changed something.
        pub revision: u64,
        /// The newest `Clock` record: (server_us, frame).
        pub clock: Option<(u64, u32)>,
        /// The local character's movement (the newest `CharState`).
        pub char_state: Option<CharState>,
        /// Smooth terrain (`caps: ["terrain"]`).
        pub terrain: terrain::TerrainState,
        /// The lights that are on, by their stream id.
        pub lights: HashMap<u32, Light>,
        /// Particle emitters, legacy effects, beams and trails (caps `effects`), by id.
        pub effects: HashMap<u32, Effect>,
        /// In-world GUIs by their stream id (`Record::Gui`).
        pub guis: HashMap<u32, gui::Gui>,
        /// What each character wears (by `Character` id), once sent.
        pub looks: HashMap<u32, CharLook>,
    }

    /// An effect as the viewer holds it.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Effect {
        Emitter(Emitter),
        Legacy(Legacy),
        Beam(Beam),
        Trail(Trail),
    }

    impl Effect {
        pub fn id(&self) -> u32 {
            match self {
                Effect::Emitter(e) => e.id,
                Effect::Legacy(l) => l.id,
                Effect::Beam(b) => b.id,
                Effect::Trail(t) => t.id,
            }
        }
        /// Its anchors: one for an emitter, two for a beam or a trail.
        pub fn anchors(&self) -> [Option<&Anchor>; 2] {
            match self {
                Effect::Emitter(e) => [Some(&e.anchor), None],
                Effect::Legacy(l) => [Some(&l.anchor), None],
                Effect::Beam(b) => [Some(&b.a0), Some(&b.a1)],
                Effect::Trail(t) => [Some(&t.a0), Some(&t.a1)],
            }
        }
        fn anchors_mut(&mut self) -> [Option<&mut Anchor>; 2] {
            match self {
                Effect::Emitter(e) => [Some(&mut e.anchor), None],
                Effect::Legacy(l) => [Some(&mut l.anchor), None],
                Effect::Beam(b) => [Some(&mut b.a0), Some(&mut b.a1)],
                Effect::Trail(t) => [Some(&mut t.a0), Some(&mut t.a1)],
            }
        }
    }

    /// The local character's movement parameters (a `CharState` record).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CharState {
        pub id: u32,
        pub flags: u16,
        pub state: u8,
        pub walk_speed: f32,
        pub jump_power: f32,
        pub jump_height: f32,
        pub gravity: f32,
        pub hip_height: f32,
    }

    impl Scene {
        pub fn new() -> Self {
            Self::default()
        }

        /// Forget everything (a reset, a new generation).
        pub fn clear(&mut self) {
            let revision = self.revision + 1;
            *self = Scene { revision, ..Scene::default() };
        }

        /// Applies one frame. A `FLAG_RESET` frame, or one from another
        /// generation, first clears the scene. Records about parts the scene
        /// doesn't have are ignored (they were culled before this frame).
        pub fn apply(&mut self, frame: &Frame) -> Applied {
            let mut done = Applied::default();
            if frame.reset() || frame.generation != self.generation {
                self.clear();
                self.generation = frame.generation;
                done.reset = true;
            }
            for record in &frame.records {
                match record {
                    Record::PartNew { id, look, pose, group, name, instance } => {
                        let old = self.parts.insert(*id, ScenePart { id: *id, look: *look, pose: *pose, mesh: None, group: *group, name: name.clone(), instance: instance.clone() });
                        if old.is_none() {
                            done.added += 1;
                        } else {
                            done.changed += 1;
                        }
                    }
                    Record::PartPose { id, pose } => {
                        if let Some(p) = self.parts.get_mut(id) {
                            p.pose = *pose;
                            done.moved += 1;
                        }
                    }
                    Record::PartLook { id, look } => {
                        if let Some(p) = self.parts.get_mut(id) {
                            p.look = *look;
                            done.changed += 1;
                        }
                    }
                    Record::PartMesh { id, mesh } => {
                        if let Some(p) = self.parts.get_mut(id) {
                            p.mesh = Some(*mesh);
                            done.changed += 1;
                        }
                    }
                    Record::PartDel { id } => {
                        if self.parts.remove(id).is_some() {
                            done.removed += 1;
                        }
                    }
                    Record::Character { id, local, root, head, health, max_health, team_color, name, display_name } => {
                        self.characters.insert(*id, SceneCharacter {
                            id: *id,
                            local: *local,
                            root: *root,
                            head: *head,
                            health: *health,
                            max_health: *max_health,
                            team_color: *team_color,
                            name: name.clone(),
                            display_name: display_name.clone(),
                        });
                        done.changed += 1;
                    }
                    Record::CharacterDel { id } => {
                        self.looks.remove(id);
                        if self.characters.remove(id).is_some() {
                            done.removed += 1;
                        }
                    }
                    Record::CharLook(look) => {
                        if self.looks.insert(look.id, *look) != Some(*look) {
                            done.changed += 1;
                        }
                    }
                    Record::Lighting(l) => {
                        self.lighting = *l;
                        done.changed += 1;
                    }
                    Record::Sky(s) => {
                        self.sky = *s;
                        done.changed += 1;
                    }
                    Record::Atmosphere(a) => {
                        self.atmosphere = *a;
                        done.changed += 1;
                    }
                    Record::Camera { pose, fov } => {
                        self.camera = Some((*pose, *fov));
                        done.moved += 1;
                    }
                    Record::Focus { position, radius } => {
                        self.focus = Some((*position, *radius));
                    }
                    Record::Clock { server_us, frame } => {
                        self.clock = Some((*server_us, *frame));
                    }
                    Record::CharState { id, flags, state, walk_speed, jump_power, jump_height, gravity, hip_height } => {
                        self.char_state = Some(CharState {
                            id: *id,
                            flags: *flags,
                            state: *state,
                            walk_speed: *walk_speed,
                            jump_power: *jump_power,
                            jump_height: *jump_height,
                            gravity: *gravity,
                            hip_height: *hip_height,
                        });
                    }
                    Record::Terrain(look) => {
                        self.terrain.look = *look;
                        done.changed += 1;
                    }
                    Record::TerrainBlock { key, runs } => {
                        if terrain::runs_are_air(runs) {
                            self.terrain.blocks.remove(key);
                        } else {
                            self.terrain.blocks.insert(*key, runs.clone());
                        }
                        done.changed += 1;
                    }
                    Record::TerrainDel { key } => {
                        if self.terrain.blocks.remove(key).is_some() {
                            done.removed += 1;
                        }
                    }
                    Record::Light { id, light } => {
                        if self.lights.insert(*id, *light).is_none() {
                            done.added += 1;
                        } else {
                            done.changed += 1;
                        }
                    }
                    Record::Gui(g) => {
                        if self.guis.insert(g.id, (**g).clone()).is_none() {
                            done.added += 1;
                        } else {
                            done.changed += 1;
                        }
                    }
                    Record::Emitter(_) | Record::Legacy(_) | Record::Beam(_) | Record::Trail(_) => {
                        let effect = match record {
                            Record::Emitter(e) => Effect::Emitter(e.clone()),
                            Record::Legacy(l) => Effect::Legacy(*l),
                            Record::Beam(b) => Effect::Beam(b.clone()),
                            Record::Trail(t) => Effect::Trail(t.clone()),
                            _ => unreachable!(),
                        };
                        if self.effects.insert(effect.id(), effect).is_none() {
                            done.added += 1;
                        } else {
                            done.changed += 1;
                        }
                    }
                    Record::LightDel { id } => {
                        if self.lights.remove(id).is_some() {
                            done.removed += 1;
                        }
                    }
                    Record::EffectDel { id } => {
                        if self.effects.remove(id).is_some() {
                            done.removed += 1;
                        }
                    }
                    Record::EffectPose { id, a0, a1 } => {
                        if let Some(e) = self.effects.get_mut(id) {
                            for (anchor, pose) in e.anchors_mut().into_iter().zip([a0, a1]) {
                                if let Some(anchor) = anchor.filter(|a| a.part == 0) {
                                    anchor.offset = *pose;
                                }
                            }
                            done.moved += 1;
                        }
                    }
                    Record::GuiDel { id } => {
                        if self.guis.remove(id).is_some() {
                            done.removed += 1;
                        }
                    }
                    Record::Unknown { .. } => {}
                }
            }
            self.cursor = frame.cursor;
            if done != Applied::default() {
                self.revision += 1;
            }
            done
        }

        /// The mesh asset ids the scene's parts use (each once).
        pub fn mesh_ids(&self) -> Vec<u64> {
            let mut ids: Vec<u64> = self.parts.values().filter_map(|p| p.mesh).map(|m| m.mesh).filter(|id| *id != 0).collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        }

        /// The image ids the scene draws with: mesh textures and what the
        /// characters wear (each once).
        pub fn image_ids(&self) -> Vec<u64> {
            let mut ids: Vec<u64> = self.parts.values().filter_map(|p| p.mesh).map(|m| m.texture).filter(|id| *id != 0).collect();
            ids.extend(self.looks.values().flat_map(|l| l.images()));
            ids.sort_unstable();
            ids.dedup();
            ids
        }

        /// The local player's character, if it is in view.
        pub fn local_character(&self) -> Option<&SceneCharacter> {
            self.characters.values().find(|c| c.local)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn part(id: u32) -> Record {
            Record::PartNew {
                id,
                look: Look { shape: Shape::Block, flags: 0, size: [1.0; 3], color: [255, 255, 255], transparency: 0, reflectance: 0, material: 256 },
                pose: Pose::IDENTITY,
                group: 0,
                name: format!("P{id}"),
                instance: format!("1:{id}"),
            }
        }

        #[test]
        fn frames_add_move_change_and_remove_parts() {
            let mut scene = Scene::new();
            let first = Frame { flags: FLAG_RESET, generation: 3, cursor: 1, records: vec![part(1), part(2)] };
            let done = scene.apply(&first);
            assert!(done.reset);
            assert_eq!((done.added, scene.parts.len(), scene.cursor), (2, 2, 1));
            let moved = Pose { position: [0.0, 5.0, 0.0], ..Pose::IDENTITY };
            let mesh = MeshRef { kind: MeshKind::MeshPart, mesh_type: 0, mesh: 77, texture: 0, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
            let next = Frame {
                flags: 0,
                generation: 3,
                cursor: 2,
                records: vec![Record::PartPose { id: 1, pose: moved }, Record::PartMesh { id: 2, mesh }, Record::PartDel { id: 9 }, Record::PartPose { id: 9, pose: moved }],
            };
            let done = scene.apply(&next);
            assert_eq!((done.reset, done.moved, done.changed, done.removed), (false, 1, 1, 0));
            assert_eq!(scene.parts[&1].pose.position, [0.0, 5.0, 0.0]);
            assert_eq!(scene.mesh_ids(), vec![77]);
            scene.apply(&Frame { flags: 0, generation: 3, cursor: 3, records: vec![Record::PartDel { id: 1 }] });
            assert_eq!(scene.parts.len(), 1);
        }

        #[test]
        fn a_new_generation_starts_over_even_without_the_reset_flag() {
            let mut scene = Scene::new();
            scene.apply(&Frame { flags: FLAG_RESET, generation: 1, cursor: 5, records: vec![part(1)] });
            let done = scene.apply(&Frame { flags: 0, generation: 2, cursor: 1, records: vec![part(4)] });
            assert!(done.reset);
            assert_eq!(scene.parts.keys().copied().collect::<Vec<_>>(), vec![4]);
            assert_eq!(scene.generation, 2);
        }

        #[test]
        fn decoded_frames_apply_like_the_originals() {
            let frame = Frame {
                flags: FLAG_RESET,
                generation: 8,
                cursor: 4,
                records: vec![
                    part(1),
                    Record::Character { id: 1, local: true, root: 1, head: 0, health: 100.0, max_health: 100.0, team_color: [0, 0, 0], name: "a".into(), display_name: "A".into() },
                    Record::Camera { pose: Pose::IDENTITY, fov: 70.0 },
                ],
            };
            let mut a = Scene::new();
            let mut b = Scene::new();
            a.apply(&frame);
            b.apply(&decode(&encode(&frame)).unwrap());
            assert_eq!(a.parts, b.parts);
            assert_eq!(a.characters, b.characters);
            assert_eq!(b.local_character().map(|c| c.name.as_str()), Some("a"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look() -> Look {
        Look { shape: Shape::Block, flags: part_flags::CAST_SHADOW | part_flags::ANCHORED, size: [4.0, 1.0, 2.0], color: [163, 162, 165], transparency: 0, reflectance: 0, material: 256 }
    }

    fn sample() -> Frame {
        let pose = Pose { position: [1.5, -2.0, 300.25], rotation: quat::from_matrix([0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0]) };
        Frame {
            flags: FLAG_RESET | FLAG_MORE,
            generation: 7,
            cursor: 123_456_789_012,
            records: vec![
                Record::PartNew { id: 1, look: look(), pose, group: 0, name: "Baseplate".into(), instance: "1:42".into() },
                Record::PartPose { id: 1, pose: Pose::IDENTITY },
                Record::PartLook { id: 1, look: Look { shape: Shape::Mesh, transparency: 128, ..look() } },
                Record::PartMesh { id: 1, mesh: MeshRef { kind: MeshKind::SpecialMesh, mesh_type: 5, mesh: 1_234_567_890_123, texture: 9, scale: [1.0, 2.0, 3.0], offset: [0.0, 0.5, 0.0], vertex_color: [1.0, 1.0, 1.0] } },
                Record::Character { id: 3, local: true, root: 1, head: 0, health: 75.0, max_health: 100.0, team_color: [255, 0, 0], name: "builderman".into(), display_name: "Builder".into() },
                Record::Lighting(Lighting::default()),
                Record::Sky(Sky { present: true, faces: [1, 2, 3, 4, 5, 6], star_count: 3000, celestial_bodies_shown: true, ..Sky::default() }),
                Record::Atmosphere(Atmosphere { present: true, density: 0.3, ..Atmosphere::default() }),
                Record::Camera { pose, fov: 70.0 },
                Record::Focus { position: [0.0, 5.0, 0.0], radius: 256.0 },
                Record::Clock { server_us: 9_876_543_210, frame: 4242 },
                Record::CharState { id: 3, flags: char_flags::USE_JUMP_POWER | char_flags::AUTO_ROTATE, state: 8, walk_speed: 16.0, jump_power: 50.0, jump_height: 7.2, gravity: 196.2, hip_height: 2.0 },
                Record::Terrain(terrain::TerrainLook { water_color: [1, 2, 3], wave_size: 0.4, ..terrain::TerrainLook::default() }),
                Record::TerrainBlock { key: [-3, 0, 70_000], runs: terrain::encode_runs(&vec![terrain::Voxel { material: 8, solid: 200, water: 9 }; terrain::BLOCK_VOXELS]) },
                Record::TerrainDel { key: [i32::MIN, -1, i32::MAX] },
                Record::Light {
                    id: 9,
                    light: Light { kind: LightKind::SpotLight, flags: light_flags::SHADOWS, part: 1, pose, color: [255, 200, 120], brightness: 2.5, range: 24.0, angle: 45.0, face: 5 },
                },
                Record::LightDel { id: 9 },
                Record::CharLook(CharLook { id: 3, shirt: 607_785_314, pants: 9, graphic: 0, face: 144_075_659, shirt_color: [255, 250, 240], pants_color: [1, 2, 3], graphic_color: [255; 3], face_color: [200, 100, 50], face_transparency: 64 }),
                Record::CharacterDel { id: 3 },
                Record::PartDel { id: 1 },
            ],
        }
    }

    fn close(a: &Record, b: &Record) -> bool {
        // Quaternions lose precision on the wire; everything else is exact.
        let rot = |p: &Pose| p.rotation;
        match (a, b) {
            (Record::PartNew { pose: pa, .. }, Record::PartNew { pose: pb, .. })
            | (Record::PartPose { pose: pa, .. }, Record::PartPose { pose: pb, .. })
            | (Record::Camera { pose: pa, .. }, Record::Camera { pose: pb, .. }) => {
                pa.position == pb.position && rot(pa).iter().zip(rot(pb)).all(|(x, y)| (x - y).abs() < 1e-4)
            }
            (Record::Light { id: ia, light: la }, Record::Light { id: ib, light: lb }) => {
                let (pa, pb) = (&la.pose, &lb.pose);
                ia == ib && Light { pose: Pose::IDENTITY, ..*la } == Light { pose: Pose::IDENTITY, ..*lb } &&
                pa.position == pb.position && rot(pa).iter().zip(rot(pb)).all(|(x, y)| (x - y).abs() < 1e-4)
            }
            _ => a == b,
        }
    }

    #[test]
    fn every_record_kind_survives_a_round_trip() {
        let frame = sample();
        let bytes = encode(&frame);
        let back = decode(&bytes).unwrap();
        assert_eq!((back.flags, back.generation, back.cursor), (frame.flags, frame.generation, frame.cursor));
        assert!(back.reset() && back.more());
        assert_eq!(back.records.len(), frame.records.len());
        for (a, b) in frame.records.iter().zip(&back.records) {
            assert!(close(a, b), "{a:?} != {b:?}");
        }
    }

    #[test]
    fn terrain_blocks_apply_replace_and_leave() {
        use terrain::{encode_runs, Voxel, BLOCK_VOXELS};
        let rock = encode_runs(&vec![Voxel { material: 8, solid: 255, water: 0 }; BLOCK_VOXELS]);
        let air = encode_runs(&vec![Voxel::AIR; BLOCK_VOXELS]);
        let mut scene = Scene::new();
        let f = |cursor, records| Frame { flags: if cursor == 1 { FLAG_RESET } else { 0 }, generation: 1, cursor, records };
        scene.apply(&decode(&encode(&f(1, vec![Record::TerrainBlock { key: [0, 0, 0], runs: rock.clone() }, Record::TerrainBlock { key: [1, 0, 0], runs: rock.clone() }]))).unwrap());
        assert_eq!(scene.terrain.blocks.len(), 2);
        // An all-air block and a delete both leave nothing behind.
        scene.apply(&f(2, vec![Record::TerrainBlock { key: [0, 0, 0], runs: air }, Record::TerrainDel { key: [1, 0, 0] }]));
        assert!(scene.terrain.blocks.is_empty());
        // Oversized runs are refused, not truncated.
        let mut bytes = encode(&f(3, vec![Record::TerrainDel { key: [0; 3] }]));
        let big = vec![0u8; terrain::MAX_RUN_BYTES + 13];
        bytes[20..24].copy_from_slice(&2u32.to_le_bytes());
        bytes.push(tag::TERRAIN_BLOCK);
        bytes.extend_from_slice(&(big.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&big);
        assert_eq!(decode(&bytes), Err(Error::BadRecord(tag::TERRAIN_BLOCK)));
        // A reset drops the terrain too.
        scene.apply(&f(4, vec![Record::TerrainBlock { key: [5, 5, 5], runs: rock }]));
        scene.apply(&Frame { flags: FLAG_RESET, generation: 1, cursor: 5, records: vec![] });
        assert!(scene.terrain.blocks.is_empty());
    }

    #[test]
    fn the_writer_keeps_its_budget_and_patches_the_header() {
        let frame = sample();
        let first = record_len(&frame.records[0]);
        let mut w = Writer::new(0, 1, 5, HEADER_BYTES + first + 10);
        assert!(w.push(&frame.records[0]));
        assert!(!w.push(&frame.records[0]), "a second PartNew does not fit");
        assert!(w.push(&Record::PartDel { id: 9 }), "a small record still fits");
        w.set_flags(FLAG_MORE);
        w.set_cursor(99);
        let back = decode(&w.finish()).unwrap();
        assert_eq!(back.records.len(), 2);
        assert_eq!((back.flags, back.cursor), (FLAG_MORE, 99));
    }

    #[test]
    fn readers_skip_unknown_records_and_refuse_damage() {
        let mut frame = sample();
        frame.records.insert(1, Record::Unknown { tag: 0x7e, payload: vec![1, 2, 3] });
        let bytes = encode(&frame);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.records[1], Record::Unknown { tag: 0x7e, payload: vec![1, 2, 3] });
        assert_eq!(decode(&bytes[..bytes.len() - 1]), Err(Error::Truncated));
        assert_eq!(decode(b"RSM1...................."), Err(Error::BadMagic));
        let mut newer = bytes.clone();
        newer[4] = 2;
        assert_eq!(decode(&newer), Err(Error::Version(2)));
        // A PartDel whose payload is too long: writer and reader disagree.
        let mut w = Writer::new(0, 0, 0, usize::MAX);
        assert!(w.push(&Record::Unknown { tag: tag::PART_DEL, payload: vec![0; 5] }));
        assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag::PART_DEL)));
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode(&trailing), Err(Error::Truncated));
    }

    #[test]
    fn long_names_are_cut_on_a_character_boundary() {
        let name = "é".repeat(200);
        let rec = Record::PartNew { id: 1, look: look(), pose: Pose::IDENTITY, group: 0, name, instance: String::new() };
        let back = decode(&encode(&Frame { records: vec![rec], ..Frame::default() })).unwrap();
        let Record::PartNew { name, .. } = &back.records[0] else { panic!() };
        assert_eq!(name.len(), 254);
        assert!(name.chars().all(|c| c == 'é'));
    }

    #[test]
    fn non_finite_numbers_are_written_as_zero() {
        let rec = Record::Focus { position: [f32::NAN, f32::INFINITY, 1.0], radius: f32::NEG_INFINITY };
        let back = decode(&encode(&Frame { records: vec![rec], ..Frame::default() })).unwrap();
        assert_eq!(back.records[0], Record::Focus { position: [0.0, 0.0, 1.0], radius: 0.0 });
    }

    #[test]
    fn the_scene_keeps_the_newest_clock_and_char_state_and_hot_is_a_flag() {
        let mut scene = Scene::new();
        let frame = Frame { flags: FLAG_HOT, generation: 0, cursor: 1, records: sample().records };
        scene.apply(&frame);
        assert_eq!(scene.clock, Some((9_876_543_210, 4242)));
        let cs = scene.char_state.unwrap();
        assert_eq!((cs.id, cs.state, cs.walk_speed, cs.gravity), (3, 8, 16.0, 196.2));
        assert!(cs.flags & char_flags::USE_JUMP_POWER != 0);
        let back = decode(&encode(&frame)).unwrap();
        assert_eq!(back.flags & FLAG_HOT, FLAG_HOT);
        assert!(!back.more() && !back.reset());
        // The new tags are reserved apart from every older one.
        let all = [tag::PART_NEW, tag::PART_POSE, tag::PART_LOOK, tag::PART_MESH, tag::PART_DEL, tag::CHARACTER, tag::CHARACTER_DEL, tag::CHAR_STATE, tag::CHAR_RIG, tag::CHAR_JOINTS, tag::LIGHTING, tag::SKY, tag::ATMOSPHERE, tag::CAMERA, tag::FOCUS, tag::CLOCK, tag::LIGHT, tag::LIGHT_DEL, tag::TERRAIN, tag::TERRAIN_BLOCK, tag::TERRAIN_DEL, tag::EMITTER, tag::LEGACY, tag::BEAM, tag::TRAIL, tag::EFFECT_DEL, tag::EFFECT_POSE, tag::CHAR_LOOK];
        let mut sorted = all.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len());
    }

    fn anchor(part: u32, x: f32) -> Anchor {
        Anchor { part, offset: Pose { position: [x, 1.5, -2.0], rotation: [0.0, 0.0, 0.0, 1.0] }, size: [4.0, 1.0, 2.0] }
    }

    pub(super) fn effects() -> Vec<Record> {
        let n = |time: f32, value: f32, envelope: f32| NumberKey { time, value, envelope };
        let c = |time: f32, color: [u8; 3]| ColorKey { time, color };
        vec![
            Record::Emitter(Emitter {
                id: 1,
                anchor: anchor(5, 0.0),
                flags: effect_flags::ENABLED | effect_flags::LOCKED,
                rate: 20.0,
                lifetime: [5.0, 10.0],
                speed: [5.0, 5.0],
                spread: [15.0, 0.0],
                rotation: [0.0, 90.0],
                rot_speed: [-30.0, 30.0],
                acceleration: [0.0, -2.0, 0.0],
                drag: 0.5,
                light_emission: 1.0,
                light_influence: 0.0,
                brightness: 2.0,
                time_scale: 1.0,
                z_offset: 0.25,
                shape_partial: 1.0,
                direction: 1,
                shape: 0,
                shape_in_out: 0,
                orientation: 2,
                sprite: sprite::SPARKLE,
                texture: 123_456,
                size: vec![n(0.0, 1.0, 0.0), n(1.0, 0.0, 0.5)],
                transparency: vec![n(0.0, 0.0, 0.0), n(0.5, 0.2, 0.1), n(1.0, 1.0, 0.0)],
                color: vec![c(0.0, [255, 128, 0]), c(1.0, [10, 20, 30])],
            }),
            Record::Legacy(Legacy { id: 2, kind: LegacyKind::Fire, anchor: anchor(0, 9.0), enabled: true, color: [236, 139, 70], secondary: [139, 80, 55], size: 5.0, heat: 9.0, opacity: 0.0, time_scale: 1.0 }),
            Record::Beam(Beam {
                id: 3,
                a0: anchor(5, 1.0),
                a1: anchor(6, -1.0),
                flags: effect_flags::ENABLED | effect_flags::FACE_CAMERA,
                width: [1.0, 0.5],
                curve: [2.0, -2.0],
                segments: 10,
                light_emission: 0.0,
                light_influence: 1.0,
                brightness: 1.0,
                texture_speed: 1.0,
                texture_length: 1.0,
                z_offset: 0.0,
                texture: 0,
                color: vec![c(0.0, [255, 255, 255])],
                transparency: vec![n(0.0, 0.5, 0.0), n(1.0, 0.5, 0.0)],
            }),
            Record::Trail(Trail {
                id: 4,
                a0: anchor(5, 0.0),
                a1: anchor(5, 2.0),
                flags: effect_flags::ENABLED | effect_flags::WRAP,
                lifetime: 2.0,
                min_length: 0.1,
                max_length: 0.0,
                light_emission: 0.5,
                light_influence: 1.0,
                brightness: 1.0,
                texture_length: 1.0,
                texture: 77,
                color: vec![c(0.0, [0, 255, 0]), c(1.0, [0, 0, 255])],
                transparency: vec![],
                width_scale: vec![n(0.0, 1.0, 0.0), n(1.0, 0.0, 0.0)],
            }),
            Record::EffectPose { id: 2, a0: Pose { position: [10.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }, a1: Pose::IDENTITY },
            Record::EffectDel { id: 3 },
        ]
    }

    #[test]
    fn effects_survive_a_round_trip_and_the_scene_keeps_them() {
        let frame = Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records: effects() };
        let back = decode(&encode(&frame)).unwrap();
        assert_eq!(back.records, frame.records);
        let mut scene = Scene::new();
        let done = scene.apply(&back);
        assert_eq!((done.added, done.removed, done.moved), (4, 1, 1));
        let mut ids: Vec<u32> = scene.effects.keys().copied().collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2, 4], "the beam left");
        // A part-less anchor moves to the pose sent; one on a part keeps its offset.
        let Effect::Legacy(fire) = &scene.effects[&2] else { panic!() };
        assert_eq!(fire.anchor.offset.position, [10.0, 0.0, 0.0]);
        scene.apply(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::EffectPose { id: 1, a0: Pose::IDENTITY, a1: Pose::IDENTITY }] });
        let Effect::Emitter(e) = &scene.effects[&1] else { panic!() };
        assert_eq!(e.anchor.offset.position, [0.0, 1.5, -2.0]);
        assert_eq!(scene.effects[&4].anchors()[1].unwrap().offset.position[0], 2.0);
        // A reset forgets them.
        scene.apply(&Frame { flags: FLAG_RESET, generation: 1, cursor: 3, records: vec![] });
        assert!(scene.effects.is_empty());
    }

    #[test]
    fn sequences_are_capped_at_twenty_keys_and_damage_is_refused() {
        let mut records = effects();
        let Record::Emitter(e) = &mut records[0] else { panic!() };
        e.size = (0..30).map(|i| NumberKey { time: i as f32 / 29.0, value: 1.0, envelope: 0.0 }).collect();
        let back = decode(&encode(&Frame { records: records.clone(), ..Frame::default() })).unwrap();
        let Record::Emitter(b) = &back.records[0] else { panic!() };
        assert_eq!(b.size.len(), MAX_KEYS);
        // A record cut short, and one whose key count is past the cap.
        for cut in [1usize, 9] {
            let mut payload = Vec::new();
            super::payload(&records[3], &mut payload);
            payload.truncate(payload.len() - cut);
            let mut w = Writer::new(0, 0, 0, usize::MAX);
            assert!(w.push(&Record::Unknown { tag: tag::TRAIL, payload }));
            assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag::TRAIL)));
        }
        let mut payload = Vec::new();
        super::payload(&Record::Beam(Beam { color: vec![], transparency: vec![], ..match &records[2] { Record::Beam(b) => b.clone(), _ => unreachable!() } }), &mut payload);
        let at = payload.len() - 2;
        payload[at] = 21;
        let mut w = Writer::new(0, 0, 0, usize::MAX);
        assert!(w.push(&Record::Unknown { tag: tag::BEAM, payload }));
        assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag::BEAM)));
    }

    #[test]
    fn lights_come_and_go_in_the_scene_and_damaged_ones_are_refused() {
        let point = Light { kind: LightKind::PointLight, flags: 0, part: 0, pose: Pose { position: [1.0, 2.0, 3.0], rotation: [0.0, 0.0, 0.0, 1.0] }, color: [255, 180, 90], brightness: 1.0, range: 8.0, angle: 90.0, face: 5 };
        let mut scene = Scene::new();
        let on = Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records: vec![Record::Light { id: 4, light: point }, Record::Light { id: 5, light: Light { kind: LightKind::SurfaceLight, part: 2, ..point } }] };
        let done = scene.apply(&decode(&encode(&on)).unwrap());
        assert_eq!((done.added, scene.lights.len()), (2, 2));
        assert_eq!(scene.lights[&4], point);
        assert_eq!(scene.lights[&5].kind, LightKind::SurfaceLight);
        let changed = Frame { flags: 0, generation: 1, cursor: 2, records: vec![Record::Light { id: 4, light: Light { brightness: 3.0, ..point } }, Record::LightDel { id: 5 }, Record::LightDel { id: 77 }] };
        let done = scene.apply(&decode(&encode(&changed)).unwrap());
        assert_eq!((done.changed, done.removed), (1, 1));
        assert_eq!(scene.lights[&4].brightness, 3.0);
        assert!(!scene.lights.contains_key(&5));
        // A new generation forgets them.
        scene.apply(&Frame { flags: 0, generation: 2, cursor: 3, records: vec![] });
        assert!(scene.lights.is_empty());
        // A light kind this version doesn't know, and a short payload: refused.
        let mut payload = Vec::new();
        super::payload(&Record::Light { id: 1, light: point }, &mut payload);
        let mut bad_kind = payload.clone();
        bad_kind[4] = 9;
        for broken in [bad_kind, payload[..payload.len() - 1].to_vec()] {
            let mut w = Writer::new(0, 0, 0, usize::MAX);
            assert!(w.push(&Record::Unknown { tag: tag::LIGHT, payload: broken }));
            assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag::LIGHT)));
        }
        // An old reader's view of them: records it skips.
        assert!(!matches!(super::record(0x62, &[1, 2]).unwrap(), Record::Light { .. }));
    }

    #[test]
    fn character_looks_are_kept_until_the_character_goes_and_list_their_images() {
        let look = CharLook { id: 3, shirt: 11, pants: 12, graphic: 0, face: 11, ..CharLook::default() };
        assert_eq!(look.images().collect::<Vec<_>>(), vec![11, 12]);
        let mut scene = Scene::new();
        let character = Record::Character { id: 3, local: false, root: 0, head: 0, health: 100.0, max_health: 100.0, team_color: [255; 3], name: "a".into(), display_name: "a".into() };
        let mesh = MeshRef { kind: MeshKind::MeshPart, mesh_type: mesh_part::SURFACE_APPEARANCE, mesh: 5, texture: 13, scale: [1.0; 3], offset: [0.0; 3], vertex_color: [1.0; 3] };
        let frame = Frame { flags: FLAG_RESET, generation: 1, cursor: 1, records: vec![Record::PartNew { id: 1, look: look_of(), pose: Pose::IDENTITY, group: 3, name: "Handle".into(), instance: "x".into() }, Record::PartMesh { id: 1, mesh }, character.clone(), Record::CharLook(look)] };
        scene.apply(&decode(&encode(&frame)).unwrap());
        assert_eq!(scene.looks.get(&3), Some(&look));
        assert_eq!(scene.image_ids(), vec![11, 12, 13]);
        // A Character record again (health changed) keeps the look; the look itself can change.
        let changed = CharLook { shirt: 21, ..look };
        let applied = scene.apply(&Frame { flags: 0, generation: 1, cursor: 2, records: vec![character, Record::CharLook(changed)] });
        assert_eq!(applied.changed, 2);
        assert_eq!(scene.looks[&3].shirt, 21);
        scene.apply(&Frame { flags: 0, generation: 1, cursor: 3, records: vec![Record::CharacterDel { id: 3 }] });
        assert!(scene.looks.is_empty());
        // A viewer from before CharLook skips it.
        let old_reader = decode(&encode(&Frame { flags: 0, generation: 1, cursor: 4, records: vec![Record::CharLook(look)] })).unwrap();
        assert!(matches!(old_reader.records[0], Record::CharLook(_)));
    }

    fn look_of() -> Look {
        Look { shape: Shape::Mesh, flags: part_flags::CHARACTER, size: [1.0; 3], color: [255; 3], transparency: 0, reflectance: 0, material: 256 }
    }

    #[test]
    fn image_containers_round_trip_and_refuse_damage() {
        let mut out = Vec::new();
        push_image(&mut out, 7, b"\x89PNG");
        push_image(&mut out, u64::MAX - 1, &[]);
        push_image(&mut out, 9, &[0xff, 0xd8, 0xff, 0xd9]);
        let images = image_container(&out).unwrap();
        assert_eq!(images, vec![(7, &b"\x89PNG"[..]), (u64::MAX - 1, &[][..]), (9, &[0xff, 0xd8, 0xff, 0xd9][..])]);
        assert_eq!(image_container(b"RMB1"), Err(Error::BadMagic));
        assert_eq!(image_container(&out[..out.len() - 1]), Err(Error::Truncated));
        let mut huge = b"RIB1".to_vec();
        huge.extend_from_slice(&1u64.to_le_bytes());
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(image_container(&huge), Err(Error::Truncated));
        assert_eq!(image_container(b"RIB1"), Ok(vec![]));
    }

    #[test]
    fn a_truncated_clock_or_char_state_is_refused_not_misread() {
        for rec in [Record::CharLook(CharLook::default()), Record::Clock { server_us: 1, frame: 2 }, Record::CharState { id: 1, flags: 0, state: 255, walk_speed: 16.0, jump_power: 50.0, jump_height: 7.2, gravity: 196.2, hip_height: 2.0 }] {
            let tag = super::tag_of(&rec);
            let mut payload = Vec::new();
            super::payload(&rec, &mut payload);
            payload.pop();
            let mut w = Writer::new(0, 0, 0, usize::MAX);
            assert!(w.push(&Record::Unknown { tag, payload }));
            assert_eq!(decode(&w.finish()), Err(Error::BadRecord(tag)));
        }
    }
}
