use super::*;

fn sine(freq: f64, amp: f64, rate: u32, secs: f64) -> Vec<f32> {
    let n = (rate as f64 * secs) as usize;
    (0..n).map(|i| (amp * (std::f64::consts::TAU * freq * i as f64 / rate as f64).sin()) as f32).collect()
}

/// A voiced, syllabic test signal: 150 Hz with harmonics under a 3 Hz envelope, scaled
/// to `rms_dbfs` overall.
fn speechlike(rms_dbfs: f64, secs: f64) -> Vec<f32> {
    let n = (48_000.0 * secs) as usize;
    let raw: Vec<f64> = (0..n)
        .map(|i| {
            let t = i as f64 / 48_000.0;
            let env = 0.55 + 0.45 * (std::f64::consts::TAU * 3.0 * t).sin();
            let v: f64 = (1..=8).map(|h| (std::f64::consts::TAU * 150.0 * h as f64 * t).sin() / h as f64).sum();
            env * v
        })
        .collect();
    let rms = (raw.iter().map(|x| x * x).sum::<f64>() / n as f64).sqrt();
    let g = db_to_lin(rms_dbfs) / rms;
    raw.iter().map(|x| (x * g) as f32).collect()
}

fn rms_db_f(x: &[f32]) -> f64 {
    lin_to_db((x.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt())
}

/// Residual after removing the best-fit sinusoid at `freq`, relative to it (dB).
fn residual_db(x: &[f32], freq: f64, rate: f64) -> f64 {
    let (mut ss, mut sc, mut cc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let w = std::f64::consts::TAU * freq * i as f64 / rate;
        let (s, c) = (w.sin(), w.cos());
        ss += s * s;
        sc += s * c;
        cc += c * c;
        xs += *v as f64 * s;
        xc += *v as f64 * c;
    }
    let det = ss * cc - sc * sc;
    let a = (xs * cc - xc * sc) / det;
    let b = (xc * ss - xs * sc) / det;
    let mut res = 0.0;
    let mut sig = 0.0;
    for (i, v) in x.iter().enumerate() {
        let w = std::f64::consts::TAU * freq * i as f64 / rate;
        let fit = a * w.sin() + b * w.cos();
        res += (*v as f64 - fit).powi(2);
        sig += fit * fit;
    }
    10.0 * (res / sig).log10()
}

#[test]
fn a_1khz_sine_at_minus_20_dbfs_measures_minus_23_lufs() {
    let l = integrated_lufs(&sine(1000.0, 0.1, 48_000, 5.0));
    assert!((l - -23.0).abs() <= 0.3, "{l}");
}

#[test]
fn loudness_gates_silence_and_short_signals() {
    assert!(integrated_lufs(&vec![0.0; 48_000]) <= -100.0);
    // Shorter than one 400 ms block: measured as one block.
    let l = integrated_lufs(&sine(1000.0, 0.1, 48_000, 0.2));
    assert!((l - -23.0).abs() <= 0.6, "{l}");
}

#[test]
fn a_full_scale_square_comes_out_under_the_ceiling() {
    let sq: Vec<f32> = (0..48_000 * 3).map(|i| if (i / 120) % 2 == 0 { 1.0 } else { -1.0 }).collect();
    let (pcm, rep) = normalize_clip(&sq).unwrap();
    assert!(pcm.iter().all(|s| s.unsigned_abs() <= CEILING as u16));
    assert!(rep.peak_dbfs <= -3.0, "{rep:?}");
    let f: Vec<f32> = pcm.iter().map(|s| *s as f32 / 32768.0).collect();
    let tp = true_peak_dbtp(&f);
    assert!(tp <= -2.9, "true peak {tp}");
    assert!(rep.gain_db < 0.0, "{rep:?}");
}

#[test]
fn speech_is_normalised_to_minus_18_lufs() {
    let (pcm, rep) = normalize_clip(&speechlike(-30.0, 4.0)).unwrap();
    assert!((rep.output_lufs - TARGET_LUFS).abs() <= 1.0, "{rep:?}");
    assert!(pcm.iter().all(|s| s.unsigned_abs() <= CEILING as u16));
    assert_eq!(rep.duration_ms, 4000);
    // Very quiet input: the boost stops at +12 dB.
    let (_, quiet) = normalize_clip(&speechlike(-50.0, 2.0)).unwrap();
    assert_eq!(quiet.gain_db, MAX_GAIN_DB, "{quiet:?}");
}

#[test]
fn silence_short_and_long_clips_are_refused() {
    assert_eq!(normalize_clip(&vec![0.0; 48_000]), Err(DspError::Silent));
    assert_eq!(normalize_clip(&vec![0.0001; 48_000]), Err(DspError::Silent));
    assert_eq!(normalize_clip(&[]), Err(DspError::Silent));
    assert_eq!(normalize_clip(&sine(440.0, 0.5, 48_000, 0.05)), Err(DspError::TooShort));
    match normalize_clip(&sine(440.0, 0.5, 48_000, 601.0)) {
        Err(DspError::TooLong { ms }) => assert!((600_990..=601_000).contains(&ms), "{ms}"),
        other => panic!("{other:?}"),
    }
    // Exactly 10 minutes is fine.
    assert!(normalize_clip(&sine(440.0, 0.5, 48_000, 600.0)).is_ok());
}

#[test]
fn trimming_keeps_20ms_and_reports_what_it_cut() {
    let mut x = vec![0.0f32; 48_000];
    x.extend(sine(440.0, 0.3, 48_000, 1.0));
    x.extend(vec![0.0f32; 24_000]);
    let (pcm, rep) = normalize_clip(&x).unwrap();
    // (the sine starts at zero, so its first audible sample is a few samples in)
    assert!((pcm.len() as i64 - (48_000 + 2 * 960)).abs() <= 2, "{}", pcm.len());
    assert!((rep.trimmed_ms as i64 - (1500 - 40)).abs() <= 1, "{rep:?}");
    // Faded in: the first sample is silent.
    assert_eq!(pcm[0], 0);
}

#[test]
fn resampling_44k1_keeps_length_and_adds_no_aliasing() {
    let x = sine(1000.0, 0.5, 44_100, 1.0);
    let y = to_mono_48k(&x, 44_100, 1);
    assert!((y.len() as i64 - 48_000).abs() <= 1, "{}", y.len());
    let r = residual_db(&y[200..y.len() - 200], 1000.0, 48_000.0);
    assert!(r < -60.0, "residual {r:.1} dB");
}

#[test]
fn resampling_96k_removes_what_48k_cannot_carry() {
    let a = sine(1000.0, 0.5, 96_000, 1.0);
    let b = sine(40_000.0, 0.5, 96_000, 1.0);
    let x: Vec<f32> = a.iter().zip(&b).map(|(p, q)| p + q).collect();
    let y = to_mono_48k(&x, 96_000, 1);
    assert_eq!(y.len(), 48_000);
    let r = residual_db(&y[200..y.len() - 200], 1000.0, 48_000.0);
    assert!(r < -60.0, "residual {r:.1} dB");
}

#[test]
fn stereo_is_averaged_to_mono() {
    let x: Vec<f32> = (0..9600).flat_map(|_| [0.5f32, -0.5]).collect();
    assert!(to_mono_48k(&x, 48_000, 2).iter().all(|s| *s == 0.0));
    let y: Vec<f32> = (0..9600).flat_map(|_| [0.5f32, 0.25]).collect();
    assert!(to_mono_48k(&y, 48_000, 2).iter().all(|s| (*s - 0.375).abs() < 1e-6));
    assert!(to_mono_48k(&y, 0, 2).is_empty());
}

fn level_stream(x: &[f32]) -> Vec<i16> {
    let mut lev = StreamLeveler::new();
    let mut out = Vec::new();
    for chunk in x.chunks(FRAME) {
        let mut f: Vec<i16> = chunk.iter().map(|s| (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16).collect();
        lev.process(&mut f);
        out.extend(f);
    }
    out
}

#[test]
fn the_ptt_leveller_brings_quiet_speech_to_minus_20() {
    let out = level_stream(&speechlike(-30.0, 6.0));
    let (rms, _) = rms_peak_dbfs(&out[48_000..]);
    assert!((rms - PTT_TARGET_RMS_DBFS).abs() <= 3.0, "{rms}");
    assert!(out.iter().all(|s| s.unsigned_abs() <= CEILING as u16));
    // -40 dBFS needs +20 dB; the boost stops at +12, so it lands near -28.
    let out = level_stream(&speechlike(-40.0, 6.0));
    let (rms, _) = rms_peak_dbfs(&out[48_000..]);
    assert!((rms - -28.0).abs() <= 3.0, "{rms}");
}

#[test]
fn the_ptt_leveller_never_passes_the_ceiling_and_does_not_boost_noise() {
    let loud = level_stream(&sine(300.0, 1.0, 48_000, 2.0));
    assert!(loud.iter().all(|s| s.unsigned_abs() <= CEILING as u16));
    let (rms, _) = rms_peak_dbfs(&loud[9_600..]);
    assert!((rms - -20.0).abs() <= 3.0, "{rms}");
    // A -60 dBFS hiss stays at -60 (no gain under the gate).
    let noise: Vec<f32> = (0..96_000u32).map(|i| ((i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5) * 2.0 * 0.0017).collect();
    let before = rms_db_f(&noise[9_600..]);
    let out = level_stream(&noise);
    let (after, _) = rms_peak_dbfs(&out[9_600..]);
    assert!((after as f64 - before).abs() < 1.0, "{before} -> {after}");
}

#[test]
fn clamp_holds_the_ceiling() {
    let mut x = vec![i16::MIN, i16::MAX, 0, 23_171, -23_171, 100];
    clamp(&mut x);
    assert_eq!(x, vec![-CEILING, CEILING, 0, CEILING, -CEILING, 100]);
}

fn wav(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8], extensible: bool) -> Vec<u8> {
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&(if extensible { 0xFFFE } else { format }).to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * channels as u32 * bits as u32 / 8).to_le_bytes());
    fmt.extend_from_slice(&(channels * bits / 8).to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    if extensible {
        fmt.extend_from_slice(&22u16.to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes());
        fmt.extend_from_slice(&0u32.to_le_bytes());
        fmt.extend_from_slice(&format.to_le_bytes());
        fmt.extend_from_slice(&[0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    }
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((4 + 8 + fmt.len() + 8 + 8 + data.len() + 2) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVE");
    // An odd-sized chunk before fmt (padded), as some writers add.
    b.extend_from_slice(b"junk");
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&[7, 0]);
    b.extend_from_slice(b"fmt ");
    b.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    b.extend_from_slice(&fmt);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(data);
    b
}

#[test]
fn read_wav_reads_every_supported_encoding() {
    let vals = [0.0f64, 0.5, -0.5, 0.25];
    let cases: Vec<(u16, u16, Vec<u8>)> = vec![
        (1, 8, vals.iter().map(|v| (v * 128.0 + 128.0) as u8).collect()),
        (1, 16, vals.iter().flat_map(|v| ((v * 32768.0) as i16).to_le_bytes()).collect()),
        (1, 24, vals.iter().flat_map(|v| ((v * 8_388_608.0) as i32).to_le_bytes()[..3].to_vec()).collect()),
        (1, 32, vals.iter().flat_map(|v| ((v * 2_147_483_648.0) as i32).to_le_bytes()).collect()),
        (3, 32, vals.iter().flat_map(|v| (*v as f32).to_le_bytes()).collect()),
    ];
    for (format, bits, data) in cases {
        for ext in [false, true] {
            let (s, rate, ch) = read_wav(&wav(format, 2, 22_050, bits, &data, ext)).unwrap_or_else(|e| panic!("{format}/{bits}/{ext}: {e}"));
            assert_eq!((rate, ch, s.len()), (22_050, 2, 4), "{format}/{bits}");
            for (a, b) in s.iter().zip(vals) {
                assert!((*a as f64 - b).abs() < 0.01, "{format}/{bits}: {a} vs {b}");
            }
        }
    }
    // Our own writer round-trips.
    let pcm = [0i16, 1000, -1000, 23_170];
    let (s, rate, ch) = read_wav(&write_wav_mono48(&pcm)).unwrap();
    assert_eq!((rate, ch), (48_000, 1));
    assert_eq!(s.iter().map(|v| (v * 32768.0).round() as i16).collect::<Vec<_>>(), pcm);
}

#[test]
fn read_wav_rejects_truncated_and_unsupported_files() {
    let good = wav(1, 1, 48_000, 16, &[0, 0, 1, 0], false);
    assert!(read_wav(&good[..10]).is_err());
    assert!(read_wav(b"RIFF\0\0\0\0WAVE").is_err());
    // Cut inside the fmt chunk.
    assert!(read_wav(&good[..30]).is_err());
    // fmt but no data chunk.
    let fmt_end = good.windows(4).position(|w| w == b"data").unwrap();
    assert!(read_wav(&good[..fmt_end]).is_err());
    assert!(read_wav(b"OggS this is not a wav at all").is_err());
    assert!(read_wav(&wav(1, 9, 48_000, 16, &[0; 18], false)).is_err());
    assert!(read_wav(&wav(2, 1, 48_000, 4, &[0; 4], false)).is_err());
    // A data size past the end (a streamed WAV) reads what is there.
    let mut streamed = good.clone();
    let at = fmt_end + 4;
    streamed[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(read_wav(&streamed).unwrap().0.len(), 2);
}

#[test]
fn rms_and_peak_of_s16() {
    let (r, p) = rms_peak_dbfs(&[16_384, -16_384]);
    assert!((r - -6.02).abs() < 0.05 && (p - -6.02).abs() < 0.05, "{r} {p}");
    assert_eq!(rms_peak_dbfs(&[]), (-120.0, -120.0));
    assert_eq!(rms_peak_dbfs(&[0, 0]), (-120.0, -120.0));
}
