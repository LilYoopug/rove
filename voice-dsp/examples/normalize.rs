//! `cargo run --release --manifest-path voice-dsp/Cargo.toml --example normalize -- in.wav out.wav`
//! Reads any WAV voice-dsp reads, resamples to 48 kHz mono, normalises it as a clip and
//! writes 16-bit mono 48 kHz. Prints the clip report as JSON.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: normalize <in.wav> <out.wav>");
        std::process::exit(2);
    }
    let bytes = std::fs::read(&args[1]).unwrap_or_else(|e| panic!("{}: {e}", args[1]));
    let (samples, rate, channels) = voice_dsp::read_wav(&bytes).unwrap_or_else(|e| panic!("{e}"));
    let mono = voice_dsp::to_mono_48k(&samples, rate, channels);
    match voice_dsp::normalize_clip(&mono) {
        Ok((pcm, r)) => {
            std::fs::write(&args[2], voice_dsp::write_wav_mono48(&pcm)).unwrap();
            println!(
                "{{\"duration_ms\":{},\"input_lufs\":{},\"gain_db\":{},\"output_lufs\":{},\"peak_dbfs\":{},\"trimmed_ms\":{}}}",
                r.duration_ms, r.input_lufs, r.gain_db, r.output_lufs, r.peak_dbfs, r.trimmed_ms
            );
        }
        Err(e) => {
            println!("{{\"error\":\"{e}\"}}");
            std::process::exit(1);
        }
    }
}
