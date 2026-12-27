//! The driven character, predicted on the page.
//!
//! While someone drives, the stream shows the character a round trip, a game
//! frame or two and the stream's delay after a key is pressed (a few hundred
//! ms). The predictor moves it the moment the page knows the input instead:
//! the camera-relative move the page sends the game (`set_move`), at the
//! Humanoid's WalkSpeed, jumping with its JumpPower (or JumpHeight) under the
//! Workspace's Gravity (the worker's `CharState` record, or Roblox's defaults),
//! standing on the parts under it and stopping at walls (rays against the
//! view's own parts), facing where it walks as AutoRotate does.
//!
//! The worker stays the authority. Each pose of the root it streams is
//! compared with where the prediction had the root when the worker read it,
//! which is a little before the frame's stamp by however long the input takes
//! to reach the game and move the character: the predictor learns that lag
//! (the one that best explains the samples so far, 0 to 600 ms). The error
//! moves the prediction at once and is drawn out of the view over about
//! 150 ms, so corrections never jump; one over `SNAP_STUDS` (a teleport, a
//! respawn) snaps. It stands down (the stream's own pose is drawn) while the
//! character is anchored, sitting, platform-standing, dead or moved by the
//! server, and for 3 s after its errors stay large (a conveyor, a moving
//! platform, a vehicle, a game that moves the character itself).

use glam::{Quat, Vec3};
use std::collections::VecDeque;

/// An error over this (studs) snaps instead of blending.
pub const SNAP_STUDS: f32 = 6.0;
/// The drawn correction fades with this time constant (ms).
const BLEND_MS: f32 = 150.0;
/// History kept (ms of predicted poses): the longest lag plus the longest gap between samples.
const HISTORY_MS: f64 = 2400.0;
/// Lag candidates (ms): 0, 20, ... 1500. A slow network and a slow client add up: 300 ms there
/// and back and a client at 8 frames a second (its input gate holds two frames) put the stream
/// 700-900 ms behind the keys; with candidates up to 600 the lag stuck at 600, every walk
/// corrected by more than GIVE_UP_STUDS and prediction rested through the next press.
const LAG_STEP: f64 = 20.0;
const LAG_BINS: usize = 76;
/// Corrections that add up to more than this (studs) within `GIVE_UP_MS` (the stream keeps
/// pulling the prediction one way: the game holds the character, or something carries it)
/// stand prediction down for `REST_MS`.
const GIVE_UP_STUDS: f32 = 4.0;
const GIVE_UP_MS: f64 = 1000.0;
const REST_MS: f64 = 3000.0;
/// No input for this long (and standing): the stream's pose is drawn again.
const IDLE_MS: f64 = 1500.0;
/// The character's radius against walls (studs).
const RADIUS: f32 = 1.0;
/// Steps up to this (studs) are walked up.
const STEP_UP: f32 = 2.1;

/// The Humanoid's numbers (from `CharState`, else Roblox's defaults).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub walk_speed: f32,
    pub jump_velocity: f32,
    pub gravity: f32,
    pub auto_rotate: bool,
    /// Prediction must not run (anchored, seated, platform-standing, dead, server-moved).
    pub blocked: bool,
}

impl Default for Params {
    fn default() -> Self {
        Params { walk_speed: 16.0, jump_velocity: 50.0, gravity: 196.2, auto_rotate: true, blocked: false }
    }
}

impl Params {
    pub fn from_state(s: &rove_scene_format::CharState) -> Params {
        use rove_scene_format::char_flags as f;
        let gravity = if s.gravity.is_finite() && s.gravity > 0.0 { s.gravity } else { 196.2 };
        let jump_velocity = if s.flags & f::USE_JUMP_POWER != 0 {
            s.jump_power.max(0.0)
        } else {
            (2.0 * gravity * s.jump_height.max(0.0)).sqrt()
        };
        let blocked = s.flags & (f::ANCHORED | f::PLATFORM_STAND | f::SEATED | f::SERVER_AUTHORITY | f::DEAD) != 0
            // Climbing, swimming, ragdoll and the like (HumanoidStateType values the walker
            // doesn't model): 0 FallingDown, 1 Ragdoll, 4 Swimming, 9 Climbing, 12 Physics, 13 Seated,
            // 14 PlatformStanding, 15 Dead, 16 Swimming... (255 = unknown is fine).
            || matches!(s.state, 0 | 1 | 4 | 9 | 12 | 13 | 14 | 15);
        Params { walk_speed: s.walk_speed.clamp(0.0, 500.0), jump_velocity, gravity, auto_rotate: s.flags & f::AUTO_ROTATE != 0, blocked }
    }
}

/// What the page last said the driver does.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Move {
    /// World direction on the ground (x, z), unit length or zero.
    pub dir: [f32; 2],
    /// 0..1 (a stick's deflection; keys are 1).
    pub magnitude: f32,
    pub jump: bool,
}

/// What the predictor draws and reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Root {
    pub position: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub grounded: bool,
    /// The pose drawn is the prediction (else the stream's).
    pub predicted: bool,
}

/// Ray casts against the scene's solid parts: distance along a unit `dir`, if hit within `max`.
pub trait World {
    fn ray(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<f32>;
}

impl<F: Fn(Vec3, Vec3, f32) -> Option<f32>> World for F {
    fn ray(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<f32> {
        self(origin, dir, max)
    }
}

#[derive(Clone, Debug)]
pub struct Predictor {
    /// The page drives (set_predict / set_move). Off: nothing is predicted.
    pub enabled: bool,
    pub params: Params,
    input: Move,
    input_at: f64,
    /// The predicted root (no correction), or None while standing down.
    pos: Option<Vec3>,
    vel: Vec3,
    yaw: f32,
    grounded: bool,
    /// Root centre height over the ground under it (learnt from the stream).
    standoff: f32,
    /// The drawn correction (drawn = pos + offset), fading out.
    offset: Vec3,
    history: VecDeque<(f64, Vec3)>,
    /// Smoothed error per lag candidate.
    lag_err: [f32; LAG_BINS],
    lag_samples: u32,
    /// Recent corrections (stamp, error).
    corrections: VecDeque<(f64, Vec3)>,
    rest_until: f64,
    /// The rest began after the keys were let go (the stream walked on longer than predicted):
    /// the next press predicts again (a rest while a key is held means the game holds the
    /// character, and lasts REST_MS).
    rest_ends_on_press: bool,
    last_now: Option<f64>,
    /// The stream's newest root: stamp and pose.
    server: Option<(f64, Vec3, f32)>,
    /// Errors seen (for the page's numbers): the last and a running p90-ish.
    pub last_error: f32,
    pub snaps: u32,
}

impl Default for Predictor {
    fn default() -> Self {
        Predictor {
            enabled: false,
            params: Params::default(),
            input: Move::default(),
            input_at: f64::NEG_INFINITY,
            pos: None,
            vel: Vec3::ZERO,
            yaw: 0.0,
            grounded: true,
            standoff: 3.0,
            offset: Vec3::ZERO,
            history: VecDeque::new(),
            lag_err: [0.0; LAG_BINS],
            lag_samples: 0,
            corrections: VecDeque::new(),
            rest_until: f64::NEG_INFINITY,
            rest_ends_on_press: false,
            last_now: None,
            server: None,
            last_error: 0.0,
            snaps: 0,
        }
    }
}

fn yaw_toward(dx: f32, dz: f32) -> f32 {
    // Roblox: yaw 0 looks along -Z.
    (-dx).atan2(-dz)
}

fn wrap(a: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI
}

impl Predictor {
    pub fn new() -> Self {
        Self::default()
    }

    /// The page's move: world (x, z) direction, magnitude and jump, at page time `now`.
    pub fn set_move(&mut self, dx: f32, dz: f32, magnitude: f32, jump: bool, now: f64) {
        let len = (dx * dx + dz * dz).sqrt();
        let dir = if len > 1e-4 && len.is_finite() { [dx / len, dz / len] } else { [0.0, 0.0] };
        let magnitude = if dir == [0.0, 0.0] { 0.0 } else { magnitude.clamp(0.0, 1.0) };
        let pressed = (magnitude > 0.0 && self.input.magnitude == 0.0) || (jump && !self.input.jump);
        if pressed && self.rest_ends_on_press {
            self.rest_until = f64::NEG_INFINITY;
            self.rest_ends_on_press = false;
        }
        self.input = Move { dir, magnitude, jump };
        self.input_at = now;
    }

    pub fn input(&self) -> Move {
        self.input
    }

    /// Forget the prediction (a reset, a respawn, the character went).
    pub fn forget(&mut self) {
        self.pos = None;
        self.vel = Vec3::ZERO;
        self.offset = Vec3::ZERO;
        self.history.clear();
        self.corrections.clear();
        self.server = None;
    }

    /// The lag the samples best fit (ms), once there is enough motion to tell.
    pub fn lag(&self) -> f64 {
        if self.lag_samples < 3 {
            return 200.0;
        }
        let mut best = 0;
        for k in 1..LAG_BINS {
            if self.lag_err[k] < self.lag_err[best] - 1e-4 {
                best = k;
            }
        }
        best as f64 * LAG_STEP
    }

    fn history_at(&self, t: f64) -> Option<Vec3> {
        let (first, last) = (self.history.front()?, self.history.back()?);
        if t <= first.0 {
            return Some(first.1);
        }
        if t >= last.0 {
            return Some(last.1);
        }
        let i = self.history.partition_point(|(ht, _)| *ht <= t);
        let (t0, a) = self.history[i - 1];
        let (t1, b) = self.history[i];
        let u = if t1 > t0 { ((t - t0) / (t1 - t0)) as f32 } else { 1.0 };
        Some(a.lerp(b, u))
    }

    fn active(&self, now: f64) -> bool {
        self.enabled && !self.params.blocked && now >= self.rest_until
    }

    /// Whether the driver did anything lately (else the stream's pose is as good).
    fn engaged(&self, now: f64) -> bool {
        self.input.magnitude > 0.0 || self.input.jump || now - self.input_at < IDLE_MS || !self.grounded
    }

    /// The stream's root at `stamp` (page ms): `position` and its yaw. Reconciles.
    pub fn server_sample(&mut self, stamp: f64, position: Vec3, yaw: f32, world: &dyn World) {
        let first = self.server.is_none();
        let previous = self.server;
        self.server = Some((stamp, position, yaw));
        // Learn how high the root stands over the floor when it is on one.
        if let Some(d) = world.ray(position, Vec3::NEG_Y, 12.0) {
            if (1.0..8.0).contains(&d) && self.grounded {
                self.standoff += (d - self.standoff) * 0.2;
            }
        }
        let Some(pos) = self.pos else { return };
        if first {
            return;
        }
        // Lag: which delay of the prediction explains this sample best, by how far each moved
        // since the last sample (corrections shift the whole history, so they don't count;
        // only starts, stops and turns tell lags apart).
        if let Some((t0, p0, _)) = previous.filter(|p| stamp - p.0 > 1.0 && stamp - p.0 < 600.0) {
            let seen = position - p0;
            let mut errs = [0.0f32; LAG_BINS];
            let mut ok = true;
            for (k, e) in errs.iter_mut().enumerate() {
                let lag = k as f64 * LAG_STEP;
                match (self.history_at(stamp - lag), self.history_at(t0 - lag)) {
                    (Some(a), Some(b)) => *e = (seen - (a - b)).length(),
                    _ => ok = false,
                }
            }
            let spread = errs.iter().cloned().fold(0.0f32, f32::max) - errs.iter().cloned().fold(f32::MAX, f32::min);
            if ok && spread > 0.05 {
                for k in 0..LAG_BINS {
                    self.lag_err[k] = self.lag_err[k] * 0.9 + errs[k];
                }
                self.lag_samples += 1;
            }
        }
        let Some(then) = self.history_at(stamp - self.lag()) else { return };
        let error = position - then;
        self.last_error = error.length();
        if self.last_error > SNAP_STUDS {
            self.snaps += 1;
            self.pos = Some(position);
            self.offset = Vec3::ZERO;
            self.vel = Vec3::ZERO;
            self.history.clear();
            return;
        }
        // Move the prediction by the error now; draw it out over BLEND_MS.
        self.pos = Some(pos + error);
        self.offset -= error;
        for h in self.history.iter_mut() {
            h.1 += error;
        }
        self.corrections.push_back((stamp, error));
        while self.corrections.front().is_some_and(|c| c.0 < stamp - GIVE_UP_MS) {
            self.corrections.pop_front();
        }
        let sum: Vec3 = self.corrections.iter().map(|c| c.1).sum();
        let span = self.corrections.front().map_or(0.0, |c| stamp - c.0);
        if sum.length() > GIVE_UP_STUDS && span >= GIVE_UP_MS * 0.6 {
            self.rest_until = stamp + REST_MS;
            self.rest_ends_on_press = self.input.magnitude == 0.0 && !self.input.jump;
            self.corrections.clear();
            self.pos = None;
        }
    }

    /// One step to page time `now`. `stream` is the root the stream draws now (the fallback
    /// and where a prediction starts). Returns what to draw, or None: draw the stream's.
    pub fn step(&mut self, now: f64, stream: Option<(Vec3, f32)>, world: &dyn World) -> Option<Root> {
        let dt = self.last_now.map_or(0.0, |l| ((now - l) / 1000.0) as f32).clamp(0.0, 0.1);
        self.last_now = Some(now);
        let active = self.active(now) && stream.is_some();
        if !active || (self.pos.is_none() && !self.engaged(now)) {
            if self.pos.is_some() {
                // Standing down: hand over to the stream smoothly.
                self.pos = None;
            }
            self.history.clear();
            self.offset = Vec3::ZERO;
            return None;
        }
        let (stream_pos, stream_yaw) = stream.unwrap();
        let mut pos = match self.pos {
            Some(p) => p,
            None => {
                // Start from the newest pose the stream has (it is ahead of the drawn one).
                let start = self.server.map_or(stream_pos, |s| s.1);
                self.offset = stream_pos - start;
                self.vel = Vec3::ZERO;
                self.yaw = self.server.map_or(stream_yaw, |s| s.2);
                self.grounded = true;
                start
            }
        };
        let p = self.params;
        // Horizontal: Roblox's Humanoid reaches its speed almost at once.
        let want = Vec3::new(self.input.dir[0], 0.0, self.input.dir[1]) * p.walk_speed * self.input.magnitude;
        let k = 1.0 - (-25.0 * dt).exp();
        self.vel.x += (want.x - self.vel.x) * k;
        self.vel.z += (want.z - self.vel.z) * k;
        if self.input.jump && self.grounded && p.jump_velocity > 0.0 {
            self.vel.y = p.jump_velocity;
            self.grounded = false;
        }
        // Walls: try the whole step, else each axis (sliding along the wall).
        let step = Vec3::new(self.vel.x, 0.0, self.vel.z) * dt;
        let free = |d: Vec3| -> bool {
            let len = d.length();
            if len < 1e-5 {
                return true;
            }
            let dir = d / len;
            // At the waist and at the knees (a low wall stops it too, a step doesn't).
            [0.0f32, -1.2].iter().all(|lift| world.ray(pos + Vec3::Y * *lift, dir, len + RADIUS).is_none_or(|h| h > len + RADIUS - 1e-3))
        };
        let mut moved = Vec3::ZERO;
        if free(step) {
            moved = step;
        } else {
            for axis in [Vec3::new(step.x, 0.0, 0.0), Vec3::new(0.0, 0.0, step.z)] {
                if free(axis) {
                    moved += axis;
                }
            }
            if moved == Vec3::ZERO {
                self.vel.x = 0.0;
                self.vel.z = 0.0;
            }
        }
        pos += moved;
        // Vertical: the floor under it (a ray from above the waist, so a step is found).
        let lift = STEP_UP;
        let floor = world.ray(pos + Vec3::Y * lift, Vec3::NEG_Y, lift + self.standoff + 4.0).map(|d| pos.y + lift - d);
        // Without a part under it the stream's height says where the floor is.
        let floor = floor.or_else(|| self.server.map(|s| s.1.y - self.standoff));
        if !self.grounded {
            self.vel.y -= p.gravity * dt;
            pos.y += self.vel.y * dt;
            if let Some(f) = floor {
                if self.vel.y <= 0.0 && pos.y <= f + self.standoff {
                    pos.y = f + self.standoff;
                    self.vel.y = 0.0;
                    self.grounded = true;
                }
            }
        } else if let Some(f) = floor {
            let stand = f + self.standoff;
            if stand < pos.y - 1.2 {
                // Walked off an edge.
                self.grounded = false;
                self.vel.y = 0.0;
            } else {
                pos.y = stand;
                self.vel.y = 0.0;
            }
        }
        // AutoRotate: face where it walks.
        if p.auto_rotate && self.input.magnitude > 0.0 {
            let target = yaw_toward(self.input.dir[0], self.input.dir[1]);
            let k = 1.0 - (-18.0 * dt).exp();
            self.yaw = wrap(self.yaw + wrap(target - self.yaw) * k);
        }
        self.pos = Some(pos);
        self.history.push_back((now, pos));
        while self.history.front().is_some_and(|h| h.0 < now - HISTORY_MS) {
            self.history.pop_front();
        }
        // The correction fades.
        self.offset *= (-(dt * 1000.0) / BLEND_MS).exp();
        if self.offset.length() < 1e-3 {
            self.offset = Vec3::ZERO;
        }
        Some(Root { position: pos + self.offset, velocity: self.vel, yaw: self.yaw, grounded: self.grounded, predicted: true })
    }

    /// The rotation the predicted root is drawn with.
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat floor at y = 0 and a wall at x = 20.
    fn room(origin: Vec3, dir: Vec3, max: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        if dir.y < -1e-6 && origin.y > 0.0 {
            let d = origin.y / -dir.y;
            if d <= max {
                best = Some(d);
            }
        }
        if dir.x > 1e-6 && origin.x < 20.0 {
            let d = (20.0 - origin.x) / dir.x;
            if d <= max && best.is_none_or(|b| d < b) {
                best = Some(d);
            }
        }
        best
    }

    fn run(p: &mut Predictor, from: f64, to: f64, stream: Vec3) -> Option<Root> {
        let mut t = from;
        let mut last = None;
        while t <= to {
            last = p.step(t, Some((stream, 0.0)), &room);
            t += 16.0;
        }
        last
    }

    #[test]
    fn a_key_moves_the_character_on_the_next_frame_at_walk_speed() {
        let mut p = Predictor::new();
        p.enabled = true;
        let start = Vec3::new(0.0, 3.0, 0.0);
        p.server_sample(0.0, start, 0.0, &room);
        assert!(p.step(0.0, Some((start, 0.0)), &room).is_none(), "nothing to predict before any input");
        p.set_move(0.0, -1.0, 1.0, false, 0.0);
        let first = p.step(16.0, Some((start, 0.0)), &room).unwrap();
        assert!(first.predicted && first.position.z < start.z, "{first:?}");
        let r = run(&mut p, 32.0, 1016.0, start).unwrap();
        // About 16 studs in a second (it reaches full speed in a few frames).
        assert!((start.z - r.position.z - 16.0).abs() < 1.2, "{:?}", r.position);
        assert!((r.position.y - 3.0).abs() < 1e-3);
        // Faces where it walks (-Z: yaw 0).
        assert!(r.yaw.abs() < 0.05);
    }

    #[test]
    fn a_jump_rises_and_lands_and_walls_stop_it() {
        let mut p = Predictor::new();
        p.enabled = true;
        let start = Vec3::new(17.0, 3.0, 0.0);
        p.server_sample(0.0, start, 0.0, &room);
        p.set_move(1.0, 0.0, 1.0, true, 0.0);
        let mut top: f32 = 0.0;
        let mut t = 0.0;
        let mut landed_at = None;
        while t < 1500.0 {
            if t > 100.0 {
                p.set_move(1.0, 0.0, 1.0, false, t);
            }
            let r = p.step(t, Some((start, 0.0)), &room).unwrap();
            top = top.max(r.position.y);
            if t > 100.0 && r.grounded && landed_at.is_none() {
                landed_at = Some(t);
            }
            assert!(r.position.x <= 20.0 - RADIUS + 0.05, "through the wall: {:?}", r.position);
            t += 16.0;
        }
        // JumpPower 50 under 196.2: up 50²/(2·196.2) = 6.4 studs, down in ~0.5 s.
        assert!((top - 3.0 - 6.37).abs() < 0.5, "{top}");
        let landed = landed_at.unwrap();
        assert!((450.0..650.0).contains(&landed), "{landed}");
    }

    #[test]
    fn the_stream_corrects_it_without_a_jump_and_teleports_snap() {
        let mut p = Predictor::new();
        p.enabled = true;
        let start = Vec3::new(0.0, 3.0, 0.0);
        p.server_sample(0.0, start, 0.0, &room);
        p.set_move(0.0, -1.0, 1.0, false, 0.0);
        // The worker moves it 200 ms after the page, at 15 studs a second (a little slower).
        let mut t = 0.0;
        let mut prev_drawn: Option<Vec3> = None;
        let mut biggest_step: f32 = 0.0;
        let mut next = 100.0;
        while t < 3000.0 {
            if t >= next {
                next += 100.0;
                let moved = ((t - 200.0f64).max(0.0) / 1000.0) as f32 * 15.0;
                p.server_sample(t, start - Vec3::Z * moved, 0.0, &room);
            }
            let r = p.step(t, Some((start, 0.0)), &room).unwrap();
            if let Some(prev) = prev_drawn {
                biggest_step = biggest_step.max(prev.distance(r.position));
            }
            prev_drawn = Some(r.position);
            t += 16.0;
        }
        // It learnt the lag and agrees with the stream.
        assert!((p.lag() - 200.0).abs() <= 40.0, "lag {}", p.lag());
        assert!(p.last_error < 0.3, "error {} lag {} errs {:?}", p.last_error, p.lag(), p.lag_err);
        // Corrections blend: no frame moves it much more than a frame's walk.
        assert!(biggest_step < 0.6, "{biggest_step}");
        // A respawn far away snaps.
        p.server_sample(3100.0, Vec3::new(500.0, 3.0, 500.0), 0.0, &room);
        assert_eq!(p.snaps, 1);
        let r = p.step(3116.0, Some((start, 0.0)), &room).unwrap();
        assert!(r.position.distance(Vec3::new(500.0, 3.0, 500.0)) < 2.0, "{r:?}");
    }

    #[test]
    fn a_stream_900_ms_behind_is_learnt_and_prediction_keeps_going() {
        let mut p = Predictor::new();
        p.enabled = true;
        let start = Vec3::new(0.0, 3.0, 0.0);
        p.server_sample(0.0, start, 0.0, &room);
        // Walk 1.2 s, stand 1.3 s, back the other way, ...: the worker follows 900 ms later,
        // three samples a second (a slow network and a slow client).
        let walking = |t: f64| -> f32 {
            let phase = t.rem_euclid(5000.0);
            if phase < 1200.0 { -1.0 } else if (2500.0..3700.0).contains(&phase) { 1.0 } else { 0.0 }
        };
        let server_z = |t: f64| -> f32 {
            // Integrate the walk 900 ms late, 16 studs a second.
            let mut z = 0.0f32;
            let mut u = 0.0f64;
            while u < t - 900.0 {
                z += walking(u) * 16.0 * 0.004;
                u += 4.0;
            }
            z
        };
        let mut t = 0.0;
        let mut next = 333.0;
        let mut predicted_frames = 0;
        let mut walking_frames = 0;
        while t < 20000.0 {
            let w = walking(t);
            p.set_move(0.0, w, w.abs(), false, t);
            if t >= next {
                next += 333.0;
                p.server_sample(t, start + Vec3::Z * server_z(t), 0.0, &room);
            }
            let r = p.step(t, Some((start, 0.0)), &room);
            if t > 5000.0 && w != 0.0 {
                walking_frames += 1;
                if r.is_some_and(|r| r.predicted) {
                    predicted_frames += 1;
                }
            }
            t += 16.0;
        }
        assert!((p.lag() - 900.0).abs() <= 60.0, "lag {} errs {:?}", p.lag(), p.lag_err);
        assert!(predicted_frames * 10 >= walking_frames * 9, "predicted {predicted_frames} of {walking_frames} walking frames");
    }

    #[test]
    fn a_stream_that_walks_on_after_the_keys_rests_only_until_the_next_press() {
        let mut p = Predictor::new();
        p.enabled = true;
        let start = Vec3::new(0.0, 3.0, 0.0);
        p.server_sample(0.0, start, 0.0, &room);
        p.set_move(0.0, -1.0, 1.0, false, 0.0);
        let mut t = 0.0;
        while t < 1000.0 {
            p.step(t, Some((start, 0.0)), &room);
            t += 16.0;
        }
        // Let go; the stream keeps walking for a second and a half (a backlog in the game),
        // pulling the prediction back each sample: it gives up.
        p.set_move(0.0, 0.0, 0.0, false, t);
        let mut z = 0.0f32;
        while t < 2600.0 {
            z -= 16.0 * 0.1;
            p.server_sample(t, start + Vec3::Z * z, 0.0, &room);
            for _ in 0..6 {
                p.step(t, Some((start + Vec3::Z * z, 0.0)), &room);
                t += 16.0;
            }
        }
        assert!(!p.active(t), "gave up");
        // The next press predicts at once (the rest isn't for a game holding the character).
        p.set_move(1.0, 0.0, 1.0, false, t);
        let r = p.step(t + 16.0, Some((start + Vec3::Z * z, 0.0)), &room);
        assert!(r.is_some_and(|r| r.predicted), "{r:?}");
        // A rest that began with the key held lasts.
        let mut q = Predictor::new();
        q.enabled = true;
        q.server_sample(0.0, start, 0.0, &room);
        q.set_move(1.0, 0.0, 1.0, false, 0.0);
        let mut t = 0.0;
        while t < 2000.0 {
            q.server_sample(t, start, 0.0, &room);
            for _ in 0..6 {
                q.step(t, Some((start, 0.0)), &room);
                t += 16.0;
            }
        }
        assert!(!q.active(t));
        q.set_move(0.0, 0.0, 0.0, false, t);
        q.set_move(1.0, 0.0, 1.0, false, t + 50.0);
        assert!(!q.active(t + 66.0));
    }

    #[test]
    fn it_stands_down_when_blocked_idle_or_far_off_for_long() {
        let mut p = Predictor::new();
        p.enabled = true;
        let start = Vec3::new(0.0, 3.0, 0.0);
        p.server_sample(0.0, start, 0.0, &room);
        p.set_move(1.0, 0.0, 1.0, false, 0.0);
        assert!(p.step(16.0, Some((start, 0.0)), &room).is_some());
        p.params.blocked = true;
        assert!(p.step(32.0, Some((start, 0.0)), &room).is_none());
        p.params.blocked = false;
        // The game holds the character still while the page walks: after ~1 s of large
        // errors the predictor rests.
        let mut t = 48.0;
        while t < 3000.0 {
            if (t as i64) % 96 == 0 {
                // (every 96 ms)
                p.server_sample(t, start, 0.0, &room);
            }
            p.step(t, Some((start, 0.0)), &room);
            t += 16.0;
        }
        assert!(p.step(t, Some((start, 0.0)), &room).is_none(), "rests after the errors stay large");
        // Params from a CharState: JumpHeight when UseJumpPower is off; seated blocks.
        use rove_scene_format::{char_flags, CharState};
        let cs = CharState { id: 1, flags: char_flags::SEATED, state: 255, walk_speed: 20.0, jump_power: 0.0, jump_height: 7.2, gravity: 196.2, hip_height: 2.0 };
        let params = Params::from_state(&cs);
        assert!(params.blocked && !params.auto_rotate);
        assert!((params.jump_velocity - (2.0f32 * 196.2 * 7.2).sqrt()).abs() < 1e-3);
    }
}
