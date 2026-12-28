// Parts, meshes and characters. Appended to common.wgsl.
//
// Every part is one instance: per-instance vertex attributes (WebGL2 has no
// storage buffers in the vertex stage), drawn in batches by mesh.

@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

// Local lights (lights.rs): PointLights, SpotLights and SurfaceLights, the
// nearest few the quality allows.
struct LocalLight {
    // xyz position (a SurfaceLight: its face's centre), w Range
    pos_range: vec4<f32>,
    // rgb linear Color * Brightness (faded), w kind: 0 point, 1 spot, 2 surface
    color_kind: vec4<f32>,
    // xyz where it shines, w cos of half its Angle
    dir_cos: vec4<f32>,
    // a SurfaceLight's face: xyz first edge * half its length, w half the other edge
    extent: vec4<f32>,
}

struct Lights {
    // x lights in use, y 1 = their highlights too
    info: vec4<f32>,
    items: array<LocalLight, 32>,
}

@group(0) @binding(3) var<uniform> lights: Lights;

struct LocalLit {
    diffuse: vec3<f32>,
    specular: vec3<f32>,
}

// What the local lights add at a point: diffuse irradiance, and highlights
// (Blinn-Phong, like the sun's) when the quality has them.
fn local_lights(p: vec3<f32>, n: vec3<f32>, v: vec3<f32>, shininess: f32) -> LocalLit {
    var out = LocalLit(vec3<f32>(0.0), vec3<f32>(0.0));
    let count = min(u32(lights.info.x + 0.5), 32u);
    let highlights = lights.info.y > 0.5;
    for (var i = 0u; i < count; i = i + 1u) {
        let light = lights.items[i];
        let kind = light.color_kind.w;
        let range = light.pos_range.w;
        let dir = light.dir_cos.xyz;
        var from_light = p - light.pos_range.xyz;
        if (kind > 1.5) {
            // A SurfaceLight: from the nearest point of its face, only in front of it.
            if (dot(from_light, dir) <= 0.0) {
                continue;
            }
            let hu = length(light.extent.xyz);
            let u = light.extent.xyz / max(hu, 0.0001);
            let w = cross(dir, u);
            let nearest = light.pos_range.xyz + u * clamp(dot(from_light, u), -hu, hu) + w * clamp(dot(from_light, w), -light.extent.w, light.extent.w);
            from_light = p - nearest;
        }
        let dist = length(from_light);
        if (dist >= range) {
            continue;
        }
        let l = -from_light / max(dist, 0.0001);
        // Roblox's falloff: smooth, nothing at Range (lights.rs `falloff`).
        let x = dist / range;
        let fade = (1.0 - x * x) * (1.0 - x * x);
        var cone = 1.0;
        if (kind > 0.5) {
            let c = light.dir_cos.w;
            let along = select(dot(-l, dir), 1.0, kind > 1.5 && dist < 0.0001);
            cone = smoothstep(c, mix(c, 1.0, 0.2) + 0.01, along);
        }
        let ndl = max(dot(n, l), 0.0);
        let k = light.color_kind.rgb * (fade * cone);
        out.diffuse = out.diffuse + k * ndl;
        if (highlights) {
            let h = normalize(l + v);
            out.specular = out.specular + k * (ndl * pow(max(dot(n, h), 0.0), shininess) * (shininess + 8.0) / 25.0);
        }
    }
    return out;
}

const FLAG_SELECTED: u32 = 1u;
const FLAG_CAST_SHADOW: u32 = 2u;
const FLAG_TRUSS: u32 = 8u;
const FLAG_TEX_MULTIPLY: u32 = 16u;
const FLAG_TEX_CUTOUT: u32 = 32u;

// The textured pipelines' images (draw.rs `TexSet`): straight from Roblox's
// files, RGBA8 with premultiplied alpha, every mip level.
@group(1) @binding(0) var t_base: texture_2d<f32>;
@group(1) @binding(1) var t_pants: texture_2d<f32>;
@group(1) @binding(2) var t_shirt: texture_2d<f32>;
@group(1) @binding(3) var t_graphic: texture_2d<f32>;
@group(1) @binding(4) var t_face: texture_2d<f32>;
@group(1) @binding(5) var s_repeat: sampler;
@group(1) @binding(6) var s_clamp: sampler;

// Lighting classes (materials.rs `class`).
const CLASS_PLASTIC: u32 = 0u;
const CLASS_SMOOTH: u32 = 1u;
const CLASS_NEON: u32 = 2u;
const CLASS_GLASS: u32 = 3u;
const CLASS_METAL: u32 = 4u;
const CLASS_FORCEFIELD: u32 = 5u;
const CLASS_ICE: u32 = 6u;
const CLASS_ROUGH: u32 = 7u;
// Terrain water (terrain.rs): params.y WaterReflectance, params.w the waves
// (size in sixteenths of a stud in the high nibble, speed in the low one).
const CLASS_WATER: u32 = 8u;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // the part's rotation (unit quaternion x, y, z, w)
    @location(2) rotation: vec4<f32>,
    // the part's position
    @location(3) origin: vec3<f32>,
    // mesh space -> part space: position * scale + offset (studs)
    @location(4) scale: vec3<f32>,
    @location(5) offset: vec3<f32>,
    // sRGB colour, alpha = opacity
    @location(6) color: vec4<f32>,
    // x lighting class, y Reflectance * 255, z flags, w surface pattern
    @location(7) params: vec4<u32>,
    // texture coordinates (0, 0 = the image's top left)
    @location(8) uv: vec2<f32>,
}

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) local: vec3<f32>,
    @location(3) local_normal: vec3<f32>,
    @location(4) color: vec4<f32>,
    @location(5) @interpolate(flat) params: vec4<u32>,
    @location(6) uv: vec2<f32>,
    // where on the mesh's own unit box (-0.5 .. 0.5) the point is: a face
    // decal is projected onto the box's front
    @location(7) unit: vec3<f32>,
}

fn rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

fn part_space(v: VertexIn) -> vec3<f32> {
    return v.position * v.scale + v.offset;
}

// Water's surface: height (studs, before the size) and its slope along x and z.
fn wave(p: vec2<f32>, speed: f32) -> vec3<f32> {
    let t = frame.camera.w * (0.35 + speed * 0.05);
    var h = vec3<f32>(0.0);
    let dirs = array<vec2<f32>, 3>(vec2<f32>(0.8, 0.6), vec2<f32>(-0.55, 0.83), vec2<f32>(0.2, -0.98));
    let lengths = array<f32, 3>(19.0, 11.0, 6.5);
    for (var i = 0; i < 3; i = i + 1) {
        let k = 6.2832 / lengths[i];
        let a = 1.0 / f32(i + 1);
        let phase = dot(dirs[i], p) * k + t * sqrt(k * 9.8) * 0.6;
        h = h + vec3<f32>(a * sin(phase), a * k * cos(phase) * dirs[i].x, a * k * cos(phase) * dirs[i].y);
    }
    return h * 0.55;
}

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    let local = part_space(v);
    var world = v.origin + rotate(v.rotation, local);
    if (v.params.x == CLASS_WATER && v.normal.y > 0.5) {
        // The surface rises and falls with the waves (off on low quality: size 0).
        let size = f32(v.params.w >> 4u) / 15.0;
        world.y = world.y + wave(world.xz, f32(v.params.w & 15u) / 15.0 * 100.0).x * size;
    }
    // Normals go through the inverse scale (a flattened sphere's normals tilt).
    let s = select(v.scale, vec3<f32>(0.0001), abs(v.scale) < vec3<f32>(0.0001));
    let local_normal = normalize(v.normal / s);
    var out: VertexOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.world = world;
    out.normal = rotate(v.rotation, local_normal);
    out.local = local;
    out.local_normal = local_normal;
    out.color = v.color;
    out.params = v.params;
    out.uv = v.uv;
    out.unit = v.position;
    return out;
}

@vertex
fn vs_shadow(v: VertexIn) -> @builtin(position) vec4<f32> {
    if ((v.params.z & FLAG_CAST_SHADOW) == 0u) {
        // Outside the clip volume: the triangle is dropped.
        return vec4<f32>(0.0, 0.0, -2.0, 1.0);
    }
    let world = v.origin + rotate(v.rotation, part_space(v));
    return frame.light_proj * vec4<f32>(world, 1.0);
}

// How much sun reaches this point (1 lit .. 0 shadowed), soft-edged (PCF).
fn shadow_at(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let taps = frame.params.w;
    if (frame.light_color.w < 0.5 || taps < 0.5) {
        return 1.0;
    }
    let lp = frame.light_proj * vec4<f32>(world + n * frame.highlight.w, 1.0);
    let ndc = lp.xyz / lp.w;
    if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0 || ndc.z > 1.0 || ndc.z < 0.0) {
        return 1.0;
    }
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let depth = ndc.z - 0.0006;
    let texel = frame.params.z;
    var sum = 0.0;
    if (taps > 4.5) {
        for (var y = -1; y <= 1; y = y + 1) {
            for (var x = -1; x <= 1; x = x + 1) {
                sum = sum + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + vec2<f32>(f32(x), f32(y)) * texel * 1.2, depth);
            }
        }
        sum = sum / 9.0;
    } else {
        sum = textureSampleCompareLevel(shadow_map, shadow_sampler, uv + vec2<f32>(-0.6, -0.6) * texel, depth)
            + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + vec2<f32>(0.6, -0.6) * texel, depth)
            + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + vec2<f32>(-0.6, 0.6) * texel, depth)
            + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + vec2<f32>(0.6, 0.6) * texel, depth);
        sum = sum * 0.25;
    }
    // Fade out toward the edge of the shadowed area.
    let edge = max(abs(ndc.x), abs(ndc.y));
    return mix(sum, 1.0, smoothstep(0.82, 1.0, edge));
}

// ---------------------------------------------------------------------------
// Materials: procedural surfaces for Roblox's named materials (materials.rs
// `pattern`; no Roblox textures are shipped). Patterns live in the part's own
// space in studs, so they move with the part and keep their size whatever the
// part's size, as Roblox's material textures do.
//
// frame.light_dir.w is the detail level (materials.rs `detail_level`):
//   0 flat colour (Low),
//   1 patterns with bump from screen-space height derivatives (Medium, WebGL2),
//   2 also triplanar blending on curved surfaces and the finest octaves (High).
// Every pattern fades to its average as its features get smaller than a pixel
// (`foot` = studs per pixel), so distant surfaces don't shimmer.

const TAU: f32 = 6.2831853;
const PI: f32 = 3.14159265;

fn face_uv(p: vec3<f32>, n: vec3<f32>) -> vec2<f32> {
    let a = abs(n);
    if (a.y >= a.x && a.y >= a.z) {
        return p.xz;
    }
    if (a.x >= a.z) {
        return p.zy;
    }
    return p.xy;
}

struct Detail {
    // albedo multiplier
    tint: vec3<f32>,
    // studs above the surface (bump)
    height: f32,
    // added to the class's roughness
    rough: f32,
    // multiplies the class's metalness (rust isn't metal)
    metal: f32,
    // cracked lava's glow
    glow: f32,
}

fn plain() -> Detail {
    return Detail(vec3<f32>(1.0), 0.0, 0.0, 1.0, 0.0);
}

// 1 while features `freq` per stud are well over a pixel, 0 once they are under one.
fn fade(freq: f32, foot: f32) -> f32 {
    return 1.0 - smoothstep(0.18, 0.55, foot * freq);
}

// Centred value noise (-0.5..0.5) that fades out below a pixel.
fn vn(p: vec3<f32>, freq: f32, foot: f32) -> f32 {
    return (noise3(p * freq) - 0.5) * fade(freq, foot);
}

// Three octaves of centred noise.
fn fbm(p: vec3<f32>, freq: f32, foot: f32) -> f32 {
    return vn(p, freq, foot) + 0.5 * vn(p + vec3<f32>(5.2, 1.3, 7.1), freq * 2.03, foot) + 0.25 * vn(p + vec3<f32>(1.7, 9.2, 3.4), freq * 4.1, foot);
}

// 1 inside a line `half` studs wide around distance 0, anti-aliased over a pixel.
fn groove(dist: f32, half: f32, foot: f32) -> f32 {
    let w = max(foot, 0.0001);
    return 1.0 - smoothstep(half - w * 0.5, half + w * 0.5, dist);
}

// The height profile of a groove: a soft V at least three pixels wide on each
// side, so the bump (taken from screen-space derivatives) stays smooth.
fn ramp(dist: f32, half: f32, foot: f32) -> f32 {
    return 1.0 - smoothstep(0.0, half + max(foot * 3.0, half), dist);
}

// 0 on an edge rising to 1 three pixels (or 0.02 studs) away: for heights that
// differ from cell to cell, so they meet at the edge without a step.
fn shoulder(edge: f32, foot: f32) -> f32 {
    return smoothstep(0.0, max(foot * 3.0, 0.02), edge);
}

fn hash2(c: vec2<i32>, salt: i32) -> f32 {
    return hash3(vec3<i32>(c.x, c.y, salt));
}

// Cellular noise: x distance to the nearest point, y how far from the edge to
// the next cell (0 on the edge), z the nearest cell's random id, w a second id.
fn cells(q: vec2<f32>) -> vec4<f32> {
    let i = vec2<i32>(floor(q));
    let f = fract(q);
    var d1 = 9.0;
    var d2 = 9.0;
    var id = vec2<f32>(0.0);
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let c = i + vec2<i32>(x, y);
            let o = vec2<f32>(hash2(c, 17), hash2(c, 29)) * 0.8 + 0.1;
            let r = vec2<f32>(f32(x), f32(y)) + o - f;
            let d = dot(r, r);
            if (d < d1) {
                d2 = d1;
                d1 = d;
                id = vec2<f32>(hash2(c, 41), hash2(c, 53));
            } else if (d < d2) {
                d2 = d;
            }
        }
    }
    let a = sqrt(d1);
    return vec4<f32>(a, (sqrt(d2) - a) * 0.5, id.x, id.y);
}

// A stone-like surface of cells `size` studs across: gaps, domed tops, per-stone colour.
fn stones(c: vec4<f32>, p: vec3<f32>, size: f32, gap: f32, foot: f32, spread: f32) -> Detail {
    var d = plain();
    let edge = c.y * size;
    let k = fade(1.0 / size, foot);
    let g = groove(edge, gap, foot) * k;
    let stone = 0.8 + spread * (c.z - 0.5) * 2.0 * k + 0.08 * fbm(p, 3.0, foot);
    let warm = vec3<f32>(1.0 + 0.06 * (c.w - 0.5), 1.0, 1.0 - 0.06 * (c.w - 0.5));
    d.tint = mix(vec3<f32>(stone + 0.2) * warm, vec3<f32>(0.5), g);
    d.height = (smoothstep(0.0, size * 0.35, edge) * 0.06 * size - ramp(edge, gap, foot) * 0.03) * k + 0.01 * fbm(p, 3.0, foot);
    d.rough = g * 0.15;
    return d;
}

// How many cells a stud the cellular patterns use (0: the pattern has none),
// and how much noise warps them. One `cells` call per pattern keeps the
// shader small (drivers inline every call).
fn cell_scale(kind: u32) -> vec3<f32> {
    switch kind {
        case 7u: { return vec3<f32>(0.74, 0.74, 0.0); }
        case 14u: { return vec3<f32>(1.8, 1.8, 0.4); }
        case 15u: { return vec3<f32>(0.55, 0.55, 0.5); }
        case 16u: { return vec3<f32>(1.8, 1.8, 0.0); }
        case 17u: { return vec3<f32>(0.3, 0.75, 0.35); }
        case 23u: { return vec3<f32>(0.5, 0.5, 0.6); }
        case 26u: { return vec3<f32>(1.4, 1.4, 0.0); }
        case 27u: { return vec3<f32>(3.0, 3.0, 0.0); }
        default: { return vec3<f32>(0.0); }
    }
}

// One pattern evaluated with one set of face coordinates.
fn pattern(kind: u32, uv: vec2<f32>, p: vec3<f32>, foot: f32, fine: f32) -> Detail {
    var d = plain();
    var c = vec4<f32>(0.0);
    let cs = cell_scale(kind);
    if (cs.x > 0.0) {
        c = cells(uv * cs.xy + vec2<f32>(noise3(p * 0.6)) * cs.z);
    }
    switch kind {
        case 1u: {
            // Plastic: today's Roblox plastic is nearly flat, a faint mottle.
            d.tint = vec3<f32>(1.0 + 0.03 * vn(p, 1.7, foot) + 0.02 * vn(p, 7.0, foot) * fine);
        }
        case 2u: {
            // Wood: long streaky grain along the face, gently warped.
            let warp = noise3(p * 0.3) * 1.6 + 0.3 * noise3(vec3<f32>(uv.x * 0.35, uv.y * 3.0, p.y + p.x));
            let g = uv.y * 2.4 + warp;
            let s = 0.5 + 0.5 * sin(g * TAU);
            let rings = pow(s, 3.0) * fade(2.4, foot);
            let streak = vn(vec3<f32>(uv.x * 0.5, uv.y * 22.0, 0.5), 1.0, foot * 22.0) * fine;
            let k = 1.0 - 0.24 * rings + 0.12 * streak;
            d.tint = vec3<f32>(k * 1.06, k * 1.04, k * 1.02) * mix(vec3<f32>(1.0), vec3<f32>(0.94, 0.9, 0.86), rings);
            d.height = -rings * 0.006 + streak * 0.004;
            d.rough = 0.06;
        }
        case 3u: {
            // WoodPlanks: boards a stud wide, 4 to 6 long, staggered, with dark seams.
            let row = floor(uv.y);
            let shift = hash3(vec3<i32>(i32(row), 7, 3)) * 6.0;
            let len = 4.0 + 2.0 * hash3(vec3<i32>(i32(row), 9, 5));
            let u = uv.x + shift;
            let board = floor(u / len);
            let fu = u - board * len;
            let fv = uv.y - row;
            let k = fade(1.0, foot);
            let seam = max(groove(min(fv, 1.0 - fv), 0.03, foot), groove(min(fu, len - fu), 0.025, foot)) * k;
            let b = hash3(vec3<i32>(i32(row), i32(board), 1));
            let gp = vec3<f32>(u * 0.4, fv * 5.0 + b * 13.0, b * 7.0);
            let grain = 0.5 + 0.5 * sin((fv * 3.0 + noise3(gp) * 2.2) * TAU);
            let streak = vn(vec3<f32>(u * 0.6, fv * 26.0, b * 5.0), 1.0, foot * 26.0) * fine;
            let shade = (0.88 + 0.22 * b) * (1.0 - 0.14 * grain * fade(3.0, foot)) + 0.08 * streak;
            d.tint = mix(vec3<f32>(shade), vec3<f32>(0.42, 0.38, 0.36), seam);
            let seam_h = max(ramp(min(fv, 1.0 - fv), 0.03, foot), ramp(min(fu, len - fu), 0.025, foot)) * k;
            d.height = -seam_h * 0.03 - grain * 0.004 + streak * 0.003;
            d.rough = 0.05 + seam * 0.2;
        }
        case 4u: {
            // Brick: 2 x 2/3 stud bricks in running bond, recessed lighter mortar.
            let h = 2.0 / 3.0;
            let row = floor(uv.y / h);
            let x = uv.x * 0.5 + 0.5 * (row - 2.0 * floor(row * 0.5));
            let col = floor(x);
            let fy = (uv.y / h - row) * h;
            let fx = (x - col) * 2.0;
            let k = fade(1.5, foot);
            let mortar = max(groove(min(fy, h - fy), 0.045, foot), groove(min(fx, 2.0 - fx), 0.045, foot)) * k;
            let b = hash3(vec3<i32>(i32(row), i32(col), 5));
            let b2 = hash3(vec3<i32>(i32(row), i32(col), 6));
            let face = (0.82 + 0.24 * b) * k + (1.0 - k) * 0.94 + 0.07 * fbm(p, 4.0, foot);
            let hue = vec3<f32>(1.0 + 0.08 * (b2 - 0.5), 1.0 - 0.04 * (b2 - 0.5), 1.0 - 0.08 * (b2 - 0.5));
            d.tint = mix(vec3<f32>(face) * hue, vec3<f32>(1.32, 1.3, 1.26), mortar);
            let mortar_h = max(ramp(min(fy, h - fy), 0.045, foot), ramp(min(fx, 2.0 - fx), 0.045, foot)) * k;
            d.height = -mortar_h * 0.04 + 0.006 * fbm(p, 4.0, foot);
            d.rough = 0.04 + mortar * 0.2;
        }
        case 5u: {
            // Marble: polished, soft clouds and thin dark veins.
            let w = fbm(p, 0.35, foot) * 5.0;
            let v1 = abs(sin(p.x * 0.45 + p.y * 0.32 + p.z * 0.21 + w));
            let v2 = abs(sin(p.x * 0.2 - p.y * 0.55 + p.z * 0.37 + w * 1.3 + 1.7));
            let vein = (pow(1.0 - v1, 16.0) + 0.5 * pow(1.0 - v2, 24.0)) * fade(1.2, foot);
            let cloud = 0.04 * fbm(p, 0.8, foot);
            d.tint = vec3<f32>(0.98 + cloud - 0.32 * vein) * mix(vec3<f32>(1.0), vec3<f32>(0.96, 0.97, 1.0), vein);
            d.rough = -0.18;
        }
        case 6u: {
            // DiamondPlate: tread plate, raised bars alternating ±45 degrees.
            let s = 0.75;
            let q = uv / s;
            let ci = vec2<i32>(floor(q));
            let f = fract(q) - 0.5;
            let flip = ((ci.x + ci.y) & 1) == 1;
            let dir = select(vec2<f32>(0.7071, -0.7071), vec2<f32>(0.7071, 0.7071), flip);
            let along = dot(f, dir);
            let across = dot(f, vec2<f32>(-dir.y, dir.x));
            let e = sqrt((along * along) / 0.13 + (across * across) / 0.0049);
            let k = fade(1.0 / s, foot);
            let bar = (1.0 - smoothstep(0.8, 1.0 + foot / (s * 0.07), e)) * k;
            let brushed = vn(vec3<f32>(uv.x * 0.5, uv.y * 30.0, 0.0), 1.0, foot * 30.0) * fine;
            d.tint = vec3<f32>(0.94 + 0.16 * bar + 0.05 * brushed);
            d.height = (1.0 - smoothstep(0.5, 1.0 + 3.0 * foot / (s * 0.07), e)) * k * 0.03;
            d.rough = -0.06 * bar;
        }
        case 7u: {
            // Cobblestone: rounded stones of different sizes and shades, dark gaps.
            d = stones(c, p, 1.35, 0.06, foot, 0.14);
        }
        case 8u, 26u: {
            // Grass / LeafyGrass: patchy green, yellower in places, fine blades.
            let patches = fbm(p, 0.22, foot);
            let blades = vn(p * vec3<f32>(1.0, 0.6, 1.0), 12.0, foot) * (0.4 + 0.6 * fine) + 0.7 * vn(p, 5.0, foot) + 0.4 * vn(p, 2.2, foot);
            var t = vec3<f32>(0.98 + 0.5 * patches + 0.34 * blades);
            t = t * mix(vec3<f32>(1.0), vec3<f32>(1.14, 1.06, 0.68), smoothstep(0.05, 0.35, patches));
            d.tint = t;
            d.height = blades * 0.015;
            d.rough = 0.08;
            if (kind == 26u) {
                // LeafyGrass: clumps of leaves.
                let leaf = smoothstep(0.02, 0.12, c.y) * fade(1.4, foot);
                d.tint = d.tint * (0.86 + 0.26 * leaf * (0.6 + 0.4 * c.z));
                d.height = d.height + leaf * 0.03;
            }
        }
        case 9u: {
            // Fabric: plain weave, 4 threads a stud, a little fuzz.
            let q = uv * 4.0;
            let id = vec2<i32>(floor(q));
            let a = fract(q);
            let over = ((id.x + id.y) & 1) == 0;
            // Across the thread it is round; along it, it dips where it goes under.
            let thread = select(sin(PI * a.y) * (0.55 + 0.45 * sin(PI * a.x)), sin(PI * a.x) * (0.55 + 0.45 * sin(PI * a.y)), over);
            let k = fade(4.0, foot);
            let fuzz = vn(p, 14.0, foot) * fine;
            d.tint = vec3<f32>((0.86 + 0.16 * thread) * k + 0.94 * (1.0 - k) + 0.06 * fuzz);
            d.height = thread * 0.012 * k;
            d.rough = 0.1;
        }
        case 10u: {
            // Rock, Basalt: coarse lumps and dark cracks.
            let n = fbm(p, 0.55, foot);
            let crack = groove(abs(noise3(p * 0.7 + 3.1) - 0.5), 0.02, foot * 0.7) * fade(0.7, foot);
            d.tint = vec3<f32>(0.96 + 0.6 * n - 0.35 * crack + 0.08 * vn(p, 6.0, foot) * fine);
            d.height = n * 0.18 - ramp(abs(noise3(p * 0.7 + 3.1) - 0.5), 0.02, foot * 0.7) * fade(0.7, foot) * 0.04;
            d.rough = 0.05;
        }
        case 11u: {
            // Concrete, Limestone: blotches, fine speckle, small dark pores.
            let blot = fbm(p, 0.4, foot);
            let speck = vn(p, 9.0, foot) * fine;
            let pore = smoothstep(0.84, 0.9, noise3(p * 11.0 + 11.0)) * fade(11.0, foot);
            d.tint = vec3<f32>(0.99 + 0.22 * blot + 0.12 * speck - 0.14 * pore);
            d.height = -pore * 0.01 + speck * 0.004;
        }
        case 12u: {
            // Sand: fine grains and soft wind ripples.
            let grain = vn(p, 11.0, foot) * fine + 0.5 * vn(p, 5.0, foot);
            let rip = sin((p.x * 0.9 + p.z * 0.35 + noise3(p * 0.3) * 2.5) * TAU) * fade(0.9, foot);
            d.tint = vec3<f32>(0.97 + 0.16 * grain + 0.035 * rip + 0.1 * fbm(p, 0.15, foot));
            d.height = rip * 0.025 + grain * 0.006;
            d.rough = 0.1;
        }
        case 13u: {
            // CorrodedMetal: rust patches (orange-brown, rough, not shiny) and pits.
            let r = smoothstep(0.08, 0.26, fbm(p, 0.6, foot) + 0.12 * vn(p, 5.0, foot));
            let pit = smoothstep(0.8, 0.88, noise3(p * 7.0)) * fade(7.0, foot);
            let rust = vec3<f32>(0.95, 0.6, 0.4) * (0.42 + 0.22 * noise3(p * 3.0));
            d.tint = mix(vec3<f32>(1.0 + 0.05 * vn(p, 2.0, foot)), rust, r) * (1.0 - 0.25 * pit);
            d.height = r * 0.012 - pit * 0.015;
            d.rough = r * 0.5;
            d.metal = 1.0 - r * 0.9;
        }
        case 14u: {
            // Foil: crumpled facets that catch the light one by one.
            let k = fade(1.8, foot);
            // Each facet is a plane at its own tilt: the bump turns it as a whole.
            let tilt = (c.z - 0.5) * uv.x + (c.w - 0.5) * uv.y;
            d.tint = vec3<f32>(0.92 + 0.16 * c.z * k);
            d.height = tilt * 0.05 * k * shoulder(c.y / 1.8, foot);
        }
        case 15u: {
            // CrackedLava: dark rock plates, glowing cracks between them.
            let crack = groove(c.y / 0.55, 0.09, foot) * fade(0.55, foot);
            // (lava_cracks below draws the same cracks for the glow image.)
            d.tint = vec3<f32>(0.6 + 0.25 * c.z + 0.12 * vn(p, 3.0, foot));
            d.height = -ramp(c.y / 0.55, 0.09, foot) * fade(0.55, foot) * 0.06 + 0.02 * fbm(p, 1.5, foot);
            d.glow = crack;
            d.rough = 0.05;
        }
        case 16u: {
            // Pebble: small rounded stones packed close.
            d = stones(c, p, 0.55, 0.035, foot, 0.2);
        }
        case 17u: {
            // Slate: flat stacked shards in grey-blue layers with chipped edges.
            let k = fade(0.75, foot);
            let edge = groove(c.y / 0.75, 0.018, foot) * k;
            let layer = floor(c.z * 4.0) / 4.0;
            let flake = fbm(p * vec3<f32>(1.0, 2.5, 1.0), 1.2, foot);
            d.tint = vec3<f32>(0.88 + 0.14 * layer * k + 0.14 * flake - 0.16 * edge) * vec3<f32>(0.98, 1.0, 1.03);
            d.height = (layer * 0.03 * shoulder(c.y / 0.75, foot) - ramp(c.y / 0.75, 0.018, foot) * 0.012) * k + flake * 0.02;
            d.rough = 0.04;
        }
        case 18u: {
            // Granite: mottled, with black and white grains.
            let s = noise3(p * 16.0);
            let k = fade(16.0, foot) * (0.5 + 0.5 * fine);
            let dark = smoothstep(0.3, 0.24, s) * k;
            let light = smoothstep(0.72, 0.78, s) * k;
            let mottle = fbm(p, 0.9, foot);
            d.tint = vec3<f32>(1.0 + 0.2 * mottle - 0.42 * dark + 0.25 * light) * mix(vec3<f32>(1.0), vec3<f32>(1.04, 0.99, 0.95), smoothstep(-0.1, 0.2, mottle));
            d.height = 0.004 * (light - dark);
            d.rough = -0.1;
        }
        case 19u: {
            // Pavement: square slabs, 4 studs, with grooves; concrete inside.
            let q = uv / 4.0;
            let id = vec2<i32>(floor(q));
            let f = (q - floor(q)) * 4.0;
            let k = fade(0.25, foot);
            let gr = groove(min(min(f.x, 4.0 - f.x), min(f.y, 4.0 - f.y)), 0.06, foot) * k;
            let slab = 0.92 + 0.12 * hash2(id, 9) * k + 0.08 * fbm(p, 0.8, foot) + 0.06 * vn(p, 9.0, foot) * fine;
            d.tint = mix(vec3<f32>(slab), vec3<f32>(0.62), gr);
            d.height = -ramp(min(min(f.x, 4.0 - f.x), min(f.y, 4.0 - f.y)), 0.06, foot) * k * 0.04;
        }
        case 20u: {
            // Asphalt: dark aggregate, light and dark chips.
            let s = noise3(p * 8.0);
            let k = fade(8.0, foot);
            d.tint = vec3<f32>(0.98 + 0.12 * fbm(p, 0.3, foot) + 0.3 * smoothstep(0.72, 0.82, s) * k - 0.2 * smoothstep(0.3, 0.2, s) * k + 0.06 * vn(p, 20.0, foot) * fine);
            d.height = 0.006 * (s - 0.5) * k;
            d.rough = 0.08;
        }
        case 21u: {
            // Snow: soft drifts and a faint sparkle.
            let drift = fbm(p, 0.25, foot);
            let sparkle = smoothstep(0.9, 0.97, noise3(p * 13.0)) * fade(13.0, foot) * fine;
            d.tint = vec3<f32>(1.0 + 0.06 * drift + 0.1 * sparkle) * vec3<f32>(0.98, 0.99, 1.02);
            d.height = drift * 0.06;
            d.rough = -0.25 * sparkle;
        }
        case 22u: {
            // Metal: brushed along the face with fine scratches.
            let brushed = vn(vec3<f32>(uv.x * 0.4, uv.y * 40.0, p.x + p.z), 1.0, foot * 40.0) * fine;
            let scratch = groove(abs(noise3(vec3<f32>(uv * vec2<f32>(0.25, 2.2), 1.0)) - 0.5), 0.008, foot) * fade(2.2, foot);
            d.tint = vec3<f32>(1.0 + 0.1 * brushed + 0.07 * fbm(p, 0.5, foot) + 0.1 * scratch);
            d.height = brushed * 0.002;
            d.rough = 0.05 * scratch;
        }
        case 23u: {
            // Ice, Glacier: clear with faint white fractures.
            let crack = groove(c.y / 0.5, 0.025, foot) * fade(0.5, foot);
            let cloud = fbm(p, 0.5, foot);
            d.tint = vec3<f32>(1.0 + 0.06 * cloud + 0.28 * crack);
            d.height = cloud * 0.015 - ramp(c.y / 0.5, 0.025, foot) * fade(0.5, foot) * 0.003;
            d.rough = crack * 0.25;
        }
        case 24u: {
            // Sandstone: horizontal layers of sand.
            let band = sin((p.y * 0.8 + noise3(p * vec3<f32>(0.25, 0.8, 0.25)) * 1.6) * TAU) * fade(0.8, foot);
            let grain = vn(p, 10.0, foot) * fine + 0.5 * vn(p, 4.0, foot);
            d.tint = vec3<f32>(0.98 + 0.07 * band + 0.12 * grain) * mix(vec3<f32>(1.0), vec3<f32>(1.04, 0.98, 0.92), 0.5 + 0.5 * band);
            d.height = band * 0.015 + grain * 0.005;
            d.rough = 0.05;
        }
        case 25u: {
            // Ground, Mud: lumpy earth with darker damp patches.
            let lump = fbm(p, 0.9, foot);
            let damp = smoothstep(0.0, 0.25, fbm(p + 7.0, 0.2, foot));
            d.tint = vec3<f32>(1.02 + 0.3 * lump + 0.08 * vn(p, 8.0, foot) * fine) * (1.0 - 0.2 * damp);
            d.height = lump * 0.06;
            d.rough = -0.15 * damp;
        }
        case 27u: {
            // Salt: crystalline grains.
            let k = fade(3.0, foot);
            d.tint = vec3<f32>(0.97 + 0.1 * c.z * k + 0.05 * vn(p, 2.0, foot));
            d.height = (c.z - 0.5) * c.x * 0.02 * k * shoulder(c.y / 3.0, foot);
            d.rough = -0.12 * c.w * k;
        }
        default: {}
    }
    return d;
}

// Cracked lava's glowing cracks alone (the glow image).
fn lava_cracks(uv: vec2<f32>, p: vec3<f32>, foot: f32) -> f32 {
    let cs = cell_scale(15u);
    let c = cells(uv * cs.xy + vec2<f32>(noise3(p * 0.6)) * cs.z);
    return groove(c.y / 0.55, 0.09, foot) * fade(0.55, foot);
}

fn weigh(a: Detail, b: Detail, w: f32) -> Detail {
    return Detail(a.tint + b.tint * w, a.height + b.height * w, a.rough + b.rough * w, a.metal + b.metal * w, a.glow + b.glow * w);
}

// Flat colours (level 0); cracked lava keeps a dim glow so it still reads as
// lava. The flat shader (draw.rs `scene_source`) calls only this.
fn surface_flat(kind: u32) -> Detail {
    if (kind == 15u) {
        return Detail(vec3<f32>(0.7), 0.0, 0.0, 1.0, 0.12);
    }
    return plain();
}

// The surface detail at a point of a part. On flat faces (and below level 2)
// the face's own axis gives the coordinates; on curved surfaces at level 2
// the three axes blend (triplanar) so there are no seams where they switch.
fn surface(kind: u32, p: vec3<f32>, n: vec3<f32>, foot: f32, level: f32, curved: bool) -> Detail {
    if (kind == 0u || level < 0.5) {
        return surface_flat(kind);
    }
    let fine = select(0.0, 1.0, level > 1.5);
    let a = abs(n);
    let top = max(a.x, max(a.y, a.z));
    var w = a * a * a * a;
    w = w / (w.x + w.y + w.z);
    if (level < 1.5 || top > 0.97 || !curved) {
        // One projection: the face's own axis (also on flat faces at an angle,
        // a wedge's slope: blending there would show the pattern twice).
        w = select(select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), a.x >= a.z), vec3<f32>(0.0, 1.0, 0.0), a.y >= a.x && a.y >= a.z);
    }
    // A loop, not three calls: one copy of the pattern code in the shader.
    var d = Detail(vec3<f32>(0.0), 0.0, 0.0, 0.0, 0.0);
    var total = 0.0;
    for (var axis = 0; axis < 3; axis = axis + 1) {
        let wa = w[axis];
        if (wa > 0.02) {
            var uv = p.xy;
            if (axis == 0) {
                uv = p.zy;
            } else if (axis == 1) {
                uv = p.xz;
            }
            d = weigh(d, pattern(kind, uv, p, foot, fine), wa);
            total = total + wa;
        }
    }
    let s = 1.0 / max(total, 0.0001);
    return Detail(d.tint * s, d.height * s, d.rough * s, d.metal * s, d.glow * s);
}

// GGX specular (what Roblox's Future and ShadowMap lighting use), times pi so it
// sits with this shader's diffuse (albedo * irradiance).
fn ggx(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32) -> f32 {
    let h = normalize(l + v);
    let a = max(rough * rough, 0.002);
    let a2 = a * a;
    let ndh = max(dot(n, h), 0.0);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 0.001);
    let den = ndh * ndh * (a2 - 1.0) + 1.0;
    let dist = a2 / (PI * den * den);
    let k = a * 0.5;
    let vis = 0.25 / ((ndl * (1.0 - k) + k) * (ndv * (1.0 - k) + k));
    return min(PI * dist * vis, 40.0);
}

@fragment
fn fs_main(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return shade(in, front, to_linear(in.color.rgb), in.color.a);
}

fn unpremultiply(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.rgb / max(c.a, 0.004), c.a);
}

// Over `under` (linear), an image's straight sRGB colour by its alpha.
fn over(under: vec3<f32>, layer: vec4<f32>, weight: f32) -> vec3<f32> {
    return mix(under, to_linear(layer.rgb), clamp(layer.a * weight, 0.0, 1.0));
}

// Parts with images: the mesh's texture with its coordinates, then (character
// body parts) pants, shirt and T-shirt from the clothing template, then the
// face on the head's front, each over what is under it, so the skin (the
// part's colour) shows where the clothes are see-through. Every image is
// read first, in uniform control flow.
@fragment
fn fs_textured(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let base = unpremultiply(textureSample(t_base, s_repeat, in.uv));
    let pants = unpremultiply(textureSample(t_pants, s_clamp, in.uv));
    let shirt = unpremultiply(textureSample(t_shirt, s_clamp, in.uv));
    // The T-shirt fills the template's torso front (231, 74, 128 x 128 of 585 x 559).
    let guv = (in.uv * vec2<f32>(585.0, 559.0) - vec2<f32>(231.0, 74.0)) / 128.0;
    let graphic = unpremultiply(textureSample(t_graphic, s_clamp, guv));
    // The face: the box's front (-Z) seen from outside, its left at +X.
    let fuv = vec2<f32>(0.5 - in.unit.x, 0.5 - in.unit.y);
    let face = unpremultiply(textureSample(t_face, s_clamp, fuv));

    let flags = in.params.z;
    var albedo = to_linear(in.color.rgb);
    var alpha = in.color.a;
    if ((flags & FLAG_TEX_MULTIPLY) != 0u) {
        // SpecialMesh: the texture is the colour, VertexColor tints it.
        albedo = to_linear(base.rgb) * albedo;
        alpha = alpha * base.a;
    } else if ((flags & FLAG_TEX_CUTOUT) != 0u) {
        albedo = to_linear(base.rgb);
        alpha = alpha * base.a;
    } else {
        albedo = over(albedo, base, 1.0);
    }
    albedo = over(albedo, pants, 1.0);
    albedo = over(albedo, shirt, 1.0);
    let inside = all(guv >= vec2<f32>(0.0)) && all(guv <= vec2<f32>(1.0));
    albedo = over(albedo, graphic, select(0.0, 1.0, inside));
    var ln = in.local_normal;
    if (!front) {
        ln = -ln;
    }
    let on_front = all(fuv >= vec2<f32>(0.0)) && all(fuv <= vec2<f32>(1.0)) && in.unit.z < 0.0;
    albedo = over(albedo, face, select(0.0, smoothstep(0.05, 0.35, -ln.z), on_front));
    if ((flags & (FLAG_TEX_MULTIPLY | FLAG_TEX_CUTOUT)) != 0u && alpha < 0.3 && in.color.a > 0.99) {
        // See-through texels of an opaque part: cut out.
        discard;
    }
    // An image is the surface: no material pattern over it (kind 0).
    var flat_in = in;
    flat_in.params.w = 0u;
    return shade(flat_in, front, albedo, alpha);
}

// A mesh's own texture alone (no clothing, no face): one texture read instead of five, the
// path most textured parts take (MeshPart TextureID, FileMesh TextureId, SurfaceAppearance).
@fragment
fn fs_mesh_textured(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let base = unpremultiply(textureSample(t_base, s_repeat, in.uv));
    let flags = in.params.z;
    var albedo = to_linear(in.color.rgb);
    var alpha = in.color.a;
    if ((flags & FLAG_TEX_MULTIPLY) != 0u) {
        albedo = to_linear(base.rgb) * albedo;
        alpha = alpha * base.a;
    } else if ((flags & FLAG_TEX_CUTOUT) != 0u) {
        albedo = to_linear(base.rgb);
        alpha = alpha * base.a;
    } else {
        albedo = over(albedo, base, 1.0);
    }
    if ((flags & (FLAG_TEX_MULTIPLY | FLAG_TEX_CUTOUT)) != 0u && alpha < 0.3 && in.color.a > 0.99) {
        discard;
    }
    // An image is the surface: no material pattern over it (kind 0).
    var flat_in = in;
    flat_in.params.w = 0u;
    return shade(flat_in, front, albedo, alpha);
}

// Light, reflections, fog: everything after the surface's colour.
fn shade(in: VertexOut, front: bool, albedo_in: vec3<f32>, alpha_in: f32) -> vec4<f32> {
    let mat_class = in.params.x;
    let reflectance = f32(in.params.y) / 255.0;
    let flags = in.params.z;
    // The renderer swaps this line for a constant below its detail cap (draw.rs
    // `scene_source`), so the flat and pattern-only shaders drop the rest.
    let level = frame.light_dir.w;
    var n = normalize(in.normal);
    var ln = in.local_normal;
    if (!front) {
        n = -n;
        ln = -ln;
    }
    // Screen-space derivatives, taken here in uniform control flow: the pixel's
    // size on the part (studs), and the surface's slope for bump.
    let dlx = dpdxFine(in.local);
    let dly = dpdyFine(in.local);
    let foot = max(length(dlx), length(dly));
    // Curved where the normal turns from pixel to pixel (a radius under ~500 studs).
    let bend = length(dpdxFine(ln)) + length(dpdyFine(ln));
    // Water's params.w holds its waves, not a pattern.
    let d = surface(select(in.params.w, 0u, mat_class == CLASS_WATER), in.local, ln, foot, level, bend > foot * 0.002);
    let dwx = dpdxFine(in.world);
    let dwy = dpdyFine(in.world);
    let dhx = dpdxFine(d.height);
    let dhy = dpdyFine(d.height);
    if (level > 0.5) {
        // Bump: tilt the normal by the height's screen-space gradient (Mikkelsen's
        // surface gradient), as much as the slope says, never past grazing.
        let r1 = cross(dwy, n);
        let r2 = cross(n, dwx);
        let det = dot(dwx, r1);
        if (abs(det) > 1e-12) {
            let grad = sign(det) * (dhx * r1 + dhy * r2);
            let bent = normalize(abs(det) * n - grad);
            n = select(n, bent, dot(bent, n) > 0.2);
        }
    }
    if ((flags & FLAG_TRUSS) != 0u) {
        // A truss is a lattice: keep the bars of each 2-stud cell.
        let c = fract(face_uv(in.local, ln) * 0.5);
        let edge = min(min(c.x, 1.0 - c.x), min(c.y, 1.0 - c.y));
        if (edge > 0.09 && abs(c.x - c.y) > 0.07) {
            discard;
        }
    }
    let to_cam = frame.camera.xyz - in.world;
    let dist = length(to_cam);
    let v = to_cam / max(dist, 0.0001);
    if (mat_class == CLASS_WATER) {
        return water(in, n, v, dist);
    }
    var albedo = albedo_in * d.tint;
    var alpha = alpha_in;

    var rough = 0.55;
    var spec = 0.5;
    var metal = 0.0;
    var emissive = vec3<f32>(0.0);
    switch mat_class {
        case 1u: {
            rough = 0.34;
            spec = 0.6;
        }
        case 2u: {
            // Neon glows in its own colour and barely takes light.
            emissive = albedo * 2.6;
            albedo = albedo * 0.12;
            rough = 0.3;
            spec = 0.2;
        }
        case 3u: {
            rough = 0.04;
            spec = 1.0;
        }
        case 4u: {
            rough = 0.3;
            spec = 1.0;
            metal = 0.9 * d.metal;
        }
        case 6u: {
            rough = 0.1;
            spec = 0.9;
        }
        case 7u: {
            rough = 0.85;
            spec = 0.25;
        }
        default: {}
    }
    rough = clamp(rough + d.rough, 0.03, 1.0);
    // Reflectance makes any material a mirror in Roblox: smoother as it rises.
    rough = mix(rough, 0.04, reflectance);
    emissive = emissive + vec3<f32>(1.0, 0.36, 0.06) * d.glow * 2.2;

    let l = frame.light_dir.xyz;
    let ndl = max(dot(n, l), 0.0);
    var shadow = 1.0;
    if (ndl > 0.0) {
        shadow = shadow_at(in.world, normalize(in.normal) * select(-1.0, 1.0, front));
    }
    let hemi = n.y * 0.5 + 0.5;
    let ambient = frame.ambient.rgb * 0.6 + frame.outdoor.rgb * mix(0.55, 1.0, hemi);
    let sky_light = mix(frame.horizon.rgb, frame.zenith.rgb, hemi) * frame.ambient.w * 0.3;
    let sun = frame.light_color.rgb * ndl * shadow;
    let shininess = exp2(11.0 * (1.0 - rough) + 1.0);
    let local = local_lights(in.world, n, v, shininess);
    var color = albedo * (sun + ambient + sky_light + local.diffuse) * (1.0 - metal * 0.9);

    // Sun highlight (GGX, Schlick Fresnel) and sky reflections.
    let ndv = max(dot(n, v), 0.0);
    let fresnel = pow(1.0 - ndv, 5.0);
    let f0 = mix(vec3<f32>(0.04 * spec), albedo, metal);
    // Grazing-angle Fresnel only on smooth surfaces: a rough baseplate seen
    // toward the sun keeps its colour instead of turning into a white glare.
    let fr = f0 + (vec3<f32>(1.0) - f0) * fresnel * spec * pow(1.0 - rough, 3.0) * 0.5;
    let highlight = ggx(n, v, l, rough);
    color = color + frame.light_color.rgb * fr * highlight * ndl * shadow + local.specular * fr;
    // What the surface reflects: the sky, blurred toward its average as it gets rougher.
    let r = reflect(-v, n);
    let sky_avg = mix(frame.horizon.rgb, frame.zenith.rgb, 0.5 + 0.5 * clamp(r.y, -1.0, 1.0) * 0.6);
    let env = mix(sky_color(r), sky_avg, smoothstep(0.1, 0.7, rough));
    let gloss = 1.0 - rough * 0.85;
    let shine = clamp((metal * 0.75 + fresnel * spec * 0.6) * frame.outdoor.w * gloss, 0.0, 1.0);
    let mirror = clamp(reflectance * (1.0 - 0.3 * fresnel) + fresnel * reflectance + shine * 0.6, 0.0, 1.0);
    color = mix(color, env * mix(vec3<f32>(1.0), albedo, metal), mirror);
    color = color + emissive;

    if (mat_class == CLASS_GLASS) {
        // Glass gets more opaque at grazing angles and where it shines.
        alpha = clamp(alpha + fresnel * 0.55 + highlight * fresnel * 0.05 + reflectance * 0.3, 0.0, 1.0);
    }
    if (mat_class == CLASS_FORCEFIELD) {
        let t = frame.camera.w;
        let band = 0.5 + 0.5 * sin(in.local.y * 2.5 - t * 2.2 + noise3(in.local * 1.3) * 4.0);
        let rim = pow(1.0 - ndv, 2.0);
        color = to_linear(in.color.rgb) * (0.5 + 1.8 * rim + 0.6 * band);
        alpha = clamp((0.12 + 0.65 * rim + 0.18 * band) * max(in.color.a, 0.3) * 1.6, 0.0, 1.0);
    }
    if ((flags & FLAG_SELECTED) != 0u) {
        color = mix(color, frame.highlight.rgb, 0.22) + frame.highlight.rgb * 0.25 * pow(1.0 - ndv, 2.0);
    }
    color = mix(color, frame.fog_color.rgb, fog_amount(dist));
    return vec4<f32>(finish(color), alpha);
}

// Terrain water: its colour lit like a surface, the sky reflected by the
// Fresnel term (WaterReflectance), the sun's glint, ripples from the waves,
// more opaque at grazing angles.
fn water(in: VertexOut, face: vec3<f32>, v: vec3<f32>, dist: f32) -> vec4<f32> {
    let size = f32(in.params.w >> 4u) / 15.0;
    let speed = f32(in.params.w & 15u) / 15.0 * 100.0;
    var n = face;
    if (abs(face.y) > 0.3) {
        // Ripples: the waves' slope plus finer detail, fading with distance.
        let w = wave(in.world.xz, speed) * (0.25 + size * 1.5);
        let fine = wave(in.world.zx * 2.7 + vec2<f32>(13.0, 7.0), speed * 1.6) * (0.08 + size * 0.4);
        let fade = 1.0 - smoothstep(80.0, 600.0, dist);
        n = normalize(face + sign(face.y) * vec3<f32>(-(w.y + fine.z), 0.0, -(w.z + fine.y)) * fade);
    }
    let albedo = to_linear(in.color.rgb);
    let l = frame.light_dir.xyz;
    let ndl = max(dot(n, l), 0.0);
    var shadow = 1.0;
    if (ndl > 0.0) {
        shadow = shadow_at(in.world, face);
    }
    let ambient = frame.ambient.rgb * 0.6 + frame.outdoor.rgb * 0.9;
    var color = albedo * (ambient + frame.light_color.rgb * (0.35 + 0.65 * ndl) * shadow);
    let ndv = max(dot(n, v), 0.0);
    let fresnel = 0.02 + 0.98 * pow(1.0 - ndv, 5.0);
    let reflectance = f32(in.params.y) / 255.0;
    let sky = sky_color(reflect(-v, n));
    color = mix(color, sky, clamp(fresnel * reflectance * 0.9 + 0.05 * reflectance, 0.0, 1.0));
    let h = normalize(l + v);
    // A small sharp glint: the ripples break it into sparkles rather than a soft patch.
    color = color + frame.light_color.rgb * pow(max(dot(n, h), 0.0), 1600.0) * 4.0 * shadow * reflectance;
    let alpha = clamp(in.color.a + fresnel * (1.0 - in.color.a) * reflectance, 0.0, 1.0);
    color = mix(color, frame.fog_color.rgb, fog_amount(dist));
    return vec4<f32>(finish(color), alpha);
}

// The glow image (high quality): Neon and lava cracks in their colour, everything
// else black so walls still hide what glows behind them.
@fragment
fn fs_glow(in: VertexOut) -> @location(0) vec4<f32> {
    let foot = max(length(dpdx(in.local)), length(dpdy(in.local)));
    var glow = vec3<f32>(0.0);
    if (in.params.x == CLASS_NEON) {
        glow = to_linear(in.color.rgb);
    }
    if (in.params.w == 15u) {
        glow = vec3<f32>(1.0, 0.36, 0.06) * lava_cracks(face_uv(in.local, in.local_normal), in.local, foot);
    }
    glow = glow * (1.0 - fog_amount(length(frame.camera.xyz - in.world)));
    return vec4<f32>(glow, 1.0);
}

// Neon halos (below High, where the bloom passes don't run): one camera-facing
// sprite per glowing part, through its centre, a little bigger than its box.
// Each pixel glows by how far its point on the sprite is from the part's box,
// so a long strip gets a long glow. Depth-tested (walls hide it), added on.
struct HaloIn {
    @location(2) rotation: vec4<f32>,
    @location(3) origin: vec3<f32>,
    // the part's half size
    @location(4) half: vec3<f32>,
    // x 1 = a ball (its glow is round, not its box's)
    @location(5) shape: vec3<f32>,
    @location(6) color: vec4<f32>,
    @location(7) params: vec4<u32>,
}

struct HaloOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) origin: vec3<f32>,
    @location(2) @interpolate(flat) rotation: vec4<f32>,
    @location(3) @interpolate(flat) half: vec3<f32>,
    @location(4) @interpolate(flat) color_spread: vec4<f32>,
}

fn halo_spread(half: vec3<f32>) -> f32 {
    return clamp(0.5 + 0.18 * max(max(half.x, half.y), half.z), 0.6, 3.0);
}

@vertex
fn vs_halo(@builtin(vertex_index) index: u32, h: HaloIn) -> HaloOut {
    var corners = array<vec2<f32>, 6>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
    let corner = corners[index % 6u];
    let to_cam = normalize(frame.camera.xyz - h.origin + vec3<f32>(0.0, 0.0001, 0.0));
    var right = cross(vec3<f32>(0.0, 1.0, 0.0), to_cam);
    if (dot(right, right) < 0.000001) {
        right = vec3<f32>(1.0, 0.0, 0.0);
    }
    right = normalize(right);
    let up = cross(to_cam, right);
    let spread = halo_spread(abs(h.half));
    let size = length(h.half) + spread * 2.0;
    let world = h.origin + (right * corner.x + up * corner.y) * size;
    var out: HaloOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.world = world;
    out.origin = h.origin;
    out.rotation = h.rotation;
    out.half = select(h.half, vec3<f32>(-min(min(h.half.x, h.half.y), h.half.z)), h.shape.x > 0.5);
    out.color_spread = vec4<f32>(to_linear(h.color.rgb), spread);
    return out;
}

@fragment
fn fs_halo(in: HaloOut) -> @location(0) vec4<f32> {
    // The point's distance from the part's box, in the part's space.
    let q = in.rotation;
    let inv = vec4<f32>(-q.xyz, q.w);
    let local = rotate(inv, in.world - in.origin);
    var outside = length(max(abs(local) - in.half, vec3<f32>(0.0)));
    if (in.half.x < 0.0) {
        // A ball: from its sphere (half holds minus its radius).
        outside = max(length(local) + in.half.x, 0.0);
    }
    let d = outside / in.color_spread.w;
    // Gone well inside the sprite's edge (2 spreads out), so its square never shows.
    let edge = clamp(1.0 - d * 0.5, 0.0, 1.0);
    let k = (exp(-d * d * 2.5) * 0.7 + exp(-d * 2.0) * 0.3) * edge * edge;
    let fog = 1.0 - fog_amount(length(frame.camera.xyz - in.origin));
    let g = vec3<f32>(1.0) - exp(-in.color_spread.rgb * k * fog * 1.4);
    if (frame.params.y > 0.5) {
        // The target holds sRGB the shaders encoded.
        return vec4<f32>(pow(g, vec3<f32>(1.0 / 2.2)) * 0.42 * edge, 0.0);
    }
    return vec4<f32>(g * 0.3, 0.0);
}
