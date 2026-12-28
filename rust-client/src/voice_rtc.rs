//! PROTOTYPE ONLY: the media side of listen-only voice, on webrtc-rs (feature
//! `voice-listen`, run time ROVE_VOICE_LISTEN=1).
//!
//! The real 0.751 client uses Google's libwebrtc (about M137-M140) built against
//! OpenSSL. webrtc-rs is a different stack: its DTLS ClientHello, STUN/TURN attribute
//! order, ICE pacing, RTCP cadence and SCTP INIT differ from libwebrtc's, so this must
//! not be shipped or run for long against Roblox. The SDP it hands the control plane
//! is reshaped to libwebrtc's line order and values where that is only text
//! (`shape_sdp`); what cannot be reshaped is listed in ~/relcheck/voice-p1/REPORT.md.
//!
//! It sends no audio: the publisher track (the real client always publishes one, even
//! muted) never has a sample written to it. It receives the room's Opus streams,
//! decodes them and writes a few seconds per speaker to WAV files plus a level summary.
use crate::voice_audio::{levels, OpusDecoder, WavWriter};
use crate::voice_signal::{ControlPath, IceCandidate};
#[allow(unused_imports)]
use webrtc::ice_transport::ice_candidate::RTCIceCandidate as _;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::certificate::RTCCertificate;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability, RTPCodecType};
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::RTCRtpTransceiverInit;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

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
    Leave,
}

/// What the engine asks the control plane to send, or reports.
#[derive(Debug, Clone)]
pub enum Event {
    PublishOffer(String),
    Candidates { path: ControlPath, candidates: Vec<IceCandidate>, is_last: bool, client_ip: String, client_port: u16 },
    SubscribeAnswer { event_tag: i64, sdp: String },
    /// The subscriber's media is flowing (first RTP packet decoded).
    FeedStarted { event_tag: i64 },
    State { path: ControlPath, state: String },
    /// A message the SFU sent on the culling data channel (acks).
    CullingAck(Vec<u8>),
    /// The culling data channel opened (or closed: false).
    CullingChannel(bool),
    Log(String),
}

pub struct Engine {
    tx: Sender<Command>,
    rx: Receiver<Event>,
}

impl Engine {
    pub fn start(out_dir: PathBuf, wav_seconds: u32) -> std::io::Result<Self> {
        let (tx, crx) = channel::<Command>();
        let (etx, rx) = channel::<Event>();
        std::fs::create_dir_all(&out_dir)?;
        std::thread::Builder::new().name("rove-voice-rtc".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = etx.send(Event::Log(format!("runtime: {e}")));
                    return;
                }
            };
            rt.block_on(run(crx, etx, out_dir, wav_seconds));
        })?;
        Ok(Self { tx, rx })
    }

    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }

    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

struct Shared {
    etx: Sender<Event>,
    out_dir: PathBuf,
    wav_seconds: u32,
    ssrc_users: Mutex<HashMap<u32, i64>>,
    feed_tag: Mutex<Option<i64>>,
    feed_reported: Mutex<bool>,
    /// Per remote SSRC receive statistics for the report blocks.
    rtp_stats: Mutex<HashMap<u32, RecvStats>>,
    /// Arrival clock origin (48 kHz units from here) for interarrival jitter.
    t0: Instant,
}

/// The SSRCs of the offer's sending audio lines (the receive streams libwebrtc creates
/// for its recvonly answer lines; inactive pool lines get none).
pub fn offered_send_ssrcs(sdp: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let (mut audio, mut sending, mut ssrc) = (false, false, None::<u32>);
    let mut flush = |audio: bool, sending: bool, ssrc: Option<u32>, out: &mut Vec<u32>| {
        if let (true, true, Some(x)) = (audio, sending, ssrc) {
            if !out.contains(&x) {
                out.push(x);
            }
        }
    };
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("m=") {
            flush(audio, sending, ssrc, &mut out);
            audio = line.starts_with("m=audio");
            sending = false;
            ssrc = None;
        } else if line == "a=sendonly" || line == "a=sendrecv" {
            sending = true;
        } else if let Some(v) = line.strip_prefix("a=ssrc:") {
            if ssrc.is_none() {
                ssrc = v.split(' ').next().and_then(|n| n.parse().ok());
            }
        }
    }
    flush(audio, sending, ssrc, &mut out);
    out
}

/// Send each due receiver report as its own (reduced-size) RTCP packet, as libwebrtc's
/// per-stream RTCP senders do.
fn spawn_rtcp(sh: &Arc<Shared>, pc: &Arc<RTCPeerConnection>, sched: Arc<Mutex<RtcpSchedule>>) {
    let (sh, pc) = (sh.clone(), pc.clone());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if pc.connection_state() == webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState::Closed {
                break;
            }
            let now = Instant::now();
            let due = sched.lock().unwrap().due(now);
            for (remote, sender) in due {
                let rr = receiver_report(sender, remote, &mut sh.rtp_stats.lock().unwrap(), now);
                let _ = pc.write_rtcp(&[Box::new(rr)]).await;
            }
        }
    });
}

fn log(sh: &Shared, s: impl Into<String>) {
    let _ = sh.etx.send(Event::Log(s.into()));
}

fn opus_codec(fmtp: &str) -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        capability: RTCRtpCodecCapability { mime_type: MIME_TYPE_OPUS.to_owned(), clock_rate: 48000, channels: 2, sdp_fmtp_line: fmtp.to_owned(), rtcp_feedback: vec![] },
        payload_type: 111,
        ..Default::default()
    }
}

/// libwebrtc's ICE credentials: a 4-character ufrag and a 24-character password from
/// the ICE alphabet (rtc::CreateRandomString).
fn ice_credentials() -> (String, String) {
    const ICE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = [0u8; 28];
    for b in bytes.iter_mut() {
        *b = rand_byte();
    }
    let pick = |b: &u8| ICE[(*b as usize) % 64] as char;
    (bytes[..4].iter().map(pick).collect(), bytes[4..].iter().map(pick).collect())
}

fn rand_u64() -> u64 {
    let mut v = 0u64;
    for _ in 0..8 {
        v = (v << 8) | rand_byte() as u64;
    }
    v
}

/// The first relay candidate of a local SDP, in the fields libwebrtc's line needs.
fn relay_from_sdp(sdp: &str) -> Option<crate::voice_signal::RelayCandidate> {
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        let Some(body) = line.strip_prefix("a=candidate:") else { continue };
        let f: Vec<&str> = body.split_whitespace().collect();
        if f.len() < 8 || f[7] != "relay" {
            continue;
        }
        let pos = |k: &str| f.iter().position(|x| *x == k).and_then(|i| f.get(i + 1)).map(|v| v.to_string());
        return Some(crate::voice_signal::RelayCandidate {
            foundation: f[0].to_owned(),
            // libwebrtc's priority for a UDP TURN relay candidate on the real client (captured).
            priority: 58597375,
            ip: f[4].to_owned(),
            port: f[5].parse().ok()?,
            // libwebrtc writes the TURN-mapped (server-reflexive) address here. webrtc-rs
            // writes 0.0.0.0 and the local port; with no NAT in front of this host the mapped
            // address is the source address the kernel picks toward the relay.
            related_ip: match pos("raddr").as_deref() {
                Some("0.0.0.0") | None => source_ip_toward(f[4]).unwrap_or_else(|| "0.0.0.0".into()),
                Some(v) => v.to_owned(),
            },
            related_port: pos("rport").and_then(|p| p.parse().ok()).unwrap_or(0),
        });
    }
    None
}

fn source_ip_toward(ip: &str) -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect((ip, 3478)).ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

fn rand_byte() -> u8 {
    let mut b = [0u8; 1];
    // getrandom through libc keeps this module free of new direct dependencies.
    unsafe { libc::getrandom(b.as_mut_ptr() as *mut libc::c_void, 1, 0) };
    b[0]
}

/// libwebrtc's DTLS identity as the real client's handshake shows it (captured 28 Dec):
/// ECDSA P-256, subject and issuer `CN=WebRTC`, no extensions, a 64-bit random serial with
/// the top bit set (9 DER bytes), valid from one day ago for 30 days.
fn libwebrtc_certificate() -> Option<RTCCertificate> {
    let kp = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).ok()?;
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).ok()?;
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "WebRTC");
    p.distinguished_name = dn;
    let now = time::OffsetDateTime::now_utc().replace_nanosecond(0).ok()?;
    p.not_before = now - time::Duration::days(1);
    p.not_after = now + time::Duration::days(30);
    let mut serial = [0u8; 8];
    for b in serial.iter_mut() {
        *b = rand_byte();
    }
    serial[0] |= 0x80;
    p.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
    p.key_identifier_method = rcgen::KeyIdMethod::Sha256;
    p.use_authority_key_identifier_extension = false;
    let not_after = p.not_after;
    let cert = p.self_signed(&kp).ok()?;
    let private_key = webrtc::dtls::crypto::CryptoPrivateKey::from_key_pair(&kp).ok()?;
    let dtls = webrtc::dtls::crypto::Certificate { certificate: vec![cert.der().to_owned()], private_key };
    Some(RTCCertificate::from_existing(dtls, std::time::SystemTime::from(not_after)))
}

/// libwebrtc's local SSRC for receive-only RTCP (`kDefaultLocalSsrc`... the captured
/// subscriber RRs all carry 0xFA17FA17).
const RECEIVE_ONLY_SSRC: u32 = 0xFA17_FA17;
/// libwebrtc's audio RTCP report interval: the first report 2.5 s after the stream
/// starts, then every 5 s x U(0.5, 1.5) (captured publisher: 4.85 s median, 3.8-6.6 s).
const AUDIO_REPORT_INTERVAL_MS: u64 = 5000;

/// Receive statistics for one remote SSRC, as RFC 3550 A.1/A.8 (libwebrtc's
/// ReceiveStatistics) keeps them for its report block.
#[derive(Debug, Default, Clone)]
pub struct RecvStats {
    base_seq: u32,
    max_seq: u16,
    cycles: u32,
    received: u32,
    expected_prior: u32,
    received_prior: u32,
    jitter: f64,
    transit: Option<i64>,
    started: bool,
    /// Middle 32 bits of the last SR's NTP time and when it arrived.
    last_sr: Option<(u32, Instant)>,
}

impl RecvStats {
    pub fn on_rtp(&mut self, seq: u16, rtp_ts: u32, arrival_48k: i64) {
        if !self.started {
            self.started = true;
            self.base_seq = seq as u32;
            self.max_seq = seq;
        } else {
            let delta = seq.wrapping_sub(self.max_seq);
            if delta < 0x8000 {
                if seq < self.max_seq {
                    self.cycles += 1 << 16;
                }
                self.max_seq = seq;
            }
        }
        self.received += 1;
        let transit = arrival_48k - rtp_ts as i64;
        if let Some(prev) = self.transit {
            let d = (transit - prev).abs() as f64;
            self.jitter += (d - self.jitter) / 16.0;
        }
        self.transit = Some(transit);
    }

    pub fn on_sr(&mut self, ntp: u64, at: Instant) {
        self.last_sr = Some((((ntp >> 16) & 0xffff_ffff) as u32, at));
    }

    /// The report block for this source (and the interval counters move on).
    pub fn block(&mut self, ssrc: u32, now: Instant) -> webrtc::rtcp::reception_report::ReceptionReport {
        let ext_max = self.cycles + self.max_seq as u32;
        let expected = ext_max.wrapping_sub(self.base_seq).wrapping_add(1);
        let lost = expected as i64 - self.received as i64;
        let expected_interval = expected.wrapping_sub(self.expected_prior);
        let received_interval = self.received.wrapping_sub(self.received_prior);
        self.expected_prior = expected;
        self.received_prior = self.received;
        let lost_interval = expected_interval as i64 - received_interval as i64;
        let fraction_lost = if expected_interval == 0 || lost_interval <= 0 { 0 } else { ((lost_interval << 8) / expected_interval as i64) as u8 };
        let (lsr, dlsr) = match self.last_sr {
            Some((mid, at)) => (mid, (now.duration_since(at).as_secs_f64() * 65536.0) as u32),
            None => (0, 0),
        };
        webrtc::rtcp::reception_report::ReceptionReport {
            ssrc,
            fraction_lost,
            total_lost: lost.clamp(0, 0x7f_ffff) as u32,
            last_sequence_number: ext_max,
            jitter: self.jitter as u32,
            last_sender_report: lsr,
            delay: dlsr,
        }
    }
}

/// One RTCP sender per libwebrtc stream: the publisher's send stream (empty RR from its
/// own SSRC) and one receive stream per offered recvonly audio line (RR from
/// 0xFA17FA17, with one block once that line's SSRC has sent RTP, empty before).
#[derive(Debug, Default)]
pub struct RtcpSchedule {
    /// (remote ssrc or None for the publisher, sender ssrc, next due)
    slots: Vec<(Option<u32>, u32, Instant)>,
}

impl RtcpSchedule {
    fn jittered() -> Duration {
        // U(0.5, 1.5) x interval
        let r = rand_byte() as u64 * 256 + rand_byte() as u64;
        Duration::from_millis(AUDIO_REPORT_INTERVAL_MS / 2 + AUDIO_REPORT_INTERVAL_MS * r / 65536)
    }

    pub fn add_publisher(&mut self, own_ssrc: u32, now: Instant) {
        self.slots.push((None, own_ssrc, now + Duration::from_millis(AUDIO_REPORT_INTERVAL_MS / 2)));
    }

    /// Keep one slot per remote SSRC in `ssrcs` (new ones start their 2.5 s clock now).
    pub fn set_remote(&mut self, ssrcs: &[u32], now: Instant) {
        self.slots.retain(|(r, _, _)| r.is_none() || r.is_some_and(|r| ssrcs.contains(&r)));
        for s in ssrcs {
            if !self.slots.iter().any(|(r, _, _)| *r == Some(*s)) {
                self.slots.push((Some(*s), RECEIVE_ONLY_SSRC, now + Duration::from_millis(AUDIO_REPORT_INTERVAL_MS / 2)));
            }
        }
    }

    /// The reports due now: (remote ssrc, sender ssrc).
    pub fn due(&mut self, now: Instant) -> Vec<(Option<u32>, u32)> {
        let mut out = Vec::new();
        for (r, s, next) in self.slots.iter_mut() {
            if *next <= now {
                out.push((*r, *s));
                *next = now + Self::jittered();
            }
        }
        out
    }
}

/// The receive-only RR for one stream: with its block once it has had RTP, else empty.
fn receiver_report(sender: u32, remote: Option<u32>, stats: &mut HashMap<u32, RecvStats>, now: Instant) -> webrtc::rtcp::receiver_report::ReceiverReport {
    let reports = match remote.and_then(|r| stats.get_mut(&r).map(|st| (r, st))) {
        Some((r, st)) if st.started => vec![st.block(r, now)],
        _ => vec![],
    };
    webrtc::rtcp::receiver_report::ReceiverReport { ssrc: sender, reports, profile_extensions: Default::default() }
}

async fn new_pc(sh: &Arc<Shared>, publish: bool, servers: Vec<RTCIceServer>) -> webrtc::error::Result<Arc<RTCPeerConnection>> {
    let mut m = MediaEngine::default();
    let fmtp = if publish { "minptime=10;useinbandfec=1;usedtx=1;maxaveragebitrate=26000" } else { "minptime=10;useinbandfec=1" };
    m.register_codec(opus_codec(fmtp), RTPCodecType::Audio)?;
    for uri in [
        "urn:ietf:params:rtp-hdrext:ssrc-audio-level",
        "http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time",
        "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01",
        "urn:ietf:params:rtp-hdrext:sdes:mid",
    ] {
        m.register_header_extension(RTCRtpHeaderExtensionCapability { uri: uri.into() }, RTPCodecType::Audio, None)?;
    }
    // No interceptors: libwebrtc's audio streams send no NACK, no TWCC feedback (the
    // answer negotiates no transport-wide-cc extension) and their own receiver reports,
    // which `RtcpSchedule` writes at libwebrtc's cadence instead of webrtc-rs's 1 s SR/RR.
    let registry = Registry::new();
    let mut s = SettingEngine::default();
    let (ufrag, pwd) = ice_credentials();
    // libwebrtc (renomination off, aggressive nomination) keeps USE-CANDIDATE on every
    // check of the selected pair, on both connections: c11 steady state was 132-byte checks
    // every 2.59 s on the publisher and 2.58 s on the subscriber (vendor/webrtc-ice/src/rove.rs).
    webrtc::ice::rove::set_use_candidate_on_keepalive(&ufrag);
    s.set_ice_credentials(ufrag, pwd);
    s.set_network_types(vec![NetworkType::Udp4]);
    // libwebrtc pings a stable writable connection every 2.5 s (captured: 2.59 s median).
    s.set_ice_timeouts(Some(Duration::from_secs(5)), Some(Duration::from_secs(25)), Some(Duration::from_millis(2500)));
    let api = APIBuilder::new().with_media_engine(m).with_interceptor_registry(registry).with_setting_engine(s).build();
    let certificates = libwebrtc_certificate().map(|c| vec![c]).unwrap_or_default();
    let cfg = RTCConfiguration { ice_servers: servers, ice_transport_policy: RTCIceTransportPolicy::Relay, certificates, ..Default::default() };
    let pc = Arc::new(api.new_peer_connection(cfg).await?);
    let path = if publish { ControlPath::Publish } else { ControlPath::Subscribe };
    let sh2 = sh.clone();
    pc.on_peer_connection_state_change(Box::new(move |st| {
        let _ = sh2.etx.send(Event::State { path, state: st.to_string() });
        Box::pin(async {})
    }));
    let sh3 = sh.clone();
    pc.on_ice_connection_state_change(Box::new(move |st| {
        log(&sh3, format!("{path:?} ice {st}"));
        Box::pin(async {})
    }));
    Ok(pc)
}

/// libwebrtc writes relay candidates with the related address hidden
/// ("raddr 0.0.0.0 rport 0") and its generation/network fields.
pub fn shape_candidate(c: &str) -> String {
    let body = c.trim_start_matches("candidate:");
    let f: Vec<&str> = body.split_whitespace().collect();
    if f.len() < 8 {
        return c.to_owned();
    }
    format!("candidate:{} {} {} {} {} {} typ {} raddr 0.0.0.0 rport 0 generation 0", f[0], f[1], f[2].to_ascii_lowercase(), f[3], f[4], f[5], f[7])
}

async fn on_tracks(sh: &Arc<Shared>, pc: &Arc<RTCPeerConnection>) {
    let sh = sh.clone();
    pc.on_track(Box::new(move |track, recv, _tr| {
        let sh = sh.clone();
        Box::pin(async move {
            let ssrc = track.ssrc();
            // The SFU's sender reports, for LSR/DLSR in this stream's report blocks.
            let sh_sr = sh.clone();
            tokio::spawn(async move {
                while let Ok((pkts, _)) = recv.read_rtcp().await {
                    for p in pkts {
                        if let Some(sr) = p.as_any().downcast_ref::<webrtc::rtcp::sender_report::SenderReport>() {
                            sh_sr.rtp_stats.lock().unwrap().entry(sr.ssrc).or_default().on_sr(sr.ntp_time, Instant::now());
                        }
                    }
                }
            });
            log(&sh, format!("track ssrc={ssrc} codec={}", track.codec().capability.mime_type));
            tokio::spawn(async move {
                let mut dec = OpusDecoder::new();
                let mut wav: Option<WavWriter> = None;
                let (mut pkts, mut bytes, mut decoded) = (0u64, 0u64, 0u64);
                let mut win: Vec<i16> = Vec::new();
                let mut last = Instant::now();
                let mut max_rms = -120f64;
                while let Ok((pkt, _)) = track.read_rtp().await {
                    pkts += 1;
                    let arrival = (sh.t0.elapsed().as_secs_f64() * 48000.0) as i64;
                    sh.rtp_stats.lock().unwrap().entry(pkt.header.ssrc).or_default().on_rtp(pkt.header.sequence_number, pkt.header.timestamp, arrival);
                    bytes += pkt.payload.len() as u64;
                    if pkts == 1 {
                        if let Some(tag) = *sh.feed_tag.lock().unwrap() {
                            let mut r = sh.feed_reported.lock().unwrap();
                            if !*r {
                                *r = true;
                                let _ = sh.etx.send(Event::FeedStarted { event_tag: tag });
                            }
                        }
                    }
                    if let Some(d) = dec.as_mut() {
                        if let Ok(pcm) = d.decode(&pkt.payload) {
                            decoded += 1;
                            let (rms, _) = levels(&pcm);
                            // Only speech goes to the file; a silent stream writes nothing.
                            if rms > -60.0 {
                                if wav.is_none() {
                                    let user = sh.ssrc_users.lock().unwrap().get(&ssrc).copied().unwrap_or(0);
                                    let p = sh.out_dir.join(format!("ssrc{ssrc}-user{user}.wav"));
                                    wav = WavWriter::create(&p, sh.wav_seconds).ok();
                                }
                                if let Some(w) = wav.as_mut() {
                                    let _ = w.write(&pcm);
                                }
                            }
                            win.extend_from_slice(&pcm);
                        }
                    }
                    if last.elapsed() >= Duration::from_secs(1) {
                        let (rms, peak) = levels(&win);
                        max_rms = max_rms.max(rms);
                        let user = sh.ssrc_users.lock().unwrap().get(&ssrc).copied().unwrap_or(0);
                        log(&sh, format!("level ssrc={ssrc} user={user} pkts={pkts} bytes={bytes} decoded={decoded} rms={rms:.1}dBFS peak={peak:.1}dBFS wav_s={:.2}", wav.as_ref().map(|w| w.samples() as f64 / 48000.0).unwrap_or(0.0)));
                        win.clear();
                        last = Instant::now();
                    }
                }
                log(&sh, format!("track end ssrc={ssrc} pkts={pkts} decoded={decoded} max_rms={max_rms:.1}"));
            });
        })
    }));
}

async fn run(crx: Receiver<Command>, etx: Sender<Event>, out_dir: PathBuf, wav_seconds: u32) {
    let sh = Arc::new(Shared { etx, out_dir, wav_seconds, ssrc_users: Mutex::default(), feed_tag: Mutex::default(), feed_reported: Mutex::default(), rtp_stats: Mutex::default(), t0: Instant::now() });
    let sub_rtcp = Arc::new(Mutex::new(RtcpSchedule::default()));
    if !crate::voice_audio::opus_available() {
        log(&sh, "libopus not found: RTP counted, not decoded");
    }
    let crx = Arc::new(Mutex::new(crx));
    let mut servers: Vec<RTCIceServer> = Vec::new();
    let mut publisher: Option<Arc<RTCPeerConnection>> = None;
    let mut subscriber: Option<Arc<RTCPeerConnection>> = None;
    let mut sub_answers: u64 = 0;
    let mut sub_session: Option<u64> = None;
    let mut answer_mem = crate::voice_signal::AnswerMemory::default();
    let mut culling_dc: Option<Arc<webrtc::data_channel::RTCDataChannel>> = None;
    loop {
        let cmd = {
            let crx = crx.clone();
            match tokio::task::spawn_blocking(move || crx.lock().unwrap().recv_timeout(Duration::from_millis(200))).await {
                Ok(Ok(c)) => c,
                Ok(Err(std::sync::mpsc::RecvTimeoutError::Timeout)) => continue,
                _ => break,
            }
        };
        let result: webrtc::error::Result<()> = async {
            match cmd {
                Command::Turn { uris, user, password } => {
                    servers = vec![RTCIceServer { urls: uris, username: user, credential: password }];
                    log(&sh, format!("turn servers set ({} uris)", servers[0].urls.len()));
                }
                Command::StartPublish => {
                    let pc = new_pc(&sh, true, servers.clone()).await?;
                    let track = Arc::new(TrackLocalStaticSample::new(
                        RTCRtpCodecCapability { mime_type: MIME_TYPE_OPUS.to_owned(), clock_rate: 48000, channels: 2, ..Default::default() },
                        "chat_audio".to_owned(),
                        "-".to_owned(),
                    ));
                    pc.add_transceiver_from_track(track, Some(RTCRtpTransceiverInit { direction: RTCRtpTransceiverDirection::Sendonly, send_encodings: vec![] })).await?;
                    let offer = pc.create_offer(None).await?;
                    pc.set_local_description(offer).await?;
                    let local = pc.local_description().await.map(|d| d.sdp).unwrap_or_default();
                    // The real client sends its offer at once, before gathering, and never
                    // trickles candidates (no RelayCandidatesGathered): the SFU is ice-lite.
                    let text = match crate::voice_signal::local_params(&local, crate::voice_signal::libwebrtc_session_id(rand_u64()), 2) {
                        Some(p) => {
                            let ssrc = crate::voice_signal::summarize_sdp(&local).ssrcs.first().copied().unwrap_or(0);
                            let mut r = [0u8; 16];
                            for b in r.iter_mut() {
                                *b = rand_byte();
                            }
                            crate::voice_signal::libwebrtc_publish_offer(&p, ssrc, &crate::voice_signal::libwebrtc_cname(&r))
                        }
                        None => shape_sdp(&local, true),
                    };
                    let _ = sh.etx.send(Event::PublishOffer(text));
                    // The muted send stream still reports: an empty RR from its own SSRC.
                    let own = crate::voice_signal::summarize_sdp(&local).ssrcs.first().copied().unwrap_or(0);
                    let sched = Arc::new(Mutex::new(RtcpSchedule::default()));
                    sched.lock().unwrap().add_publisher(own, Instant::now());
                    spawn_rtcp(&sh, &pc, sched);
                    publisher = Some(pc);
                }
                Command::PublishAnswer(sdp) => {
                    if let Some(pc) = &publisher {
                        pc.set_remote_description(RTCSessionDescription::answer(sdp)?).await?;
                        log(&sh, "publisher answer set");
                    }
                }
                Command::SubscribeOffer { sdp, event_tag } => {
                    *sh.feed_tag.lock().unwrap() = Some(event_tag);
                    let pc = match &subscriber {
                        Some(pc) => pc.clone(),
                        None => {
                            let pc = new_pc(&sh, false, servers.clone()).await?;
                            on_tracks(&sh, &pc).await;
                            let sh4 = sh.clone();
                            pc.on_data_channel(Box::new(move |dc| {
                                log(&sh4, format!("data channel '{}' opened by the SFU", dc.label()));
                                Box::pin(async {})
                            }));
                            subscriber = Some(pc.clone());
                            spawn_rtcp(&sh, &pc, sub_rtcp.clone());
                            pc
                        }
                    };
                    sub_rtcp.lock().unwrap().set_remote(&offered_send_ssrcs(&sdp), Instant::now());
                    pc.set_remote_description(RTCSessionDescription::offer(sdp.clone())?).await?;
                    let answer = pc.create_answer(None).await?;
                    let mut done = pc.gathering_complete_promise().await;
                    pc.set_local_description(answer).await?;
                    // libwebrtc's answer carries the gathered relay candidate in its first
                    // m-line (the client answers once the TURN allocation is up).
                    let _ = tokio::time::timeout(Duration::from_secs(5), done.recv()).await;
                    let local = pc.local_description().await.map(|d| d.sdp).unwrap_or_default();
                    sub_answers += 1;
                    // libwebrtc bumps the o= session version once per created answer: 2, 3, 4...
                    // (captured c8/c9/c10/c11: version = answers + 1).
                    let version = 1 + sub_answers;
                    let sid = *sub_session.get_or_insert_with(|| crate::voice_signal::libwebrtc_session_id(rand_u64()));
                    let text = match crate::voice_signal::local_params(&local, sid, version) {
                        Some(p) => {
                            let cand = relay_from_sdp(&local);
                            if cand.is_none() {
                                log(&sh, "subscriber answer has no relay candidate");
                            }
                            crate::voice_signal::libwebrtc_subscribe_answer(&sdp, &p, cand.as_ref(), &mut answer_mem)
                        }
                        None => shape_sdp(&local, false),
                    };
                    let _ = sh.etx.send(Event::SubscribeAnswer { event_tag, sdp: text });
                    // The real client opens its culling channel itself, in-band (DCEP):
                    // "chat_manager_data_channel", unordered, maxRetransmits 0.
                    if culling_dc.is_none() {
                        let init = webrtc::data_channel::data_channel_init::RTCDataChannelInit { ordered: Some(false), max_retransmits: Some(0), ..Default::default() };
                        match pc.create_data_channel(crate::voice_signal::CULLING_CHANNEL_LABEL, Some(init)).await {
                            Ok(dc) => {
                                let (sh5, sh6, sh7) = (sh.clone(), sh.clone(), sh.clone());
                                dc.on_open(Box::new(move || {
                                    let _ = sh5.etx.send(Event::CullingChannel(true));
                                    Box::pin(async {})
                                }));
                                dc.on_close(Box::new(move || {
                                    let _ = sh6.etx.send(Event::CullingChannel(false));
                                    Box::pin(async {})
                                }));
                                dc.on_message(Box::new(move |m| {
                                    let _ = sh7.etx.send(Event::CullingAck(m.data.to_vec()));
                                    Box::pin(async {})
                                }));
                                culling_dc = Some(dc);
                            }
                            Err(e) => log(&sh, format!("culling channel: {e}")),
                        }
                    }
                }
                Command::SsrcMap(map) => {
                    let mut m = sh.ssrc_users.lock().unwrap();
                    for (s, u) in map {
                        m.insert(s, u);
                    }
                }
                Command::CullingSend(msg) => {
                    if let Some(dc) = &culling_dc {
                        if dc.ready_state() == webrtc::data_channel::data_channel_state::RTCDataChannelState::Open {
                            let _ = dc.send(&msg.into()).await;
                        }
                    }
                }
                Command::Leave => {
                    for pc in [publisher.take(), subscriber.take()].into_iter().flatten() {
                        let _ = pc.close().await;
                    }
                    log(&sh, "left");
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            log(&sh, format!("rtc error: {e}"));
        }
    }
}

/// Reshape webrtc-rs SDP text toward libwebrtc's: session name "-", the
/// `a=extmap-allow-mixed` / `a=msid-semantic: WMS` session lines, no candidates in the
/// offer (libwebrtc trickles them), and the `a=msid:- chat_audio` the real client sends.
/// The ICE/DTLS values themselves are kept (they must match the stack).
pub fn shape_sdp(sdp: &str, publisher: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut in_media = false;
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("a=candidate:") || line == "a=end-of-candidates" {
            continue;
        }
        if line.starts_with("m=") {
            in_media = true;
        }
        if !in_media {
            if line.starts_with("s=") {
                out.push("s=-".into());
                continue;
            }
            if line.starts_with("a=msid-semantic") {
                out.push("a=msid-semantic: WMS".into());
                continue;
            }
            if line.starts_with("a=extmap-allow-mixed") {
                continue;
            }
            if line.starts_with("a=group:") {
                out.push(line.to_owned());
                out.push("a=extmap-allow-mixed".into());
                continue;
            }
        } else if publisher && line.starts_with("a=msid:") {
            out.push("a=msid:- chat_audio".into());
            continue;
        }
        out.push(line.to_owned());
    }
    let mut s = out.join("\r\n");
    s.push_str("\r\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_shape_hides_related_address() {
        let c = "candidate:1234 1 UDP 16777215 128.116.1.2 50000 typ relay raddr 10.0.0.5 rport 40000";
        assert_eq!(shape_candidate(c), "candidate:1234 1 udp 16777215 128.116.1.2 50000 typ relay raddr 0.0.0.0 rport 0 generation 0");
    }

    #[test]
    fn sdp_shape_drops_candidates_and_sets_msid() {
        let s = "v=0\r\ns=-x\r\na=group:BUNDLE 0\r\na=msid-semantic:WMS *\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=msid:abc def\r\na=candidate:1 1 udp 1 1.2.3.4 5 typ relay\r\na=end-of-candidates\r\n";
        let o = shape_sdp(s, true);
        assert!(o.contains("s=-\r\n") && o.contains("a=msid:- chat_audio") && !o.contains("a=candidate"));
        assert!(o.contains("a=group:BUNDLE 0\r\na=extmap-allow-mixed\r\na=msid-semantic: WMS\r\n"));
    }

    /// Offline wire harness (run by hand: `cargo test ... --features voice-listen --lib
    /// voice_rtc::tests::wire_harness -- --ignored --nocapture`, with a loopback pcap of
    /// udp port 34780 running). A local TURN server, two webrtc-rs "SFU" peers on loopback
    /// and the real Engine (publisher offer, subscriber answer with a data channel), for
    /// comparing Rove's TURN/ICE/DTLS/RTCP/SCTP packets with the real client's capture
    /// without connecting to Roblox.
    #[test]
    #[ignore]
    fn wire_harness() {
        use std::net::{IpAddr, SocketAddr};
        use webrtc::turn::auth::{generate_auth_key, AuthHandler};
        use webrtc::turn::relay::relay_static::RelayAddressGeneratorStatic;
        use webrtc::turn::server::config::{ConnConfig, ServerConfig};
        use webrtc::turn::server::Server;
        struct A;
        impl AuthHandler for A {
            fn auth_handle(&self, u: &str, r: &str, _: SocketAddr) -> Result<Vec<u8>, webrtc::turn::Error> {
                Ok(generate_auth_key(u, r, "harness-pw"))
            }
        }
        async fn sfu_pc() -> Arc<RTCPeerConnection> {
            let mut m = MediaEngine::default();
            m.register_default_codecs().unwrap();
            let registry = webrtc::api::interceptor_registry::register_default_interceptors(Registry::new(), &mut m).unwrap();
            let mut s = SettingEngine::default();
            s.set_include_loopback_candidate(true);
            s.set_network_types(vec![NetworkType::Udp4]);
            s.set_lite(true);
            // Janus answers setup:passive: the client is the DTLS client on both PCs.
            s.set_answering_dtls_role(webrtc::dtls_transport::dtls_role::DTLSRole::Server).unwrap();
            let api = APIBuilder::new().with_media_engine(m).with_interceptor_registry(registry).with_setting_engine(s).build();
            Arc::new(api.new_peer_connection(RTCConfiguration::default()).await.unwrap())
        }
        async fn wait_for(e: &Engine, secs: u64, f: impl Fn(&Event) -> bool) -> Option<Event> {
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                for ev in e.poll() {
                    if f(&ev) {
                        return Some(ev);
                    }
                    eprintln!("engine: {ev:?}");
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            None
        }
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        rt.block_on(async {
            let conn = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:34780").await.unwrap());
            let _server = Server::new(ServerConfig {
                conn_configs: vec![ConnConfig {
                    conn,
                    relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                        relay_address: IpAddr::from([127, 0, 0, 1]),
                        address: "127.0.0.1".to_owned(),
                        net: Arc::new(webrtc::util::vnet::net::Net::new(None)),
                    }),
                }],
                realm: "roblox".to_owned(),
                auth_handler: Arc::new(A),
                channel_bind_timeout: Duration::from_secs(0),
                alloc_close_notify: None,
            })
            .await
            .unwrap();
            let secs: u64 = std::env::var("HARNESS_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
            let dir = std::env::temp_dir().join(format!("rove-voice-harness-{}", std::process::id()));
            let engine = Engine::start(dir.clone(), 0).unwrap();
            engine.send(Command::Turn { uris: vec!["turn:127.0.0.1:34780?transport=udp".into()], user: "1798450000:12114761595".into(), password: "harness-pw".into() });
            engine.send(Command::StartPublish);
            let Some(Event::PublishOffer(offer)) = wait_for(&engine, 10, |e| matches!(e, Event::PublishOffer(_))).await else { panic!("no offer") };
            let pubsfu = sfu_pc().await;
            pubsfu.set_remote_description(RTCSessionDescription::offer(offer).unwrap()).await.unwrap();
            let ans = pubsfu.create_answer(None).await.unwrap();
            let mut g = pubsfu.gathering_complete_promise().await;
            pubsfu.set_local_description(ans).await.unwrap();
            let _ = g.recv().await;
            engine.send(Command::PublishAnswer(pubsfu.local_description().await.unwrap().sdp));
            // Subscriber: data channel first (Janus puts m=application in line 0), then one
            // sendonly Opus track writing silence frames.
            let subsfu = sfu_pc().await;
            let dc = subsfu.create_data_channel("JanusDataChannel", None).await.unwrap();
            dc.on_message(Box::new(|m| {
                eprintln!("sfu dc message {} bytes string={} {:?}", m.data.len(), m.is_string, String::from_utf8_lossy(&m.data));
                Box::pin(async {})
            }));
            subsfu.on_data_channel(Box::new(|d| {
                eprintln!("sfu got data channel {:?} ordered={} max_retransmits={:?}", d.label(), d.ordered(), d.max_retransmits());
                Box::pin(async {})
            }));
            let track = Arc::new(TrackLocalStaticSample::new(
                RTCRtpCodecCapability { mime_type: MIME_TYPE_OPUS.to_owned(), clock_rate: 48000, channels: 2, ..Default::default() },
                "roblox".to_owned(),
                "roblox".to_owned(),
            ));
            subsfu.add_transceiver_from_track(track.clone(), Some(RTCRtpTransceiverInit { direction: RTCRtpTransceiverDirection::Sendonly, send_encodings: vec![] })).await.unwrap();
            let off = subsfu.create_offer(None).await.unwrap();
            let mut g2 = subsfu.gathering_complete_promise().await;
            subsfu.set_local_description(off).await.unwrap();
            let _ = g2.recv().await;
            let sub_offer = subsfu.local_description().await.unwrap().sdp;
            engine.send(Command::SubscribeOffer { sdp: sub_offer, event_tag: 1 });
            let Some(Event::SubscribeAnswer { sdp: answer, .. }) = wait_for(&engine, 15, |e| matches!(e, Event::SubscribeAnswer { .. })).await else { panic!("no answer") };
            eprintln!("subscribe answer:\n{}", crate::voice_signal::redact_sdp(&answer));
            if let Err(e) = subsfu.set_remote_description(RTCSessionDescription::answer(answer).unwrap()).await {
                eprintln!("sfu rejected the answer: {e}");
            }
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                let _ = track.write_sample(&webrtc::media::Sample { data: vec![0xf8u8, 0xff, 0xfe].into(), duration: Duration::from_millis(20), ..Default::default() }).await;
                for ev in engine.poll() {
                    eprintln!("engine: {ev:?}");
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            engine.send(Command::Leave);
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn ice_credentials_have_libwebrtc_lengths() {
        let (u, p) = ice_credentials();
        assert_eq!((u.len(), p.len()), (4, 24));
    }
}
