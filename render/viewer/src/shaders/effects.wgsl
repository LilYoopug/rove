// Particles (instanced quads) and ribbons (beams, trails). Appended to common.wgsl.
//
// Both write premultiplied colour (blend One, OneMinusSrcAlpha): LightEmission
// 0 is ordinary alpha blending, 1 adds the light. The shapes are drawn here,
// no image: a soft puff, Roblox's four-point sparkle, a flame tongue, a smoke
// puff, a plain square; ribbons solid or soft across.

struct ParticleIn {
    @location(0) corner: vec2<f32>,
    @location(1) center: vec3<f32>,
    @location(2) rotation: f32,
    @location(3) axis: vec3<f32>,
    @location(4) brightness: f32,
    @location(5) size: vec2<f32>,
    // sRGB colour and opacity
    @location(6) color: vec4<f32>,
    // sprite (bit 7: plain), orientation, LightEmission * 255, LightInfluence * 255
    @location(7) params: vec4<u32>,
}

struct FxOut {
    @builtin(position) clip: vec4<f32>,
    // the quad from -1 to 1 (particles); u along, v across 0..1 (ribbons)
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
    @location(3) @interpolate(flat) params: vec4<u32>,
    // x brightness, y a number of the particle's own (noise phase)
    @location(4) @interpolate(flat) extra: vec2<f32>,
}

fn unproject(ndc: vec2<f32>) -> vec3<f32> {
    let p = frame.inv_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    return p.xyz / p.w;
}

@vertex
fn vs_particle(v: ParticleIn) -> FxOut {
    var out: FxOut;
    let mid = unproject(vec2<f32>(0.0, 0.0));
    var right = normalize(unproject(vec2<f32>(1.0, 0.0)) - mid);
    var up = normalize(unproject(vec2<f32>(0.0, 1.0)) - mid);
    let to_cam = normalize(frame.camera.xyz - v.center + vec3<f32>(0.0, 0.00001, 0.0));
    let axis = normalize(v.axis + vec3<f32>(0.0, 0.00001, 0.0));
    switch v.params.y {
        case 1u: {
            // FacingCameraWorldUp: upright, turned to the camera.
            let r = cross(vec3<f32>(0.0, 1.0, 0.0), to_cam);
            if (dot(r, r) > 0.0001) {
                right = normalize(r);
                up = vec3<f32>(0.0, 1.0, 0.0);
            }
        }
        case 2u: {
            // VelocityParallel: up along the motion, facing the camera as far as it can.
            let r = cross(axis, to_cam);
            if (dot(r, r) > 0.0001) {
                right = normalize(r);
                up = axis;
            }
        }
        case 3u: {
            // VelocityPerpendicular: flat across the motion.
            var side = vec3<f32>(0.0, 1.0, 0.0);
            if (abs(axis.y) > 0.9) {
                side = vec3<f32>(1.0, 0.0, 0.0);
            }
            right = normalize(cross(side, axis));
            up = cross(axis, right);
        }
        default: {}
    }
    let c = cos(v.rotation);
    let s = sin(v.rotation);
    let k = vec2<f32>(v.corner.x * c - v.corner.y * s, v.corner.x * s + v.corner.y * c);
    let world = v.center + right * k.x * v.size.x + up * k.y * v.size.y;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.uv = v.corner;
    out.color = v.color;
    out.world = world;
    out.params = v.params;
    out.extra = vec2<f32>(v.brightness, fract(dot(v.center, vec3<f32>(0.173, 0.311, 0.227))) * 64.0);
    return out;
}

struct RibbonIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<u32>,
    @location(4) brightness: f32,
}

@vertex
fn vs_ribbon(v: RibbonIn) -> FxOut {
    var out: FxOut;
    out.clip = frame.view_proj * vec4<f32>(v.position, 1.0);
    out.uv = v.uv;
    out.color = v.color;
    out.world = v.position;
    out.params = v.params;
    out.extra = vec2<f32>(v.brightness, 0.0);
    return out;
}

// The colour an effect shows: unlit by LightEmission/LightInfluence rules, in fog, premultiplied.
fn shade(color: vec4<f32>, params: vec4<u32>, brightness: f32, world: vec3<f32>, cover: f32) -> vec4<f32> {
    let emission = f32(params.z) / 255.0;
    let influence = f32(params.w) / 255.0;
    var c = to_linear(color.rgb) * brightness;
    // The light around it, about what a surface turned half to the sun gets.
    let lit = frame.light_color.rgb * 0.35 + frame.ambient.rgb * 0.6 + frame.outdoor.rgb * 0.8;
    c = mix(c, c * lit, influence);
    let f = fog_amount(length(frame.camera.xyz - world));
    c = mix(c, frame.fog_color.rgb, f * (1.0 - emission));
    let a = clamp(color.a * cover * (1.0 - f * emission), 0.0, 1.0);
    return vec4<f32>(finish(c) * a, a * (1.0 - emission));
}

@fragment
fn fs_particle(in: FxOut) -> @location(0) vec4<f32> {
    let p = in.uv;
    let r2 = dot(p, p);
    if (r2 >= 1.0 && (in.params.x & 15u) != 4u) {
        discard;
    }
    let plain = (in.params.x & 128u) != 0u;
    let seed = in.extra.y;
    var cover = 0.0;
    var color = in.color;
    switch in.params.x & 15u {
        case 1u: {
            // Roblox's default particle: a bright core and four rays.
            let ax = abs(p.x);
            let ay = abs(p.y);
            let rays = max(exp(-ax * 11.0) * (1.0 - ay), exp(-ay * 11.0) * (1.0 - ax));
            let core = exp(-r2 * 10.0);
            cover = clamp(core + rays * 0.9, 0.0, 1.0) * (1.0 - r2 * r2);
        }
        case 2u: {
            // A flame tongue: wide at the bottom, licking up, hot in the middle.
            let q = vec2<f32>(p.x * (1.25 + p.y * 0.45), p.y + 0.15);
            let d = length(q);
            var edge = 1.0 - smoothstep(0.35, 0.95, d);
            if (!plain) {
                let n = noise3(vec3<f32>(p.x * 2.6, p.y * 2.0 - frame.camera.w * 1.7, seed));
                edge = clamp((edge - 0.35 * (1.0 - n)) * 1.6, 0.0, 1.0);
            }
            cover = clamp(edge, 0.0, 1.0);
            let heat = 1.0 - smoothstep(0.0, 0.6, d);
            color = vec4<f32>(mix(color.rgb, vec3<f32>(1.0, 0.9, 0.6), heat * 0.15), color.a);
        }
        case 3u: {
            // A smoke puff: round, lumpy, soft.
            var edge = 1.0 - smoothstep(0.2, 1.0, sqrt(r2));
            if (!plain) {
                let n = noise3(vec3<f32>(p * 1.7, seed));
                edge = edge * (0.5 + 0.7 * n);
            }
            cover = clamp(edge, 0.0, 1.0);
        }
        case 4u: {
            // No image: a plain square.
            cover = 1.0;
        }
        default: {
            // A soft round puff.
            let k = 1.0 - r2;
            cover = k * k;
        }
    }
    if (cover <= 0.002) {
        discard;
    }
    return shade(color, in.params, in.extra.x, in.world, cover);
}

@fragment
fn fs_ribbon(in: FxOut) -> @location(0) vec4<f32> {
    let v = clamp(in.uv.y, 0.0, 1.0);
    let step = max(fwidth(in.uv.y), 0.0001);
    var cover = 1.0;
    if (in.params.x == 1u) {
        // An image not drawn yet: soft across, brightest in the middle.
        let x = 2.0 * v - 1.0;
        let k = 1.0 - x * x;
        cover = k * k;
    } else {
        // Solid, its long edges smoothed over about a pixel.
        let edge = min(v, 1.0 - v);
        cover = clamp(edge / step + 0.5, 0.0, 1.0);
    }
    return shade(in.color, in.params, in.extra.x, in.world, cover);
}
