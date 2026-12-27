//! Local lights: the place's PointLights, SpotLights and SurfaceLights.
//!
//! The stream sends every light that is on near its focus (`Record::Light`,
//! cap `lights`); each frame the view places them (a light in a part follows
//! the part as drawn, smoothed or predicted), drops those that can't reach
//! anything on screen, and keeps the most important few for the shaders: the
//! nearest to the camera, as many as the quality allows (`Quality::max_lights`).
//! Lights fade out by distance and near the budget's cut (the last ones in
//! dim before they swap with the next), so moving around never pops a light.
//!
//! The shading is forward: one uniform block of at most [`MAX_LIGHTS`] lights
//! (2 KiB, inside WebGL2's 16 KiB) that every lit fragment loops over. The
//! falloff is Roblox's smooth fade to zero at `Range`; SpotLights and
//! SurfaceLights light a cone (`Angle`) out of their `Face`; a SurfaceLight
//! lights from the whole face (the nearest point of it), not from its centre.
//! Light `Shadows` are not drawn (light passes through walls, as it does in
//! Roblox with Shadows off).

use crate::lighting::linear;
use crate::Quality;
use glam::{Mat4, Quat, Vec3, Vec4};
use rove_scene_format::{Light, LightKind};

/// Lights the shaders hold at most (High quality).
pub const MAX_LIGHTS: usize = 32;

/// One light as the shaders read it (`Lights.items`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuLight {
    /// xyz position (a SurfaceLight: its face's centre), w Range.
    pub pos_range: [f32; 4],
    /// rgb linear Color * Brightness * the fade, w kind (0 point, 1 spot, 2 surface).
    pub color_kind: [f32; 4],
    /// xyz the direction it shines (spot, surface), w cos of half the Angle.
    pub dir_cos: [f32; 4],
    /// A SurfaceLight's face: xyz its first edge's direction times half its
    /// length, w half the other edge's length.
    pub extent: [f32; 4],
}

/// The shaders' `Lights` block (shaders/scene.wgsl): 2064 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LightUniforms {
    /// x lights in use, y 1 = their highlights too, z, w unused.
    pub info: [f32; 4],
    pub items: [GpuLight; MAX_LIGHTS],
}

impl Default for LightUniforms {
    fn default() -> Self {
        LightUniforms { info: [0.0; 4], items: [GpuLight::default(); MAX_LIGHTS] }
    }
}

impl LightUniforms {
    pub fn count(&self) -> usize {
        self.info[0] as usize
    }
}

/// A light placed in the world this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub id: u32,
    pub kind: LightKind,
    pub position: Vec3,
    /// Where it shines (unit; spot and surface lights).
    pub dir: Vec3,
    /// Linear colour times brightness.
    pub color: Vec3,
    pub range: f32,
    pub cos_half: f32,
    /// A SurfaceLight's face: one edge's direction (unit) and the half sizes.
    pub edge: Vec3,
    pub half: [f32; 2],
}

/// `Enum.NormalId` as a direction in the part's space (Right, Top, Back, Left, Bottom, Front).
pub fn face_normal(face: u8) -> Vec3 {
    match face {
        0 => Vec3::X,
        1 => Vec3::Y,
        2 => Vec3::Z,
        3 => Vec3::NEG_X,
        4 => Vec3::NEG_Y,
        _ => Vec3::NEG_Z,
    }
}

/// The light at `pose` (the part's as drawn times the light's own, or the
/// light's world pose); `size` is the part's (a SurfaceLight's face).
pub fn place(id: u32, light: &Light, position: Vec3, rotation: Quat, size: Vec3) -> Option<Placed> {
    let brightness = light.brightness.clamp(0.0, 40.0);
    let range = light.range.clamp(0.0, 60.0);
    if brightness <= 0.0 || range <= 0.05 || !position.is_finite() || light.color == [0, 0, 0] {
        return None;
    }
    let color = linear(light.color.map(|c| c as f32 / 255.0)) * brightness;
    let local = face_normal(light.face);
    let dir = (rotation * local).normalize_or(Vec3::NEG_Z);
    let angle = light.angle.clamp(0.0, 180.0);
    let mut placed = Placed { id, kind: light.kind, position, dir, color, range, cos_half: (angle * 0.5).to_radians().cos(), edge: Vec3::X, half: [0.0, 0.0] };
    match light.kind {
        LightKind::PointLight => placed.cos_half = -2.0,
        LightKind::SpotLight => {}
        LightKind::SurfaceLight => {
            // The face's centre and its two edges, in the part's space.
            let half = size.abs() * 0.5;
            let (u, v) = match light.face % 3 {
                0 => (Vec3::Z, Vec3::Y),
                1 => (Vec3::X, Vec3::Z),
                _ => (Vec3::X, Vec3::Y),
            };
            placed.position = position + rotation * (local * half);
            placed.edge = (rotation * u).normalize_or(Vec3::X);
            placed.half = [u.dot(half), v.dot(half)];
        }
    }
    Some(placed)
}

/// How far the light's reach is from the camera (0 inside it).
fn gap(l: &Placed, eye: Vec3) -> f32 {
    let reach = l.range + l.half[0].max(l.half[1]);
    (l.position.distance(eye) - reach).max(0.0)
}

/// What the budget keeps first (lower first): the light's distance from a
/// point a little ahead of the camera (where most of what is on screen is),
/// less half its reach, so the lights nearest what is seen win, and a big
/// light a little further away still beats a small one.
fn rank(l: &Placed, ahead: Vec3) -> f32 {
    l.position.distance(ahead) - 0.5 * (l.range + l.half[0].max(l.half[1]))
}

/// Studs ahead of the camera the budget ranks lights from.
pub const RANK_AHEAD: f32 = 12.0;

/// The light's sphere of reach is (partly) inside the view: in front of the
/// camera and within the four sides of the frustum.
fn visible(l: &Placed, planes: &[Vec4; 5]) -> bool {
    let r = l.range + l.half[0].max(l.half[1]);
    let p = l.position.extend(1.0);
    planes.iter().all(|plane| plane.dot(p) >= -r * plane.truncate().length())
}

/// The view's side and near planes (pointing in), from its view-projection.
pub fn frustum_planes(view_proj: Mat4) -> [Vec4; 5] {
    let r = [view_proj.row(0), view_proj.row(1), view_proj.row(2), view_proj.row(3)];
    // Reverse Z: near is where z = w.
    [r[3] + r[0], r[3] - r[0], r[3] + r[1], r[3] - r[1], r[3] - r[2]]
}

/// Studs of camera distance over which the last lights in the budget fade
/// out before the next ones take their place.
const SWAP_FADE: f32 = 12.0;

/// The lights the shaders draw this frame: those that can light something on
/// screen, nearest the camera first, at most `quality.max_lights()`, each
/// faded by its distance and by how near it is to being cut.
pub fn select(placed: &mut [Placed], eye: Vec3, look: Vec3, view_proj: Mat4, quality: Quality) -> LightUniforms {
    let mut out = LightUniforms::default();
    let budget = quality.max_lights().min(MAX_LIGHTS);
    let reach = quality.light_reach();
    if budget == 0 || placed.is_empty() {
        return out;
    }
    let planes = frustum_planes(view_proj);
    let ahead = eye + look.normalize_or_zero() * RANK_AHEAD;
    let mut ranked: Vec<(f32, f32, usize)> = placed.iter().enumerate().filter(|(_, l)| visible(l, &planes)).map(|(i, l)| (rank(l, ahead), gap(l, eye), i)).filter(|r| r.1 < reach).collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(placed[a.2].id.cmp(&placed[b.2].id)));
    // The first one cut: the last kept ones dim toward it.
    let cut = ranked.get(budget).map(|r| r.0);
    let mut n = 0;
    for &(score, d, i) in ranked.iter().take(budget) {
        let l = &placed[i];
        let mut fade = 1.0 - smoothstep(reach * 0.7, reach, d);
        if let Some(c) = cut {
            fade *= ((c - score) / SWAP_FADE).clamp(0.0, 1.0);
        }
        if fade <= 0.001 {
            continue;
        }
        let kind = match l.kind {
            LightKind::PointLight => 0.0,
            LightKind::SpotLight => 1.0,
            LightKind::SurfaceLight => 2.0,
        };
        let c = l.color * fade;
        out.items[n] = GpuLight {
            pos_range: [l.position.x, l.position.y, l.position.z, l.range],
            color_kind: [c.x, c.y, c.z, kind],
            dir_cos: [l.dir.x, l.dir.y, l.dir.z, l.cos_half],
            extent: [l.edge.x * l.half[0], l.edge.y * l.half[0], l.edge.z * l.half[0], l.half[1]],
        };
        n += 1;
    }
    out.info = [n as f32, if quality >= Quality::Medium { 1.0 } else { 0.0 }, 0.0, 0.0];
    out
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The share of a light that reaches `distance` studs (Roblox's smooth fade
/// to nothing at `range`); the shaders use the same curve.
pub fn falloff(distance: f32, range: f32) -> f32 {
    if range <= 0.0 {
        return 0.0;
    }
    let x = (distance / range).clamp(0.0, 1.0);
    let w = 1.0 - x * x;
    w * w
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_scene_format::Pose;

    fn light(kind: LightKind) -> Light {
        Light { kind, flags: 0, part: 0, pose: Pose::IDENTITY, color: [255, 255, 255], brightness: 1.0, range: 16.0, angle: 90.0, face: 5 }
    }

    fn camera() -> Mat4 {
        Mat4::perspective_infinite_reverse_rh(70f32.to_radians(), 16.0 / 9.0, 0.1) * Mat4::look_at_rh(Vec3::new(0.0, 5.0, 20.0), Vec3::new(0.0, 0.0, 0.0), Vec3::Y)
    }

    #[test]
    fn the_layout_is_what_the_shader_reads() {
        assert_eq!(std::mem::size_of::<GpuLight>(), 64);
        assert_eq!(std::mem::size_of::<LightUniforms>(), 16 + 64 * MAX_LIGHTS);
        assert!(std::mem::size_of::<LightUniforms>() < 16 * 1024, "inside WebGL2's uniform block size");
    }

    #[test]
    fn falloff_is_smooth_and_ends_at_the_range() {
        assert_eq!(falloff(0.0, 8.0), 1.0);
        assert_eq!(falloff(8.0, 8.0), 0.0);
        assert_eq!(falloff(20.0, 8.0), 0.0);
        let half = falloff(4.0, 8.0);
        assert!((half - 0.5625).abs() < 1e-6);
        let mut last = 1.0;
        for i in 1..=80 {
            let f = falloff(i as f32 * 0.1, 8.0);
            assert!(f <= last);
            last = f;
        }
    }

    #[test]
    fn spot_and_surface_lights_shine_out_of_their_face() {
        let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let spot = place(1, &Light { face: 1, angle: 60.0, ..light(LightKind::SpotLight) }, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE).unwrap();
        assert!((spot.dir - Vec3::Y).length() < 1e-5);
        assert!((spot.cos_half - 30f32.to_radians().cos()).abs() < 1e-5);
        // Front (-Z) turned 90 degrees about Y faces -X.
        let front = place(2, &light(LightKind::SpotLight), Vec3::ZERO, turn, Vec3::ONE).unwrap();
        assert!((front.dir - Vec3::NEG_X).length() < 1e-5, "{}", front.dir);
        // A SurfaceLight on the top of a 4x1x2 part: from the top face's centre, its edges 2 and 1.
        let surface = place(3, &Light { face: 1, ..light(LightKind::SurfaceLight) }, Vec3::new(0.0, 10.0, 0.0), Quat::IDENTITY, Vec3::new(4.0, 1.0, 2.0)).unwrap();
        assert!((surface.position - Vec3::new(0.0, 10.5, 0.0)).length() < 1e-5);
        assert_eq!(surface.half, [2.0, 1.0]);
        assert!((surface.edge - Vec3::X).length() < 1e-5);
        let point = place(4, &light(LightKind::PointLight), Vec3::ZERO, Quat::IDENTITY, Vec3::ONE).unwrap();
        assert!(point.cos_half < -1.0, "a point light has no cone");
        // Off, black or out of range: nothing to draw.
        assert!(place(5, &Light { brightness: 0.0, ..light(LightKind::PointLight) }, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE).is_none());
        assert!(place(6, &Light { color: [0, 0, 0], ..light(LightKind::PointLight) }, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE).is_none());
        assert!(place(7, &Light { range: 0.0, ..light(LightKind::PointLight) }, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE).is_none());
        // Roblox's caps: Range 60, Brightness clamped.
        let big = place(8, &Light { range: 500.0, brightness: 1000.0, ..light(LightKind::PointLight) }, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE).unwrap();
        assert_eq!(big.range, 60.0);
        assert!(big.color.x <= 40.0);
    }

    #[test]
    fn the_budget_keeps_the_nearest_lights_on_screen_by_quality() {
        let eye = Vec3::new(0.0, 5.0, 20.0);
        let look = (Vec3::ZERO - eye).normalize();
        let vp = camera();
        // 40 lights in a row in front of the camera, 3 studs apart, one behind it.
        let mut placed: Vec<Placed> = (0..40).map(|i| place(i, &Light { range: 4.0, ..light(LightKind::PointLight) }, Vec3::new(0.0, 0.0, -(i as f32) * 3.0), Quat::IDENTITY, Vec3::ONE).unwrap()).collect();
        placed.push(place(99, &Light { range: 4.0, ..light(LightKind::PointLight) }, Vec3::new(0.0, 5.0, 60.0), Quat::IDENTITY, Vec3::ONE).unwrap());
        let high = select(&mut placed, eye, look, vp, Quality::High);
        let medium = select(&mut placed, eye, look, vp, Quality::Medium);
        let low = select(&mut placed, eye, look, vp, Quality::Low);
        assert_eq!(high.count(), Quality::High.max_lights());
        assert_eq!(medium.count(), Quality::Medium.max_lights());
        assert!(low.count() <= Quality::Low.max_lights() && low.count() >= Quality::Low.max_lights() - 1);
        assert!(Quality::Low.max_lights() < Quality::Medium.max_lights() && Quality::Medium.max_lights() < Quality::High.max_lights());
        assert_eq!((high.info[1], low.info[1]), (1.0, 0.0), "highlights from lights from Medium up");
        // Nearest first, and the one behind the camera isn't among them.
        assert!(high.items[0].pos_range[2] > high.items[5].pos_range[2]);
        assert!(high.items[..high.count()].iter().all(|l| l.pos_range[2] < 30.0));
        // The ones at the budget's edge are dimmer than the nearest (they fade before the swap).
        let first = high.items[0].color_kind[0];
        let last = high.items[high.count() - 1].color_kind[0];
        assert!(first > 0.99 && last < first, "{first} {last}");
    }

    #[test]
    fn a_light_crossing_the_budget_edge_fades_instead_of_popping() {
        let vp = camera();
        let eye = Vec3::new(0.0, 5.0, 20.0);
        let look = (Vec3::ZERO - eye).normalize();
        // Low keeps a few; slide one light from just inside the cut to just outside.
        let budget = Quality::Low.max_lights();
        let mut seen = vec![];
        for step in 0..=40 {
            let z = -(budget as f32) * 3.0 + 6.0 - step as f32 * 0.3;
            let mut placed: Vec<Placed> = (0..budget as u32).map(|i| place(i, &Light { range: 4.0, ..light(LightKind::PointLight) }, Vec3::new(0.0, 0.0, -(i as f32) * 3.0), Quat::IDENTITY, Vec3::ONE).unwrap()).collect();
            placed.push(place(50, &Light { range: 4.0, ..light(LightKind::PointLight) }, Vec3::new(0.5, 0.0, z), Quat::IDENTITY, Vec3::ONE).unwrap());
            let u = select(&mut placed, eye, look, vp, Quality::Low);
            // The total light of the two at the edge changes gradually.
            let total: f32 = u.items[..u.count()].iter().map(|l| l.color_kind[0]).sum();
            seen.push(total);
        }
        for w in seen.windows(2) {
            assert!((w[0] - w[1]).abs() < 0.2, "{seen:?}");
        }
    }

    #[test]
    fn far_lights_fade_out_by_the_quality_s_reach() {
        let eye = Vec3::new(0.0, 5.0, 20.0);
        let look = (Vec3::ZERO - eye).normalize();
        let vp = camera();
        let mut far = vec![place(1, &light(LightKind::PointLight), Vec3::new(0.0, 0.0, -Quality::Low.light_reach() - 40.0), Quat::IDENTITY, Vec3::ONE).unwrap()];
        assert_eq!(select(&mut far, eye, look, vp, Quality::Low).count(), 0);
        assert_eq!(select(&mut far, eye, look, vp, Quality::High).count(), 1);
        assert_eq!(select(&mut [], eye, look, vp, Quality::High).count(), 0);
    }
}
