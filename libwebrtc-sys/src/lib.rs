//! Rove's listen-only voice shim over Google's libwebrtc M154 (`shim/rove_lwrtc.h`).
//!
//! [`Engine`] is one libwebrtc PeerConnectionFactory (own threads, a playout-only audio
//! device that never records); peer connections are plain handles. Every call blocks until
//! libwebrtc has finished it; events arrive on libwebrtc's threads and go to the closure
//! given to [`Engine::new`].
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::Arc;

#[repr(C)]
pub struct RawEvent {
    pub kind: c_int,
    pub pc: c_int,
    pub state: c_int,
    pub num: c_int,
    pub ssrc: u32,
    pub rate: c_int,
    pub str_: *const c_char,
    pub str2: *const c_char,
    pub data: *const u8,
    pub len: usize,
    pub frames: usize,
}

#[repr(C)]
pub struct RawEngine {
    _p: [u8; 0],
}

type Cb = unsafe extern "C" fn(*mut c_void, *const RawEvent);

extern "C" {
    fn rlw_set_log_level(level: c_int);
    fn rlw_engine_new(field_trials: *const c_char, ignore_networks: *const c_char, cb: Cb, user: *mut c_void) -> *mut RawEngine;
    fn rlw_engine_free(e: *mut RawEngine);
    fn rlw_pc_new(e: *mut RawEngine, uris: *const c_char, user: *const c_char, pass: *const c_char, err: *mut c_char, n: usize) -> c_int;
    fn rlw_pc_add_send_audio(e: *mut RawEngine, pc: c_int, track: *const c_char, err: *mut c_char, n: usize) -> c_int;
    fn rlw_engine_push_pcm(e: *mut RawEngine, pcm: *const i16, samples: usize) -> usize;
    fn rlw_engine_clear_pcm(e: *mut RawEngine);
    fn rlw_engine_trim_pcm(e: *mut RawEngine, keep: usize) -> usize;
    fn rlw_engine_set_capture(e: *mut RawEngine, on: c_int);
    fn rlw_engine_capture_stats(e: *mut RawEngine, queued: *mut u64, sent: *mut u64, rms: *mut f32, peak: *mut f32);
    fn rlw_pc_set_send_enabled(e: *mut RawEngine, pc: c_int, on: c_int) -> c_int;
    fn rlw_pc_create(e: *mut RawEngine, pc: c_int, ty: *const c_char, err: *mut c_char, n: usize) -> *mut c_char;
    fn rlw_pc_set_local(e: *mut RawEngine, pc: c_int, ty: *const c_char, sdp: *const c_char, err: *mut c_char, n: usize) -> c_int;
    fn rlw_pc_set_remote(e: *mut RawEngine, pc: c_int, ty: *const c_char, sdp: *const c_char, err: *mut c_char, n: usize) -> c_int;
    fn rlw_pc_local_sdp(e: *mut RawEngine, pc: c_int) -> *mut c_char;
    fn rlw_pc_remote_sdp(e: *mut RawEngine, pc: c_int) -> *mut c_char;
    fn rlw_pc_add_remote_candidate(e: *mut RawEngine, pc: c_int, mid: *const c_char, mline: c_int, cand: *const c_char, err: *mut c_char, n: usize) -> c_int;
    fn rlw_pc_create_dc(e: *mut RawEngine, pc: c_int, label: *const c_char, ordered: c_int, max_rtx: c_int, err: *mut c_char, n: usize) -> c_int;
    fn rlw_dc_send(e: *mut RawEngine, pc: c_int, dc: c_int, data: *const u8, len: usize, binary: c_int) -> c_int;
    fn rlw_pc_stats(e: *mut RawEngine, pc: c_int) -> *mut c_char;
    fn rlw_pc_close(e: *mut RawEngine, pc: c_int);
    fn rlw_free(p: *mut c_char);
    fn rlw_version() -> *const c_char;
}

/// What libwebrtc reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    Candidate { pc: i32, mid: String, mline: i32, line: String },
    Gathering { pc: i32, state: i32 },
    IceConnection { pc: i32, state: i32 },
    Connection { pc: i32, state: i32 },
    Signaling { pc: i32, state: i32 },
    Track { pc: i32, ssrc: u32, mid: String, track: String },
    /// 10 ms of decoded remote audio for one track (interleaved i16).
    Audio { pc: i32, ssrc: u32, rate: i32, channels: i32, pcm: Vec<i16> },
    DcState { pc: i32, dc: i32, state: i32, label: String },
    DcMessage { pc: i32, dc: i32, binary: bool, data: Vec<u8> },
    RemoteDc { pc: i32, label: String },
    SelectedPair { pc: i32, local: String, remote: String },
    Log(String),
}

/// PeerConnectionState as libwebrtc numbers it.
pub fn connection_state_name(s: i32) -> &'static str {
    ["new", "connecting", "connected", "disconnected", "failed", "closed"].get(s as usize).copied().unwrap_or("?")
}

type Handler = dyn Fn(Ev) + Send + Sync;

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

unsafe extern "C" fn trampoline(user: *mut c_void, ev: *const RawEvent) {
    let h = &*(user as *const Box<Handler>);
    let e = &*ev;
    let out = match e.kind {
        1 => Ev::Candidate { pc: e.pc, mid: cstr(e.str2), mline: e.num, line: cstr(e.str_) },
        2 => Ev::Gathering { pc: e.pc, state: e.state },
        3 => Ev::IceConnection { pc: e.pc, state: e.state },
        4 => Ev::Connection { pc: e.pc, state: e.state },
        5 => Ev::Signaling { pc: e.pc, state: e.state },
        6 => Ev::Track { pc: e.pc, ssrc: e.ssrc, mid: cstr(e.str_), track: cstr(e.str2) },
        7 => {
            let n = e.len / 2;
            let pcm = if e.data.is_null() { Vec::new() } else { std::slice::from_raw_parts(e.data as *const i16, n).to_vec() };
            Ev::Audio { pc: e.pc, ssrc: e.ssrc, rate: e.rate, channels: e.num, pcm }
        }
        8 => Ev::DcState { pc: e.pc, dc: e.num, state: e.state, label: cstr(e.str_) },
        9 => Ev::DcMessage { pc: e.pc, dc: e.num, binary: e.state != 0, data: if e.data.is_null() { vec![] } else { std::slice::from_raw_parts(e.data, e.len).to_vec() } },
        11 => Ev::RemoteDc { pc: e.pc, label: cstr(e.str_) },
        12 => Ev::SelectedPair { pc: e.pc, local: cstr(e.str_), remote: cstr(e.str2) },
        _ => Ev::Log(cstr(e.str_)),
    };
    // Never unwind into C++.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(out)));
}

pub fn set_log_level(level: i32) {
    unsafe { rlw_set_log_level(level) }
}

/// "WebRTC source stamp ..." of the linked libwebrtc.
pub fn version() -> String {
    unsafe { cstr(rlw_version()) }
}

pub struct Engine {
    raw: *mut RawEngine,
    // Kept alive for the trampoline (its address is libwebrtc's `user`).
    _handler: Box<Box<Handler>>,
}

// The shim is thread safe (every call marshals to libwebrtc's signaling thread).
unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

const ERR: usize = 512;

fn err_text(buf: &[u8]) -> String {
    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

impl Engine {
    /// `ignore_networks`: interface names libwebrtc must not gather on.
    pub fn new(field_trials: &str, ignore_networks: &[String], handler: impl Fn(Ev) + Send + Sync + 'static) -> Option<Arc<Self>> {
        let h: Box<Box<Handler>> = Box::new(Box::new(handler));
        let user = &*h as *const Box<Handler> as *mut c_void;
        let ft = c(field_trials);
        let ig = c(&ignore_networks.join("\n"));
        let raw = unsafe { rlw_engine_new(ft.as_ptr(), ig.as_ptr(), trampoline, user) };
        if raw.is_null() {
            return None;
        }
        Some(Arc::new(Self { raw, _handler: h }))
    }

    /// A relay-only peer connection on these TURN uris.
    pub fn new_pc(&self, uris: &[String], user: &str, pass: &str) -> Result<i32, String> {
        let mut err = [0u8; ERR];
        let (u, us, p) = (c(&uris.join("\n")), c(user), c(pass));
        let r = unsafe { rlw_pc_new(self.raw, u.as_ptr(), us.as_ptr(), p.as_ptr(), err.as_mut_ptr() as *mut c_char, ERR) };
        if r < 0 {
            Err(err_text(&err))
        } else {
            Ok(r)
        }
    }

    /// Queue 48 kHz mono samples as microphone input (sent in real time, 10 ms a frame).
    /// Queue 48 kHz mono samples for capture; returns how many were taken (none past
    /// 30.5 s queued). They are sent only while capture is on.
    pub fn push_pcm(&self, pcm: &[i16]) -> usize {
        if pcm.is_empty() {
            return 0;
        }
        unsafe { rlw_engine_push_pcm(self.raw, pcm.as_ptr(), pcm.len()) }
    }

    /// Drop everything queued for capture.
    pub fn clear_pcm(&self) {
        unsafe { rlw_engine_clear_pcm(self.raw) }
    }

    /// Keep at most `keep` queued samples (the newest); returns how many were dropped.
    pub fn trim_pcm(&self, keep: usize) -> usize {
        unsafe { rlw_engine_trim_pcm(self.raw, keep) }
    }

    /// The microphone switch: on = 10 ms frames reach the encoder (queued audio or
    /// silence), off = nothing does and the queue is cleared.
    pub fn set_capture(&self, on: bool) {
        unsafe { rlw_engine_set_capture(self.raw, on as c_int) }
    }

    /// (queued samples, frames fed to the encoder so far, last frame's RMS dBFS, peak dBFS).
    pub fn capture_stats(&self) -> (u64, u64, f32, f32) {
        let (mut q, mut s, mut r, mut p) = (0u64, 0u64, -120f32, -120f32);
        unsafe { rlw_engine_capture_stats(self.raw, &mut q, &mut s, &mut r, &mut p) };
        (q, s, r, p)
    }

    /// The publisher's audio track enabled flag (publisher pause/resume).
    pub fn set_send_enabled(&self, pc: i32, on: bool) -> bool {
        unsafe { rlw_pc_set_send_enabled(self.raw, pc, on as c_int) == 0 }
    }

    pub fn add_send_audio(&self, pc: i32, track: &str) -> Result<(), String> {
        let mut err = [0u8; ERR];
        let t = c(track);
        let r = unsafe { rlw_pc_add_send_audio(self.raw, pc, t.as_ptr(), err.as_mut_ptr() as *mut c_char, ERR) };
        if r < 0 {
            Err(err_text(&err))
        } else {
            Ok(())
        }
    }

    fn take(p: *mut c_char) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let s = unsafe { cstr(p) };
        unsafe { rlw_free(p) };
        Some(s)
    }

    /// CreateOffer / CreateAnswer (`ty` "offer" / "answer").
    pub fn create(&self, pc: i32, ty: &str) -> Result<String, String> {
        let mut err = [0u8; ERR];
        let t = c(ty);
        let p = unsafe { rlw_pc_create(self.raw, pc, t.as_ptr(), err.as_mut_ptr() as *mut c_char, ERR) };
        Self::take(p).ok_or_else(|| err_text(&err))
    }

    pub fn set_local(&self, pc: i32, ty: &str, sdp: &str) -> Result<(), String> {
        let mut err = [0u8; ERR];
        let (t, s) = (c(ty), c(sdp));
        let r = unsafe { rlw_pc_set_local(self.raw, pc, t.as_ptr(), s.as_ptr(), err.as_mut_ptr() as *mut c_char, ERR) };
        if r < 0 {
            Err(err_text(&err))
        } else {
            Ok(())
        }
    }

    pub fn set_remote(&self, pc: i32, ty: &str, sdp: &str) -> Result<(), String> {
        let mut err = [0u8; ERR];
        let (t, s) = (c(ty), c(sdp));
        let r = unsafe { rlw_pc_set_remote(self.raw, pc, t.as_ptr(), s.as_ptr(), err.as_mut_ptr() as *mut c_char, ERR) };
        if r < 0 {
            Err(err_text(&err))
        } else {
            Ok(())
        }
    }

    pub fn local_sdp(&self, pc: i32) -> Option<String> {
        Self::take(unsafe { rlw_pc_local_sdp(self.raw, pc) })
    }

    pub fn remote_sdp(&self, pc: i32) -> Option<String> {
        Self::take(unsafe { rlw_pc_remote_sdp(self.raw, pc) })
    }

    pub fn add_remote_candidate(&self, pc: i32, mid: &str, mline: i32, cand: &str) -> Result<(), String> {
        let mut err = [0u8; ERR];
        let (m, l) = (c(mid), c(cand));
        let r = unsafe { rlw_pc_add_remote_candidate(self.raw, pc, m.as_ptr(), mline, l.as_ptr(), err.as_mut_ptr() as *mut c_char, ERR) };
        if r < 0 {
            Err(err_text(&err))
        } else {
            Ok(())
        }
    }

    /// An in-band (DCEP) data channel; `max_retransmits` None leaves it unset.
    pub fn create_dc(&self, pc: i32, label: &str, ordered: bool, max_retransmits: Option<u16>) -> Result<i32, String> {
        let mut err = [0u8; ERR];
        let l = c(label);
        let r = unsafe { rlw_pc_create_dc(self.raw, pc, l.as_ptr(), ordered as c_int, max_retransmits.map(|m| m as c_int).unwrap_or(-1), err.as_mut_ptr() as *mut c_char, ERR) };
        if r < 0 {
            Err(err_text(&err))
        } else {
            Ok(r)
        }
    }

    pub fn dc_send(&self, pc: i32, dc: i32, data: &[u8], binary: bool) -> bool {
        unsafe { rlw_dc_send(self.raw, pc, dc, data.as_ptr(), data.len(), binary as c_int) == 0 }
    }

    /// The standard stats report as JSON.
    pub fn stats(&self, pc: i32) -> Option<String> {
        Self::take(unsafe { rlw_pc_stats(self.raw, pc) })
    }

    pub fn close(&self, pc: i32) {
        unsafe { rlw_pc_close(self.raw, pc) }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { rlw_engine_free(self.raw) }
    }
}
