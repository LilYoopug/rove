//! The media side of voice (feature `voice-listen`, run time ROVE_VOICE=1), behind one
//! interface (`Engine::start/send/poll`).
//!
//! Default: Google's libwebrtc M154 (branch-heads/8037, source stamp 2026-08-31, the
//! milestone the real 0.751 client ships) built against OpenSSL 3.5.0, through the C shim
//! in `libwebrtc-sys` (`voice_rtc_lw`). With feature `voice-listen-webrtc-rs` the phase-2
//! webrtc-rs engine (`voice_rtc_rs`) is used instead; it cannot send (`SEND_CAPABLE`).
//!
//! Sending: the publisher's track gets frames only while `SetCapture(true)` is in force,
//! which the talk state machine (`rust_host::voice_listen`) sets only on an explicit user
//! action (a clip played or push-to-talk held). Received audio is turned into levels
//! (`Event::Peers`); it is written to disk only with ROVE_VOICE_DEBUG_DIR.
use crate::voice_signal::{ControlPath, IceCandidate};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

/// What the control plane tells the engine.
#[derive(Debug)]
pub enum Command {
    /// TURN credentials (from UserTurnAuth): start both peer connections' gathering.
    Turn { uris: Vec<String>, user: String, password: String },
    /// Make the publisher's offer.
    StartPublish,
    PublishAnswer(String),
    SubscribeOffer { sdp: String, event_tag: i64 },
    SsrcMap(Vec<(u32, i64)>),
    /// One culling transaction message for the subscriber's data channel.
    CullingSend(Vec<u8>),
    /// 48 kHz mono samples for the microphone queue (already clamped by the caller).
    /// `keep`: after queueing, drop the oldest so at most this many stay (push-to-talk).
    PushPcm { pcm: Vec<i16>, keep: Option<usize> },
    /// A whole clip (up to 10 minutes), shared with the clip store: the engine feeds it to
    /// the microphone queue a few seconds at a time as the queue drains (the shim's queue
    /// holds at most 30.5 s, so pushing a longer clip at once would cut it off there).
    /// `ClearPcm`, capture off and `Leave` drop what is left of it.
    PushClip(std::sync::Arc<Vec<i16>>),
    /// Drop everything queued, now.
    ClearPcm,
    /// The microphone switch (see the shim: on = 10 ms frames reach the encoder).
    SetCapture(bool),
    /// The publisher track's enabled flag (publisher pause/resume).
    SetSendEnabled(bool),
    Leave,
}

/// A remote speaker's level (from the decoded stream, never stored).
#[derive(Debug, Clone, PartialEq)]
pub struct PeerLevel {
    pub user_id: i64,
    pub rms_dbfs: f32,
    pub speaking: bool,
}

/// What the engine asks the control plane to send, or reports.
#[derive(Debug, Clone)]
pub enum Event {
    PublishOffer(String),
    Candidates { path: ControlPath, candidates: Vec<IceCandidate>, is_last: bool, client_ip: String, client_port: u16 },
    SubscribeAnswer { event_tag: i64, sdp: String },
    /// The subscriber's media is flowing (first RTP packet received).
    FeedStarted { event_tag: i64 },
    State { path: ControlPath, state: String },
    /// A message the SFU sent on the culling data channel (acks).
    CullingAck(Vec<u8>),
    /// The culling data channel opened (or closed: false).
    CullingChannel(bool),
    /// 10 Hz while capture is on: what the microphone queue holds and has sent.
    Capture { queued_ms: u32, sent_frames: u64, rms_dbfs: f32, peak_dbfs: f32, dropped: u64 },
    /// 10 Hz, only when something changed: every remote speaker's level.
    Peers(Vec<PeerLevel>),
    Log(String),
}

#[cfg(feature = "voice-listen-webrtc-rs")]
pub use crate::voice_rtc_rs::Engine;
#[cfg(not(feature = "voice-listen-webrtc-rs"))]
pub use crate::voice_rtc_lw::Engine;

/// Whether this build's engine can send audio (the webrtc-rs fallback cannot).
pub const SEND_CAPABLE: bool = cfg!(not(feature = "voice-listen-webrtc-rs"));

/// The running engine's command channel, for the stdin thread's fast path (instant stop,
/// push-to-talk frames) that must not wait for the VM. Cleared when that engine drops.
static VOICE_TX: Mutex<Option<(u64, Sender<Command>)>> = Mutex::new(None);
static NEXT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Engines call this when they start; the returned generation goes to `unregister_fast`.
pub(crate) fn register_fast(tx: Sender<Command>) -> u64 {
    let generation = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut slot) = VOICE_TX.lock() {
        *slot = Some((generation, tx));
    }
    generation
}

pub(crate) fn unregister_fast(generation: u64) {
    if let Ok(mut slot) = VOICE_TX.lock() {
        if slot.as_ref().is_some_and(|(g, _)| *g == generation) {
            *slot = None;
        }
    }
}

/// Send a command to the running engine from any thread. False when none runs.
pub fn fast_send(c: Command) -> bool {
    match VOICE_TX.lock() {
        Ok(slot) => slot.as_ref().is_some_and(|(_, tx)| tx.send(c).is_ok()),
        Err(_) => false,
    }
}

/// Where debug output goes (voice-events.jsonl, received WAVs): only with
/// ROVE_VOICE_DEBUG_DIR, which rove-web always removes from a worker's environment.
pub fn debug_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("ROVE_VOICE_DEBUG_DIR").filter(|v| !v.is_empty()).map(std::path::PathBuf::from)
}

/// Per-stream voice activity: speaking while the 10 ms RMS is above -50 dBFS, held
/// 300 ms after it drops.
#[derive(Debug, Default, Clone)]
pub struct Vad {
    last_loud_ms: Option<u64>,
    pub rms_dbfs: f32,
}

pub const VAD_THRESHOLD_DBFS: f32 = -50.0;
pub const VAD_HANGOVER_MS: u64 = 300;

impl Vad {
    pub fn update(&mut self, rms_dbfs: f32, now_ms: u64) {
        self.rms_dbfs = rms_dbfs;
        if rms_dbfs > VAD_THRESHOLD_DBFS {
            self.last_loud_ms = Some(now_ms);
        }
    }
    pub fn speaking(&self, now_ms: u64) -> bool {
        self.last_loud_ms.is_some_and(|t| now_ms.saturating_sub(t) <= VAD_HANGOVER_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vad_holds_300ms_after_speech() {
        let mut v = Vad::default();
        v.update(-70.0, 0);
        assert!(!v.speaking(0));
        v.update(-30.0, 100);
        assert!(v.speaking(100));
        v.update(-80.0, 110);
        assert!(v.speaking(400));
        assert!(!v.speaking(401));
    }

    #[test]
    fn the_fast_path_follows_the_running_engine() {
        let (tx, rx) = std::sync::mpsc::channel();
        let g = register_fast(tx);
        assert!(fast_send(Command::ClearPcm));
        assert!(matches!(rx.try_recv(), Ok(Command::ClearPcm)));
        unregister_fast(g + 1000);
        assert!(fast_send(Command::SetCapture(false)));
        unregister_fast(g);
        assert!(!fast_send(Command::SetCapture(false)));
    }
}
