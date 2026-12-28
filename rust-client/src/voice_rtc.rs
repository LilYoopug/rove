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
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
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
    let registry = register_default_interceptors(Registry::new(), &mut m)?;
    let mut s = SettingEngine::default();
    let (ufrag, pwd) = ice_credentials();
    s.set_ice_credentials(ufrag, pwd);
    s.set_network_types(vec![NetworkType::Udp4]);
    let api = APIBuilder::new().with_media_engine(m).with_interceptor_registry(registry).with_setting_engine(s).build();
    let cfg = RTCConfiguration { ice_servers: servers, ice_transport_policy: RTCIceTransportPolicy::Relay, ..Default::default() };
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
    pc.on_track(Box::new(move |track, _recv, _tr| {
        let sh = sh.clone();
        Box::pin(async move {
            let ssrc = track.ssrc();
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
    let sh = Arc::new(Shared { etx, out_dir, wav_seconds, ssrc_users: Mutex::default(), feed_tag: Mutex::default(), feed_reported: Mutex::default() });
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
                            pc
                        }
                    };
                    pc.set_remote_description(RTCSessionDescription::offer(sdp.clone())?).await?;
                    let answer = pc.create_answer(None).await?;
                    let mut done = pc.gathering_complete_promise().await;
                    pc.set_local_description(answer).await?;
                    // libwebrtc's answer carries the gathered relay candidate in its first
                    // m-line (the client answers once the TURN allocation is up).
                    let _ = tokio::time::timeout(Duration::from_secs(5), done.recv()).await;
                    let local = pc.local_description().await.map(|d| d.sdp).unwrap_or_default();
                    sub_answers += 1;
                    let version = 2 + 3 * (sub_answers - 1);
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
                }
                Command::SsrcMap(map) => {
                    let mut m = sh.ssrc_users.lock().unwrap();
                    for (s, u) in map {
                        m.insert(s, u);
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

    #[test]
    fn ice_credentials_have_libwebrtc_lengths() {
        let (u, p) = ice_credentials();
        assert_eq!((u.len(), p.len()), (4, 24));
    }
}
