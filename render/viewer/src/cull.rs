//! What a frame leaves out, on the CPU before anything reaches the GPU:
//! parts outside the camera's view (frustum culling, by bounding sphere),
//! parts too small on screen to matter (distance LOD by screen size, not by
//! count: a far bolt goes, a far building stays), round shapes drawn with
//! fewer facets when small (Ball, cylinders), and, for the sun's shadow map,
//! everything outside the light's box (shadow-pass culling).
//!
//! All plain math on `glam` types: unit-testable without a GPU.

use glam::{Mat4, Vec3, Vec4};

/// Clip-space planes of a view-projection, each `n·p + d >= 0` inside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    planes: [Vec4; 6],
    count: usize,
}

impl Frustum {
    /// The planes of `m` (wgpu clip space: x, y in -w..w, z in 0..w).
    /// `far`: test z >= 0 too (an orthographic light box). The camera's
    /// reversed infinite projection has no far plane: z >= 0 holds for every
    /// point in front of the eye.
    pub fn from_matrix(m: Mat4, far: bool) -> Frustum {
        let r0 = m.row(0);
        let r1 = m.row(1);
        let r2 = m.row(2);
        let r3 = m.row(3);
        let mut planes = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r3 - r2, r2];
        for p in planes.iter_mut() {
            let len = p.truncate().length();
            if len > 1e-12 {
                *p /= len;
            }
        }
        Frustum { planes, count: if far { 6 } else { 5 } }
    }

    /// A sphere at `centre` of `radius` is at least partly inside.
    #[inline]
    pub fn sphere(&self, centre: Vec3, radius: f32) -> bool {
        for p in &self.planes[..self.count] {
            if p.truncate().dot(centre) + p.w < -radius {
                return false;
            }
        }
        true
    }
}

/// The view's culling for one frame.
#[derive(Clone, Copy, Debug)]
pub struct Cull {
    pub view: Frustum,
    pub eye: Vec3,
    /// Screen pixels per stud at one stud from the eye (the projection's scale).
    pub pixels_per_stud: f32,
    /// Spheres whose radius on screen is under this many pixels aren't drawn.
    pub min_pixels: f32,
    /// Round shapes under this many pixels use their low-facet meshes.
    pub low_poly_pixels: f32,
    /// The light's box (None: no shadow pass).
    pub light: Option<Frustum>,
    /// Shadow casters smaller than this radius (studs: about a shadow texel) are left out.
    pub min_caster: f32,
}

/// What the culling decided for one part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    /// Drawn in the main pass.
    pub visible: bool,
    /// Out of view (frustum) rather than too small.
    pub off_screen: bool,
    /// Far and small: its low-facet mesh will do.
    pub low_poly: bool,
    /// Drawn into the shadow map (when it casts at all).
    pub in_light: bool,
    /// Its radius on screen, pixels (0 off screen).
    pub pixels: f32,
}

impl Cull {
    /// `view_proj` the camera's, `fov_y` radians, `height` the target's height in
    /// pixels; `light` the shadow map's matrix and the studs per shadow texel.
    pub fn new(view_proj: Mat4, eye: Vec3, fov_y: f32, height: f32, min_pixels: f32, low_poly_pixels: f32, light: Option<(Mat4, f32)>) -> Cull {
        let half = (fov_y.clamp(0.01, 3.1) * 0.5).tan().max(1e-4);
        Cull {
            view: Frustum::from_matrix(view_proj, false),
            eye,
            pixels_per_stud: height.max(1.0) * 0.5 / half,
            min_pixels,
            low_poly_pixels,
            light: light.map(|(m, _)| Frustum::from_matrix(m, true)),
            min_caster: light.map_or(0.0, |(_, texel)| texel * 0.5),
        }
    }

    /// The radius on screen (pixels) of a sphere of `radius` at `centre`.
    #[inline]
    pub fn pixels(&self, centre: Vec3, radius: f32) -> f32 {
        let d = (centre - self.eye).length() - radius;
        if d <= 0.5 {
            return f32::INFINITY;
        }
        radius * self.pixels_per_stud / d
    }

    /// A shadow caster of `radius` covers few enough shadow texels that its
    /// low-facet shape will do there (true without a shadow pass).
    #[inline]
    pub fn shadow_low_poly(&self, radius: f32) -> bool {
        // min_caster is half a texel.
        self.min_caster <= 0.0 || radius / (self.min_caster * 2.0) < self.low_poly_pixels
    }

    /// The verdict on a part's bounding sphere. `keep`: never dropped for size
    /// (characters, the selection).
    #[inline]
    pub fn part(&self, centre: Vec3, radius: f32, keep: bool) -> Verdict {
        let on_screen = self.view.sphere(centre, radius);
        let px = if on_screen { self.pixels(centre, radius) } else { 0.0 };
        let big_enough = keep || px >= self.min_pixels;
        let in_light = radius >= self.min_caster && self.light.is_some_and(|l| l.sphere(centre, radius));
        Verdict { visible: on_screen && big_enough, off_screen: !on_screen, low_poly: px < self.low_poly_pixels, in_light, pixels: px }
    }
}

/// The bounding sphere (centre in world space, radius) of a part drawn as
/// `local_min..local_max` in its own space (mesh * scale + offset), posed at
/// `origin` with rotation `rotation`.
#[inline]
pub fn bounds(origin: Vec3, rotation: glam::Quat, local_min: Vec3, local_max: Vec3) -> (Vec3, f32) {
    let centre = (local_min + local_max) * 0.5;
    let radius = ((local_max - local_min) * 0.5).length();
    (origin + rotation * centre, radius)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn camera() -> (Mat4, Vec3) {
        let eye = Vec3::new(0.0, 0.0, 10.0);
        let view = Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_infinite_reverse_rh(70f32.to_radians(), 16.0 / 9.0, 0.1);
        (proj * view, eye)
    }

    #[test]
    fn the_frustum_keeps_what_is_in_front_and_drops_what_is_behind_or_aside() {
        let (vp, _) = camera();
        let f = Frustum::from_matrix(vp, false);
        assert!(f.sphere(Vec3::ZERO, 1.0));
        assert!(f.sphere(Vec3::new(0.0, 0.0, -5000.0), 1.0), "no far plane");
        assert!(!f.sphere(Vec3::new(0.0, 0.0, 20.0), 1.0), "behind the eye");
        assert!(!f.sphere(Vec3::new(200.0, 0.0, 0.0), 1.0), "far off to the right");
        // A sphere just across the left edge still touches the view.
        assert!(f.sphere(Vec3::new(-20.0, 0.0, 0.0), 6.0));
        assert!(!f.sphere(Vec3::new(-20.0, 0.0, 0.0), 1.0));
    }

    #[test]
    fn small_far_parts_go_by_screen_size_and_big_far_ones_stay() {
        let (vp, eye) = camera();
        let c = Cull::new(vp, eye, 70f32.to_radians(), 720.0, 0.75, 16.0, None);
        // 720 px tall at 70 degrees: ~514 px per stud at one stud.
        assert!((c.pixels_per_stud - 514.1).abs() < 1.0, "{}", c.pixels_per_stud);
        let bolt = c.part(Vec3::new(0.0, 0.0, -1500.0), 0.5, false);
        assert!(!bolt.visible && !bolt.off_screen && bolt.low_poly);
        let tower = c.part(Vec3::new(0.0, 0.0, -1500.0), 60.0, false);
        assert!(tower.visible && !tower.low_poly);
        // The selection and characters are never dropped for size.
        assert!(c.part(Vec3::new(0.0, 0.0, -1500.0), 0.5, true).visible);
        // Off screen: not drawn whatever it is.
        let behind = c.part(Vec3::new(0.0, 0.0, 40.0), 0.5, true);
        assert!(!behind.visible && behind.off_screen);
        // Inside the sphere: always big.
        assert!(c.pixels(eye, 2.0).is_infinite());
    }

    #[test]
    fn shadow_casters_are_kept_inside_the_light_box_only() {
        let (vp, eye) = camera();
        let light = crate::shadows::light_matrix(Vec3::ZERO, Vec3::new(0.3, 0.8, 0.2), 100.0, 1024);
        let texel = crate::shadows::texel_studs(100.0, 1024);
        let c = Cull::new(vp, eye, 70f32.to_radians(), 720.0, 0.75, 16.0, Some((light, texel)));
        assert!(c.part(Vec3::new(50.0, 0.0, 0.0), 2.0, false).in_light);
        // Behind the camera but in the light's box: it still casts into the view.
        let behind = c.part(Vec3::new(0.0, 0.0, 60.0), 2.0, false);
        assert!(!behind.visible && behind.in_light);
        assert!(!c.part(Vec3::new(400.0, 0.0, 0.0), 2.0, false).in_light, "outside the map");
        assert!(!c.part(Vec3::new(5.0, 0.0, 0.0), texel * 0.2, false).in_light, "smaller than a texel");
        // A caster many texels across keeps its full shape in the map; a small one doesn't.
        assert!(!c.shadow_low_poly(texel * 40.0) && c.shadow_low_poly(texel * 4.0));
        let none = Cull::new(vp, eye, 70f32.to_radians(), 720.0, 0.75, 16.0, None);
        assert!(!none.part(Vec3::ZERO, 2.0, false).in_light, "no shadow pass");
    }

    #[test]
    fn bounds_follow_the_pose_and_the_offset() {
        let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let (c, r) = bounds(Vec3::new(10.0, 0.0, 0.0), q, Vec3::new(0.0, -1.0, -1.0), Vec3::new(4.0, 1.0, 1.0));
        // The box's middle (2, 0, 0) turned a quarter about Y lands at (0, 0, -2) from the origin.
        assert!((c - Vec3::new(10.0, 0.0, -2.0)).length() < 1e-4, "{c}");
        assert!((r - (4.0f32 + 1.0 + 1.0).sqrt()).abs() < 1e-4);
    }
}
