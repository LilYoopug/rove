// In-world GUIs (gui.rs): BillboardGui and SurfaceGui boxes and text. Appended
// to common.wgsl. One instance per quad; the quad's corners come from the
// vertex index. Boxes are rounded rectangles drawn by their distance; glyphs
// read the signed-distance atlas. Colours are drawn as given (GUIs aren't
// tone-mapped or fogged), times the GUI's light.

@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;

struct GuiIn {
    @builtin(vertex_index) index: u32,
    @location(0) origin: vec3<f32>,
    @location(1) axis_x: vec3<f32>,
    @location(2) axis_y: vec3<f32>,
    @location(3) rect: vec4<f32>,
    @location(4) clip: vec4<f32>,
    @location(5) tex: vec4<f32>,
    @location(6) color: vec4<f32>,
    @location(7) params: vec4<f32>,
}

struct GuiOut {
    @builtin(position) position: vec4<f32>,
    // canvas pixels
    @location(0) px: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) rect: vec4<f32>,
    @location(4) clip: vec4<f32>,
    // x kind, y glyph edge, z light, w border hole
    @location(5) params: vec4<f32>,
    @location(6) radius: f32,
}

@vertex
fn vs_gui(v: GuiIn) -> GuiOut {
    // Two triangles: 0 1 2, 2 1 3 over the corners (0,0) (1,0) (0,1) (1,1).
    var corners = array<vec2<f32>, 6>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0));
    let c = corners[v.index % 6u];
    // Glyph quads keep their own size; boxes grow by a pixel so their soft edge isn't cut.
    var grow = 0.0;
    if (v.params.x < 0.5) {
        grow = 1.0;
    }
    let lo = v.rect.xy - vec2<f32>(grow);
    let hi = v.rect.zw + vec2<f32>(grow);
    let px = mix(lo, hi, c);
    let world = v.origin + v.axis_x * px.x + v.axis_y * px.y;
    var out: GuiOut;
    out.position = frame.view_proj * vec4<f32>(world, 1.0);
    out.px = px;
    // A glyph's atlas texels across the quad (v grows down, as the canvas does).
    out.uv = mix(v.tex.xy, v.tex.zw, c);
    out.color = v.color;
    out.rect = v.rect;
    out.clip = v.clip;
    out.params = v.params;
    out.radius = v.tex.x;
    return out;
}

// Distance from a point to a rounded box (negative inside).
fn rounded_box(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - (half - vec2<f32>(r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs_gui(in: GuiOut) -> @location(0) vec4<f32> {
    // Sampling and screen rates first, in uniform control flow.
    let field = textureSample(atlas, atlas_sampler, in.uv).r;
    let texel_rate = length(fwidth(in.uv * vec2<f32>(textureDimensions(atlas))));
    let px_rate = length(fwidth(in.px));
    if (in.px.x < in.clip.x || in.px.y < in.clip.y || in.px.x > in.clip.z || in.px.y > in.clip.w) {
        discard;
    }
    var alpha = in.color.a;
    if (in.params.x < 0.5) {
        // A box: its distance in canvas pixels, a screen pixel of soft edge.
        let half = (in.rect.zw - in.rect.xy) * 0.5;
        let centre = (in.rect.xy + in.rect.zw) * 0.5;
        let r = clamp(in.radius, 0.0, min(half.x, half.y));
        let d = rounded_box(in.px - centre, half, r);
        let aa = max(px_rate * 0.7, 1e-4);
        var cover = clamp(0.5 - d / aa, 0.0, 1.0);
        if (in.params.w > 0.0) {
            // An outline: the box less its inside.
            let inner = rounded_box(in.px - centre, half - vec2<f32>(in.params.w), max(r - in.params.w, 0.0));
            cover = cover * clamp(0.5 + inner / aa, 0.0, 1.0);
        }
        alpha = alpha * cover;
    } else {
        // A glyph: the field's value against its edge (0.5 = the outline; the
        // field moves 1/6 a texel), anti-aliased over about a screen pixel.
        let w = clamp(texel_rate * 0.09, 0.01, 0.25);
        alpha = alpha * smoothstep(in.params.y - w, in.params.y + w, field);
    }
    if (alpha <= 0.002) {
        discard;
    }
    var c = in.color.rgb * in.params.z;
    if (frame.params.y < 0.5) {
        // The target is an sRGB format: it wants linear values.
        c = to_linear(c);
    }
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), alpha);
}
