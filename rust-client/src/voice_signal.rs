//! The voice control plane's messages: the hidden VoiceChatService events a 0.751
//! client and the game server (RCC) exchange to put the client in the voice room.
//! Pure parsing and formatting, no I/O; the listen-only prototype
//! (`rust_host::voice_listen`, ROVE_VOICE_LISTEN=1) drives it.
//!
//! Event names and argument types are the 0.751 API dump's; the order and the
//! payload shapes are the real client's, captured on 28 Dec 2026
//! (~/relcheck/voice-p1/captures/NOTES.md).
use serde_json::{json, Value as Json};

/// `Enum.MuteState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteState {
    Unmuted = 0,
    Muted = 1,
}

impl MuteState {
    pub fn to_json(self) -> Json {
        let name = match self {
            MuteState::Unmuted => "Unmuted",
            MuteState::Muted => "Muted",
        };
        json!({"$enum": {"type": "MuteState", "name": name, "value": self as i64}})
    }
}

/// `Enum.VoiceControlPath`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlPath {
    Publish = 0,
    Subscribe = 1,
    Join = 2,
}

impl ControlPath {
    pub fn to_json(self) -> Json {
        let name = match self {
            ControlPath::Publish => "Publish",
            ControlPath::Subscribe => "Subscribe",
            ControlPath::Join => "Join",
        };
        json!({"$enum": {"type": "VoiceControlPath", "name": name, "value": self as i64}})
    }

    pub fn from_json(v: &Json) -> Option<Self> {
        match int(v)? {
            0 => Some(ControlPath::Publish),
            1 => Some(ControlPath::Subscribe),
            2 => Some(ControlPath::Join),
            _ => None,
        }
    }
}

/// A server-to-client voice event, decoded.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerEvent {
    Joined { rejoin: bool, channel_name: String, participant_id: i64, session_id: String, channel_id: String, sfu_data_center_id: Option<i64> },
    TurnAuth { session_id: String, user_name: String, password: String, ttl: i64, uris: Vec<String>, data_center_id: Option<i64>, data_center_pop: Option<String> },
    TurnAuthFailed { session_id: String },
    PublishAnswer { sdp: String, session_id: String },
    PublishCompleted { session_id: String },
    SubscribeOffer { sdp: String, states: String, is_new_connection: bool, session_id: String, event_tag: i64 },
    SubscribeEmpty { session_id: String },
    SubscribeCompleted { session_id: String, event_tag: i64 },
    SsrcMapping { ssrcs: Vec<i64>, user_ids: Vec<i64>, feed_ids: Vec<String>, session_id: String, event_tag: i64 },
    SubscriptionReset { session_id: String },
    SetupFailed { path: Option<ControlPath>, failure: String, session_id: String },
    RetryJoin { config: Option<i64> },
    Migration { reason: i64 },
    MuteStatus { user_id: i64, muted: bool, session_id: String },
    /// Known but not acted on (compressed-SDP variants are reported, see `needs_sdp`).
    Other(String),
}

/// The names this module decodes (everything VoiceChatService sends a client).
pub const SERVER_EVENTS: &[&str] = &[
    "JoinedVoice", "JoinedVoiceV2", "ReJoinedVoice", "ReJoinedVoiceV2", "UserTurnAuth", "UserTurnAuthV2",
    "FetchUserTurnAuthOperationFailed", "PublishingHandshakeAcked", "PublishingHandshakeAckedWithBothSdp",
    "PublishingHandshakeAckedWithCompressedSdp", "PublishingHandshakeCompleted", "SubscriptionHandshakeInitiated",
    "SubscriptionHandshakeInitiatedWithBothSdp", "SubscriptionHandshakeInitiatedWithCompressedSdp",
    "VoiceChatSubscriptionInitialBatchEmpty", "SubscriptionHandshakeCompleted", "SsrcUserIdMappingUpdate",
    "SubscriptionReset", "VoiceSetupFailed", "ClientRetryJoin", "ClientRetryJoinWithConfig", "VoiceMigration",
    "VoiceChatplayerMuteStatusChangedEvent", "VoiceChatPlayerMuteStateChangedServerToClient",
    "VoiceChatSampleTaggedEventServerToClient",
];

fn s(args: &[Json], i: usize) -> Result<String, String> {
    args.get(i).and_then(Json::as_str).map(str::to_owned).ok_or_else(|| format!("argument {} is not a string", i + 1))
}

fn int(v: &Json) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(n) = v.as_f64().filter(|n| n.is_finite() && n.fract() == 0.0) {
        return Some(n as i64);
    }
    if let Some(e) = v.get("$enum") {
        return e.get("value").and_then(int);
    }
    if let Some(n) = v.get("$number") {
        return int(n);
    }
    v.as_str().and_then(|t| t.parse().ok())
}

fn i(args: &[Json], k: usize) -> Result<i64, String> {
    args.get(k).and_then(int).ok_or_else(|| format!("argument {} is not an integer", k + 1))
}

fn b(args: &[Json], k: usize) -> Result<bool, String> {
    args.get(k).and_then(Json::as_bool).ok_or_else(|| format!("argument {} is not a bool", k + 1))
}

/// An `Array` argument: a plain JSON array or Rove's `{"$remote_array": [...]}`.
fn arr(args: &[Json], k: usize) -> Result<Vec<Json>, String> {
    let v = args.get(k).ok_or_else(|| format!("argument {} is missing", k + 1))?;
    let a = v.get("$remote_array").unwrap_or(v);
    a.as_array().cloned().ok_or_else(|| format!("argument {} is not an array", k + 1))
}

fn text(v: &Json) -> String {
    match v {
        Json::String(t) => t.clone(),
        other => int(other).map(|n| n.to_string()).unwrap_or_else(|| other.to_string()),
    }
}

/// Decode one VoiceChatService server-to-client event.
pub fn decode(name: &str, args: &[Json]) -> Result<ServerEvent, String> {
    Ok(match name {
        "JoinedVoice" | "ReJoinedVoice" | "JoinedVoiceV2" | "ReJoinedVoiceV2" => ServerEvent::Joined {
            rejoin: name.starts_with("Re"),
            channel_name: s(args, 0)?,
            participant_id: i(args, 1)?,
            session_id: s(args, 2)?,
            channel_id: s(args, 3)?,
            sfu_data_center_id: if name.ends_with("V2") { args.get(6).and_then(int) } else { None },
        },
        "UserTurnAuth" | "UserTurnAuthV2" => ServerEvent::TurnAuth {
            session_id: s(args, 0)?,
            user_name: s(args, 1)?,
            password: s(args, 2)?,
            ttl: i(args, 3)?,
            uris: arr(args, 4)?.iter().map(text).collect(),
            data_center_id: if name == "UserTurnAuthV2" { args.get(5).and_then(int) } else { None },
            data_center_pop: if name == "UserTurnAuthV2" { args.get(6).and_then(Json::as_str).map(str::to_owned) } else { None },
        },
        "FetchUserTurnAuthOperationFailed" => ServerEvent::TurnAuthFailed { session_id: s(args, 0)? },
        "PublishingHandshakeAcked" => ServerEvent::PublishAnswer { sdp: s(args, 0)?, session_id: s(args, 1)? },
        "PublishingHandshakeAckedWithBothSdp" => ServerEvent::PublishAnswer { sdp: s(args, 0)?, session_id: s(args, 2)? },
        "PublishingHandshakeCompleted" => ServerEvent::PublishCompleted { session_id: s(args, 0)? },
        "SubscriptionHandshakeInitiated" => ServerEvent::SubscribeOffer {
            sdp: s(args, 0)?,
            states: s(args, 1)?,
            is_new_connection: b(args, 2)?,
            session_id: s(args, 3)?,
            event_tag: i(args, 4)?,
        },
        "SubscriptionHandshakeInitiatedWithBothSdp" => ServerEvent::SubscribeOffer {
            sdp: s(args, 0)?,
            states: s(args, 2)?,
            is_new_connection: b(args, 3)?,
            session_id: s(args, 4)?,
            event_tag: i(args, 5)?,
        },
        "VoiceChatSubscriptionInitialBatchEmpty" => ServerEvent::SubscribeEmpty { session_id: s(args, 0)? },
        "SubscriptionHandshakeCompleted" => ServerEvent::SubscribeCompleted { session_id: s(args, 0)?, event_tag: i(args, 1)? },
        "SsrcUserIdMappingUpdate" => ServerEvent::SsrcMapping {
            ssrcs: arr(args, 0)?.iter().filter_map(int).collect(),
            user_ids: arr(args, 1)?.iter().filter_map(int).collect(),
            feed_ids: arr(args, 2)?.iter().map(text).collect(),
            session_id: s(args, 3)?,
            event_tag: i(args, 4)?,
        },
        "SubscriptionReset" => ServerEvent::SubscriptionReset { session_id: s(args, 0)? },
        "VoiceSetupFailed" => ServerEvent::SetupFailed {
            path: args.first().and_then(ControlPath::from_json),
            failure: s(args, 1)?,
            session_id: s(args, 2)?,
        },
        "ClientRetryJoin" => ServerEvent::RetryJoin { config: None },
        "ClientRetryJoinWithConfig" => ServerEvent::RetryJoin { config: Some(i(args, 0)?) },
        "VoiceMigration" => ServerEvent::Migration { reason: i(args, 0)? },
        "VoiceChatplayerMuteStatusChangedEvent" => ServerEvent::MuteStatus { user_id: i(args, 0)?, muted: b(args, 1)?, session_id: s(args, 2)? },
        other if SERVER_EVENTS.contains(&other) => ServerEvent::Other(other.to_owned()),
        other => return Err(format!("not a VoiceChatService server event: {other}")),
    })
}

/// An outgoing (client-to-server) event: name and its arguments in the wire order.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub event: &'static str,
    pub args: Vec<Json>,
}

pub fn capability(config: Option<i64>) -> Outgoing {
    match config {
        Some(flags) => Outgoing { event: "VoiceChatClientVoiceCapabilityWithConfig", args: vec![json!(flags)] },
        None => Outgoing { event: "VoiceChatClientVoiceCapability", args: vec![] },
    }
}

pub fn publish_offer(sdp: &str, mute: MuteState, session_id: &str) -> Outgoing {
    Outgoing { event: "PublishingHandshakeInitiated", args: vec![json!(sdp), mute.to_json(), json!(session_id)] }
}

pub fn subscribe_answer(event_tag: i64, sdp: &str, users_to_mute: &str, session_id: &str) -> Outgoing {
    Outgoing { event: "SubscriptionHandshakeAcked", args: vec![json!(event_tag), json!(sdp), json!(users_to_mute), json!(session_id)] }
}

pub fn feed_started(event_tag: i64, session_id: &str) -> Outgoing {
    Outgoing { event: "SubscriptionFeedStarted", args: vec![json!(event_tag), json!(session_id)] }
}

pub fn stream_switch_ack(event_tag: i64, session_id: &str) -> Outgoing {
    Outgoing { event: "ClientStreamSwitchAck", args: vec![json!(event_tag), json!(session_id)] }
}

pub fn relay_candidates(path: ControlPath, serialized: &str, is_last: bool, session_id: &str, client_ip: &str, client_port: u16) -> Outgoing {
    Outgoing {
        event: "RelayCandidatesGathered",
        args: vec![path.to_json(), json!(serialized), json!(is_last), json!(session_id), json!(client_ip), json!(client_port as i64)],
    }
}

/// An ICE candidate as the control plane carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct IceCandidate {
    /// The SDP attribute value without the "a=" prefix ("candidate:...").
    pub candidate: String,
    pub sdp_mid: String,
    pub sdp_mline_index: i64,
}

/// `serializedIceCandidates`: a JSON array of `{candidate, sdpMid, sdpMLineIndex}`, the
/// shape libwebrtc's IceCandidateInterface serialises to.
pub fn serialize_candidates(cands: &[IceCandidate]) -> String {
    let rows: Vec<Json> = cands
        .iter()
        .map(|c| json!({"candidate": c.candidate, "sdpMid": c.sdp_mid, "sdpMLineIndex": c.sdp_mline_index}))
        .collect();
    serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into())
}

pub fn parse_candidates(serialized: &str) -> Result<Vec<IceCandidate>, String> {
    let v: Json = serde_json::from_str(serialized).map_err(|e| e.to_string())?;
    let rows = v.as_array().ok_or("serialized candidates are not an array")?;
    rows.iter()
        .map(|r| {
            Ok(IceCandidate {
                candidate: r.get("candidate").and_then(Json::as_str).ok_or("candidate missing")?.to_owned(),
                sdp_mid: r.get("sdpMid").map(text).unwrap_or_default(),
                sdp_mline_index: r.get("sdpMLineIndex").and_then(int).unwrap_or(0),
            })
        })
        .collect()
}

/// Fields of one `a=candidate:` line.
#[derive(Clone, Debug, PartialEq)]
pub struct CandidateLine {
    pub foundation: String,
    pub component: u32,
    pub protocol: String,
    pub priority: u32,
    pub address: String,
    pub port: u16,
    pub typ: String,
}

pub fn parse_candidate_line(line: &str) -> Option<CandidateLine> {
    let line = line.trim().trim_start_matches("a=").trim_start_matches("candidate:");
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() < 8 || f[6] != "typ" {
        return None;
    }
    Some(CandidateLine {
        foundation: f[0].into(),
        component: f[1].parse().ok()?,
        protocol: f[2].to_ascii_lowercase(),
        priority: f[3].parse().ok()?,
        address: f[4].into(),
        port: f[5].parse().ok()?,
        typ: f[7].into(),
    })
}

/// What an SDP says about itself, for the shape comparison and for the prototype.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SdpSummary {
    pub ice_lite: bool,
    pub ufrag: Option<String>,
    pub pwd_len: Option<usize>,
    pub fingerprint_alg: Option<String>,
    pub setup: Option<String>,
    /// (kind, direction, mid, payload types) per m-line.
    pub media: Vec<(String, String, String, Vec<String>)>,
    pub ssrcs: Vec<u32>,
    pub candidates: Vec<CandidateLine>,
    pub extmaps: Vec<String>,
}

pub fn summarize_sdp(sdp: &str) -> SdpSummary {
    let mut out = SdpSummary::default();
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        if line == "a=ice-lite" {
            out.ice_lite = true;
        } else if let Some(v) = line.strip_prefix("a=ice-ufrag:") {
            out.ufrag.get_or_insert_with(|| v.to_owned());
        } else if let Some(v) = line.strip_prefix("a=ice-pwd:") {
            out.pwd_len.get_or_insert(v.len());
        } else if let Some(v) = line.strip_prefix("a=fingerprint:") {
            out.fingerprint_alg.get_or_insert_with(|| v.split(' ').next().unwrap_or_default().to_owned());
        } else if let Some(v) = line.strip_prefix("a=setup:") {
            out.setup.get_or_insert_with(|| v.to_owned());
        } else if let Some(v) = line.strip_prefix("m=") {
            let f: Vec<&str> = v.split(' ').collect();
            out.media.push((f.first().copied().unwrap_or_default().into(), String::new(), String::new(), f.iter().skip(3).map(|s| s.to_string()).collect()));
        } else if let Some(m) = out.media.last_mut() {
            if let Some(v) = line.strip_prefix("a=mid:") {
                m.2 = v.into();
            } else if matches!(line, "a=sendonly" | "a=recvonly" | "a=sendrecv" | "a=inactive") {
                m.1 = line[2..].into();
            }
        }
        if let Some(v) = line.strip_prefix("a=ssrc:") {
            if let Some(n) = v.split(' ').next().and_then(|n| n.parse::<u32>().ok()) {
                if !out.ssrcs.contains(&n) {
                    out.ssrcs.push(n);
                }
            }
        }
        if let Some(v) = line.strip_prefix("a=extmap:") {
            out.extmaps.push(v.to_owned());
        }
        if line.starts_with("a=candidate:") {
            if let Some(c) = parse_candidate_line(line) {
                out.candidates.push(c);
            }
        }
    }
    out
}

/// A TURN URI from `UserTurnAuth` ("turn:host:port?transport=udp").
#[derive(Clone, Debug, PartialEq)]
pub struct TurnUri {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub transport: String,
}

pub fn parse_turn_uri(uri: &str) -> Option<TurnUri> {
    let (secure, rest) = if let Some(r) = uri.strip_prefix("turns:") {
        (true, r)
    } else {
        (false, uri.strip_prefix("turn:")?)
    };
    let (hostport, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
        let (h, p) = h.split_once(']')?;
        (h.to_owned(), p.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(3478))
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        (h.to_owned(), p.parse().ok()?)
    } else {
        (hostport.to_owned(), if secure { 5349 } else { 3478 })
    };
    let transport = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("transport="))
        .unwrap_or("udp")
        .to_ascii_lowercase();
    Some(TurnUri { secure, host, port, transport })
}

/// Redact values a capture or a log must not keep: TURN credentials, ICE passwords,
/// DTLS fingerprints stay (they are public per session), session ids are shortened.
pub fn redact_sdp(sdp: &str) -> String {
    sdp.lines()
        .map(|raw| {
            let line = raw.trim_end_matches('\r');
            if let Some(v) = line.strip_prefix("a=ice-pwd:") {
                format!("a=ice-pwd:<{} chars>", v.len())
            } else if let Some(v) = line.strip_prefix("a=ice-ufrag:") {
                format!("a=ice-ufrag:<{} chars>", v.len())
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// Which user each offered stream carries: the SFU's subscribe offer names an SSRC per
/// audio mid, and its states JSON (`[{"userId":..,"feed":{"tracks":[{"mid":"1",..}]}}]`)
/// names the user per mid. Pooled mids with no feed map to nobody.
pub fn ssrc_users(sdp: &str, states: &str) -> Vec<(u32, i64)> {
    let mut mid_ssrc: Vec<(String, u32)> = Vec::new();
    let mut mid = String::new();
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("m=") {
            mid.clear();
        } else if let Some(v) = line.strip_prefix("a=mid:") {
            mid = v.to_owned();
        } else if let Some(v) = line.strip_prefix("a=ssrc:") {
            if let Some(n) = v.split(' ').next().and_then(|n| n.parse().ok()) {
                if !mid_ssrc.iter().any(|(m, _)| *m == mid) {
                    mid_ssrc.push((mid.clone(), n));
                }
            }
        }
    }
    let Ok(Json::Array(rows)) = serde_json::from_str::<Json>(states) else { return Vec::new() };
    let mut out = Vec::new();
    for row in rows {
        let Some(user) = row.get("userId").and_then(Json::as_i64) else { continue };
        let tracks = row.pointer("/feed/tracks").and_then(Json::as_array).cloned().unwrap_or_default();
        for t in tracks {
            if let Some(m) = t.get("mid").and_then(Json::as_str) {
                if let Some((_, ssrc)) = mid_ssrc.iter().find(|(mm, _)| mm == m) {
                    out.push((*ssrc, user));
                }
            }
        }
    }
    out
}

/// The values a libwebrtc-shaped SDP needs from the stack that really runs the session.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalParams {
    pub session_id: u64,
    pub version: u64,
    pub ufrag: String,
    pub pwd: String,
    /// "AA:BB:..." (sha-256).
    pub fingerprint: String,
}

/// Pull ufrag, pwd and the sha-256 fingerprint out of an SDP.
pub fn local_params(sdp: &str, session_id: u64, version: u64) -> Option<LocalParams> {
    let mut ufrag = None;
    let mut pwd = None;
    let mut fp = None;
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(v) = line.strip_prefix("a=ice-ufrag:") {
            ufrag.get_or_insert_with(|| v.to_owned());
        } else if let Some(v) = line.strip_prefix("a=ice-pwd:") {
            pwd.get_or_insert_with(|| v.to_owned());
        } else if let Some(v) = line.strip_prefix("a=fingerprint:sha-256 ") {
            fp.get_or_insert_with(|| v.to_owned());
        }
    }
    Some(LocalParams { session_id, version, ufrag: ufrag?, pwd: pwd?, fingerprint: fp? })
}

/// The publisher offer exactly as the real 0.751 client's libwebrtc writes it (captured
/// 28 Dec 2026, lastVoiceChatConnectivity().sdpPublishOffer): one sendonly audio m-line
/// with libwebrtc's default audio codec list, extmaps 1-4, `msid:- chat_audio`, no
/// candidates (it does not trickle them either).
pub fn libwebrtc_publish_offer(p: &LocalParams, ssrc: u32, cname: &str) -> String {
    let l = [
        "v=0".to_owned(),
        format!("o=- {} {} IN IP4 127.0.0.1", p.session_id, p.version),
        "s=-".into(),
        "t=0 0".into(),
        "a=group:BUNDLE 0".into(),
        "a=extmap-allow-mixed".into(),
        "a=msid-semantic: WMS".into(),
        "m=audio 9 UDP/TLS/RTP/SAVPF 111 63 9 0 8 13 110 126".into(),
        "c=IN IP4 0.0.0.0".into(),
        "a=rtcp:9 IN IP4 0.0.0.0".into(),
        format!("a=ice-ufrag:{}", p.ufrag),
        format!("a=ice-pwd:{}", p.pwd),
        "a=ice-options:trickle".into(),
        format!("a=fingerprint:sha-256 {}", p.fingerprint),
        "a=setup:actpass".into(),
        "a=mid:0".into(),
        "a=extmap:1 urn:ietf:params:rtp-hdrext:ssrc-audio-level".into(),
        "a=extmap:2 http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time".into(),
        "a=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01".into(),
        "a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid".into(),
        "a=sendonly".into(),
        "a=msid:- chat_audio".into(),
        "a=rtcp-mux".into(),
        "a=rtcp-rsize".into(),
        "a=rtpmap:111 opus/48000/2".into(),
        "a=rtcp-fb:111 transport-cc".into(),
        "a=fmtp:111 maxaveragebitrate=26000;usedtx=1;useinbandfec=1;minptime=10".into(),
        "a=rtpmap:63 red/48000/2".into(),
        "a=fmtp:63 111/111".into(),
        "a=rtpmap:9 G722/8000".into(),
        "a=rtpmap:0 PCMU/8000".into(),
        "a=rtpmap:8 PCMA/8000".into(),
        "a=rtpmap:13 CN/8000".into(),
        "a=rtpmap:110 telephone-event/48000".into(),
        "a=rtpmap:126 telephone-event/8000".into(),
        format!("a=ssrc:{ssrc} cname:{cname}"),
        format!("a=ssrc:{ssrc} msid:- chat_audio"),
    ];
    let mut s = l.join("\r\n");
    s.push_str("\r\n");
    s
}

/// The relay candidate a libwebrtc answer carries in its first m-line.
#[derive(Clone, Debug, PartialEq)]
pub struct RelayCandidate {
    pub foundation: String,
    pub priority: u32,
    pub ip: String,
    pub port: u16,
    pub related_ip: String,
    pub related_port: u16,
}

/// Per-mid memory a libwebrtc subscriber keeps across renegotiations: a pooled m-line
/// first negotiated while inactive never gets `rtcp-fb transport-cc` in later answers
/// (captured c9: the answer drops it on exactly such lines).
#[derive(Clone, Debug, Default)]
pub struct AnswerMemory {
    no_twcc: std::collections::BTreeSet<String>,
    seen: std::collections::BTreeSet<String>,
}

/// The subscriber answer as the real client's libwebrtc writes it for the SFU's offer
/// (captured 28 Dec 2026, sdpSubscribeAnswer): every offered m-line answered in order,
/// setup:active, the relay candidate (and its address in m=/c=) only in the first
/// (bundled) m-line, recvonly audio with extmaps 1 and 4 (inactive, without extmaps or
/// feedback, where the offer line is inactive), the first audio line with the publisher's
/// Opus fmtp and the others with `minptime=10;useinbandfec=1`.
pub fn libwebrtc_subscribe_answer(offer: &str, p: &LocalParams, cand: Option<&RelayCandidate>, mem: &mut AnswerMemory) -> String {
    // (kind, mid, inactive, offered transport-cc) per offered m-line.
    let mut media: Vec<(String, String, bool, bool)> = Vec::new();
    for raw in offer.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(v) = line.strip_prefix("m=") {
            media.push((v.split(' ').next().unwrap_or_default().to_owned(), String::new(), false, false));
        } else if let Some(m) = media.last_mut() {
            if let Some(v) = line.strip_prefix("a=mid:") {
                m.1 = v.to_owned();
            } else if line == "a=inactive" {
                m.2 = true;
            } else if line == "a=rtcp-fb:111 transport-cc" {
                m.3 = true;
            }
        }
    }
    for (kind, mid, inactive, _) in &media {
        if kind == "audio" && mem.seen.insert(mid.clone()) && *inactive {
            mem.no_twcc.insert(mid.clone());
        }
    }
    let mids: Vec<&str> = media.iter().map(|m| m.1.as_str()).collect();
    let mut l: Vec<String> = vec![
        "v=0".into(),
        format!("o=- {} {} IN IP4 127.0.0.1", p.session_id, p.version),
        "s=-".into(),
        "t=0 0".into(),
        format!("a=group:BUNDLE {}", mids.join(" ")),
        "a=extmap-allow-mixed".into(),
        "a=msid-semantic: WMS".into(),
    ];
    let mut first_audio = true;
    for (i, (kind, mid, inactive, twcc)) in media.iter().enumerate() {
        let (port, ip) = match (i, cand) {
            (0, Some(c)) => (c.port.to_string(), c.ip.clone()),
            _ => ("9".to_owned(), "0.0.0.0".to_owned()),
        };
        let proto = if kind == "application" { "UDP/DTLS/SCTP webrtc-datachannel" } else { "UDP/TLS/RTP/SAVPF 111" };
        l.push(format!("m={kind} {port} {proto}"));
        l.push(format!("c=IN IP4 {ip}"));
        if kind != "application" {
            l.push(if i == 0 { format!("a=rtcp:{port} IN IP4 {ip}") } else { "a=rtcp:9 IN IP4 0.0.0.0".into() });
        }
        if let (0, Some(c)) = (i, cand) {
            l.push(format!(
                "a=candidate:{} 1 udp {} {} {} typ relay raddr {} rport {} generation 0 network-id 1 network-cost 50",
                c.foundation, c.priority, c.ip, c.port, c.related_ip, c.related_port
            ));
        }
        l.push(format!("a=ice-ufrag:{}", p.ufrag));
        l.push(format!("a=ice-pwd:{}", p.pwd));
        l.push("a=ice-options:trickle".into());
        l.push(format!("a=fingerprint:sha-256 {}", p.fingerprint));
        l.push("a=setup:active".into());
        l.push(format!("a=mid:{mid}"));
        if kind == "application" {
            l.push("a=sctp-port:5000".into());
            l.push("a=max-message-size:900".into());
        } else {
            if !inactive {
                l.push("a=extmap:1 urn:ietf:params:rtp-hdrext:ssrc-audio-level".into());
                l.push("a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid".into());
            }
            l.push(if *inactive { "a=inactive".into() } else { "a=recvonly".into() });
            l.push("a=rtcp-mux".into());
            l.push("a=rtpmap:111 opus/48000/2".into());
            if *twcc && !inactive && !mem.no_twcc.contains(mid) {
                l.push("a=rtcp-fb:111 transport-cc".into());
            }
            l.push(if first_audio {
                "a=fmtp:111 maxaveragebitrate=26000;usedtx=1;useinbandfec=1;minptime=10".into()
            } else {
                "a=fmtp:111 minptime=10;useinbandfec=1".into()
            });
            first_audio = false;
        }
    }
    let mut s = l.join("\r\n");
    s.push_str("\r\n");
    s
}

/// libwebrtc's per-session numbers: a positive 63-bit o= session id, and a 16-character
/// RTCP CNAME from the base64 alphabet.
pub fn libwebrtc_session_id(random: u64) -> u64 {
    (random & 0x7fff_ffff_ffff_ffff).max(1_000_000_000_000_000_000)
}

pub fn libwebrtc_cname(random: &[u8; 16]) -> String {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    random.iter().map(|b| B64[(*b as usize) % 64] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_joined_and_turn_auth() {
        let ev = decode("JoinedVoiceV2", &[json!("default"), json!(42), json!("sid"), json!("chan"), json!("img"), json!("tag"), json!(7)]).unwrap();
        assert_eq!(
            ev,
            ServerEvent::Joined { rejoin: false, channel_name: "default".into(), participant_id: 42, session_id: "sid".into(), channel_id: "chan".into(), sfu_data_center_id: Some(7) }
        );
        let ev = decode(
            "UserTurnAuthV2",
            &[json!("sid"), json!("u"), json!("p"), json!(3600), json!({"$remote_array": ["turn:1.2.3.4:3478?transport=udp"]}), json!(9), json!("sjc")],
        )
        .unwrap();
        let ServerEvent::TurnAuth { uris, ttl, data_center_pop, .. } = ev else { panic!() };
        assert_eq!(uris, vec!["turn:1.2.3.4:3478?transport=udp".to_owned()]);
        assert_eq!(ttl, 3600);
        assert_eq!(data_center_pop.as_deref(), Some("sjc"));
        assert!(decode("UserTurnAuth", &[json!("sid")]).is_err());
        assert!(decode("NotAnEvent", &[]).is_err());
    }

    #[test]
    fn decodes_subscription_and_mapping() {
        let ev = decode("SubscriptionHandshakeInitiated", &[json!("v=0"), json!("{}"), json!(true), json!("sid"), json!(5.0)]).unwrap();
        assert_eq!(ev, ServerEvent::SubscribeOffer { sdp: "v=0".into(), states: "{}".into(), is_new_connection: true, session_id: "sid".into(), event_tag: 5 });
        let ev = decode("SsrcUserIdMappingUpdate", &[json!([11, 12]), json!({"$remote_array": [100, 200]}), json!(["a", "b"]), json!("sid"), json!(3)]).unwrap();
        let ServerEvent::SsrcMapping { ssrcs, user_ids, feed_ids, event_tag, .. } = ev else { panic!() };
        assert_eq!((ssrcs, user_ids, feed_ids, event_tag), (vec![11, 12], vec![100, 200], vec!["a".into(), "b".into()], 3));
        let ev = decode("VoiceSetupFailed", &[json!({"$enum": {"type": "VoiceControlPath", "name": "Subscribe", "value": 1}}), json!("{}"), json!("sid")]).unwrap();
        assert_eq!(ev, ServerEvent::SetupFailed { path: Some(ControlPath::Subscribe), failure: "{}".into(), session_id: "sid".into() });
    }

    #[test]
    fn outgoing_events_have_the_dump_argument_order() {
        let o = publish_offer("v=0", MuteState::Muted, "sid");
        assert_eq!(o.event, "PublishingHandshakeInitiated");
        assert_eq!(o.args[1]["$enum"]["value"], 1);
        let o = relay_candidates(ControlPath::Subscribe, "[]", true, "sid", "1.2.3.4", 5000);
        assert_eq!(o.args.len(), 6);
        assert_eq!(o.args[0]["$enum"]["name"], "Subscribe");
        assert_eq!(o.args[5], 5000);
        assert_eq!(capability(None).args.len(), 0);
        assert_eq!(capability(Some(3)).event, "VoiceChatClientVoiceCapabilityWithConfig");
        assert_eq!(subscribe_answer(4, "v=0", "", "sid").args[0], 4);
    }

    #[test]
    fn candidates_round_trip_and_parse() {
        let c = IceCandidate { candidate: "candidate:1 1 udp 41885439 1.2.3.4 5000 typ relay raddr 0.0.0.0 rport 0 generation 0".into(), sdp_mid: "0".into(), sdp_mline_index: 0 };
        let text = serialize_candidates(&[c.clone()]);
        assert_eq!(parse_candidates(&text).unwrap(), vec![c.clone()]);
        let line = parse_candidate_line(&c.candidate).unwrap();
        assert_eq!((line.address.as_str(), line.port, line.typ.as_str(), line.priority), ("1.2.3.4", 5000, "relay", 41885439));
        assert!(parse_candidate_line("candidate:x").is_none());
    }

    #[test]
    fn sdp_summary_and_redaction() {
        let sdp = "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=VideoRoom\r\nt=0 0\r\na=ice-lite\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:a\r\na=recvonly\r\na=ice-ufrag:abcd\r\na=ice-pwd:0123456789abcdef01234567\r\na=fingerprint:sha-256 AA:BB\r\na=setup:actpass\r\na=ssrc:1234 cname:janus\r\na=candidate:1 1 udp 2015363327 10.0.0.1 20000 typ host\r\n";
        let s = summarize_sdp(sdp);
        assert!(s.ice_lite);
        assert_eq!(s.ufrag.as_deref(), Some("abcd"));
        assert_eq!(s.pwd_len, Some(24));
        assert_eq!(s.media, vec![("audio".into(), "recvonly".into(), "a".into(), vec!["111".into()])]);
        assert_eq!(s.ssrcs, vec![1234]);
        assert_eq!(s.candidates[0].typ, "host");
        let r = redact_sdp(sdp);
        assert!(r.contains("a=ice-pwd:<24 chars>") && !r.contains("0123456789abcdef"));
    }

    #[test]
    fn turn_uris() {
        assert_eq!(parse_turn_uri("turn:1.2.3.4:3478?transport=udp"), Some(TurnUri { secure: false, host: "1.2.3.4".into(), port: 3478, transport: "udp".into() }));
        assert_eq!(parse_turn_uri("turns:[2001:db8::1]:443?transport=tcp").unwrap().host, "2001:db8::1");
        assert_eq!(parse_turn_uri("turn:example.com").unwrap().port, 3478);
        assert!(parse_turn_uri("stun:1.2.3.4").is_none());
    }

    #[test]
    fn publish_offer_matches_the_captured_libwebrtc_shape() {
        let p = LocalParams { session_id: 7301477833923710194, version: 2, ufrag: "abcd".into(), pwd: "x".repeat(24), fingerprint: "AA:BB".into() };
        let o = libwebrtc_publish_offer(&p, 2120692519, "5A1KQctZXOP6Kk23");
        let lines: Vec<&str> = o.split("\r\n").collect();
        assert_eq!(lines[1], "o=- 7301477833923710194 2 IN IP4 127.0.0.1");
        assert_eq!(lines[7], "m=audio 9 UDP/TLS/RTP/SAVPF 111 63 9 0 8 13 110 126");
        assert!(o.ends_with("a=ssrc:2120692519 cname:5A1KQctZXOP6Kk23\r\na=ssrc:2120692519 msid:- chat_audio\r\n"));
        assert!(!o.contains("a=candidate"));
        let s = summarize_sdp(&o);
        assert_eq!(s.media[0].1, "sendonly");
        assert_eq!(s.extmaps.len(), 4);
        assert_eq!(local_params(&o, 1, 2).unwrap().fingerprint, "AA:BB");
    }

    #[test]
    fn subscribe_answer_answers_every_offered_line_with_the_candidate_first() {
        let offer = "v=0\r\ns=VideoRoom \r\na=ice-lite\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:1\r\na=sendonly\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:2\r\na=sendonly\r\n";
        let p = LocalParams { session_id: 4207515222057833308, version: 2, ufrag: "abcd".into(), pwd: "y".repeat(24), fingerprint: "CC".into() };
        let c = RelayCandidate { foundation: "1634369184".into(), priority: 58597375, ip: "128.116.1.2".into(), port: 38580, related_ip: "149.28.1.1".into(), related_port: 40000 };
        let mut mem = AnswerMemory::default();
        let a = libwebrtc_subscribe_answer(offer, &p, Some(&c), &mut mem);
        assert!(a.contains("a=group:BUNDLE 0 1 2\r\n"));
        assert!(a.contains("m=application 38580 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 128.116.1.2\r\na=candidate:1634369184 1 udp 58597375 128.116.1.2 38580 typ relay raddr 149.28.1.1 rport 40000 generation 0 network-id 1 network-cost 50\r\n"));
        assert_eq!(a.matches("a=candidate").count(), 1);
        assert_eq!(a.matches("a=recvonly").count(), 2);
        assert_eq!(a.matches("a=setup:active").count(), 3);
        assert!(a.contains("a=mid:1\r\na=extmap:1 urn:ietf:params:rtp-hdrext:ssrc-audio-level\r\na=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=recvonly"));
        assert_eq!(a.matches("maxaveragebitrate=26000").count(), 1);
        // A pooled line first offered inactive is answered inactive, and keeps no
        // transport-cc after it is filled.
        let pooled = "m=application 9 x\r\na=mid:0\r\nm=audio 9 x\r\na=mid:3\r\na=inactive\r\n";
        let mut mem = AnswerMemory::default();
        let a1 = libwebrtc_subscribe_answer(pooled, &p, None, &mut mem);
        assert!(a1.contains("a=mid:3\r\na=inactive\r\na=rtcp-mux"));
        let filled = "m=application 9 x\r\na=mid:0\r\nm=audio 9 x\r\na=mid:3\r\na=sendonly\r\na=rtcp-fb:111 transport-cc\r\n";
        let a2 = libwebrtc_subscribe_answer(filled, &p, None, &mut mem);
        assert!(a2.contains("a=recvonly") && !a2.contains("transport-cc"));
        let a3 = libwebrtc_subscribe_answer(filled, &p, None, &mut AnswerMemory::default());
        assert!(a3.contains("a=rtcp-fb:111 transport-cc"));
    }

    #[test]
    fn libwebrtc_ids() {
        assert_eq!(libwebrtc_cname(&[0; 16]), "AAAAAAAAAAAAAAAA");
        assert!(libwebrtc_session_id(5) >= 1_000_000_000_000_000_000);
        assert!(libwebrtc_session_id(u64::MAX) <= i64::MAX as u64);
    }

    #[test]
    fn ssrc_users_maps_mids_through_the_states() {
        let sdp = "m=application 9 x\r\na=mid:0\r\nm=audio 9 x\r\na=mid:1\r\na=ssrc:4220037801 cname:roblox\r\nm=audio 9 x\r\na=mid:2\r\na=ssrc:470524770 cname:roblox\r\n";
        let states = r#"[{"userId":77,"feed":{"feedId":5,"isMuted":true,"tracks":[{"mid":"2","mediaType":"audio"}]}},{"userId":88,"feed":null}]"#;
        assert_eq!(ssrc_users(sdp, states), vec![(470524770, 77)]);
        assert!(ssrc_users(sdp, "not json").is_empty());
    }
}
