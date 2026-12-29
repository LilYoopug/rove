//! Rove voice send: the audio a user asks Rove to speak in voice chat, made safe to send.
//!
//! Used by both the session worker (rust-client) and rove-web, so the numbers below are
//! the one contract (~/relcheck/voice-send/DESIGN.md §1.6):
//! - every clip is trimmed, faded and normalised to [`TARGET_LUFS`] integrated loudness
//!   (ITU-R BS.1770-4: K-weighting, 400 ms blocks, -70 LUFS absolute and -10 LU relative
//!   gates), with at most [`MAX_GAIN_DB`] of boost;
//! - a lookahead limiter with 4x oversampled true-peak detection holds -3 dBTP;
//! - [`clamp`] is the last line of defence: no sample ever leaves Rove above
//!   [`CEILING`] (-3.01 dBFS), whatever came before it.
//!
//! Pure Rust, no dependencies, no I/O.

pub const RATE: u32 = 48_000;
/// 20 ms at 48 kHz.
pub const FRAME: usize = 960;
/// 10 minutes at 48 kHz (owner decision 29 Dec: was 30 s).
pub const MAX_CLIP_SAMPLES: usize = 600 * 48_000;
/// -3.01 dBFS: the hard clamp every sample passes.
pub const CEILING: i16 = 23_170;
pub const TARGET_LUFS: f32 = -18.0;
pub const MAX_GAIN_DB: f32 = 12.0;
pub const PTT_TARGET_RMS_DBFS: f32 = -20.0;
/// The limiter's true-peak ceiling (dBTP).
pub const TRUE_PEAK_DBTP: f32 = -3.0;

const TRIM_DBFS: f32 = -50.0;
const TRIM_KEEP: usize = 960; // 20 ms
const FADE: usize = 480; // 10 ms
const MIN_SAMPLES: usize = 4_800; // 100 ms
const SILENT_LUFS: f32 = -60.0;
const LOOKAHEAD: usize = 240; // 5 ms
const RELEASE_S: f64 = 0.050;

#[derive(Clone, Debug, PartialEq)]
pub struct ClipReport {
    pub duration_ms: u32,
    pub input_lufs: f32,
    pub gain_db: f32,
    pub output_lufs: f32,
    pub peak_dbfs: f32,
    pub trimmed_ms: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DspError {
    /// Nothing audible (below -60 LUFS, or no sample above -50 dBFS).
    Silent,
    /// Under 100 ms after trimming.
    TooShort,
    /// Over 10 minutes after trimming.
    TooLong { ms: u32 },
}

impl std::fmt::Display for DspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DspError::Silent => write!(f, "The clip is silent"),
            DspError::TooShort => write!(f, "The clip is shorter than 0.1 s"),
            DspError::TooLong { ms } => write!(f, "The clip is {:.1} s long; the limit is 10 minutes", *ms as f64 / 1000.0),
        }
    }
}

impl std::error::Error for DspError {}

fn db_to_lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn lin_to_db(x: f64) -> f64 {
    if x > 0.0 {
        20.0 * x.log10()
    } else {
        -120.0
    }
}

// ---------------------------------------------------------------- resampling

/// sinc(u) * Blackman window over |u| <= HALF, sampled every 1/STEPS.
const HALF: usize = 16; // 32 taps at the narrower of the two rates
const STEPS: usize = 256;

fn kernel_table() -> Vec<f64> {
    let n = HALF * STEPS;
    (0..=n)
        .map(|i| {
            let u = i as f64 / STEPS as f64;
            let sinc = if u == 0.0 { 1.0 } else { (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u) };
            // Blackman over [-HALF, HALF]: w(0) = 1, w(HALF) = 0.
            let x = 0.5 + 0.5 * u / HALF as f64;
            let w = 0.42 - 0.5 * (std::f64::consts::TAU * x).cos() + 0.08 * (2.0 * std::f64::consts::TAU * x).cos();
            sinc * w
        })
        .collect()
}

fn kernel_at(table: &[f64], u: f64) -> f64 {
    let a = u.abs() * STEPS as f64;
    let i = a as usize;
    if i + 1 >= table.len() {
        return 0.0;
    }
    let f = a - i as f64;
    table[i] * (1.0 - f) + table[i + 1] * f
}

/// f32 interleaved at any rate/channels -> 48 k mono f32 (windowed-sinc, 32 taps).
/// Channels are averaged. A rate of 0 or 0 channels gives an empty result.
pub fn to_mono_48k(samples: &[f32], rate: u32, channels: u16) -> Vec<f32> {
    if rate == 0 || channels == 0 {
        return Vec::new();
    }
    let ch = channels as usize;
    let mono: Vec<f64> = samples
        .chunks_exact(ch)
        .map(|f| f.iter().map(|s| if s.is_finite() { *s as f64 } else { 0.0 }).sum::<f64>() / ch as f64)
        .collect();
    if rate == RATE {
        return mono.into_iter().map(|s| s as f32).collect();
    }
    if mono.is_empty() {
        return Vec::new();
    }
    let table = kernel_table();
    let ratio = rate as f64 / RATE as f64; // input samples per output sample
    // Cutoff (relative to the input rate's Nyquist): the output's Nyquist when going down.
    let fc = if ratio > 1.0 { 1.0 / ratio } else { 1.0 };
    let reach = (HALF as f64 / fc).ceil() as i64;
    let out_len = ((mono.len() as f64) / ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for n in 0..out_len {
        let t = n as f64 * ratio;
        let center = t.floor() as i64;
        let mut acc = 0.0;
        let mut wsum = 0.0;
        for k in (center - reach + 1)..=(center + reach) {
            let h = fc * kernel_at(&table, (t - k as f64) * fc);
            if h == 0.0 {
                continue;
            }
            wsum += h;
            if k >= 0 && (k as usize) < mono.len() {
                acc += h * mono[k as usize];
            }
        }
        // Normalise the DC gain of this phase (the table is not exactly unity per phase).
        out.push(if wsum.abs() > 1e-9 { (acc / wsum) as f32 } else { 0.0 });
    }
    out
}

// ---------------------------------------------------------------- loudness

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Biquad { b0: b[0], b1: b[1], b2: b[2], a1: a[0], a2: a[1], z1: 0.0, z2: 0.0 }
    }
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// BS.1770-4 integrated loudness (LUFS) of 48 kHz mono. -inf-ish (-120) for silence.
pub fn integrated_lufs(mono48: &[f32]) -> f32 {
    // K-weighting at 48 kHz (BS.1770-4 table 1 and 2).
    let mut shelf = Biquad::new([1.53512485958697, -2.69169618940638, 1.19839281085285], [-1.69065929318241, 0.73248077421585]);
    let mut hp = Biquad::new([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]);
    let sq: Vec<f64> = mono48
        .iter()
        .map(|s| {
            let y = hp.run(shelf.run(*s as f64));
            y * y
        })
        .collect();
    if sq.is_empty() {
        return -120.0;
    }
    let block = 19_200; // 400 ms
    let hop = 4_800; // 75% overlap
    let mut prefix = Vec::with_capacity(sq.len() + 1);
    prefix.push(0.0f64);
    for v in &sq {
        prefix.push(prefix.last().unwrap() + v);
    }
    let mut blocks: Vec<f64> = Vec::new();
    if sq.len() < block {
        blocks.push(prefix[sq.len()] / sq.len() as f64);
    } else {
        let mut start = 0;
        while start + block <= sq.len() {
            blocks.push((prefix[start + block] - prefix[start]) / block as f64);
            start += hop;
        }
    }
    let lufs = |ms: f64| if ms > 0.0 { -0.691 + 10.0 * ms.log10() } else { -120.0 };
    let abs: Vec<f64> = blocks.iter().copied().filter(|z| lufs(*z) > -70.0).collect();
    if abs.is_empty() {
        return -120.0;
    }
    let rel_gate = lufs(abs.iter().sum::<f64>() / abs.len() as f64) - 10.0;
    let rel: Vec<f64> = abs.iter().copied().filter(|z| lufs(*z) > rel_gate).collect();
    if rel.is_empty() {
        return -120.0;
    }
    lufs(rel.iter().sum::<f64>() / rel.len() as f64) as f32
}

// ---------------------------------------------------------------- true peak

/// 4x oversampling interpolator: the three in-between phases (0.25, 0.5, 0.75) of a
/// 16-tap windowed sinc.
struct Oversampler {
    phases: [[f64; 16]; 3],
}

impl Oversampler {
    fn new() -> Self {
        let mut phases = [[0.0; 16]; 3];
        for (p, row) in phases.iter_mut().enumerate() {
            let frac = (p + 1) as f64 / 4.0;
            let mut sum = 0.0;
            for (k, h) in row.iter_mut().enumerate() {
                // Taps at offsets -7..=8 around the sample; the window spans 8 each side.
                let off = k as f64 - 7.0;
                let x = frac - off; // |x| < 8
                let sinc = (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x);
                let w = 0.5 + 0.5 * x / 8.0;
                *h = sinc * (0.42 - 0.5 * (std::f64::consts::TAU * w).cos() + 0.08 * (2.0 * std::f64::consts::TAU * w).cos());
                sum += *h;
            }
            for h in row.iter_mut() {
                *h /= sum;
            }
        }
        Oversampler { phases }
    }

    /// The largest |value| on the 4x grid between sample n and n+1 (inclusive of n).
    fn peak_at(&self, x: &[f64], n: usize) -> f64 {
        let mut m = x[n].abs();
        for row in &self.phases {
            let mut acc = 0.0;
            for (k, h) in row.iter().enumerate() {
                let i = n as i64 + k as i64 - 7;
                if i >= 0 && (i as usize) < x.len() {
                    acc += h * x[i as usize];
                }
            }
            m = m.max(acc.abs());
        }
        m
    }
}

/// The true peak (dBTP, 4x oversampled) of 48 kHz mono.
pub fn true_peak_dbtp(mono48: &[f32]) -> f32 {
    let x: Vec<f64> = mono48.iter().map(|s| *s as f64).collect();
    let os = Oversampler::new();
    let mut m: f64 = 0.0;
    for n in 0..x.len() {
        m = m.max(os.peak_at(&x, n));
    }
    lin_to_db(m) as f32
}

/// Offline lookahead limiter: gain never lets the 4x true peak pass `ceiling`; attack is a
/// smooth ramp over the 5 ms lookahead, release 50 ms.
fn limit_offline(x: &mut [f64], ceiling: f64) {
    let n = x.len();
    if n == 0 {
        return;
    }
    let os = Oversampler::new();
    // Required gain per sample (the peak between n-1 and n+1 counts for both).
    let mut tp = vec![0.0; n];
    for (i, t) in tp.iter_mut().enumerate() {
        *t = os.peak_at(x, i);
    }
    let req: Vec<f64> = (0..n)
        .map(|i| {
            let p = tp[i].max(if i > 0 { tp[i - 1] } else { 0.0 });
            if p > ceiling { ceiling / p } else { 1.0 }
        })
        .collect();
    if req.iter().all(|g| *g >= 1.0) {
        return;
    }
    // Symmetric sliding minimum (radius L), then a box average of radius L: every value
    // averaged around n is a minimum over a window containing n, so the result never
    // exceeds req[n].
    let l = LOOKAHEAD;
    let mut gmin = vec![1.0; n];
    let mut dq: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    let mut next = 0;
    for i in 0..n {
        let hi = (i + l).min(n - 1);
        while next <= hi {
            while dq.back().is_some_and(|&b| req[b] >= req[next]) {
                dq.pop_back();
            }
            dq.push_back(next);
            next += 1;
        }
        while dq.front().is_some_and(|&f| f + l < i) {
            dq.pop_front();
        }
        gmin[i] = req[*dq.front().unwrap()];
    }
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0f64);
    for g in &gmin {
        prefix.push(prefix.last().unwrap() + g);
    }
    let coef = 1.0 - (-1.0 / (RELEASE_S * RATE as f64)).exp();
    let mut g_prev = 1.0f64;
    for i in 0..n {
        let lo = i.saturating_sub(l);
        let hi = (i + l).min(n - 1);
        // Outside the buffer the gain is 1 (as if padded with silence).
        let pad = (2 * l + 1) - (hi - lo + 1);
        let avg = (prefix[hi + 1] - prefix[lo] + pad as f64) / (2 * l + 1) as f64;
        let smooth = avg.min(req[i]);
        let g = smooth.min(g_prev + (1.0 - g_prev) * coef);
        x[i] *= g;
        g_prev = g;
    }
}

/// Streaming lookahead limiter (5 ms delay): a linear gain ramp that always reaches the
/// gain a coming peak needs by the time it plays, 50 ms release.
struct StreamLimiter {
    delay: std::collections::VecDeque<f64>,
    req: std::collections::VecDeque<f64>,
    gain: f64,
    coef: f64,
    ceiling: f64,
}

impl StreamLimiter {
    fn new(ceiling: f64) -> Self {
        StreamLimiter {
            delay: std::iter::repeat(0.0).take(LOOKAHEAD).collect(),
            req: std::iter::repeat(1.0).take(LOOKAHEAD).collect(),
            gain: 1.0,
            coef: 1.0 - (-1.0 / (RELEASE_S * RATE as f64)).exp(),
            ceiling,
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        // Sample peak for streaming (the final clamp catches inter-sample overs).
        let p = x.abs();
        self.delay.push_back(x);
        self.req.push_back(if p > self.ceiling { self.ceiling / p } else { 1.0 });
        let out = self.delay.pop_front().unwrap_or(0.0);
        let now_req = self.req.pop_front().unwrap_or(1.0);
        // The steepest descent any queued requirement needs: reach req[j] within j+1 steps.
        let mut step: f64 = 0.0;
        for (j, r) in self.req.iter().enumerate() {
            if *r < self.gain {
                step = step.max((self.gain - r) / (j + 2) as f64);
            }
        }
        let mut g = if step > 0.0 { self.gain - step } else { self.gain + (1.0 - self.gain) * self.coef };
        g = g.min(now_req).min(1.0);
        self.gain = g;
        out * g
    }
}

// ---------------------------------------------------------------- clips

fn to_i16_clamped(x: &[f64]) -> Vec<i16> {
    let c = CEILING as f64;
    x.iter().map(|s| (s * 32768.0).round().clamp(-c, c) as i16).collect()
}

/// Trim leading/trailing < -50 dBFS (keep 20 ms), 10 ms fades, BS.1770 integrated
/// loudness (K-weighted, -70 LUFS abs gate, -10 LU rel gate) to TARGET_LUFS
/// (gain ≤ MAX_GAIN_DB), lookahead limiter (5 ms, 4× oversampled true-peak, -3 dBTP,
/// 50 ms release), clamp to CEILING. Rejects < 100 ms (TooShort), > 10 minutes after
/// trim (TooLong), loudness < -60 LUFS (Silent).
pub fn normalize_clip(mono48: &[f32]) -> Result<(Vec<i16>, ClipReport), DspError> {
    let thr = db_to_lin(TRIM_DBFS as f64) as f32;
    let first = mono48.iter().position(|s| s.is_finite() && s.abs() > thr).ok_or(DspError::Silent)?;
    let last = mono48.iter().rposition(|s| s.is_finite() && s.abs() > thr).ok_or(DspError::Silent)?;
    let start = first.saturating_sub(TRIM_KEEP);
    let end = (last + 1 + TRIM_KEEP).min(mono48.len());
    let len = end - start;
    let trimmed_ms = ((mono48.len() - len) as u64 * 1000 / RATE as u64) as u32;
    if len < MIN_SAMPLES {
        return Err(DspError::TooShort);
    }
    if len > MAX_CLIP_SAMPLES {
        return Err(DspError::TooLong { ms: (len as u64 * 1000 / RATE as u64) as u32 });
    }
    let mut x: Vec<f64> = mono48[start..end].iter().map(|s| if s.is_finite() { (*s as f64).clamp(-8.0, 8.0) } else { 0.0 }).collect();
    let fade = FADE.min(len / 2);
    for i in 0..fade {
        let g = 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / fade as f64).cos();
        x[i] *= g;
        x[len - 1 - i] *= g;
    }
    let as_f32: Vec<f32> = x.iter().map(|s| *s as f32).collect();
    let input_lufs = integrated_lufs(&as_f32);
    if input_lufs < SILENT_LUFS {
        return Err(DspError::Silent);
    }
    let gain_db = (TARGET_LUFS - input_lufs).min(MAX_GAIN_DB);
    let g = db_to_lin(gain_db as f64);
    for s in x.iter_mut() {
        *s *= g;
    }
    limit_offline(&mut x, db_to_lin(TRUE_PEAK_DBTP as f64));
    let mut pcm = to_i16_clamped(&x);
    clamp(&mut pcm);
    let out_f: Vec<f32> = pcm.iter().map(|s| *s as f32 / 32768.0).collect();
    let output_lufs = integrated_lufs(&out_f);
    let (_, peak_dbfs) = rms_peak_dbfs(&pcm);
    let report = ClipReport {
        duration_ms: (pcm.len() as u64 * 1000 / RATE as u64) as u32,
        input_lufs: round1(input_lufs),
        gain_db: round1(gain_db),
        output_lufs: round1(output_lufs),
        peak_dbfs: round1(peak_dbfs),
        trimmed_ms,
    };
    Ok((pcm, report))
}

fn round1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

// ---------------------------------------------------------------- push-to-talk

const PTT_GATE_DBFS: f64 = -55.0;
const PTT_MIN_GAIN_DB: f64 = -20.0;
const PTT_MAX_GAIN_DB: f64 = 12.0;
const PTT_ATTACK_S: f64 = 0.010;
const PTT_RELEASE_S: f64 = 0.500;

/// Streaming PTT leveller: AGC toward PTT_TARGET_RMS_DBFS (gain -20..+12 dB,
/// attack 10 ms, release 500 ms, no gain on < -55 dBFS noise), same limiter, clamp.
/// The limiter delays the stream by 5 ms.
pub struct StreamLeveler {
    gain_db: f64,
    /// Mean squares of the last 400 ms of frames above the gate (the AGC's level).
    window: std::collections::VecDeque<(f64, usize)>,
    attack: f64,
    release: f64,
    limiter: StreamLimiter,
}

impl Default for StreamLeveler {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamLeveler {
    pub fn new() -> Self {
        StreamLeveler {
            gain_db: 0.0,
            window: std::collections::VecDeque::new(),
            attack: 1.0 - (-1.0 / (PTT_ATTACK_S * RATE as f64)).exp(),
            release: 1.0 - (-1.0 / (PTT_RELEASE_S * RATE as f64)).exp(),
            limiter: StreamLimiter::new(db_to_lin(TRUE_PEAK_DBTP as f64)),
        }
    }

    pub fn process(&mut self, frame: &mut [i16]) {
        if frame.is_empty() {
            return;
        }
        let (rms, _) = rms_peak_dbfs(frame);
        // Below the gate the gain holds (noise is never boosted); otherwise the level is
        // the RMS of the last 400 ms of speech, so syllables don't pump the gain.
        let want = if (rms as f64) < PTT_GATE_DBFS {
            self.gain_db.min(PTT_MAX_GAIN_DB)
        } else {
            let ms = frame.iter().map(|s| (*s as f64 / 32768.0).powi(2)).sum::<f64>();
            self.window.push_back((ms, frame.len()));
            while self.window.iter().map(|w| w.1).sum::<usize>() > 19_200 && self.window.len() > 1 {
                self.window.pop_front();
            }
            let (sum, n) = self.window.iter().fold((0.0, 0usize), |(a, b), w| (a + w.0, b + w.1));
            let level = lin_to_db((sum / n.max(1) as f64).sqrt());
            (PTT_TARGET_RMS_DBFS as f64 - level).clamp(PTT_MIN_GAIN_DB, PTT_MAX_GAIN_DB)
        };
        let mut out = Vec::with_capacity(frame.len());
        for s in frame.iter() {
            let coef = if want < self.gain_db { self.attack } else { self.release };
            self.gain_db += (want - self.gain_db) * coef;
            let x = *s as f64 / 32768.0 * db_to_lin(self.gain_db);
            out.push(self.limiter.process(x));
        }
        let pcm = to_i16_clamped(&out);
        frame.copy_from_slice(&pcm);
    }
}

/// Last line of defence: clamp every sample to ±CEILING. Worker calls it on ALL PCM.
pub fn clamp(pcm: &mut [i16]) {
    for s in pcm.iter_mut() {
        *s = (*s).clamp(-CEILING, CEILING);
    }
}

/// (RMS dBFS, sample-peak dBFS) of s16 PCM; -120 for silence.
pub fn rms_peak_dbfs(pcm: &[i16]) -> (f32, f32) {
    if pcm.is_empty() {
        return (-120.0, -120.0);
    }
    let mut sum = 0.0f64;
    let mut peak = 0i32;
    for s in pcm {
        let v = *s as f64;
        sum += v * v;
        peak = peak.max((*s as i32).abs());
    }
    let rms = (sum / pcm.len() as f64).sqrt() / 32768.0;
    (lin_to_db(rms) as f32, lin_to_db(peak as f64 / 32768.0) as f32)
}

// ---------------------------------------------------------------- WAV

fn u16le(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Minimal RIFF/WAVE reader (PCM 8/16/24/32-bit int, 32-bit float, any rate, 1-8 ch).
/// Returns interleaved f32 samples in [-1, 1], the rate and the channel count. A data
/// chunk whose size runs past the end of the file (a streamed WAV) is read as far as it
/// goes; a missing or short header is an error.
pub fn read_wav(bytes: &[u8]) -> Result<(Vec<f32>, u32, u16), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Not a WAV file (no RIFF/WAVE header)".into());
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // format, channels, rate, bits
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32le(bytes, pos + 4).ok_or("Truncated WAV chunk header")? as usize;
        let body = pos + 8;
        if id == b"fmt " {
            if size < 16 || body + 16 > bytes.len() {
                return Err("Truncated WAV fmt chunk".into());
            }
            let mut format = u16le(bytes, body).unwrap_or(0);
            let channels = u16le(bytes, body + 2).unwrap_or(0);
            let rate = u32le(bytes, body + 4).unwrap_or(0);
            let bits = u16le(bytes, body + 14).unwrap_or(0);
            if format == 0xFFFE {
                // WAVE_FORMAT_EXTENSIBLE: the sub-format GUID starts with the real tag.
                if size < 40 || body + 26 > bytes.len() {
                    return Err("Truncated WAV extensible fmt chunk".into());
                }
                format = u16le(bytes, body + 24).unwrap_or(0);
            }
            fmt = Some((format, channels, rate, bits));
        } else if id == b"data" {
            let (format, channels, rate, bits) = fmt.ok_or("WAV data before its fmt chunk")?;
            if !(1..=8).contains(&channels) {
                return Err(format!("WAV has {channels} channels; 1 to 8 are supported"));
            }
            if !(1_000..=768_000).contains(&rate) {
                return Err(format!("WAV sample rate {rate} is not supported"));
            }
            let width = match (format, bits) {
                (1, 8) => 1,
                (1, 16) => 2,
                (1, 24) => 3,
                (1, 32) | (3, 32) => 4,
                _ => return Err(format!("WAV format {format} with {bits}-bit samples is not supported")),
            };
            let end = body.saturating_add(size).min(bytes.len());
            let data = &bytes[body.min(end)..end];
            let frame = width * channels as usize;
            let usable = data.len() / frame * frame;
            let data = &data[..usable];
            let out: Vec<f32> = match (format, width) {
                (1, 1) => data.iter().map(|b| (*b as f32 - 128.0) / 128.0).collect(),
                (1, 2) => data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
                (1, 3) => data
                    .chunks_exact(3)
                    .map(|c| (((c[2] as i32) << 24 | (c[1] as i32) << 16 | (c[0] as i32) << 8) >> 8) as f32 / 8_388_608.0)
                    .collect(),
                (1, 4) => data.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0).collect(),
                _ => data
                    .chunks_exact(4)
                    .map(|c| {
                        let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                        if v.is_finite() { v.clamp(-8.0, 8.0) } else { 0.0 }
                    })
                    .collect(),
            };
            return Ok((out, rate, channels));
        }
        // Chunks are word aligned.
        pos = body.saturating_add(size).saturating_add(size & 1);
    }
    Err(if fmt.is_none() { "Truncated WAV: no fmt chunk".into() } else { "Truncated WAV: no data chunk".into() })
}

/// A 16-bit mono 48 kHz WAV of `pcm` (for tests, the example and debug output).
pub fn write_wav_mono48(pcm: &[i16]) -> Vec<u8> {
    let data = pcm.len() * 2;
    let mut b = Vec::with_capacity(44 + data);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + data) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data as u32).to_le_bytes());
    for s in pcm {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

#[cfg(test)]
mod tests;
