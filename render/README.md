# Rove's 3D view (render/)

A client's world in 3D, drawn the way Roblox Studio's viewport looks: parts with their shape, size, CFrame,
colour, material (approximated), transparency and reflectance; MeshParts and SpecialMeshes with their real
meshes; characters with name tags; Lighting (time of day, sun, ambient, fog, Atmosphere), a procedural sky and
soft sun shadows; particle emitters, Fire / Smoke / Sparkles, beams and trails. It runs in the browser (WebGPU, or WebGL2 where WebGPU isn't available) and natively.

```
render/
  format/   rove-scene-format: the stream (RSC1 frames) and mesh blobs (RSM1), std-only. The session worker
            writes them (rust-client live_ops::scene compiles this crate in by #[path]); the viewer reads them.
  viewer/   rove-render: the renderer (wgpu), a standalone crate with its own Cargo.lock.
  web/      the demo page, build.sh, and synthetic fixtures (fixtures/*.jsonl).
```

## How a frame is drawn

The worker sends what changed since the cursor the viewer acknowledged (`scene.pull`), as records: parts entering,
moving, changing and leaving the view, characters, Lighting, Sky, Atmosphere, the client's camera and the culling
focus. `SceneView` (viewer/src/lib.rs) applies them to a `format::Scene`, keeps a pose history for moving parts
(`interp.rs`: drawn a little behind the newest pose and blended; teleports snap), moves the camera (`camera.rs`: Follow, Orbit, Fly, Game; Follow comes in front of a wall between it
and the character, as Roblox's camera does) and builds the frame's draw list on the
CPU: opaque parts in instanced batches by mesh, transparent parts sorted far to near.

The GPU side (`draw.rs`) draws the sun's shadow map (`shadows.rs`: one directional map snapped to whole texels,
PCF), then opaque parts, the sky where nothing was drawn (`sky.rs`, `shaders/sky.wgsl`), transparent parts and
the selection box, and on high quality a Neon glow (Neon and cracked-lava surfaces drawn into a quarter-size
image where every other part is black, so walls still hide them, blurred and added on top). Depth is reversed on a 32-bit float buffer, so a 2048-stud baseplate and a hand-sized part both
keep their precision. Materials (`materials.rs`) map each `Enum.Material` to a lighting class (Plastic,
SmoothPlastic, Neon, Glass, Metal, ForceField, Ice, rough) and a procedural surface pattern (wood grain, planks,
brick, marble, diamond plate, cobblestone, grass, fabric, stone, concrete, sand, rust, foil, cracked lava): no
Roblox textures are shipped. Lighting (`lighting.rs`) follows the place's Lighting service: the sun's direction and
colour through the day (warm near the horizon, the moon at night), Brightness, Ambient, OutdoorAmbient,
ColorShift_Top, ExposureCompensation, EnvironmentDiffuse/SpecularScale, FogStart/FogEnd/FogColor, or an
Atmosphere's density and colour. Studs and inlets aren't drawn (Studio's modern default).

Shapes (`meshes.rs`): Block, Ball (a sphere of the smallest side), Cylinder (along X, as Roblox draws it), Wedge,
CornerWedge, Truss (a lattice), Union (its box in version 1), and SpecialMesh / BlockMesh / CylinderMesh. A
MeshPart's mesh is drawn at the stream's Size / MeshSize, centred on its own box (fitted to the Size when the
worker didn't know MeshSize); a FileMesh keeps its own size times Scale plus Offset. Roblox's mesh files
(versions 1.00 to 5.00) are decoded by the session worker into RSM1 blobs; a mesh the worker can't decode
(newer chunked versions), or one still on its way, is drawn as the part's box, except on characters: a missing
accessory mesh draws nothing and a missing head mesh draws the classic round head.

Everything stays inside WebGL2's limits: per-instance vertex attributes (no storage buffers), one 400-byte uniform
buffer, no compute, index buffers used only for indices. `cargo test` checks every shader with naga and
translates it to GLSL ES 3.00, the language WebGL2 runs.

## Smooth motion, prediction and limbs

- **Timing** (`interp.rs`). A subscription that lists `caps: ["clock", "char_state"]` gets a `Clock` record first
  in every frame: when the worker read the world, on its own clock. The viewer moves it onto the page's clock by
  the smallest `arrival - server` seen (relaxed 1 ms a second) and keeps each pose at that time, so motion is
  timed by the worker's reads, not by when answers arrived. It draws behind the newest stamp by the 90th
  percentile of how old the newest stamp was when each frame arrived, plus 8 ms, eased (motion plays at most
  ~10 % slower or faster while the delay changes). A frame without a clock is stamped when it arrived and drawn
  about 1.25 pull intervals behind, as before. A part the newest frame still moved goes on at its speed for at most
  50 ms past its last pose (a late frame), then holds.
- **Limbs** (`lib.rs` `rebuild_rig`, `interp::arc_blend`). Each character part is kept relative to the body part
  it hangs from (R15 and R6 names; accessories and tools the nearest body part) and blended on the arc of the
  joint between them, so a swinging leg keeps its length between samples, and every part follows its root
  wherever the root is drawn.
- **Prediction** (`predict.rs`). While the page drives (`set_predict(true)`, `set_move(wx, wz, magnitude,
  jump)`), the local character's root walks at once at the Humanoid's WalkSpeed, jumps with JumpPower (or
  JumpHeight) under Gravity (the worker's `CharState` record, else Roblox's defaults), stands on the view's parts
  and stops at walls, and faces where it walks. Each streamed root pose is compared with the prediction at the
  lag that best explains the samples (0-600 ms, learnt from starts and stops); the error moves the prediction
  and is drawn out over ~150 ms, and over 6 studs it snaps. It stands down while the character is anchored,
  seated, platform-standing, dead or in a state it doesn't model, and for 3 s when corrections keep pulling it one
  way (over 4 studs in a second). The Game camera goes with the predicted root.

## Effects

A subscription that lists `caps: ["effects"]` gets the world's ParticleEmitters, Fire, Smoke, Sparkles, Beams and
Trails (`Emitter`, `Legacy`, `Beam`, `Trail`, `EffectDel` and `EffectPose` records, tags 0x50-0x55). The worker
(`rust-client/src/rust_host/live_scene_effects.rs`) lists them twice a second, sends the nearest 256 whose part is
in or near the view, reads their properties when they come into view and again about once a second (`Enabled` on
every pull), and anchors each to its part as streamed (an Attachment's CFrame relative to it) or, when the part
isn't streamed (an invisible one), to a world pose it updates with `EffectPose`.

The server never sends single particles, so the viewer (`effects.rs`) runs each emitter's steady emission itself:
Rate, Lifetime, Speed, SpreadAngle, EmissionDirection, Shape / ShapeStyle / ShapeInOut (Box, Sphere, Cylinder,
Disc; ShapePartial for discs), Acceleration, Drag, Rotation and RotSpeed, Size / Transparency / Color sequences with
their envelopes, LightEmission, LightInfluence, Brightness, TimeScale, ZOffset, LockedToPart and the four
Orientations. Each emitter has its own random sequence seeded by its id (the same particles on every run) and is run
up to a steady state when it first comes into view. Fire, Smoke and Sparkles become layers of particles
(`Params::from_legacy`: a flame layer and a hot core for Fire). Beams are cubic Béziers between their attachments
(CurveSize along each attachment's X axis, Width0..Width1, Segments, FaceCamera, Color and Transparency along the
beam); trails are laid down behind their two attachments as the drawn parts move (Lifetime, MinLength, MaxLength,
WidthScale, FaceCamera, colour and transparency by age). `:Emit` bursts can't be seen and aren't drawn.

Particles are instanced quads (48 bytes each, sorted far to near), ribbons a triangle list; both blend premultiplied,
so LightEmission goes from ordinary blending (0) to additive (1) in one pipeline, tested against the scene's depth.
No image is fetched yet: the shapes are drawn in the shader (a soft puff for an asset image, Roblox's four-point
sparkle for the default image, a flame tongue, a smoke puff, a plain square for an empty Texture; ribbons solid, or
soft across where an image would be). Budgets per tier (`effects::Budget`): Low 800 particles, emitters within 160
studs, plain sprites, 8 beam segments, 32 trail points; Medium 3000 / 320 studs / 24 / 96; High 6000 / 500 studs /
64 / 256. Over the budget every emitter gives up the same share of its Rate, and emitters past half the range thin
out with distance.

## Build and test

```sh
cd render/viewer
cargo test                                   # unit tests (no GPU)
cargo run --example synth_scene              # rewrites web/fixtures/*.jsonl (synthetic, no real players)

# Native rendering (Vulkan, Metal, DX12 or GL; lavapipe works on a server):
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json WGPU_BACKEND=vulkan
cargo run --release --features native --example render_png -- synthetic:showcase out.png --t 8
cargo run --release --features native --example render_png -- recording.jsonl out.png --camera orbit --distance 200 --bench 60
ROVE_RENDER_GPU_TESTS=1 cargo test --release --features native --test golden   # golden images (tests/golden/)

# The browser module (needs: rustup target add wasm32-unknown-unknown; cargo install wasm-bindgen-cli
# --version <the wasm-bindgen version in viewer/Cargo.lock>; wasm-opt from binaryen, optional):
../web/build.sh                              # -> render/web/pkg/rove_render.js + rove_render_bg.wasm
```

On rove-build, `cargo build|test` in an agent worktree may run on the rented build box; set `ROVE_CARGO_LOCAL=1`
for the GPU tests, which need this machine's lavapipe.

## The demo (render/web)

Serve `render/web/` with any static server (`.wasm` as `application/wasm`), e.g.
`python3 -m http.server 19290 --directory render/web`, and open it. It plays a recording: a synthetic fixture,
a generated city (6000 or 20000 parts) or a local `.jsonl` file (real recordings are only ever opened from a
local file: they hold other players' names, so they never go into this folder). Camera modes, quality, picking
(click a part: its explorer id), name tags, and a stats line with the frame rate. Query parameters:
`fixture=`, `quality=auto|low|medium|high`, `backend=auto|webgpu|webgl2`, `camera=`, `t=`, `paused=1`, `clean=1`.

The **Live** panel pulls a running client's stream from a rove-web: its URL, a session id (`x-rove-session`)
and the client's id. It follows the contract's pull loop (`scene_subscribe`, `scene_pull` with `ack`, at once
while `more`, else every 100 ms; `scene_asset` for meshes, at most 4 at a time; `scene_focus` while flying;
`scene_unsubscribe` on stop). The rove-web must list the page's origin in `ROVE_ORIGINS`.

## Embedding (the app)

The JavaScript API is section 2 of the wave C UI contract (`Viewer.create(canvas, {quality})`, `apply_frame`,
`missing_meshes`, `add_mesh`, `mesh_failed`, `set_camera`, `pointer`, `key`, `resize`, `frame`, `pick`,
`select`, `focus_point`, `labels`, `stats`, `destroy`). Extras: `apply_frame_at(bytes, t_ms)`, `set_quality`,
`camera()`, builder A's world API (`set_predict(on)`, `set_move(wx, wz, magnitude, jump)`, `local_root()`
`{pos, vel, yaw, grounded, state, predicted, lag_ms, error, snaps}`, `stream_camera(latest?)`,
`set_camera("external")` + `set_camera_pose(px, py, pz, qx, qy, qz, qw, fov)` drawn as given, `raycast(ox, oy, oz,
dx, dy, dz, max)` (-1: no hit), `project(x, y, z)` `[x, y, visible]`, `timing()` `{delay_ms, target_delay_ms,
interval_ms, clocked, offset_ms, stale_p50, stale_p90, ...}`), `pick_point(x, y)` (`{id, position: [x, y, z]}`: the nearest solid part under a canvas point,
characters and see-through parts let through, and where the ray meets it, for the app's click-to-walk), and the
module functions `version()` and `synthetic(name, parts)`. Copy `pkg/rove_render.js`,
`pkg/rove_render_bg.wasm` and `pkg/snippets/` together. A page with a Content-Security-Policy needs
`script-src 'self' 'wasm-unsafe-eval'`.

WebGPU first, WebGL2 when the browser has no working WebGPU adapter (a canvas that tried WebGPU can't give
WebGL2, so the demo retries on a fresh canvas; the app should do the same). wgpu names every limit it knows when
it asks for a WebGPU device, and browsers that don't know one refuse the device; the module keeps only the limit
names the adapter lists, so older browsers still get WebGPU.

Quality: `high` (2048 shadow map with 9 taps, 4x MSAA, clouds, Neon glow, up to 2 device pixels per CSS pixel), `medium`
(1024, 4 taps, 4x MSAA, 1.5), `low` (no shadows, no MSAA, 1); `auto` starts high and steps down after 2 seconds
under 20 fps.
