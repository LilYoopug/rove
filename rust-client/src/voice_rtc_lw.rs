//! The libwebrtc engine for listen-only voice (default under feature `voice-listen`).
//!
//! libwebrtc M154 (what the real 0.751 client ships) does the media: TURN, ICE, DTLS
//! (OpenSSL 3.5.0, as the real client), SRTP, dcsctp, RTCP and Opus decoding, so their
//! wire shapes are libwebrtc's own instead of reshaped webrtc-rs. What this module adds is
//! only what Roblox's client does around libwebrtc:
//! - the factory's field-trial string (`ROBLOX_FIELD_TRIALS`, from the 0.751 binary);
//! - relay-only peer connections on the first UserTurnAuth server;
//! - the one SDP edit the real client makes: the first `a=fmtp:111` line becomes
//!   `maxaveragebitrate=26000;usedtx=1;useinbandfec=1;minptime=10` (captured: the
//!   publisher offer and only the first audio line of each subscriber answer carry it);
//! - a send-only `chat_audio` track that gets frames only while Rove captures (voice
//!   send: a clip or push-to-talk the user started), so a muted client sends no RTP;
//! - the culling data channel, opened in-band after the first subscriber answer.
use crate::voice_audio::{levels, WavWriter};
use crate::voice_rtc::{Command, Event, PeerLevel, Vad};
use crate::voice_signal::ControlPath;
use rove_libwebrtc_sys as lw;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The field trials the real client gives its PeerConnectionFactory (sub_1052C23C4 in the
/// 0.751 Mac binary), with the served flag values of 28 Dec 2026: DFIntWebrtcNeteqCngTimeoutMs
/// 1000 (served), WebrtcNeteqFrameSize 1440 and WebrtcNeteqSyncBufferSize 2880 (compiled
/// defaults), WebrtcPortAllocatorUdpTcpStunEnabled off (default), DebugWebrtcExtraFieldTrials
/// empty. The `Roblox.*` and `WebRTCHack...` keys belong to Roblox's libwebrtc fork; upstream
/// M154 ignores them (see REPORT: what still differs).
pub const ROBLOX_FIELD_TRIALS: &str = concat!(
    "WebRTC-Audio-NetEqDecisionLogicConfig/cng_timeout_ms:1000/",
    "Roblox.Audio.NeteqMaxFrameSize/1440/",
    "Roblox.Audio.NeteqSyncBufferSize/2880/",
    "Roblox.Audio.NeteqDynamicMemoryEnabled/Enabled/",
    "WebRTCHackDtlsTransportToNotForeverLoopDangerously/Enabled/",
    "WebRTC-SendPacketsOnWorkerThread/Enabled/",
    "Roblox.Voice.BackgroundNoiseGenerationSkipped/Enabled/",
    "WebRTC-RtcpXrReceiverReferenceTime/Disabled/",
);

/// The opus fmtp the real client writes over the first `a=fmtp:111` line of its local SDPs.
pub const ROBLOX_OPUS_FMTP: &str = "a=fmtp:111 maxaveragebitrate=26000;usedtx=1;useinbandfec=1;minptime=10";

/// The real client's one SDP edit: the first opus fmtp line is replaced (later lines keep
/// libwebrtc's `minptime=10;useinbandfec=1`).
pub fn roblox_munge(sdp: &str) -> String {
    let mut done = false;
    let mut out = String::with_capacity(sdp.len() + 64);
    for raw in sdp.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        if !done && line.starts_with("a=fmtp:111 ") {
            done = true;
            out.push_str(ROBLOX_OPUS_FMTP);
            out.push_str(&raw[line.len()..]);
        } else {
            out.push_str(raw);
        }
    }
    out
}

pub struct Engine {
    tx: Sender<Command>,
    rx: Receiver<Event>,
    fast: u64,
}

impl Drop for Engine {
    fn drop(&mut self) {
        crate::voice_rtc::unregister_fast(self.fast);
    }
}

impl Engine {
    /// `debug`: a directory and seconds per speaker for received-audio WAVs (only with
    /// ROVE_VOICE_DEBUG_DIR); None writes nothing.
    pub fn start(debug: Option<(PathBuf, u32)>) -> std::io::Result<Self> {
        let (tx, crx) = channel::<Command>();
        let (etx, rx) = channel::<Event>();
        if let Some((dir, _)) = &debug {
            std::fs::create_dir_all(dir)?;
        }
        std::thread::Builder::new().name("rove-voice-lwrtc".into()).spawn(move || run(crx, etx, debug))?;
        let fast = crate::voice_rtc::register_fast(tx.clone());
        Ok(Self { tx, rx, fast })
    }

    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }

    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Per remote SSRC: one-second level windows and the first seconds of speech to WAV.
#[derive(Default)]
struct Track {
    sum_sq: f64,
    peak: i32,
    n: u64,
    wav: Option<WavWriter>,
    max_rms: f64,
    frames: u64,
    wav_refused: bool,
    speech_at: Option<f64>,
    vad: Vad,
}

struct Audio {
    /// Debug only (ROVE_VOICE_DEBUG_DIR): where received speech goes, seconds per speaker.
    debug: Option<(PathBuf, u32)>,
    users: Mutex<HashMap<u32, i64>>,
    tracks: Mutex<HashMap<u32, Track>>,
    t0: Instant,
}

impl Audio {
    /// The remote speakers' levels now (one per mapped stream).
    fn peers(&self) -> Vec<PeerLevel> {
        let now = self.t0.elapsed().as_millis() as u64;
        let users = self.users.lock().unwrap().clone();
        let tracks = self.tracks.lock().unwrap();
        let mut out: Vec<PeerLevel> = tracks
            .iter()
            .filter_map(|(ssrc, t)| {
                let user = *users.get(ssrc)?;
                let speaking = t.vad.speaking(now);
                Some(PeerLevel { user_id: user, rms_dbfs: if speaking { t.vad.rms_dbfs.max(-90.0) } else { -90.0 }, speaking })
            })
            .collect();
        out.sort_by_key(|p| p.user_id);
        out
    }

    fn on_pcm(&self, ssrc: u32, rate: i32, channels: i32, pcm: &[i16]) {
        if ssrc == 0 || channels <= 0 {
            return;
        }
        let ch = channels as usize;
        let mono: Vec<i16> = pcm.chunks(ch).map(|f| (f.iter().map(|s| *s as i32).sum::<i32>() / ch as i32) as i16).collect();
        let (rms, _) = levels(&mono);
        let now = self.t0.elapsed().as_millis() as u64;
        let mut tracks = self.tracks.lock().unwrap();
        let t = tracks.entry(ssrc).or_default();
        t.vad.update(rms as f32, now);
        let Some((out_dir, wav_seconds)) = self.debug.as_ref() else { return };
        t.frames += 1;
        for s in &mono {
            t.sum_sq += (*s as f64) * (*s as f64);
            t.peak = t.peak.max((*s as i32).abs());
        }
        t.n += mono.len() as u64;
        // Only speech goes to the file (48 kHz mono, as the webrtc-rs engine wrote it).
        if rms > -60.0 && rate == 48000 && t.wav.is_none() && !t.wav_refused {
            let user = self.users.lock().unwrap().get(&ssrc).copied().unwrap_or(0);
            // ROVE_VOICE_WAV_USER: record only that user (the owner's send test).
            let only = std::env::var("ROVE_VOICE_WAV_USER").ok().and_then(|v| v.parse::<i64>().ok());
            if only.is_some_and(|u| u != user) {
                t.wav_refused = true;
            } else {
                t.speech_at = Some(unix_now());
                t.wav = WavWriter::create(&out_dir.join(format!("ssrc{ssrc}-user{user}.wav")), *wav_seconds).ok();
            }
        }
        if let Some(w) = t.wav.as_mut() {
            if !w.full() {
                let _ = w.write(&mono);
            }
        }
    }

    /// One log line per stream that had audio in the last window.
    fn window(&self, etx: &Sender<Event>, rtp: &HashMap<u32, (u64, u64)>) {
        let users = self.users.lock().unwrap().clone();
        let mut tracks = self.tracks.lock().unwrap();
        for (ssrc, t) in tracks.iter_mut() {
            if t.n == 0 {
                continue;
            }
            let rms = if t.sum_sq > 0.0 { 20.0 * ((t.sum_sq / t.n as f64).sqrt() / 32768.0).log10() } else { -120.0 };
            let peak = if t.peak > 0 { 20.0 * (t.peak as f64 / 32768.0).log10() } else { -120.0 };
            t.max_rms = t.max_rms.max(rms);
            let (pkts, bytes) = rtp.get(ssrc).copied().unwrap_or((0, 0));
            if pkts > 0 {
                let _ = etx.send(Event::Log(format!(
                    "level ssrc={ssrc} user={} pkts={pkts} bytes={bytes} decoded={} rms={rms:.1}dBFS peak={peak:.1}dBFS wav_s={:.2} speech_at={}",
                    users.get(ssrc).copied().unwrap_or(0),
                    t.frames,
                    t.wav.as_ref().map(|w| w.samples() as f64 / 48000.0).unwrap_or(0.0),
                    t.speech_at.map(|x| format!("{x:.3}")).unwrap_or_default()
                )));
            }
            t.sum_sq = 0.0;
            t.peak = 0;
            t.n = 0;
        }
    }
}

/// inbound-rtp ssrc -> (packetsReceived, bytesReceived) from a stats report.
pub fn inbound_rtp(stats_json: &str) -> HashMap<u32, (u64, u64)> {
    let mut out = HashMap::new();
    let Ok(v) = serde_json::from_str::<serde_json::Value>(stats_json) else { return out };
    let items: Vec<&serde_json::Value> = match &v {
        serde_json::Value::Array(a) => a.iter().collect(),
        serde_json::Value::Object(o) => o.values().collect(),
        _ => vec![],
    };
    for s in items {
        if s.get("type").and_then(|t| t.as_str()) != Some("inbound-rtp") {
            continue;
        }
        let Some(ssrc) = s.get("ssrc").and_then(|x| x.as_u64()) else { continue };
        let p = s.get("packetsReceived").and_then(|x| x.as_u64()).unwrap_or(0);
        let b = s.get("bytesReceived").and_then(|x| x.as_u64()).unwrap_or(0);
        out.insert(ssrc as u32, (p, b));
    }
    out
}

/// Every interface but the one carrying the default route: a desktop client gathers on
/// its one active network, so container bridges, VPNs and spare NICs of this host would
/// add TURN allocations the real client does not make. (No packet is sent: a UDP
/// connect only selects the route.)
#[cfg(unix)]
pub fn other_interfaces() -> Vec<String> {
    let Some(src) = std::net::UdpSocket::bind("0.0.0.0:0").ok().and_then(|s| s.connect("8.8.8.8:53").ok().map(|_| s)).and_then(|s| s.local_addr().ok()) else {
        return vec![];
    };
    let std::net::IpAddr::V4(src) = src.ip() else { return vec![] };
    let mut names: Vec<(String, bool)> = Vec::new();
    unsafe {
        let mut ifa: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifa) != 0 {
            return vec![];
        }
        let mut cur = ifa;
        while !cur.is_null() {
            let a = &*cur;
            if !a.ifa_name.is_null() {
                let name = std::ffi::CStr::from_ptr(a.ifa_name).to_string_lossy().into_owned();
                let is_src = !a.ifa_addr.is_null() && (*a.ifa_addr).sa_family as i32 == libc::AF_INET && {
                    let sin = &*(a.ifa_addr as *const libc::sockaddr_in);
                    std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)) == src
                };
                match names.iter_mut().find(|(n, _)| *n == name) {
                    Some(e) => e.1 |= is_src,
                    None => names.push((name, is_src)),
                }
            }
            cur = a.ifa_next;
        }
        libc::freeifaddrs(ifa);
    }
    if !names.iter().any(|(_, s)| *s) {
        return vec![];
    }
    names.into_iter().filter(|(n, s)| !s && n != "lo").map(|(n, _)| n).collect()
}

/// The Windows twin of the rule above. libwebrtc's Windows network list (release builds,
/// `BasicNetworkManager::CreateNetworks`) names each network by the position of its adapter
/// among the adapters that are up, in `GetAdaptersAddresses` order ("0", "1", ...; the
/// friendly name only in debug builds), so the ignore list holds those positions for every
/// adapter that is up but does not carry the route to the internet (`GetBestInterfaceEx`),
/// such as Hyper-V/VirtualBox host adapters, VPNs and spare NICs. The enumeration uses
/// libwebrtc's own flags so the positions line up. (No packet is sent.)
#[cfg(windows)]
pub fn other_interfaces() -> Vec<String> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GetBestInterfaceEx, GAA_FLAG_INCLUDE_PREFIX, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR, SOCKADDR_IN};
    let mut best: u32 = 0;
    unsafe {
        let mut dst: SOCKADDR_IN = std::mem::zeroed();
        dst.sin_family = AF_INET;
        dst.sin_port = 53u16.to_be();
        dst.sin_addr.S_un.S_addr = u32::from_ne_bytes([8, 8, 8, 8]);
        if GetBestInterfaceEx(&dst as *const SOCKADDR_IN as *const SOCKADDR, &mut best) != NO_ERROR {
            return vec![];
        }
    }
    let flags = GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_INCLUDE_PREFIX;
    let mut adapters: Vec<(u32, bool, bool)> = Vec::new();
    unsafe {
        let mut size: u32 = 16384;
        let mut buf: Vec<u64> = Vec::new();
        let mut ret = ERROR_BUFFER_OVERFLOW;
        for _ in 0..4 {
            buf = vec![0u64; (size as usize).div_ceil(8)];
            ret = GetAdaptersAddresses(AF_UNSPEC as u32, flags, std::ptr::null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size);
            if ret != ERROR_BUFFER_OVERFLOW {
                break;
            }
        }
        if ret != NO_ERROR {
            return vec![];
        }
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            adapters.push((a.Anonymous1.Anonymous.IfIndex, a.OperStatus == IfOperStatusUp, a.IfType == IF_TYPE_SOFTWARE_LOOPBACK));
            cur = a.Next;
        }
    }
    windows_ignore_names(&adapters, best)
}

/// libwebrtc's Windows network names for `(IfIndex, up, loopback)` adapters in enumeration
/// order, minus the one carrying the default route (`best`) and loopback. Empty when no up
/// adapter carries it (then nothing is ignored, as on Unix).
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_ignore_names(adapters: &[(u32, bool, bool)], best: u32) -> Vec<String> {
    let up: Vec<(usize, &(u32, bool, bool))> = adapters.iter().filter(|a| a.1).enumerate().collect();
    if !up.iter().any(|(_, a)| a.0 == best) {
        return vec![];
    }
    up.into_iter().filter(|(_, a)| a.0 != best && !a.2).map(|(i, _)| i.to_string()).collect()
}

#[cfg(not(any(unix, windows)))]
pub fn other_interfaces() -> Vec<String> {
    vec![]
}

/// Top the microphone queue up from the clip being fed: once fewer than `FEED_LOW` samples
/// wait, the next `FEED_CHUNK` go in (each clamped: the last line of defence, as for
/// `PushPcm`). Nothing is fed while capture is off (the clip is dropped then).
const FEED_LOW: u64 = 3 * 48_000;
const FEED_CHUNK: usize = 6 * 48_000;

/// The microphone queue as `feed_clip` sees it (the engine's; a fake one in the tests).
trait MicQueue {
    fn queued(&self) -> u64;
    fn push(&self, pcm: &[i16]) -> usize;
}

impl MicQueue for lw::Engine {
    fn queued(&self) -> u64 {
        self.capture_stats().0
    }
    fn push(&self, pcm: &[i16]) -> usize {
        self.push_pcm(pcm)
    }
}

fn feed_clip(eng: &impl MicQueue, feeding: &mut Option<(Arc<Vec<i16>>, usize)>, capture_on: bool) {
    let Some((pcm, at)) = feeding.as_mut() else { return };
    if !capture_on {
        *feeding = None;
        return;
    }
    if eng.queued() >= FEED_LOW {
        return;
    }
    let end = (*at + FEED_CHUNK).min(pcm.len());
    let mut chunk = pcm[*at..end].to_vec();
    voice_dsp::clamp(&mut chunk);
    *at += eng.push(&chunk);
    if *at >= pcm.len() {
        *feeding = None;
    }
}

fn run(crx: Receiver<Command>, etx: Sender<Event>, debug: Option<(PathBuf, u32)>) {
    let log = |etx: &Sender<Event>, s: String| {
        let _ = etx.send(Event::Log(s));
    };
    // libwebrtc's own log (stderr) only on request: ROVE_LWRTC_LOG=0..3.
    lw::set_log_level(std::env::var("ROVE_LWRTC_LOG").ok().and_then(|l| l.parse().ok()).unwrap_or(-1));
    let audio = Arc::new(Audio { debug, users: Mutex::default(), tracks: Mutex::default(), t0: Instant::now() });
    let (ltx, lrx) = channel::<lw::Ev>();
    let a2 = audio.clone();
    let ltx2 = Mutex::new(ltx);
    let ignore = other_interfaces();
    log(&etx, format!("networks ignored: {}", ignore.len()));
    let Some(eng) = lw::Engine::new(ROBLOX_FIELD_TRIALS, &ignore, move |ev| match ev {
        lw::Ev::Audio { ssrc, rate, channels, pcm, .. } => a2.on_pcm(ssrc, rate, channels, &pcm),
        other => {
            let _ = ltx2.lock().unwrap().send(other);
        }
    }) else {
        log(&etx, "libwebrtc factory could not be created".into());
        return;
    };
    log(&etx, format!("libwebrtc {}", lw::version()));
    let mut servers: Option<(Vec<String>, String, String)> = None;
    let mut publisher: Option<i32> = None;
    let mut subscriber: Option<i32> = None;
    let mut culling_dc: Option<i32> = None;
    let mut feed_tag: Option<i64> = None;
    let mut feed_reported = false;
    let mut last_window = Instant::now();
    let mut last_level = Instant::now();
    let mut last_peers: Vec<(i64, bool, i32)> = Vec::new();
    let mut capture_on = false;
    let mut dropped: u64 = 0;
    // The clip being fed (PushClip) and how far: the shim's queue holds at most 30.5 s, so
    // a longer clip goes in a few seconds at a time as the queue drains.
    let mut feeding: Option<(Arc<Vec<i16>>, usize)> = None;
    let path_of = |pc: i32, publisher: Option<i32>| if Some(pc) == publisher { ControlPath::Publish } else { ControlPath::Subscribe };

    // Handle one libwebrtc event (returns true if the subscriber finished gathering).
    let mut on_lw = |ev: lw::Ev, publisher: Option<i32>, culling_dc: Option<i32>, etx: &Sender<Event>| -> bool {
        match ev {
            lw::Ev::Connection { pc, state } => {
                let _ = etx.send(Event::State { path: path_of(pc, publisher), state: lw::connection_state_name(state).to_owned() });
            }
            lw::Ev::IceConnection { pc, state } => log(etx, format!("{:?} ice {state}", path_of(pc, publisher))),
            lw::Ev::Gathering { pc, state } => {
                log(etx, format!("{:?} gathering {state}", path_of(pc, publisher)));
                return state == 2 && Some(pc) != publisher;
            }
            lw::Ev::Candidate { pc, line, .. } => {
                // The real client never trickles (the SFU is ice-lite); the subscriber's relay
                // candidate rides in its answer.
                let typ = line.split_whitespace().skip_while(|w| *w != "typ").nth(1).unwrap_or("?").to_owned();
                log(etx, format!("{:?} candidate typ {typ}", path_of(pc, publisher)));
            }
            lw::Ev::Track { pc, ssrc, mid, .. } => log(etx, format!("{:?} track mid={mid} ssrc={ssrc}", path_of(pc, publisher))),
            lw::Ev::DcState { dc, state, label, .. } => {
                if Some(dc) == culling_dc {
                    match state {
                        1 => {
                            let _ = etx.send(Event::CullingChannel(true));
                        }
                        3 => {
                            let _ = etx.send(Event::CullingChannel(false));
                        }
                        _ => {}
                    }
                } else {
                    log(etx, format!("data channel {dc} '{label}' state {state}"));
                }
            }
            lw::Ev::DcMessage { dc, data, .. } => {
                if Some(dc) == culling_dc {
                    let _ = etx.send(Event::CullingAck(data));
                }
            }
            lw::Ev::RemoteDc { label, .. } => log(etx, format!("data channel '{label}' opened by the SFU")),
            lw::Ev::SelectedPair { pc, .. } => log(etx, format!("{:?} selected pair changed", path_of(pc, publisher))),
            lw::Ev::Signaling { .. } | lw::Ev::Audio { .. } => {}
            lw::Ev::Log(s) => log(etx, s),
        }
        false
    };

    loop {
        while let Ok(ev) = lrx.try_recv() {
            on_lw(ev, publisher, culling_dc, &etx);
        }
        feed_clip(&*eng, &mut feeding, capture_on);
        if last_level.elapsed() >= Duration::from_millis(100) {
            last_level = Instant::now();
            // Speaker levels: only when someone starts or stops speaking or moves 3 dB.
            let peers = audio.peers();
            let key: Vec<(i64, bool, i32)> = peers.iter().map(|p| (p.user_id, p.speaking, (p.rms_dbfs / 3.0).round() as i32)).collect();
            if key != last_peers {
                last_peers = key;
                let _ = etx.send(Event::Peers(peers));
            }
            if capture_on {
                let (queued, sent, rms, peak) = eng.capture_stats();
                // What still waits to be fed counts as queued (the talk isn't done yet).
                let queued = queued + feeding.as_ref().map_or(0, |(pcm, at)| pcm.len().saturating_sub(*at) as u64);
                let _ = etx.send(Event::Capture { queued_ms: (queued / 48) as u32, sent_frames: sent, rms_dbfs: rms, peak_dbfs: peak, dropped });
            }
        }
        if last_window.elapsed() >= Duration::from_secs(1) {
            last_window = Instant::now();
            if let Some(sub) = subscriber {
                let rtp = eng.stats(sub).map(|j| inbound_rtp(&j)).unwrap_or_default();
                if !feed_reported && rtp.values().any(|(p, _)| *p > 0) {
                    if let Some(tag) = feed_tag {
                        feed_reported = true;
                        let _ = etx.send(Event::FeedStarted { event_tag: tag });
                    }
                }
                audio.window(&etx, &rtp);
            }
        }
        let cmd = match crx.recv_timeout(Duration::from_millis(20)) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let r: Result<(), String> = (|| {
            match cmd {
                Command::Turn { uris, user, password } => {
                    log(&etx, format!("turn servers set ({} uris)", uris.len()));
                    servers = Some((uris, user, password));
                }
                Command::StartPublish => {
                    let (uris, user, pass) = servers.clone().unwrap_or_default();
                    let pc = eng.new_pc(&uris, &user, &pass)?;
                    eng.add_send_audio(pc, "chat_audio")?;
                    let offer = roblox_munge(&eng.create(pc, "offer")?);
                    eng.set_local(pc, "offer", &offer)?;
                    publisher = Some(pc);
                    // Sent at once, before gathering (no candidates), as the real client does.
                    let _ = etx.send(Event::PublishOffer(offer));
                }
                Command::PublishAnswer(sdp) => {
                    if let Some(pc) = publisher {
                        eng.set_remote(pc, "answer", &sdp)?;
                        log(&etx, "publisher answer set".into());
                    }
                }
                Command::SubscribeOffer { sdp, event_tag } => {
                    feed_tag = Some(event_tag);
                    let pc = match subscriber {
                        Some(pc) => pc,
                        None => {
                            let (uris, user, pass) = servers.clone().unwrap_or_default();
                            let pc = eng.new_pc(&uris, &user, &pass)?;
                            subscriber = Some(pc);
                            pc
                        }
                    };
                    eng.set_remote(pc, "offer", &sdp)?;
                    let answer = roblox_munge(&eng.create(pc, "answer")?);
                    eng.set_local(pc, "answer", &answer)?;
                    // The real client sends the answer right after SetLocalDescription,
                    // without waiting for gathering (c13: its first answer has no candidate,
                    // later ones carry the relay candidate already gathered).
                    let text = eng.local_sdp(pc).unwrap_or(answer);
                    let _ = etx.send(Event::SubscribeAnswer { event_tag, sdp: text });
                    if culling_dc.is_none() {
                        match eng.create_dc(pc, crate::voice_signal::CULLING_CHANNEL_LABEL, false, Some(0)) {
                            Ok(dc) => culling_dc = Some(dc),
                            Err(e) => log(&etx, format!("culling channel: {e}")),
                        }
                    }
                }
                Command::SsrcMap(map) => {
                    let mut m = audio.users.lock().unwrap();
                    for (s, u) in map {
                        m.insert(s, u);
                    }
                }
                Command::CullingSend(msg) => {
                    if let (Some(pc), Some(dc)) = (subscriber, culling_dc) {
                        eng.dc_send(pc, dc, &msg, true);
                    }
                }
                Command::PushPcm { mut pcm, keep } => {
                    // The last line of defence: nothing above -3.01 dBFS reaches the encoder.
                    voice_dsp::clamp(&mut pcm);
                    let taken = eng.push_pcm(&pcm);
                    dropped += (pcm.len() - taken) as u64;
                    if let Some(keep) = keep {
                        dropped += eng.trim_pcm(keep) as u64;
                    }
                }
                Command::PushClip(pcm) => {
                    feeding = Some((pcm, 0));
                    feed_clip(&*eng, &mut feeding, capture_on);
                }
                Command::ClearPcm => {
                    feeding = None;
                    eng.clear_pcm();
                }
                Command::SetCapture(on) => {
                    if !on {
                        feeding = None;
                    }
                    eng.set_capture(on);
                    if on && !capture_on {
                        dropped = 0;
                    }
                    capture_on = on;
                    if !on {
                        // A last report so the control plane sees the queue empty.
                        let (_, sent, rms, peak) = eng.capture_stats();
                        let _ = etx.send(Event::Capture { queued_ms: 0, sent_frames: sent, rms_dbfs: rms, peak_dbfs: peak, dropped });
                    }
                }
                Command::SetSendEnabled(on) => {
                    if let Some(pc) = publisher {
                        if !eng.set_send_enabled(pc, on) {
                            log(&etx, "publisher track: set_enabled failed".into());
                        }
                    }
                }
                Command::Leave => {
                    feeding = None;
                    eng.set_capture(false);
                    capture_on = false;
                    for pc in [publisher.take(), subscriber.take()].into_iter().flatten() {
                        eng.close(pc);
                    }
                    culling_dc = None;
                    log(&etx, "left".into());
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            log(&etx, format!("rtc error: {e}"));
        }
    }
    eng.set_capture(false);
    for pc in [publisher, subscriber].into_iter().flatten() {
        eng.close(pc);
    }
    let tracks = audio.tracks.lock().unwrap();
    for (ssrc, t) in tracks.iter() {
        if t.frames > 0 {
            log(&etx, format!("track end ssrc={ssrc} decoded={} max_rms={:.1}", t.frames, t.max_rms));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shim's queue: at most 30.5 s.
    struct FakeQueue {
        q: std::cell::RefCell<std::collections::VecDeque<i16>>,
    }

    impl MicQueue for FakeQueue {
        fn queued(&self) -> u64 {
            self.q.borrow().len() as u64
        }
        fn push(&self, pcm: &[i16]) -> usize {
            let mut q = self.q.borrow_mut();
            let take = pcm.len().min(1_464_000usize.saturating_sub(q.len()));
            q.extend(pcm[..take].iter().copied());
            take
        }
    }

    #[test]
    fn a_clip_longer_than_the_shims_queue_is_fed_whole_as_it_drains() {
        // A 2-minute clip (the shim's queue holds 30.5 s): every sample reaches the
        // encoder, in order, clamped, and the queue never holds more than a few seconds.
        let n = 120 * 48_000;
        let clip: Arc<Vec<i16>> = Arc::new((0..n).map(|i| if i % 7 == 0 { i16::MAX } else { (i % 1000) as i16 }).collect());
        let fake = FakeQueue { q: Default::default() };
        let mut feeding = Some((clip.clone(), 0));
        let mut sent: Vec<i16> = Vec::with_capacity(n);
        let mut most = 0;
        while feeding.is_some() || !fake.q.borrow().is_empty() {
            feed_clip(&fake, &mut feeding, true);
            most = most.max(fake.q.borrow().len());
            // 100 ms of 10 ms frames between two looks (the engine looks every 20 ms or less).
            let mut q = fake.q.borrow_mut();
            let k = q.len().min(4_800);
            sent.extend(q.drain(..k));
        }
        assert_eq!(sent.len(), n);
        assert!(sent.iter().zip(clip.iter()).all(|(a, b)| *a == (*b).min(voice_dsp::CEILING)), "in order and clamped");
        assert!(most as u64 <= FEED_LOW + FEED_CHUNK as u64, "{most}");
        // Capture off drops what is left.
        let mut feeding = Some((clip, 0));
        feed_clip(&fake, &mut feeding, false);
        assert!(feeding.is_none());
    }

    #[test]
    fn windows_ignore_list_names_up_adapters_by_position_except_the_default_route() {
        // (IfIndex, up, loopback) in GetAdaptersAddresses order: a down Wi-Fi, the route
        // NIC, a VirtualBox host adapter, loopback. Down adapters take no position.
        let a = [(7, false, false), (4, true, false), (11, true, false), (1, true, true)];
        assert_eq!(windows_ignore_names(&a, 4), vec!["1".to_string()]);
        assert_eq!(windows_ignore_names(&a, 11), vec!["0".to_string()]);
        // The route adapter is not among the up ones: ignore nothing.
        assert!(windows_ignore_names(&a, 7).is_empty());
        assert!(windows_ignore_names(&a, 99).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_other_interfaces_keeps_one_up_adapter() {
        // Whatever this host has, the list never names every up adapter.
        let names = other_interfaces();
        eprintln!("ignored on this host: {names:?}");
        assert!(names.iter().all(|n| n.parse::<usize>().is_ok()), "{names:?}");
    }

    #[test]
    fn munge_replaces_only_the_first_opus_fmtp() {
        let sdp = "m=audio 9 x 111\r\na=fmtp:111 minptime=10;useinbandfec=1\r\nm=audio 9 x 111\r\na=fmtp:111 minptime=10;useinbandfec=1\r\n";
        let m = roblox_munge(sdp);
        assert_eq!(m, format!("m=audio 9 x 111\r\n{ROBLOX_OPUS_FMTP}\r\nm=audio 9 x 111\r\na=fmtp:111 minptime=10;useinbandfec=1\r\n"));
    }

    /// Offline wire harness: coturn on this host's address as the TURN relay, a plain
    /// libwebrtc peer standing in for the SFU (it is not ice-lite, so the subscriber's ICE
    /// role differs from Janus's), and the real Rove engine driven through its commands.
    /// Run with `-- --ignored lw_wire_harness` (needs /usr/bin/turnserver; set
    /// ROVE_HARNESS_IP to a non-loopback address of this host). Capture with
    /// `tcpdump -i any -w x.pcap udp port 3479`. Where there is no coturn (Windows), run it
    /// on another host with the same arguments and set ROVE_HARNESS_EXTERNAL_TURN=1 with
    /// ROVE_HARNESS_IP = that host's address.
    #[test]
    #[ignore]
    fn lw_wire_harness() {
        let ip = std::env::var("ROVE_HARNESS_IP").expect("ROVE_HARNESS_IP");
        let secs: u64 = std::env::var("ROVE_HARNESS_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
        let mut turn = (std::env::var("ROVE_HARNESS_EXTERNAL_TURN").as_deref() != Ok("1")).then(|| {
            std::process::Command::new("turnserver")
                .args(["-n", "--listening-ip", &ip, "--relay-ip", &ip, "--listening-port", "3479", "--allow-loopback-peers", "--lt-cred-mech", "--user", "rove:harness", "--realm", "rbx", "--no-tcp", "--no-tls", "--no-dtls", "--no-cli", "--min-port", "50000", "--max-port", "50100", "--log-file", "stdout", "--simple-log"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("turnserver")
        });
        std::thread::sleep(Duration::from_millis(500));
        let (stx, srx) = channel::<lw::Ev>();
        let stx = Mutex::new(stx);
        // The stand-in SFU gathers host candidates (the real Janus is ice-lite on a host address).
        let sfu = lw::Engine::new("WebrtcPortAllocatorUdpTcpStunEnabled/Enabled/", &[], move |ev| {
            // Audio only when it is not silence (the send-clip check).
            if !matches!(&ev, lw::Ev::Audio { pcm, .. } if !pcm.iter().any(|s| s.unsigned_abs() > 500)) {
                let _ = stx.lock().unwrap().send(ev);
            }
        })
        .unwrap();
        let wait = |want: &dyn Fn(&lw::Ev) -> bool, secs: u64| -> bool {
            let until = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < until {
                if let Ok(ev) = srx.recv_timeout(Duration::from_millis(50)) {
                    if want(&ev) {
                        return true;
                    }
                }
            }
            false
        };
        let dir = std::env::temp_dir().join(format!("rove-lw-harness-{}", std::process::id()));
        let e = Engine::start(Some((dir.clone(), 2))).unwrap();
        // Every engine event seen so far: a wait matches past events too.
        let seen = std::cell::RefCell::new(Vec::<Event>::new());
        let next = |e: &Engine, secs: u64, f: &dyn Fn(&Event) -> bool| -> Option<Event> {
            let until = Instant::now() + Duration::from_secs(secs);
            loop {
                for ev in e.poll() {
                    eprintln!("engine: {ev:?}");
                    seen.borrow_mut().push(ev);
                }
                let pos = seen.borrow().iter().position(|ev| f(ev));
                if let Some(pos) = pos {
                    return Some(seen.borrow_mut().remove(pos));
                }
                if Instant::now() >= until {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        e.send(Command::Turn { uris: vec![format!("turn:{ip}:3479?transport=udp")], user: "rove".into(), password: "harness".into() });
        // Publisher: Rove offers, the stand-in answers.
        e.send(Command::StartPublish);
        let Some(Event::PublishOffer(offer)) = next(&e, 10, &|ev| matches!(ev, Event::PublishOffer(_))) else { panic!("no offer") };
        assert!(offer.contains(ROBLOX_OPUS_FMTP), "{offer}");
        assert!(offer.contains("a=msid:- chat_audio") && offer.contains("a=sendonly"), "{offer}");
        let ppc = sfu.new_pc(&[], "", "").unwrap();
        sfu.set_remote(ppc, "offer", &offer).unwrap();
        // Janus answers a=setup:passive, so the client is the DTLS client on both PCs.
        let ans = sfu.create(ppc, "answer").unwrap().replace("a=setup:active", "a=setup:passive");
        sfu.set_local(ppc, "answer", &ans).unwrap();
        assert!(wait(&|ev| matches!(ev, lw::Ev::Gathering { pc, state: 2 } if *pc == ppc), 10));
        e.send(Command::PublishAnswer(sfu.local_sdp(ppc).unwrap()));
        // Subscriber: the stand-in offers a data channel and two send-only audio lines.
        let spc = sfu.new_pc(&[], "", "").unwrap();
        let _sfu_dc = sfu.create_dc(spc, "sfu", true, None).unwrap();
        sfu.add_send_audio(spc, "server1").unwrap();
        sfu.add_send_audio(spc, "server2").unwrap();
        let so = sfu.create(spc, "offer").unwrap();
        sfu.set_local(spc, "offer", &so).unwrap();
        assert!(wait(&|ev| matches!(ev, lw::Ev::Gathering { pc, state: 2 } if *pc == spc), 10));
        e.send(Command::SubscribeOffer { sdp: sfu.local_sdp(spc).unwrap(), event_tag: 7 });
        let Some(Event::SubscribeAnswer { sdp: sa, .. }) = next(&e, 10, &|ev| matches!(ev, Event::SubscribeAnswer { .. })) else { panic!("no answer") };
        eprintln!("SUBSCRIBE ANSWER\n{sa}");
        // As the real client's first answer (c13): sent before gathering, so no candidate.
        assert!(!sa.contains("a=candidate:"), "{sa}");
        sfu.set_remote(spc, "answer", &sa).unwrap();
        assert!(next(&e, 15, &|ev| matches!(ev, Event::State { path: ControlPath::Publish, state } if state == "connected")).is_some(), "publisher did not connect");
        assert!(next(&e, 15, &|ev| matches!(ev, Event::CullingChannel(true))).is_some(), "culling channel did not open");
        e.send(Command::CullingSend(vec![0, 0, 0, 0, 1, 0, 1, 1]));
        assert!(wait(&|ev| matches!(ev, lw::Ev::DcMessage { data, .. } if data == &[0, 0, 0, 0, 1, 0, 1, 1]), 10), "SFU did not get the culling message");
        // A queued clip reaches the SFU's publisher-side track (the send test's path).
        let tone: Vec<i16> = (0..24000).map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() * 3000.0) as i16).collect();
        // Queued while capture is off: nothing is sent (the queue is dropped).
        e.send(Command::PushPcm { pcm: tone.clone(), keep: None });
        assert!(!wait(&|ev| matches!(ev, lw::Ev::Audio { pcm, .. } if pcm.iter().any(|s| s.unsigned_abs() > 500)), 2), "audio went out with capture off");
        e.send(Command::SetSendEnabled(true));
        e.send(Command::SetCapture(true));
        e.send(Command::PushPcm { pcm: tone, keep: None });
        assert!(wait(&|ev| matches!(ev, lw::Ev::Audio { pcm, .. } if pcm.iter().any(|s| s.unsigned_abs() > 500)), 10), "SFU did not hear the clip");
        assert!(next(&e, 3, &|ev| matches!(ev, Event::Capture { sent_frames, .. } if *sent_frames > 0)).is_some(), "no capture report");
        // Push-to-talk frames through the fast path (the stdin thread's), then an instant stop.
        let frame: Vec<i16> = (0..960).map(|i| ((i as f64 * 300.0 * std::f64::consts::TAU / 48000.0).sin() * 4000.0) as i16).collect();
        for _ in 0..25 {
            assert!(crate::voice_rtc::fast_send(Command::PushPcm { pcm: frame.clone(), keep: Some(19_200) }));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(wait(&|ev| matches!(ev, lw::Ev::Audio { pcm, .. } if pcm.iter().any(|s| s.unsigned_abs() > 500)), 5), "SFU did not hear push-to-talk");
        assert!(crate::voice_rtc::fast_send(Command::ClearPcm));
        assert!(crate::voice_rtc::fast_send(Command::SetCapture(false)));
        e.send(Command::SetSendEnabled(false));
        std::thread::sleep(Duration::from_millis(400));
        while srx.try_recv().is_ok() {}
        assert!(!wait(&|ev| matches!(ev, lw::Ev::Audio { pcm, .. } if pcm.iter().any(|s| s.unsigned_abs() > 500)), 2), "audio after mute");
        if let Some(st) = sfu.stats(spc) {
            eprintln!("SFU stats bytes {}", st.len());
        }
        let _ = next(&e, secs, &|_| false);
        e.send(Command::Leave);
        let _ = next(&e, 2, &|_| false);
        if let Some(t) = turn.as_mut() {
            let _ = t.kill();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The real client's redacted SDPs (voice-p1 capture c8: publish offer, SFU subscribe
    /// offer, subscriber answer) against what this libwebrtc + the Roblox fmtp edit write
    /// for the same input. Run with ROVE_REAL_SDP_DIR=<dir with sdp*.sdp> `-- --ignored`.
    #[test]
    #[ignore]
    fn lw_sdp_matches_real_client() {
        let dir = PathBuf::from(std::env::var("ROVE_REAL_SDP_DIR").expect("ROVE_REAL_SDP_DIR"));
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();
        let fill = |s: &str| {
            s.replace("a=ice-ufrag:<redacted>", "a=ice-ufrag:Jn0A")
                .replace("a=ice-pwd:<redacted>", "a=ice-pwd:x1cq3aQvXJrOxO7rO2wAgQDb")
                .replace("a=fingerprint:sha-256 <redacted>", &format!("a=fingerprint:sha-256 {}", ["AB"; 32].join(":")))
                .replace("2130706431 redacted typ", "2130706431 10.1.2.3 20000 typ")
                .replace("IN IP4 redacted", "IN IP4 10.1.2.3")
        };
        let norm = |s: &str| -> Vec<String> {
            s.lines()
                .map(|l| l.trim_end_matches('\r'))
                .filter(|l| !l.starts_with("a=candidate:") && !l.is_empty())
                .map(|l| {
                    if let Some(r) = l.strip_prefix("a=ice-ufrag:") {
                        let _ = r;
                        "a=ice-ufrag:<redacted>".to_string()
                    } else if l.starts_with("a=ice-pwd:") {
                        "a=ice-pwd:<redacted>".into()
                    } else if l.starts_with("a=fingerprint:sha-256 ") {
                        "a=fingerprint:sha-256 <redacted>".into()
                    } else if l.starts_with("o=- ") {
                        let f: Vec<&str> = l.split(' ').collect();
                        format!("o=- <id> {} IN IP4 <ip>", f.get(2).unwrap_or(&"?"))
                    } else if l.starts_with("c=IN IP4 ") {
                        "c=IN IP4 <ip>".into()
                    } else if l.starts_with("a=rtcp:9 IN IP4 ") {
                        "a=rtcp:9 IN IP4 <ip>".into()
                    } else if l.starts_with("a=ssrc:") {
                        let f: Vec<&str> = l.splitn(2, ' ').collect();
                        let v = f.get(1).unwrap_or(&"");
                        format!("a=ssrc:<ssrc> {}", if v.starts_with("cname:") { "cname:<cname>" } else { v })
                    } else if l.starts_with("m=") {
                        let mut f: Vec<String> = l.split(' ').map(|x| x.to_string()).collect();
                        if f.len() > 1 && f[1] != "0" {
                            f[1] = "9".into();
                        }
                        f.join(" ")
                    } else {
                        l.to_string()
                    }
                })
                .collect()
        };
        let diff = |name: &str, a: &[String], b: &[String]| -> usize {
            let mut n = 0;
            for i in 0..a.len().max(b.len()) {
                let (x, y) = (a.get(i).map(|s| s.as_str()).unwrap_or("<none>"), b.get(i).map(|s| s.as_str()).unwrap_or("<none>"));
                if x != y {
                    n += 1;
                    if n <= 40 {
                        eprintln!("{name} line {i}: real `{x}` | rove `{y}`");
                    }
                }
            }
            eprintln!("{name}: {} real lines, {} rove lines, {n} differ", a.len(), b.len());
            n
        };
        let (tx, _rx) = channel::<lw::Ev>();
        let tx = Mutex::new(tx);
        let eng = lw::Engine::new(ROBLOX_FIELD_TRIALS, &[], move |ev| {
            let _ = tx.lock().unwrap().send(ev);
        })
        .unwrap();
        // Publisher offer.
        let pc = eng.new_pc(&[], "", "").unwrap();
        eng.add_send_audio(pc, "chat_audio").unwrap();
        let offer = roblox_munge(&eng.create(pc, "offer").unwrap());
        eng.set_local(pc, "offer", &offer).unwrap();
        let d1 = diff("publish offer", &norm(&read("sdpPublishOffer.sdp")), &norm(&offer));
        // Subscriber answer to the SFU's real offer.
        let sub = eng.new_pc(&[], "", "").unwrap();
        eng.set_remote(sub, "offer", &fill(&read("sdpSubscribeRemoteOffer.sdp"))).unwrap();
        let ans = roblox_munge(&eng.create(sub, "answer").unwrap());
        eng.set_local(sub, "answer", &ans).unwrap();
        // The captured answer is from an earlier round than the captured offer (o= version 8,
        // one m-line fewer), so only history-free content is compared: the o= version, BUNDLE
        // list and transport-cc (present only on lines that were sendonly when first
        // negotiated) depend on earlier rounds; every m-section both answers have must match.
        let history_free = |v: Vec<String>| -> Vec<(String, Vec<String>)> {
            let mut out: Vec<(String, Vec<String>)> = vec![("session".into(), vec![])];
            for l in v {
                if l.starts_with("m=") {
                    out.push((String::new(), vec![]));
                }
                if l.starts_with("o=- ") || l.starts_with("a=group:BUNDLE") || l.ends_with(" transport-cc") {
                    continue;
                }
                let last = out.last_mut().unwrap();
                if let Some(mid) = l.strip_prefix("a=mid:") {
                    last.0 = mid.to_string();
                }
                last.1.push(l);
            }
            out
        };
        let real = history_free(norm(&read("sdpSubscribeAnswer.sdp")));
        let ours = history_free(norm(&ans));
        let mut d2 = 0;
        for (mid, lines) in &real {
            match ours.iter().find(|(m, _)| m == mid) {
                // A line the earlier round offered inactive and this one sendonly.
                Some((_, mine)) if lines.iter().any(|l| l == "a=inactive") && mine.iter().any(|l| l == "a=recvonly") => {
                    eprintln!("subscribe answer mid {mid}: inactive in the captured (earlier) round, skipped");
                }
                Some((_, mine)) => d2 += diff(&format!("subscribe answer mid {mid}"), lines, mine),
                None => {
                    eprintln!("subscribe answer: mid {mid} missing");
                    d2 += 1;
                }
            }
        }
        eprintln!("subscribe answer: {} real sections, {} rove sections", real.len(), ours.len());
        assert_eq!(d1 + d2, 0);
    }

    /// What one idle engine costs (factory, its threads, a muted publisher with its offer,
    /// a subscriber): RSS and threads before and after. `-- --ignored lw_engine_idle_cost --nocapture`.
    #[test]
    #[ignore]
    fn lw_engine_idle_cost() {
        let status = || {
            let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let field = |k: &str| s.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            (field("VmRSS:"), field("Threads:"))
        };
        let cpu = || {
            let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
            let f: Vec<&str> = s.rsplit(')').next().unwrap_or("").split_whitespace().collect();
            f.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) + f.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        };
        std::thread::sleep(Duration::from_millis(500));
        let (rss0, th0) = status();
        let e = Engine::start(None).unwrap();
        e.send(Command::Turn { uris: vec!["turn:127.0.0.1:9?transport=udp".into()], user: "u".into(), password: "p".into() });
        e.send(Command::StartPublish);
        std::thread::sleep(Duration::from_secs(3));
        let _ = e.poll();
        let (rss1, th1) = status();
        let c0 = cpu();
        std::thread::sleep(Duration::from_secs(10));
        let c1 = cpu();
        let _ = e.poll();
        let (rss2, th2) = status();
        eprintln!("IDLE ENGINE: rss {rss0} -> {rss1} -> {rss2} kB (+{} kB), threads {th0} -> {th1} -> {th2} (+{}), cpu {:.2}% of a core over 10 s",
            rss2.saturating_sub(rss0), th2.saturating_sub(th0), (c1 - c0) as f64 / 100.0 / 10.0 * 100.0);
        // Capture on with an empty queue (a held push-to-talk with nothing coming): silence frames.
        e.send(Command::SetCapture(true));
        let c2 = cpu();
        std::thread::sleep(Duration::from_secs(5));
        let c3 = cpu();
        eprintln!("CAPTURE ON (silence): cpu {:.2}% of a core over 5 s", (c3 - c2) as f64 / 100.0 / 5.0 * 100.0);
        e.send(Command::SetCapture(false));
    }

    #[test]
    fn inbound_rtp_reads_libwebrtc_stats_json() {
        let j = r#"[{"id":"IT01A1","type":"inbound-rtp","ssrc":123,"packetsReceived":5,"bytesReceived":400},{"id":"x","type":"transport"}]"#;
        assert_eq!(inbound_rtp(j).get(&123), Some(&(5, 400)));
    }
}
