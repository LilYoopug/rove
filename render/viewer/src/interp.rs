//! Smooth motion between frames.
//!
//! Each moving part keeps its last few poses, each stamped with a time on the
//! page's clock, and the view draws a little behind the newest of them,
//! blending the two poses around that time: position by lerp, rotation by
//! normalised lerp on the short arc. Big jumps (teleports, respawns) snap.
//!
//! Stamps: a frame with a `Clock` record (newer workers, when the viewer asks
//! for it) is stamped with the worker's own time, moved onto the page's clock
//! by the smallest offset seen (`arrival - server`, relaxed by 1 ms a second
//! so drift and a slower path recover). So the time between two poses is the
//! time between the worker's two reads, not between two answers that the
//! network and a busy page shuffled. A frame without one is stamped when it
//! arrived, as before.
//!
//! Delay: with a clock it is measured, not guessed: just before each frame
//! arrives, how old the newest stamp the view held was (`staleness`); drawing
//! that far behind (its 95th percentile, plus a margin) means the next pose is
//! nearly always there before the view needs it. The delay eases toward that
//! (motion plays at most 10 % slower or 3 % faster meanwhile), so a change in
//! the rate never shows as a jump. Without a clock: about 1.25 pull
//! intervals.
//!
//! Characters' limbs are kept relative to the body part they hang from
//! (`rel`: a LowerLeg's pose in its UpperLeg's frame) and blended on the arc
//! of the joint between them (`arc_blend`), so a swinging leg keeps its
//! length between samples instead of cutting across the swing, and the limbs
//! follow their root wherever it is drawn (a predicted root too).

use rove_scene_format::Pose;
use std::collections::VecDeque;

/// Samples kept per moving part.
const SAMPLES: usize = 6;
/// A move longer than this between two pulls is a teleport: snap to it.
pub const SNAP_STUDS: f32 = 60.0;
/// A track whose newest sample is this much older than the draw time is done
/// moving (the scene's pose is its last sample), so it is dropped.
const IDLE_MS: f64 = 1500.0;
/// Past its newest pose, a part that the newest frame still moved goes on at
/// its last speed for at most this long (a late frame), then holds. Only with
/// the worker's clock (it says which frame is the newest the worker read).
pub const EXTRAPOLATE_MS: f64 = 50.0;
/// The clock offset rises by this much per ms of page time (1 ms a second),
/// so a once-fast path that slowed down is followed.
const OFFSET_RELAX: f64 = 0.001;
/// Staleness samples kept for the delay.
const STALE_SAMPLES: usize = 96;
/// The percentile of the staleness the delay covers.
const DELAY_QUANTILE: f64 = 0.95;
/// Margin over the measured staleness (ms).
const DELAY_MARGIN: f64 = 8.0;

#[derive(Clone, Debug, Default)]
struct Track {
    samples: Vec<(f64, Pose)>,
}

/// How two poses of a track blend.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blend {
    Linear,
    Arc,
}

impl Track {
    fn push(&mut self, t: f64, pose: Pose) {
        if let Some(last) = self.samples.last_mut() {
            if t <= last.0 {
                // Same time (a seek, or several frames applied at once): the newest wins.
                last.1 = pose;
                return;
            }
        }
        if self.samples.len() == SAMPLES {
            self.samples.remove(0);
        }
        self.samples.push((t, pose));
    }

    /// The pose at `t`. `newest` is the stamp of the newest frame the view has: a track whose
    /// last sample came in it may still be moving, so past that sample it goes on for a little.
    fn at(&self, t: f64, newest: f64, how: Blend) -> Option<Pose> {
        let (first, last) = (self.samples.first()?, self.samples.last()?);
        if t <= first.0 {
            return Some(first.1);
        }
        if t >= last.0 {
            let n = self.samples.len();
            if n >= 2 && newest.is_finite() && last.0 >= newest - 0.5 && how == Blend::Linear {
                let (t0, a) = self.samples[n - 2];
                let ahead = (t - last.0).min(EXTRAPOLATE_MS);
                let span = last.0 - t0;
                if span > 1.0 && ahead > 0.0 {
                    let k = (ahead / span) as f32;
                    let p = &last.1;
                    let position = std::array::from_fn(|i| p.position[i] + (p.position[i] - a.position[i]) * k);
                    return Some(Pose { position, rotation: p.rotation });
                }
            }
            return Some(last.1);
        }
        for pair in self.samples.windows(2) {
            let ((t0, a), (t1, b)) = (pair[0], pair[1]);
            if t >= t0 && t < t1 {
                let u = ((t - t0) / (t1 - t0)) as f32;
                return Some(match how {
                    Blend::Linear => blend(&a, &b, u),
                    Blend::Arc => arc_blend(&a, &b, u),
                });
            }
        }
        Some(last.1)
    }
}

/// `a` to `b` by `u` (0..1): lerp the position, nlerp the rotation on the short arc.
pub fn blend(a: &Pose, b: &Pose, u: f32) -> Pose {
    let u = u.clamp(0.0, 1.0);
    let position: [f32; 3] = std::array::from_fn(|k| a.position[k] + (b.position[k] - a.position[k]) * u);
    Pose { position, rotation: nlerp(a.rotation, b.rotation, u) }
}

fn nlerp(qa: [f32; 4], mut qb: [f32; 4], u: f32) -> [f32; 4] {
    let dot: f32 = (0..4).map(|k| qa[k] * qb[k]).sum();
    if dot < 0.0 {
        qb = qb.map(|v| -v);
    }
    let q: [f32; 4] = std::array::from_fn(|k| qa[k] + (qb[k] - qa[k]) * u);
    rove_scene_format::quat::normalize(q)
}

/// `a` to `b` by `u` as a joint moves: the rotation turns (nlerp) about the point of the part
/// that moved least between the two poses (the joint, found from the poses themselves: the
/// `k` in the part's frame with `p0 + R0·k = p1 + R1·k` as nearly as can be), and that point
/// slides straight from where it was to where it is. A pure swing about a fixed joint keeps
/// every point of the part at its distance from the joint; a pose that isn't a turn about a
/// nearby point (a slide, a tiny turn) blends as `blend` does.
pub fn arc_blend(a: &Pose, b: &Pose, u: f32) -> Pose {
    use glam::{Mat3, Quat, Vec3};
    let u = u.clamp(0.0, 1.0);
    let (qa, qb) = (Quat::from_array(a.rotation).normalize(), Quat::from_array(b.rotation).normalize());
    let angle = qa.angle_between(qb);
    if !(0.035..=3.0).contains(&angle) {
        return blend(a, b, u);
    }
    let (pa, pb) = (Vec3::from(a.position), Vec3::from(b.position));
    // (R0 - R1) k = p1 - p0, least squares with a little damping (the system has rank 2:
    // nothing along the turn's axis is learnt, and the minimal k is the one wanted).
    let m = Mat3::from_quat(qa) - Mat3::from_quat(qb);
    let mt = m.transpose();
    let normal = mt * m + Mat3::from_diagonal(Vec3::splat(1e-4));
    if normal.determinant().abs() < 1e-12 {
        return blend(a, b, u);
    }
    let k = normal.inverse() * (mt * (pb - pa));
    if !k.is_finite() || k.length() > 4.0 {
        return blend(a, b, u);
    }
    let (ca, cb) = (pa + qa * k, pb + qb * k);
    let q = Quat::from_array(nlerp(a.rotation, b.rotation, u));
    let c = ca.lerp(cb, u);
    let p = c - q * k;
    Pose { position: p.to_array(), rotation: q.to_array() }
}

fn distance(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The worker's clock moved onto the page's.
#[derive(Clone, Debug, Default)]
struct Clock {
    /// page ms - worker ms, the smallest seen (relaxed upward slowly).
    offset: Option<f64>,
    last_arrival: f64,
    last_server: f64,
    /// The newest frame's stamp (page ms).
    newest: Option<f64>,
    /// The stamp of the frame before the newest.
    previous: Option<f64>,
    /// How old the newest stamp was when each frame arrived (ms).
    stale: VecDeque<f64>,
    /// The last frame had a clock.
    active: bool,
    /// Frames stamped by the clock.
    frames: u64,
}

/// Pose histories of the parts (and the client's camera) that are moving.
#[derive(Clone, Debug)]
pub struct Interp {
    tracks: crate::fasthash::FastMap<u32, Track>,
    /// Character parts relative to the part they hang from.
    rel: crate::fasthash::FastMap<u32, Track>,
    camera: Track,
    last_frame: Option<f64>,
    /// Average time between frames that carried motion (ms).
    interval: f64,
    /// A fixed delay instead of the measured one (tests, recordings).
    pub fixed_delay: Option<f64>,
    /// Which percentile of the staleness the delay covers (with a clock).
    pub quantile: f64,
    clock: Clock,
    /// The delay drawn with now (eases toward the target).
    eased: Option<f64>,
    eased_at: Option<f64>,
}

impl Default for Interp {
    fn default() -> Self {
        Interp {
            tracks: Default::default(),
            rel: Default::default(),
            camera: Track::default(),
            last_frame: None,
            interval: 100.0,
            fixed_delay: None,
            quantile: DELAY_QUANTILE,
            clock: Clock::default(),
            eased: None,
            eased_at: None,
        }
    }
}

fn percentile(values: &VecDeque<f64>, p: f64) -> f64 {
    let mut v: Vec<f64> = values.iter().copied().collect();
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return 0.0;
    }
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i.min(v.len() - 1)]
}

impl Interp {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget all motion (a reset or a new generation). The clock stays: it is the worker's.
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.rel.clear();
        self.camera = Track::default();
    }

    /// Stamps a frame that arrived at `arrival` (page ms) and carried the worker's clock
    /// `server_us` (or none): the time its poses are kept at.
    pub fn stamp(&mut self, arrival: f64, server_us: Option<u64>) -> f64 {
        let Some(us) = server_us else {
            self.clock.active = false;
            return arrival;
        };
        let server = us as f64 / 1000.0;
        let sample = arrival - server;
        let c = &mut self.clock;
        let offset = match c.offset {
            // A worker that started over (a new process: its clock went back) or a path that
            // got far slower: start again.
            Some(o) if server >= c.last_server - 1.0 && (sample - o).abs() < 10_000.0 => {
                let relaxed = o + (arrival - c.last_arrival).max(0.0) * OFFSET_RELAX;
                relaxed.min(sample)
            }
            _ => {
                c.stale.clear();
                c.newest = None;
                sample
            }
        };
        c.offset = Some(offset);
        c.last_arrival = arrival;
        c.last_server = server;
        let stamp = server + offset;
        if let Some(newest) = c.newest {
            if c.stale.len() == STALE_SAMPLES {
                c.stale.pop_front();
            }
            c.stale.push_back((arrival - newest).max(0.0));
        }
        if c.newest.is_none_or(|n| stamp > n) {
            c.previous = c.newest;
            c.newest = Some(stamp);
        }
        c.active = true;
        c.frames += 1;
        stamp
    }

    /// Whether frames are timed by the worker's clock.
    pub fn clocked(&self) -> bool {
        self.clock.active
    }

    /// The newest frame's stamp (page ms), if frames carry a clock.
    pub fn newest(&self) -> Option<f64> {
        self.clock.newest.filter(|_| self.clock.active)
    }

    /// Page ms minus worker ms (the smallest seen), if frames carry a clock.
    pub fn offset(&self) -> Option<f64> {
        self.clock.offset.filter(|_| self.clock.active)
    }

    /// The delay the stream needs now (ms), before easing.
    pub fn target_delay(&self) -> f64 {
        if let Some(d) = self.fixed_delay {
            return d;
        }
        if self.clock.active && self.clock.stale.len() >= 4 {
            return (percentile(&self.clock.stale, self.quantile) + DELAY_MARGIN).clamp(20.0, 450.0);
        }
        (self.interval * 1.25 + 15.0).clamp(40.0, 400.0)
    }

    /// How far behind the newest poses the view draws (ms).
    pub fn delay(&self) -> f64 {
        self.fixed_delay.or(self.eased).unwrap_or_else(|| self.target_delay())
    }

    /// Moves the eased delay toward the target for a clock of `now`: up at a tenth of real time
    /// (motion plays 10 % slower until the stream is covered), down at 3 % (invisible).
    pub fn advance(&mut self, now: f64) {
        let target = self.target_delay();
        let dt = self.eased_at.map_or(0.0, |at| (now - at).clamp(0.0, 250.0));
        self.eased_at = Some(now);
        let cur = self.eased.unwrap_or(target);
        let next = if target > cur { (cur + dt * 0.1).min(target) } else { (cur - dt * 0.03).max(target) };
        self.eased = Some(next);
    }

    /// The time to draw for a clock of `now`.
    pub fn draw_time(&self, now: f64) -> f64 {
        now - self.delay()
    }

    /// A frame with motion arrived at `t`: learn the pull interval.
    pub fn frame_arrived(&mut self, t: f64) {
        if let Some(last) = self.last_frame {
            let gap = t - last;
            if gap > 1.0 && gap < 2000.0 {
                self.interval += (gap - self.interval) * 0.15;
            }
        }
        self.last_frame = Some(t);
    }

    /// The average pull interval measured so far (ms).
    pub fn interval(&self) -> f64 {
        self.interval
    }

    /// The time a part that stood still until a frame stamped `t` was last seen standing:
    /// the frame before (clocked), else one interval earlier.
    fn before(&self, t: f64) -> f64 {
        let interval = self.interval.max(16.0);
        match (self.clock.active, self.clock.previous) {
            (true, Some(p)) if p < t && t - p < 4.0 * interval.max(100.0) => p,
            _ => t - interval,
        }
    }

    /// The newest frame's stamp, or infinity (no extrapolation) without a clock.
    fn newest_or(&self, _t: f64) -> f64 {
        match self.clock.newest {
            Some(n) if self.clock.active => n,
            _ => f64::INFINITY,
        }
    }

    /// A part moved from `old` (its pose before this frame, if the view had
    /// it) to `new` at `t`.
    pub fn moved(&mut self, id: u32, t: f64, old: Option<Pose>, new: Pose) {
        let before = self.before(t);
        let track = self.tracks.entry(id).or_default();
        moved(track, before, t, old, new);
    }

    /// A character part's pose relative to its parent part moved from `old` to `new` at `t`.
    pub fn rel_moved(&mut self, id: u32, t: f64, old: Option<Pose>, new: Pose) {
        let before = self.before(t);
        let track = self.rel.entry(id).or_default();
        moved(track, before, t, old, new);
    }

    /// The client's camera moved.
    pub fn camera_moved(&mut self, t: f64, old: Option<Pose>, new: Pose) {
        let before = self.before(t);
        moved(&mut self.camera, before, t, old, new);
    }

    /// A part left (or was re-sent whole): drop its history.
    pub fn forget(&mut self, id: u32) {
        self.tracks.remove(&id);
        self.rel.remove(&id);
    }

    /// Where a moving part is at draw time `t` (`None`: not moving, use the scene's pose).
    pub fn pose(&self, id: u32, t: f64) -> Option<Pose> {
        self.tracks.get(&id)?.at(t, self.newest_or(t), Blend::Linear)
    }

    /// A character part relative to its parent at draw time `t` (`None`: it hasn't moved
    /// against it).
    pub fn rel_pose(&self, id: u32, t: f64) -> Option<Pose> {
        self.rel.get(&id)?.at(t, self.newest_or(t), Blend::Arc)
    }

    /// The newest pose a part's track has, and its stamp.
    pub fn latest(&self, id: u32) -> Option<(f64, Pose)> {
        self.tracks.get(&id)?.samples.last().copied()
    }

    /// The client's camera at draw time `t`.
    pub fn camera(&self, t: f64) -> Option<Pose> {
        self.camera.at(t, self.newest_or(t), Blend::Linear)
    }

    /// The client's newest camera pose.
    pub fn camera_latest(&self) -> Option<Pose> {
        self.camera.samples.last().map(|s| s.1)
    }

    /// Drop the tracks of parts that stopped moving before `t`.
    pub fn prune(&mut self, t: f64) {
        self.tracks.retain(|_, tr| tr.samples.last().is_some_and(|s| s.0 > t - IDLE_MS));
        self.rel.retain(|_, tr| tr.samples.last().is_some_and(|s| s.0 > t - IDLE_MS));
    }

    /// Parts moving now.
    pub fn moving(&self) -> usize {
        self.tracks.len()
    }

    /// The measured staleness (ms): its median and 90th percentile, and how many samples.
    pub fn staleness(&self) -> (f64, f64, usize) {
        (percentile(&self.clock.stale, 0.5), percentile(&self.clock.stale, 0.9), self.clock.stale.len())
    }
}

fn moved(track: &mut Track, before: f64, t: f64, old: Option<Pose>, new: Pose) {
    if track.samples.is_empty() {
        if let Some(old) = old {
            // It stood still until the frame before this one: start the blend there.
            track.push(before.min(t - 1.0), old);
        }
    }
    if let Some(last) = track.samples.last() {
        if distance(&last.1.position, &new.position) > SNAP_STUDS {
            track.samples.clear();
        }
    }
    track.push(t, new);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Pose {
        Pose { position: [x, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }
    }

    #[test]
    fn a_moving_part_is_drawn_between_its_last_two_poses() {
        let mut ip = Interp::new();
        ip.moved(1, 1000.0, Some(at(0.0)), at(10.0));
        // It stood at 0 until one interval (100 ms) before the pull.
        assert_eq!(ip.pose(1, 850.0).unwrap().position[0], 0.0);
        assert!((ip.pose(1, 950.0).unwrap().position[0] - 5.0).abs() < 1e-4);
        ip.moved(1, 1100.0, Some(at(10.0)), at(20.0));
        assert!((ip.pose(1, 1075.0).unwrap().position[0] - 17.5).abs() < 1e-4);
        assert!(ip.pose(2, 1000.0).is_none(), "parts that never moved use the scene's pose");
    }

    #[test]
    fn a_part_the_newest_frame_moved_goes_on_a_little_then_holds() {
        let mut ip = Interp::new();
        let t = ip.stamp(1000.0, Some(1_000_000));
        ip.moved(1, t, Some(at(0.0)), at(10.0));
        let t = ip.stamp(1100.0, Some(1_100_000));
        ip.moved(1, t, Some(at(10.0)), at(20.0));
        assert_eq!(t, 1100.0);
        // 50 ms late: on at 10 studs per 100 ms.
        assert!((ip.pose(1, 1150.0).unwrap().position[0] - 25.0).abs() < 1e-3);
        // Never more than EXTRAPOLATE_MS ahead.
        assert!((ip.pose(1, 2000.0).unwrap().position[0] - (20.0 + EXTRAPOLATE_MS as f32 / 10.0)).abs() < 1e-3);
        // A newer frame that didn't move it: it stopped where it was.
        ip.stamp(1200.0, Some(1_200_000));
        assert_eq!(ip.pose(1, 1250.0).unwrap().position[0], 20.0);
    }

    #[test]
    fn teleports_snap_instead_of_sliding() {
        let mut ip = Interp::new();
        ip.moved(1, 1000.0, Some(at(0.0)), at(5.0));
        ip.moved(1, 1100.0, Some(at(5.0)), at(500.0));
        assert_eq!(ip.pose(1, 1050.0).unwrap().position[0], 500.0);
    }

    #[test]
    fn rotations_take_the_short_way_and_stay_unit() {
        let a = Pose { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0] };
        let s = std::f32::consts::FRAC_1_SQRT_2;
        // 90 degrees about Y, given with the opposite sign (same rotation).
        let b = Pose { position: [0.0; 3], rotation: [0.0, -s, 0.0, -s] };
        let mid = blend(&a, &b, 0.5);
        let len: f32 = mid.rotation.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((len - 1.0).abs() < 1e-5);
        // Halfway is 45 degrees, not the long way round.
        let angle = 2.0 * mid.rotation[3].abs().acos();
        assert!((angle - std::f32::consts::FRAC_PI_4).abs() < 1e-3, "{angle}");
    }

    #[test]
    fn a_swinging_limb_keeps_its_length_between_samples() {
        use glam::{Quat, Vec3};
        // A leg 2 studs long hanging from a hip at the origin, swinging 40° each way about X.
        let hip = Vec3::ZERO;
        let leg = |deg: f32| {
            let q = Quat::from_rotation_x(deg.to_radians());
            let centre = hip + q * Vec3::new(0.0, -1.0, 0.0);
            Pose { position: centre.to_array(), rotation: q.to_array() }
        };
        let (a, b) = (leg(-40.0), leg(40.0));
        let mid_lerp = blend(&a, &b, 0.5);
        let mid_arc = arc_blend(&a, &b, 0.5);
        // The straight blend cuts across: the leg's middle comes up toward the hip.
        assert!(Vec3::from(mid_lerp.position).distance(hip) < 0.8);
        // On the arc it stays 1 stud from the hip, straight down at the middle of the swing.
        assert!((Vec3::from(mid_arc.position).distance(hip) - 1.0).abs() < 1e-3, "{:?}", mid_arc.position);
        for u in [0.1f32, 0.3, 0.7, 0.9] {
            let p = arc_blend(&a, &b, u);
            assert!((Vec3::from(p.position).distance(hip) - 1.0).abs() < 1e-3);
        }
        // A pure slide (no turn) blends straight.
        let (s0, s1) = (at(0.0), at(2.0));
        assert!((arc_blend(&s0, &s1, 0.25).position[0] - 0.5).abs() < 1e-5);
    }

    #[test]
    fn the_worker_clock_times_poses_however_late_frames_arrive() {
        let mut ip = Interp::new();
        // The worker reads every 100 ms; the frames arrive 20 ms later, some 60 ms later.
        let lateness = [20.0, 80.0, 20.0, 20.0, 50.0, 20.0, 80.0, 20.0];
        let mut stamps = Vec::new();
        for (k, late) in lateness.iter().enumerate() {
            let server_ms = 5_000.0 + k as f64 * 100.0;
            let arrival = 1_000.0 + server_ms - 5_000.0 + late;
            let t = ip.stamp(arrival, Some((server_ms * 1000.0) as u64));
            ip.moved(1, t, Some(at(k as f32)), at(k as f32 + 1.0));
            stamps.push(t);
        }
        assert!(ip.clocked());
        // Stamps are the worker's 100 ms apart, on the fastest path's offset.
        for pair in stamps.windows(2).skip(1) {
            assert!((pair[1] - pair[0] - 100.0).abs() < 1.0, "{stamps:?}");
        }
        // The delay covers the worst lateness plus the interval, not more.
        let d = ip.target_delay();
        assert!(d >= 100.0 + 60.0 - 1.0 && d < 100.0 + 60.0 + 20.0, "{d}");
        // A worker that started over (its clock went back) is followed at once.
        let t = ip.stamp(2_000.0, Some(1_000));
        assert!((t - 2_000.0).abs() < 1e-6);
        // A frame without a clock is stamped when it arrived.
        assert_eq!(ip.stamp(3_000.0, None), 3_000.0);
        assert!(!ip.clocked());
    }

    #[test]
    fn the_delay_eases_toward_the_target_and_idle_tracks_are_dropped() {
        let mut ip = Interp::new();
        for k in 0..40 {
            ip.frame_arrived(k as f64 * 200.0);
        }
        assert!((ip.interval() - 200.0).abs() < 5.0);
        assert!(ip.delay() > 240.0 && ip.delay() < 280.0, "{}", ip.delay());
        // At 30 frames a second on the clock the target drops to ~40 ms; the drawn delay
        // eases down at 3 % of real time.
        ip.advance(0.0);
        let before = ip.delay();
        for k in 0..30 {
            let server = 10_000.0 + k as f64 * 33.3;
            ip.stamp(server - 10_000.0 + 15.0, Some((server * 1000.0) as u64));
        }
        assert!(ip.target_delay() < 60.0, "{}", ip.target_delay());
        ip.advance(100.0);
        assert!((ip.delay() - (before - 3.0)).abs() < 1.0, "{} {}", ip.delay(), before);
        ip.fixed_delay = Some(50.0);
        assert_eq!(ip.draw_time(1000.0), 950.0);
        ip.moved(3, 1000.0, None, at(1.0));
        assert_eq!(ip.moving(), 1);
        ip.prune(1000.0 + IDLE_MS + 1.0);
        assert_eq!(ip.moving(), 0);
    }

    #[test]
    fn frames_applied_at_once_keep_only_the_newest_pose() {
        let mut ip = Interp::new();
        for x in 0..10 {
            ip.moved(1, 500.0, Some(at(x as f32)), at(x as f32 + 1.0));
        }
        assert_eq!(ip.pose(1, 500.0).unwrap().position[0], 10.0);
    }
}
