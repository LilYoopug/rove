//! PROTOTYPE ONLY: the media side of listen-only voice (feature `voice-listen`, run time
//! ROVE_VOICE_LISTEN=1), behind one interface (`Engine::start/send/poll`).
//!
//! Default: Google's libwebrtc M154 (branch-heads/8037, source stamp 2026-08-31, the
//! milestone the real 0.751 client ships) built against OpenSSL 3.5.0, through the C shim
//! in `libwebrtc-sys` (`voice_rtc_lw`). With feature `voice-listen-webrtc-rs` the phase-2
//! webrtc-rs engine (`voice_rtc_rs`) is used instead.
//!
//! It sends no audio unless a clip is queued with `Command::SendPcm` (libwebrtc engine
//! only); otherwise the publisher's track never gets a frame. It receives the
//! room's Opus streams, decodes them and writes a few seconds per speaker to WAV files plus
//! a level summary.
use crate::voice_signal::{ControlPath, IceCandidate};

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
    /// 48 kHz mono samples for the publisher's track (only the one owner-approved send
    /// test uses this; listen-only runs never queue any, so no RTP is sent).
    SendPcm(Vec<i16>),
    Leave,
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
    Log(String),
}

#[cfg(feature = "voice-listen-webrtc-rs")]
pub use crate::voice_rtc_rs::Engine;
#[cfg(not(feature = "voice-listen-webrtc-rs"))]
pub use crate::voice_rtc_lw::Engine;
