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
    /// `VoiceChatPlayerMuteStateChangedServerToClient(muteState)`. NOTE (s2 capture, 28 Dec):
    /// the listener got it 0.15 s after *another* player's ClientToServer mute changes, so
    /// it is not an order about the local player's own microphone.
    MuteStateServer { muted: bool },
    /// `VoiceChatSampleTaggedEventServerToClient(tag, value)`.
    SampleTagged { tag: i64, value: String },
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
        "PublishingHandshakeAcked" => ServerEvent::PublishAnswer { sdp: sdp_arg(args, 0, true)?, session_id: s(args, 1)? },
        "PublishingHandshakeAckedWithBothSdp" => ServerEvent::PublishAnswer { sdp: s(args, 0)?, session_id: s(args, 2)? },
        "PublishingHandshakeCompleted" => ServerEvent::PublishCompleted { session_id: s(args, 0)? },
        "SubscriptionHandshakeInitiated" => ServerEvent::SubscribeOffer {
            sdp: sdp_arg(args, 0, false)?,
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
        "VoiceChatPlayerMuteStateChangedServerToClient" => ServerEvent::MuteStateServer { muted: i(args, 0)? != 0 },
        "VoiceChatSampleTaggedEventServerToClient" => ServerEvent::SampleTagged {
            tag: i(args, 0)?,
            value: args.get(1).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).unwrap_or_default(),
        },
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

/// `sessionConfigFlags` the real 0.751 client sends in VoiceChatClientVoiceCapabilityWithConfig.
///
/// VoiceChatService's constructor fills the int64 at +0x4A0 (`sub_103A1F2B0`), and
/// `triggerClientVoiceCapabilityEvent` (`sub_1052A8EE4`) always sends it:
/// `0x2 | 0x8 | 0x400` always, `0x80` if FFlag VoiceChatEnableSdpCompressionMaster,
/// `0x100` if VoiceChatEnableCompressRemoteEventPayload_Client, `0x200` if
/// VoiceStreamSwitching, `0x800` if VoiceChatSdpTemplateV2. Read live on 28 Dec
/// (lldb, real Mac client in Mic Up): 3210 = 0xC8A, i.e. SdpCompressionMaster
/// and SdpTemplateV2 on, the other two off. The server answers it with UserTurnAuthV2.
pub const REAL_CLIENT_SESSION_CONFIG_FLAGS: i64 = 0xC8A;

/// The flags from their four FFlag inputs, as `sub_103A1F2B0` computes them.
pub fn session_config_flags(sdp_compression: bool, compress_payload: bool, stream_switching: bool, sdp_template_v2: bool) -> i64 {
    let mut v: i64 = 0x0A | if sdp_compression { 0x80 } else { 0 };
    v |= (stream_switching as i64) << 9 | (compress_payload as i64) << 8;
    v | if sdp_template_v2 { 0xC00 } else { 0x400 }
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

/// `PublishStateChange(muteState, sessionId)`: the publisher's mute state to RCC.
pub fn publish_state_change(mute: MuteState, session_id: &str) -> Outgoing {
    Outgoing { event: "PublishStateChange", args: vec![mute.to_json(), json!(session_id)] }
}

/// `VoiceChatPlayerMuteStateChangedClientToServer(muteState)` (one Enum.MuteState: IDA
/// InitFunc_5245 / sub_100D8D008).
pub fn mute_state_changed(mute: MuteState) -> Outgoing {
    Outgoing { event: "VoiceChatPlayerMuteStateChangedClientToServer", args: vec![mute.to_json()] }
}

/// `ACSCleanup()`: what `sendOnPlayerModeratedEvent` sends once when the local player is
/// moderated out of voice.
pub fn acs_cleanup() -> Outgoing {
    Outgoing { event: "ACSCleanup", args: vec![] }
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
/// `rtc::CreateRandomId64() & INT64_MAX` (webrtc_session_description_factory.cc): any
/// 63-bit value, so about one in nine has fewer than 19 digits.
pub fn libwebrtc_session_id(random: u64) -> u64 {
    random & 0x7fff_ffff_ffff_ffff
}

pub fn libwebrtc_cname(random: &[u8; 16]) -> String {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    random.iter().map(|b| B64[(*b as usize) % 64] as char).collect()
}

/// An SDP argument: plain text, or the template-compressed form the server sends once the
/// capability says `VoiceChatEnableSdpCompressionMaster` + `VoiceChatSdpTemplateV2`
/// (captured 28 Dec 2026: a binary string, `"pro"`, version byte 6, then a protobuf).
fn sdp_arg(args: &[Json], k: usize, publish_answer: bool) -> Result<String, String> {
    let v = args.get(k).ok_or_else(|| format!("argument {} is missing", k + 1))?;
    if let Some(t) = v.as_str() {
        if t.len() > 4 && t.starts_with("pro") {
            return decompress_sdp(t.as_bytes(), publish_answer).ok_or_else(|| format!("argument {} is a compressed SDP this build cannot expand", k + 1));
        }
        return Ok(t.to_owned());
    }
    let bytes = v.get("$bytes_hex").and_then(Json::as_str).and_then(unhex).ok_or_else(|| format!("argument {} is not an SDP", k + 1))?;
    decompress_sdp(&bytes, publish_answer).ok_or_else(|| format!("argument {} is a compressed SDP this build cannot expand", k + 1))
}

fn pb_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut r = 0u64;
    for shift in (0..64).step_by(7) {
        let x = *b.get(*i)?;
        *i += 1;
        r |= u64::from(x & 0x7f) << shift;
        if x < 0x80 {
            return Some(r);
        }
    }
    None
}

/// (field, varint value or bytes) pairs of one protobuf message.
fn pb_fields(b: &[u8]) -> Option<Vec<(u64, Result<u64, Vec<u8>>)>> {
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let key = pb_varint(b, &mut i)?;
        match key & 7 {
            0 => out.push((key >> 3, Ok(pb_varint(b, &mut i)?))),
            2 => {
                let n = pb_varint(b, &mut i)? as usize;
                let v = b.get(i..i.checked_add(n)?)?.to_vec();
                i += n;
                out.push((key >> 3, Err(v)));
            }
            5 => {
                i += 4;
                out.push((key >> 3, Ok(0)));
            }
            1 => {
                i += 8;
                out.push((key >> 3, Ok(0)));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// The SDP-compression wire form (`sub_1052AF4E8` / receive `sub_10526E418`,
/// `sub_105259FE4`): `"pro"`, a mode byte, then the payload. Mode 1 = plain text, 3/4 =
/// one zstd frame, 6 = the v6 template protobuf (`grpc.SdpAnswer` / `grpc.SdpOffer` from the
/// embedded `sdp_compression.proto`), 2 = the v1 template (not implemented here). Anything
/// without the prefix is plain SDP. Decompressed output is capped at 256 KB.
pub fn decompress_sdp(b: &[u8], publish_answer: bool) -> Option<String> {
    let body = b.strip_prefix(b"pro")?;
    let (&mode, body) = body.split_first()?;
    match mode {
        1 => String::from_utf8(body.to_vec()).ok(),
        3 | 4 => {
            let mut out = Vec::new();
            let mut d = zstd::stream::read::Decoder::new(body).ok()?;
            std::io::Read::read_to_end(&mut std::io::Read::take(&mut d, 256 * 1024), &mut out).ok()?;
            String::from_utf8(out).ok()
        }
        6 => expand_v6(body, publish_answer),
        _ => None,
    }
}

/// What the real client sends for its own SDPs with the served flags
/// (`FFlagVoiceChatEnableSdpCompressionMaster4` on, `FIntVoiceChatSdpCompressionMode` 2):
/// mode 2 tries the v1 template and keeps it only if it decodes back to the same SDP,
/// otherwise it falls back to zstd at level 3 (`pro\x03` + frame). A libwebrtc offer or
/// answer carries lines the v1 template cannot rebuild (random cname, extra codecs,
/// per-line fmtp), so Rove sends the zstd form. Not verified on the wire.
pub fn compress_client_sdp(sdp: &str) -> Json {
    match zstd::bulk::compress(sdp.as_bytes(), 3) {
        Ok(z) => {
            let mut b = b"pro\x03".to_vec();
            b.extend_from_slice(&z);
            json!({"$bytes_hex": hex_bytes(&b)})
        }
        Err(_) => {
            let mut b = b"pro\x01".to_vec();
            b.extend_from_slice(sdp.as_bytes());
            json!({"$bytes_hex": hex_bytes(&b)})
        }
    }
}

/// Mode 6, the template the 0.751 client expands (`sub_1052B5AD4` publish answer,
/// `sub_1052B686C` subscribe offer). `SdpAnswer`: 1 session_id, 2 session_ver, 3 ip4_addr,
/// 4 sha256_fp, 5 ice_ufrag, 6 ice_pwd, 7 cand_port, 8 sctp_port, 9 room_id,
/// 10 cand_foundation, 11 AnswerMedia{1 mid, 2 direction, 3 ssrc}, 13 cand_priority.
/// `SdpOffer`: 1 session_id, 2 session_ver, 3 ip4_addr, 4 room_id, 5 sha256_fp,
/// 6 ice_ufrag, 7 ice_pwd, 8 cand_port, 9 sctp_port, 10 cand_foundation,
/// 11 OfferMedia{1 mid, 2 kind, 3 dir, 4 ssrc, 5 cname}, 12 opus_use_dtx, 13 cand_priority.
/// Direction: 0 inactive, 1 recvonly, 2 sendonly, 3 sendrecv.
fn expand_v6(body: &[u8], publish_answer: bool) -> Option<String> {
    let fields = pb_fields(body)?;
    let num = |f: u64| fields.iter().find(|(k, _)| *k == f).and_then(|(_, v)| v.as_ref().ok().copied()).unwrap_or(0);
    let bytes = |f: u64| fields.iter().find(|(k, _)| *k == f).and_then(|(_, v)| v.as_ref().err().cloned()).unwrap_or_default();
    let text = |f: u64| String::from_utf8(bytes(f)).ok();
    let (fp_f, ufrag_f, pwd_f, port_f) = if publish_answer { (4, 5, 6, 7) } else { (5, 6, 7, 8) };
    let ip = text(3)?;
    let fp = bytes(fp_f);
    if fp.is_empty() || fp.len() > 32 {
        return None;
    }
    let fp = fp.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":");
    let (ufrag, pwd) = (text(ufrag_f)?, text(pwd_f)?);
    let (port, foundation, prio) = (num(port_f), num(10), num(13));
    let medias: Vec<Vec<(u64, Result<u64, Vec<u8>>)>> =
        fields.iter().filter(|(k, v)| *k == 11 && v.is_err()).filter_map(|(_, v)| pb_fields(v.as_ref().err()?)).collect();
    let get = |m: &Vec<(u64, Result<u64, Vec<u8>>)>, f: u64| m.iter().find(|(k, _)| *k == f).and_then(|(_, v)| v.as_ref().ok().copied()).unwrap_or(0);
    let cand = format!("a=candidate:{foundation} 1 udp {prio} {ip} {port} typ host\r\na=end-of-candidates\r\n");
    let creds = format!("a=fingerprint:sha-256 {fp}\r\na=ice-ufrag:{ufrag}\r\na=ice-pwd:{pwd}\r\n");
    let mut s = String::new();
    if publish_answer {
        if medias.len() != 1 {
            return None;
        }
        let ssrc = get(&medias[0], 3);
        s.push_str("v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\na=ice-lite\r\n");
        s.push_str("m=audio 9 UDP/TLS/RTP/SAVPF 111\r\nc=IN IP4 0.0.0.0\r\na=mid:0\r\na=recvonly\r\na=rtcp-mux\r\n");
        s.push_str(&format!("a=ssrc:{ssrc} cname:voice-server\r\na=ssrc:{ssrc} msid:- chat_audio\r\n"));
        s.push_str(&format!("a=ice-ufrag:{ufrag}\r\na=ice-pwd:{pwd}\r\na=fingerprint:sha-256 {fp}\r\na=setup:passive\r\n"));
        s.push_str("a=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=1\r\na=extmap:1 urn:ietf:params:rtp-hdrext:ssrc-audio-level\r\n");
        s.push_str(&cand);
        return Some(s);
    }
    if medias.len() > 512 {
        return None;
    }
    let room = match fields.iter().find(|(k, _)| *k == 4) {
        Some((_, Ok(n))) => n.to_string(),
        Some((_, Err(b))) => String::from_utf8_lossy(b).into_owned(),
        None => String::new(),
    };
    let mids: Vec<String> = medias.iter().map(|m| get(m, 1).to_string()).collect();
    s.push_str(&format!(
        "v=0\r\no=- {} {} IN IP4 0.0.0.0\r\ns=VideoRoom {room}\r\nt=0 0\r\na=group:BUNDLE 0{}\r\na=extmap-allow-mixed\r\na=msid-semantic: WMS *\r\na=ice-lite\r\n",
        num(1),
        num(2),
        mids.iter().map(|m| format!(" {m}")).collect::<String>()
    ));
    s.push_str("m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:0\r\na=sctp-port:5000\r\na=max-message-size:900\r\na=setup:passive\r\n");
    s.push_str(&creds);
    s.push_str(&cand);
    for (m, mid) in medias.iter().zip(&mids) {
        let sending = get(m, 3) == 2;
        s.push_str(&format!("m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:{mid}\r\na={}\r\na=setup:passive\r\n", if sending { "sendonly" } else { "inactive" }));
        s.push_str(&creds);
        s.push_str(&cand);
        s.push_str("a=rtcp-mux\r\na=rtpmap:111 opus/48000/2\r\n");
        if sending {
            s.push_str("a=rtcp-fb:111 transport-cc\r\na=extmap:1 urn:ietf:params:rtp-hdrext:ssrc-audio-level\r\na=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=fmtp:111 useinbandfec=1\r\n");
            s.push_str(&format!("a=msid:roblox server{mid}\r\na=ssrc:{} cname:roblox\r\n", get(m, 4)));
        }
    }
    Some(s)
}

/// `SubscribeStateChange(MuteState, userIds, sessionId)`. The real client's userIds
/// is a binary string: each user id as 8 little-endian bytes, concatenated
/// (`sub_1052A8D24`; the engine logs its user count as `len >> 3`). The bytes travel
/// as `{"$bytes_hex": ...}`, which the sender turns into a Lua string as-is.
pub fn subscribe_state_change(mute: MuteState, user_ids: &[i64], session_id: &str) -> Outgoing {
    Outgoing { event: "SubscribeStateChange", args: vec![mute.to_json(), json!({"$bytes_hex": hex_bytes(&pack_user_ids(user_ids))}), json!(session_id)] }
}

pub fn pack_user_ids(user_ids: &[i64]) -> Vec<u8> {
    user_ids.iter().flat_map(|u| u.to_le_bytes()).collect()
}

pub fn hex_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// The culling data channel the real client opens on the subscriber connection
/// (`WebRTCConnection::SetupDataChannelForCulling`, `sub_1052CA584`): in-band (DCEP),
/// unordered, no retransmissions, binary messages.
pub const CULLING_CHANNEL_LABEL: &str = "chat_manager_data_channel";

/// The culling flags as Roblox serves them (clientsettingscdn MacDesktopClient and
/// PCDesktopClient, 28 Dec 2026); compiled 0.751 defaults in brackets.
pub const CULLING_JOB_STEP_MS: u64 = 33; // FIntVoiceChatCullingJobStepIntervalMs [33]
pub const CULLING_MAX_AUDIBLE_STREAMS: usize = 100; // DFIntVoiceChatCullingMaxAudibleStreams [50]
pub const CULLING_TIMED_LATCH_MS: u64 = 5000; // DFIntVoiceChatCullingTimedLatchThresholdMs [1000]
pub const CULLING_AUDIBILITY_SCALAR: f64 = 1.10; // DFIntVoiceChatCullingAudibilityScalarHundredth [100]
pub const CULLING_TRANSACTIONS_PER_MESSAGE: usize = 50; // FIntVoiceChatCullingTransactionsPerMessage [1]
/// The Update state's cut-off: vfunc +0x200 = `sub_104C57E40`, `exp10f(-80 / 20)` with -80
/// as a literal (VoiceChatMimimumAudibility x 1e-6 only feeds a telemetry counter).
pub const CULLING_MIN_AUDIBILITY: f64 = 1e-4;
pub const CULLING_MAX_QUEUE: usize = 5000;

/// `StreamTransactionMessageSender`: per-SSRC transactions `[0x00][u32 ssrc BE][u16 txid
/// BE][u8 1 = audible / 0 = culled]`, one per message, resent on every culling pass
/// until the SFU acks `[0x00] + n x [u32 ssrc BE][u16 txid BE]`. A stream nobody culled
/// yet counts as audible and costs no message.
#[derive(Clone, Debug, Default)]
pub struct CullingSender {
    pending: std::collections::BTreeMap<u32, (u16, bool)>,
    acked: std::collections::BTreeMap<u32, (u16, bool)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueResult {
    Queued = 0,
    AlreadyPending = 1,
    AlreadyAcked = 2,
    QueueFull = 3,
}

impl CullingSender {
    pub fn queue(&mut self, ssrc: u32, audible: bool) -> QueueResult {
        if let Some(p) = self.pending.get_mut(&ssrc) {
            if p.1 != audible {
                p.0 = p.0.wrapping_add(1);
                p.1 = audible;
                return QueueResult::Queued;
            }
            return QueueResult::AlreadyPending;
        }
        if let Some(a) = self.acked.get(&ssrc).copied() {
            if a.1 == audible {
                return QueueResult::AlreadyAcked;
            }
            self.pending.insert(ssrc, (a.0.wrapping_add(1), audible));
            return QueueResult::Queued;
        }
        if self.pending.len() + self.acked.len() >= CULLING_MAX_QUEUE {
            return QueueResult::QueueFull;
        }
        if audible {
            self.acked.insert(ssrc, (1, true));
        } else {
            self.pending.insert(ssrc, (1, false));
        }
        QueueResult::Queued
    }

    /// Every pending transaction, `CULLING_TRANSACTIONS_PER_MESSAGE` to a message
    /// (`[0x00]` + n x 7 bytes; sent again each pass until acked).
    pub fn messages(&self) -> Vec<Vec<u8>> {
        self.messages_of(CULLING_TRANSACTIONS_PER_MESSAGE)
    }

    pub fn messages_of(&self, per: usize) -> Vec<Vec<u8>> {
        let all: Vec<_> = self.pending.iter().collect();
        all.chunks(per.max(1))
            .map(|chunk| {
                let mut m = vec![0u8];
                for (ssrc, (txid, audible)) in chunk {
                    m.extend_from_slice(&ssrc.to_be_bytes());
                    m.extend_from_slice(&txid.to_be_bytes());
                    m.push(*audible as u8);
                }
                m
            })
            .collect()
    }

    /// Apply an ack; returns the (ssrc, audible) states it confirmed.
    pub fn on_ack(&mut self, b: &[u8]) -> Vec<(u32, bool)> {
        let mut out = Vec::new();
        if b.first() != Some(&0) || b.len() == 1 || (b.len() - 1) % 6 != 0 {
            return out;
        }
        for c in b[1..].chunks(6) {
            let ssrc = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
            let txid = u16::from_be_bytes([c[4], c[5]]);
            if let Some((t, a)) = self.pending.get(&ssrc).copied() {
                if t == txid {
                    self.pending.remove(&ssrc);
                    self.acked.insert(ssrc, (t, a));
                    out.push((ssrc, a));
                }
            }
        }
        out
    }

    pub fn forget(&mut self, ssrc: u32) {
        self.pending.remove(&ssrc);
        self.acked.remove(&ssrc);
    }
}

/// One stream as the culling Update/Send states see it.
#[derive(Clone, Debug)]
pub struct CullingStream {
    pub ssrc: u32,
    /// Audibility with the scalar applied, and raw (the real code keeps both).
    pub scaled: f64,  // audibility x CULLING_AUDIBILITY_SCALAR
    pub remote_muted: bool,
    /// When this stream was last enqueued or acked.
    pub last_change: Option<std::time::Instant>,
}

/// `ClientCullingUpdateAudibilityState` + `ClientCullingSendUpdateState`: sort by
/// audibility, the loudest `CULLING_MAX_AUDIBLE_STREAMS` above the minimum stay audible;
/// unculling goes out at once, culling only once the stream's state is older than the
/// 1 s latch; remote-muted streams are skipped. Returns the ssrcs enqueued.
pub fn culling_pass(streams: &mut [CullingStream], sender: &mut CullingSender, now: std::time::Instant) -> Vec<u32> {
    streams.sort_by(|a, b| b.scaled.partial_cmp(&a.scaled).unwrap_or(std::cmp::Ordering::Equal));
    let mut n = 0usize;
    let mut enqueued = Vec::new();
    for s in streams.iter_mut() {
        let want = s.scaled > CULLING_MIN_AUDIBILITY && {
            n += 1;
            n <= CULLING_MAX_AUDIBLE_STREAMS
        };
        if s.ssrc == 0 || s.remote_muted {
            continue;
        }
        let latched = s.last_change.is_some_and(|t| now.duration_since(t) <= std::time::Duration::from_millis(CULLING_TIMED_LATCH_MS));
        if want || !latched {
            if sender.queue(s.ssrc, want) == QueueResult::Queued {
                s.last_change = Some(now);
                enqueued.push(s.ssrc);
            }
        }
    }
    enqueued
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
        assert_eq!(session_config_flags(true, false, false, true), REAL_CLIENT_SESSION_CONFIG_FLAGS);
        assert_eq!(session_config_flags(false, false, false, false), 0x40A);
        assert_eq!(capability(Some(REAL_CLIENT_SESSION_CONFIG_FLAGS)).args, vec![json!(3210)]);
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
        assert_eq!(libwebrtc_session_id(5), 5);
        assert!(libwebrtc_session_id(u64::MAX) <= i64::MAX as u64);
    }

    #[test]
    fn ssrc_users_maps_mids_through_the_states() {
        let sdp = "m=application 9 x\r\na=mid:0\r\nm=audio 9 x\r\na=mid:1\r\na=ssrc:4220037801 cname:roblox\r\nm=audio 9 x\r\na=mid:2\r\na=ssrc:470524770 cname:roblox\r\n";
        let states = r#"[{"userId":77,"feed":{"feedId":5,"isMuted":true,"tracks":[{"mid":"2","mediaType":"audio"}]}},{"userId":88,"feed":null}]"#;
        assert_eq!(ssrc_users(sdp, states), vec![(470524770, 77)]);
        assert!(ssrc_users(sdp, "not json").is_empty());
    }

    #[test]
    fn subscribe_state_change_packs_user_ids_little_endian() {
        let o = subscribe_state_change(MuteState::Muted, &[0x0102030405060708, 12114761595], "sid");
        assert_eq!(o.event, "SubscribeStateChange");
        assert_eq!(o.args[1]["$bytes_hex"], json!(format!("0807060504030201{}", hex_bytes(&12114761595i64.to_le_bytes()))));
        assert_eq!(unhex(o.args[1]["$bytes_hex"].as_str().unwrap()).unwrap().len(), 16);
    }

    #[test]
    fn culling_sender_matches_the_real_transactions() {
        let mut c = CullingSender::default();
        // New audible stream: nothing to send.
        assert_eq!(c.queue(7, true), QueueResult::Queued);
        assert!(c.messages().is_empty());
        // Cull it: txid 2 (acked 1 + 1), 8-byte message, resent until acked.
        assert_eq!(c.queue(7, false), QueueResult::Queued);
        assert_eq!(c.messages(), vec![vec![0, 0, 0, 0, 7, 0, 2, 0]]);
        assert_eq!(c.messages().len(), 1);
        assert_eq!(c.on_ack(&[0, 0, 0, 0, 7, 0, 1]), vec![]);
        assert_eq!(c.on_ack(&[0, 0, 0, 0, 7, 0, 2]), vec![(7, false)]);
        assert!(c.messages().is_empty());
        assert_eq!(c.queue(7, false), QueueResult::AlreadyAcked);
        // New stream culled first: txid 1.
        assert_eq!(c.queue(9, false), QueueResult::Queued);
        assert_eq!(c.messages(), vec![vec![0, 0, 0, 0, 9, 0, 1, 0]]);
        // Several pending transactions share one message ([0] + n x 7).
        assert_eq!(c.queue(11, false), QueueResult::Queued);
        assert_eq!(c.messages(), vec![vec![0, 0, 0, 0, 9, 0, 1, 0, 0, 0, 0, 11, 0, 1, 0]]);
        assert_eq!(c.messages_of(1).len(), 2);
        // Malformed acks are ignored.
        assert!(c.on_ack(&[0]).is_empty() && c.on_ack(&[1, 0, 0, 0, 9, 0, 1]).is_empty());
    }

    #[test]
    fn culling_pass_latches_culls_but_not_unculls() {
        let t0 = std::time::Instant::now();
        let mut c = CullingSender::default();
        let mut s = vec![CullingStream { ssrc: 5, scaled: 0.0, remote_muted: false, last_change: Some(t0) }];
        let l = CULLING_TIMED_LATCH_MS;
        assert!(culling_pass(&mut s, &mut c, t0 + std::time::Duration::from_millis(l / 2)).is_empty());
        assert_eq!(culling_pass(&mut s, &mut c, t0 + std::time::Duration::from_millis(l + 500)), vec![5]);
        s[0].scaled = 0.5;
        assert_eq!(culling_pass(&mut s, &mut c, t0 + std::time::Duration::from_millis(l + 600)), vec![5]);
        assert_eq!(c.messages(), vec![vec![0, 0, 0, 0, 5, 0, 2, 1]]);
        let mut muted = vec![CullingStream { ssrc: 6, scaled: 0.0, remote_muted: true, last_change: None }];
        assert!(culling_pass(&mut muted, &mut c, t0).is_empty());
    }

    #[test]
    fn compressed_sdps_expand_to_the_server_template() {
        // Shapes as captured 28 Dec (values invented).
        fn f(n: u64, v: &[u8]) -> Vec<u8> {
            let mut o = vec![(n << 3 | 2) as u8, v.len() as u8];
            o.extend_from_slice(v);
            o
        }
        fn var(n: u64, mut v: u64) -> Vec<u8> {
            let mut o = vec![(n << 3) as u8];
            loop {
                let b = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    o.push(b);
                    return o;
                }
                o.push(b | 0x80);
            }
        }
        let fp = [0xabu8; 32];
        let mut sub = b"pro\x06".to_vec();
        sub.extend(f(3, b"10.0.0.1"));
        sub.extend(f(5, &fp));
        sub.extend(f(6, b"UFRAGufragUFRAGufragUFRAGufrag12"));
        sub.extend(f(7, b"PWDpwdPWDpwdPWDpwdPWDpwdPWDpwd12"));
        sub.extend(var(8, 32505));
        sub.extend(var(10, 1));
        let mut m1 = var(1, 1);
        m1.extend(var(3, 2));
        m1.extend(var(4, 259835477));
        sub.extend(f(11, &m1));
        let mut m2 = var(1, 2);
        m2.extend(var(3, 3));
        sub.extend(f(11, &m2));
        sub.extend(var(13, 2130706431));
        let s = decompress_sdp(&sub, false).unwrap();
        assert!(s.contains("a=group:BUNDLE 0 1 2\r\n"));
        assert!(s.contains("a=candidate:1 1 udp 2130706431 10.0.0.1 32505 typ host\r\n"));
        assert!(s.contains("a=ice-ufrag:UFRAGufragUFRAGufragUFRAGufrag12\r\n"));
        assert!(s.contains("a=msid:roblox server1\r\na=ssrc:259835477 cname:roblox\r\n"));
        assert!(s.contains("a=mid:2\r\na=inactive\r\n"));
        assert!(s.contains("s=VideoRoom \r\n") && s.contains("o=- 0 0 IN IP4 0.0.0.0\r\n"));
        assert_eq!(s.matches("a=fingerprint:sha-256 AB:AB:").count(), 3);
        let ssrcs = ssrc_users(&s, r#"[{"userId":7,"feed":{"tracks":[{"mid":"1"}]}}]"#);
        assert_eq!(ssrcs, vec![(259835477, 7)]);
        let ev = decode("SubscriptionHandshakeInitiated", &[json!({"$bytes_hex": hex_bytes(&sub)}), json!("[]"), json!(true), json!("sid"), json!(5.0)]).unwrap();
        assert!(matches!(ev, ServerEvent::SubscribeOffer { .. }));
        let mut pa = b"pro\x06".to_vec();
        pa.extend(f(3, b"10.0.0.1"));
        pa.extend(f(4, &fp));
        pa.extend(f(5, b"UFRAGufragUFRAGufragUFRAGufrag12"));
        pa.extend(f(6, b"PWDpwdPWDpwdPWDpwdPWDpwdPWDpwd12"));
        pa.extend(var(7, 7370));
        pa.extend(var(10, 1));
        let mut pm = var(2, 1);
        pm.extend(var(3, 1069102350));
        pa.extend(f(11, &pm));
        pa.extend(var(13, 2130706431));
        let p = decompress_sdp(&pa, true).unwrap();
        assert!(p.contains("a=ssrc:1069102350 cname:voice-server\r\n"));
        assert!(p.contains(" 10.0.0.1 7370 typ host\r\n"));
        assert!(decompress_sdp(b"pro\x05", true).is_none());
        // The client's own form: zstd, and it round-trips.
        let z = compress_client_sdp("v=0\r\ns=-\r\n");
        let zb = unhex(z["$bytes_hex"].as_str().unwrap()).unwrap();
        assert_eq!(&zb[..4], b"pro\x03");
        assert_eq!(decompress_sdp(&zb, false).unwrap(), "v=0\r\ns=-\r\n");
        assert_eq!(decompress_sdp(b"pro\x01v=0", false).unwrap(), "v=0");
    }

    /// `ROVE_SDP_SAMPLES=<voice-events.jsonl>`: expand every compressed SDP a live run logged
    /// and parse it with webrtc's SDP parser (manual check; the samples hold ICE secrets).
    #[test]
    #[ignore]
    fn compressed_sdp_samples() {
        let Ok(path) = std::env::var("ROVE_SDP_SAMPLES") else { return };
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let j: Json = serde_json::from_str(line).unwrap();
            let ev = j["detail"]["event"].as_str().unwrap_or("");
            let publish = ev == "PublishingHandshakeAcked";
            if !publish && ev != "SubscriptionHandshakeInitiated" {
                continue;
            }
            let Some(h) = j["detail"]["args"][0]["$bytes_hex"].as_str() else { continue };
            let sdp = decompress_sdp(&unhex(h).unwrap(), publish).expect("expands");
            let lines = sdp.lines().count();
            let m = sdp.matches("\r\nm=").count();
            let send = sdp.matches("a=sendonly").count();
            println!("{ev}: {lines} lines, {m} m-lines, {send} sendonly");
            println!("{}", redact_sdp(&sdp).lines().take(24).collect::<Vec<_>>().join("\n"));
        }
    }
}
