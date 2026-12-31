//! Received voice audio: Opus decoding and the WAV file the listen-only voice
//! prototype writes (`ROVE_VOICE_LISTEN=1`, see `rust_host::voice_listen`).
//!
//! Opus comes from the system's libopus (`libopus.so.0`, `libopus.0.dylib`, `opus.dll`),
//! opened at run time, so a build without the voice feature links nothing new and
//! a machine without libopus still runs (voice then records RTP levels only).
//! Real 0.751 clients carry libopus 1.5.2; Opus decoding is deterministic, so the
//! decoder's version is not visible to the server.
use std::ffi::{c_char, c_int, c_void, CString};
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::OnceLock;

pub const SAMPLE_RATE: u32 = 48_000;
/// The longest Opus packet is 120 ms.
const MAX_FRAME: usize = 5760;

type CreateFn = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void;
type DecodeFn = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int;
type DestroyFn = unsafe extern "C" fn(*mut c_void);

struct Lib {
    create: CreateFn,
    decode: DecodeFn,
    destroy: DestroyFn,
}

#[cfg(unix)]
const OPUS_NAMES: &[&str] = &["libopus.so.0", "libopus.so", "libopus.0.dylib", "/opt/homebrew/lib/libopus.0.dylib"];
#[cfg(unix)]
unsafe fn open_lib(c: &CString) -> *mut c_void {
    libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
}
#[cfg(unix)]
unsafe fn lib_sym(handle: *mut c_void, c: &CString) -> *mut c_void {
    libc::dlsym(handle, c.as_ptr() as *const c_char)
}

#[cfg(windows)]
const OPUS_NAMES: &[&str] = &["opus.dll", "libopus-0.dll", "libopus.dll"];
#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(filename: *const c_char) -> *mut c_void;
    fn GetProcAddress(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}
#[cfg(windows)]
unsafe fn open_lib(c: &CString) -> *mut c_void {
    LoadLibraryA(c.as_ptr())
}
#[cfg(windows)]
unsafe fn lib_sym(handle: *mut c_void, c: &CString) -> *mut c_void {
    GetProcAddress(handle, c.as_ptr())
}

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        for name in OPUS_NAMES {
            let c = CString::new(*name).ok()?;
            let handle = open_lib(&c);
            if handle.is_null() {
                continue;
            }
            let sym = |s: &str| lib_sym(handle, &CString::new(s).unwrap());
            let (c, d, x) = (sym("opus_decoder_create"), sym("opus_decode"), sym("opus_decoder_destroy"));
            if c.is_null() || d.is_null() || x.is_null() {
                continue;
            }
            return Some(Lib {
                create: std::mem::transmute::<*mut c_void, CreateFn>(c),
                decode: std::mem::transmute::<*mut c_void, DecodeFn>(d),
                destroy: std::mem::transmute::<*mut c_void, DestroyFn>(x),
            });
        }
        None
    })
    .as_ref()
}

pub fn opus_available() -> bool {
    lib().is_some()
}

/// One remote stream's Opus decoder (mono, 48 kHz: what the SFU forwards).
pub struct OpusDecoder {
    state: *mut c_void,
    lib: &'static Lib,
}

// The decoder state is only used from one thread at a time.
unsafe impl Send for OpusDecoder {}

impl OpusDecoder {
    pub fn new() -> Option<Self> {
        let lib = lib()?;
        let mut err: c_int = 0;
        let state = unsafe { (lib.create)(SAMPLE_RATE as i32, 1, &mut err) };
        (!state.is_null() && err == 0).then_some(Self { state, lib })
    }

    /// Decode one packet (an empty one asks for packet-loss concealment).
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>, i32> {
        let mut pcm = vec![0i16; MAX_FRAME];
        let (ptr, len) = if packet.is_empty() { (std::ptr::null(), 0) } else { (packet.as_ptr(), packet.len() as i32) };
        let n = unsafe { (self.lib.decode)(self.state, ptr, len, pcm.as_mut_ptr(), MAX_FRAME as c_int, 0) };
        if n < 0 {
            return Err(n);
        }
        pcm.truncate(n as usize);
        Ok(pcm)
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        unsafe { (self.lib.destroy)(self.state) }
    }
}

/// A mono 16-bit 48 kHz WAV file whose header is fixed up as samples arrive and on drop.
pub struct WavWriter {
    file: File,
    samples: u64,
    /// Stop writing after this many samples (the prototype keeps only a few seconds).
    limit: u64,
}

impl WavWriter {
    pub fn create(path: &Path, max_seconds: u32) -> io::Result<Self> {
        let mut file = File::create(path)?;
        file.write_all(&wav_header(0))?;
        Ok(Self { file, samples: 0, limit: SAMPLE_RATE as u64 * max_seconds as u64 })
    }

    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub fn full(&self) -> bool {
        self.samples >= self.limit
    }

    pub fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
        let room = self.limit.saturating_sub(self.samples) as usize;
        let take = &pcm[..pcm.len().min(room)];
        if take.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(take.len() * 2);
        for s in take {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.file.write_all(&bytes)?;
        self.samples += take.len() as u64;
        Ok(())
    }

    pub fn finish(&mut self) -> io::Result<()> {
        let end = self.file.stream_position()?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&wav_header(self.samples))?;
        self.file.seek(SeekFrom::Start(end))?;
        self.file.flush()
    }
}

impl Drop for WavWriter {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// The 44-byte RIFF header for `samples` mono 16-bit samples at 48 kHz.
pub fn wav_header(samples: u64) -> [u8; 44] {
    let data = (samples * 2).min(u32::MAX as u64 - 36) as u32;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// RMS and peak of a block, in dBFS (silence is -inf, reported as -120).
pub fn levels(pcm: &[i16]) -> (f64, f64) {
    if pcm.is_empty() {
        return (-120.0, -120.0);
    }
    let mut sum = 0f64;
    let mut peak = 0i32;
    for &s in pcm {
        sum += (s as f64) * (s as f64);
        peak = peak.max((s as i32).abs());
    }
    let db = |v: f64| if v <= 0.0 { -120.0 } else { (20.0 * (v / 32768.0).log10()).max(-120.0) };
    (db((sum / pcm.len() as f64).sqrt()), db(peak as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_layout() {
        let h = wav_header(48_000);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 36 + 96_000);
        assert_eq!(u32::from_le_bytes(h[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(h[40..44].try_into().unwrap()), 96_000);
    }

    #[test]
    fn wav_writer_caps_and_fixes_header() {
        let dir = std::env::temp_dir().join(format!("rove-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        {
            let mut w = WavWriter::create(&path, 1).unwrap();
            w.write(&vec![1000i16; 30_000]).unwrap();
            w.write(&vec![1000i16; 30_000]).unwrap();
            assert!(w.full());
            assert_eq!(w.samples(), 48_000);
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 96_000);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 96_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn levels_of_silence_and_full_scale() {
        assert_eq!(levels(&[0; 10]).0, -120.0);
        let (rms, peak) = levels(&[32767, -32767]);
        assert!(rms > -0.01 && peak > -0.01);
    }

    #[test]
    fn opus_decodes_a_silence_frame_when_libopus_is_present() {
        // 0xF8 0xFF 0xFE: a CELT-only 20 ms mono silence frame (TOC config 31).
        let Some(mut d) = OpusDecoder::new() else { return };
        let pcm = d.decode(&[0xf8, 0xff, 0xfe]).unwrap();
        assert_eq!(pcm.len(), 960);
        assert!(pcm.iter().all(|s| s.abs() < 4));
        // A lost packet (concealment) still gives a frame.
        assert!(!d.decode(&[]).unwrap().is_empty());
    }
}
