//! How smooth a walking character looks through the stream, simulated: the page's pull loop over
//! a network with jitter and page stalls, the worker reading its world at 60 frames a second, and
//! the view drawing at 60 frames a second. Compares the old timing (poses stamped when they
//! arrived, 100 ms between pulls) with the worker's clock, at 100 and 33 ms between pulls.
//!
//!     cargo run --release --example stream_sim [seed]
use rove_render::format::Pose;
use rove_render::interp::Interp;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    /// One-way transit (ms): 6 ms + an exponential tail, and 4 % slow spikes.
    fn transit(&mut self) -> f64 {
        let spike = if self.next() < 0.04 { 40.0 + 60.0 * self.next() } else { 0.0 };
        6.0 - 5.0 * (1.0 - self.next()).ln() + spike
    }
    /// The page's main thread busy when an answer lands (ms).
    fn stall(&mut self) -> f64 {
        let u = self.next();
        if u < 0.6 { 2.0 * self.next() } else if u < 0.92 { 4.0 + 20.0 * self.next() } else { 25.0 + 60.0 * self.next() }
    }
}

/// The character walks 1.5 s at 16 studs a second, then stands 1.5 s.
fn truth(t: f64) -> f32 {
    let cycle = 3000.0;
    let whole = (t / cycle).floor();
    let into = t - whole * cycle;
    (whole * 24.0 + (into.min(1500.0) / 1000.0) * 16.0) as f32
}

fn at(x: f32) -> Pose {
    Pose { position: [x, 3.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }
}

fn run(seed: u64, wait_ms: f64, clocked: bool, quantile: f64) -> String {
    let mut rng = Rng(seed);
    let mut ip = Interp::new();
    ip.quantile = quantile;
    // (arrival, read time) of every answer.
    let mut answers: Vec<(f64, f64)> = Vec::new();
    let mut send = 0.0;
    while send < 60_000.0 {
        let read = ((send + rng.transit() + 1.0) / (1000.0 / 60.0)).floor() * (1000.0 / 60.0);
        let arrival = read + 3.0 + rng.transit() + rng.stall();
        answers.push((arrival, read));
        send = arrival + wait_ms;
    }
    let mut next = 0;
    let mut last = truth(0.0);
    let (mut speeds, mut lags, mut frozen, mut moving_frames) = (Vec::new(), Vec::new(), 0, 0);
    let mut prev: Option<(f64, f32)> = None;
    let mut t = 0.0;
    while t < 60_000.0 {
        while next < answers.len() && answers[next].0 <= t {
            let (arrival, read) = answers[next];
            let stamp = ip.stamp(arrival, clocked.then_some((read * 1000.0) as u64 + 5_000_000));
            let x = truth(read);
            if x != last {
                ip.moved(1, stamp, Some(at(last)), at(x));
                last = x;
            }
            ip.frame_arrived(stamp);
            next += 1;
        }
        ip.advance(t);
        let dt = ip.draw_time(t);
        let drawn = ip.pose(1, dt).map_or(last, |p| p.position[0]);
        if t > 5_000.0 {
            let into = t % 3000.0;
            if let Some((pt, px)) = prev {
                // Frames well inside a walk: the true speed is 16.
                if into > 500.0 && into < 1400.0 {
                    let v = (drawn - px) as f64 / ((t - pt) / 1000.0);
                    speeds.push(v);
                    moving_frames += 1;
                    if (drawn - px).abs() < 1e-4 {
                        frozen += 1;
                    }
                    // How far behind the truth the drawn character is, in ms of walking.
                    lags.push(((truth(t) - drawn) as f64 / 16.0) * 1000.0);
                }
            }
        }
        prev = Some((t, drawn));
        t += 1000.0 / 60.0;
    }
    let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
    let sd = (speeds.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / speeds.len() as f64).sqrt();
    lags.sort_by(f64::total_cmp);
    let pulls = answers.len() as f64 / 60.0;
    format!(
        "{:>7} q{:.2} {:>5.0} ms wait: {:>4.1} pulls/s, drawn speed {:>5.2} studs/s (CV {:.3}), frozen frames {:>4.1} %, behind p50 {:>4.0} ms p90 {:>4.0} ms",
        if clocked { "clock" } else { "arrival" },
        quantile,
        wait_ms,
        pulls,
        mean,
        sd / mean,
        100.0 * frozen as f64 / moving_frames.max(1) as f64,
        lags[lags.len() / 2],
        lags[lags.len() * 9 / 10],
    )
}

fn main() {
    let seed = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0x9e37_79b9_7f4a_7c15);
    println!("{}", run(seed, 100.0, false, 0.9));
    println!("{}", run(seed, 33.0, false, 0.9));
    for q in [0.9, 0.95, 0.98] {
        println!("{}", run(seed, 100.0, true, q));
        println!("{}", run(seed, 33.0, true, q));
    }
}
