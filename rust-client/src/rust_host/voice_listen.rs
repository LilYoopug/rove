//! PROTOTYPE listen-only voice chat (off unless built with the `voice-listen` feature AND
//! run with ROVE_VOICE_LISTEN=1). It does the control plane a 0.751 client does with
//! the game server, joins the room muted, and hands the media to `voice_rtc` (webrtc-rs,
//! not libwebrtc: see that module), which writes what it hears to WAV files in
//! ROVE_VOICE_DIR (default ./rove-voice-<userId>-<unix>).
//!
//! What it sends, in the order the real client's engine does (VoiceChatService hidden
//! events, ~/relcheck/voice-p1/captures/NOTES.md): the voice capability, one
//! UpdateTurnAuthInfoRequest for the publish operation (after JoinedVoice) and one for the
//! subscribe operation (after the first SubscriptionHandshakeInitiated), the publisher
//! offer (always muted; no microphone audio is ever written to its track), the subscriber
//! answers, and the stream-switch ack. It never sends SubscriberAudioQualitySample (the 5% recording upload), any
//! report, a mute-state change, or SetUserActive.
use super::world::WorldRef;
use mlua::{Lua, Value};
use serde_json::Value as Json;

pub(crate) fn enabled() -> bool {
    cfg!(feature = "voice-listen-core") && std::env::var("ROVE_VOICE_LISTEN").is_ok_and(|v| v == "1")
}

#[cfg(not(feature = "voice-listen-core"))]
pub(crate) fn step(_: &Lua, _: &WorldRef) -> mlua::Result<()> {
    Ok(())
}

#[cfg(not(feature = "voice-listen-core"))]
pub(crate) fn receive(_: &Lua, _: &WorldRef, _: &str, _: &[Json]) {}

#[cfg(feature = "voice-listen-core")]
pub(crate) use imp::{receive, step};

#[allow(dead_code)]
fn to_lua(lua: &Lua, args: &[Json]) -> mlua::Result<Vec<Value>> {
    args.iter()
        .map(|a| match a.get("$bytes_hex").and_then(Json::as_str).and_then(crate::voice_signal::unhex) {
            // A binary string argument (SubscribeStateChange's packed user ids).
            Some(bytes) => Ok(Value::String(lua.create_string(&bytes)?)),
            None => super::values::from_json(lua, a),
        })
        .collect()
}

#[cfg(feature = "voice-listen-core")]
mod imp {
    use super::*;
    use crate::voice_rtc::{Command, Engine, Event};
    use crate::voice_signal::{self as sig, MuteState, Outgoing, ServerEvent};
    use serde_json::json;
    use std::cell::RefCell;
    use std::io::Write;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// The capability event goes out this long after the local player exists (the real
    /// client's CoreScripts need the voice settings first; ~2-3 s on a Mac).
    const CAPABILITY_AFTER: Duration = Duration::from_secs(3);

    #[derive(Default)]
    struct State {
        user: i64,
        since: Option<Instant>,
        capability_sent: bool,
        /// The capability claimed SDP compression (0x80): our SDPs go out compressed too.
        compress_sdp: bool,
        session_id: String,
        engine: Option<Engine>,
        published: bool,
        out_dir: Option<PathBuf>,
        log: Option<std::fs::File>,
        /// Server events received before VoiceChatService existed locally, in order.
        queued: Vec<sig::Outgoing>,
        /// A subscription offer that came before the TURN credentials (the SFU's only
        /// candidate is a private address, so media needs the relay first).
        pending_sub: Option<(String, i64)>,
        have_turn: bool,
        sub_turn_requested: bool,
        /// Subscribed streams: ssrc -> user (offer states and SsrcUserIdMappingUpdate).
        ssrc_user: std::collections::HashMap<u32, i64>,
        /// Users the server says are muted (VoiceChatplayerMuteStatusChangedEvent).
        remote_muted: std::collections::HashSet<i64>,
        /// The subscription's local pause flag per user (ClientPeerLocalMuteUnmute).
        muted_locally: std::collections::HashMap<i64, bool>,
        culling: sig::CullingSender,
        cull_changed: std::collections::HashMap<u32, Instant>,
        last_cull: Option<Instant>,
        culling_open: bool,
        /// When the first TURN credentials came and their ttl (s), for the refresh request.
        turn_at: Option<(Instant, i64)>,
        turn_refreshed: bool,
        /// The owner-approved one-off send test (ROVE_VOICE_SEND_CLIP): when the publisher
        /// connected, the test's phase and when it entered it.
        pub_connected_at: Option<Instant>,
        send_phase: u8,
        send_at: Option<Instant>,
    }

    /// The real client asks for new TURN credentials this long before they expire
    /// (DFIntVoiceChatTurnAuthRefreshBufferMs).
    const TURN_REFRESH_BUFFER: Duration = Duration::from_millis(900_000);

    fn player_ids(ctx: &WorldRef) -> Vec<String> {
        let Some(players) = ctx.borrow().services.get("Players").cloned() else { return Vec::new() };
        super::super::world::children(ctx, &players).into_iter().filter(|c| super::super::world::is_a(ctx, c, "Player")).collect()
    }

    fn prop_bool(ctx: &WorldRef, id: &str, key: &str) -> Option<bool> {
        super::super::world::get_property(ctx, id, key).ok().and_then(|v| v.as_bool())
    }

    fn prop_ref(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
        super::super::world::get_property(ctx, id, key).ok().as_ref().and_then(super::super::world::ref_id)
    }

    /// `ClientCullingGatherAudibilityState` on the new audio API: per user, the sum over
    /// the AudioEmitters in their character of the emitter's audibility at the local
    /// listeners (the loudest listener).
    fn audibility(ctx: &WorldRef, user_chars: &std::collections::HashMap<i64, String>, listeners: &[String], user: i64) -> f64 {
        let Some(ch) = user_chars.get(&user) else { return 0.0 };
        let mut sum = 0.0;
        for e in super::super::world::descendants(ctx, ch) {
            if !super::super::world::is_a(ctx, &e, "AudioEmitter") {
                continue;
            }
            sum += listeners.iter().map(|l| super::super::audio_attenuation::spatial_gain(ctx, &e, l)).fold(0.0, f64::max);
        }
        sum
    }

    /// The local AudioListeners: under the camera, the local character and SoundService
    /// (where DefaultListenerLocation puts them).
    fn local_listeners(ctx: &WorldRef, local_char: Option<&str>) -> Vec<String> {
        let mut roots: Vec<String> = Vec::new();
        if let Some(ws) = ctx.borrow().services.get("Workspace").cloned() {
            if let Some(cam) = prop_ref(ctx, &ws, "CurrentCamera") {
                roots.push(cam);
            }
        }
        if let Some(c) = local_char {
            roots.push(c.to_owned());
        }
        if let Some(ss) = ctx.borrow().services.get("SoundService").cloned() {
            roots.push(ss);
        }
        let mut out = Vec::new();
        for r in roots {
            for d in super::super::world::descendants(ctx, &r) {
                if super::super::world::is_a(ctx, &d, "AudioListener") && !out.contains(&d) {
                    out.push(d);
                }
            }
        }
        out
    }

    /// The owner-approved one-off send test (28 Dec): ROVE_VOICE_SEND_CLIP = a 48 kHz mono
    /// 16-bit WAV. ROVE_VOICE_SEND_AFTER seconds (default 20) after the publisher connected,
    /// optionally after moving next to ROVE_VOICE_SEND_NEAR_USER's character: unmute
    /// (VoiceChatPlayerMuteStateChangedClientToServer(Unmuted), as the real client signals
    /// it), play the clip once, mute again. Never runs without the variable.
    fn send_test(lua: &Lua, ctx: &WorldRef, st: &mut State) {
        let Some(clip) = std::env::var_os("ROVE_VOICE_SEND_CLIP") else { return };
        let Some(connected) = st.pub_connected_at else { return };
        let after = std::env::var("ROVE_VOICE_SEND_AFTER").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(20);
        let near = std::env::var("ROVE_VOICE_SEND_NEAR_USER").ok().and_then(|v| v.parse::<i64>().ok());
        let since = |st: &State| st.send_at.map(|t| t.elapsed()).unwrap_or_default();
        match st.send_phase {
            0 if connected.elapsed() >= Duration::from_secs(after.saturating_sub(6)) => {
                if let Some(u) = near {
                    let src = format!(
                        "local P=game:GetService('Players') local me=P.LocalPlayer and P.LocalPlayer.Character local t=P:GetPlayerByUserId({u}) \
                         if me and t and t.Character then me:PivotTo(t.Character:GetPivot()*CFrame.new(4,0,0)) return 'moved' end return 'no target'"
                    );
                    let r = lua.load(&src).eval::<String>().unwrap_or_else(|e| e.to_string());
                    note(st, "send_test", json!({"step": "move_near", "result": r}));
                }
                st.send_phase = 1;
                st.send_at = Some(Instant::now());
            }
            1 if since(st) >= Duration::from_secs(6) => {
                let r = lua
                    .load("local n=0 for _,d in ipairs(game:GetService('Players').LocalPlayer:GetChildren()) do if d:IsA('AudioDeviceInput') then d.Muted=false n=n+1 end end return tostring(n)")
                    .eval::<String>()
                    .unwrap_or_else(|e| e.to_string());
                note(st, "send_test", json!({"step": "unmute", "device_inputs": r}));
                send(lua, ctx, st, Outgoing { event: "VoiceChatPlayerMuteStateChangedClientToServer", args: vec![MuteState::Unmuted.to_json()] });
                st.send_phase = 2;
                st.send_at = Some(Instant::now());
            }
            2 if since(st) >= Duration::from_millis(1500) => {
                let pcm: Vec<i16> = std::fs::read(&clip)
                    .map(|b| b.get(44..).unwrap_or_default().chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect())
                    .unwrap_or_default();
                note(st, "send_test", json!({"step": "play", "samples": pcm.len()}));
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::SendPcm(pcm));
                }
                st.send_phase = 3;
                st.send_at = Some(Instant::now());
            }
            3 if since(st) >= Duration::from_secs(3) => {
                let r = lua
                    .load("local n=0 for _,d in ipairs(game:GetService('Players').LocalPlayer:GetChildren()) do if d:IsA('AudioDeviceInput') then d.Muted=true n=n+1 end end return tostring(n)")
                    .eval::<String>()
                    .unwrap_or_else(|e| e.to_string());
                note(st, "send_test", json!({"step": "mute", "device_inputs": r}));
                send(lua, ctx, st, Outgoing { event: "VoiceChatPlayerMuteStateChangedClientToServer", args: vec![MuteState::Muted.to_json()] });
                st.send_phase = 4;
            }
            _ => {}
        }
    }

    /// Culling pass plus the subscription pause state, at the real job interval.
    fn control_tick(lua: &Lua, ctx: &WorldRef, st: &mut State) {
        let now = Instant::now();
        if st.last_cull.is_some_and(|t| now.duration_since(t) < Duration::from_millis(sig::CULLING_JOB_STEP_MS)) {
            return;
        }
        st.last_cull = Some(now);
        let mut user_chars = std::collections::HashMap::new();
        let mut local_char = None;
        // SubscribeStateChange: a remote player's AudioDeviceInput keeps its subscription
        // only while Player is set, it is Active and neither Muted nor MutedByLocalUser.
        let mut want_paused: Vec<(i64, bool)> = Vec::new();
        for p in player_ids(ctx) {
            let uid = super::super::services::player_user_id(ctx, &p);
            let ch = prop_ref(ctx, &p, "Character");
            if uid == st.user {
                local_char = ch;
                continue;
            }
            if let Some(c) = ch {
                user_chars.insert(uid, c);
            }
            for adi in super::super::world::children(ctx, &p) {
                if !super::super::world::is_a(ctx, &adi, "AudioDeviceInput") {
                    continue;
                }
                let has_player = prop_ref(ctx, &adi, "Player").is_some();
                let ok = has_player
                    && prop_bool(ctx, &adi, "Active") == Some(true)
                    && prop_bool(ctx, &adi, "Muted") != Some(true)
                    && prop_bool(ctx, &adi, "MutedByLocalUser") != Some(true);
                want_paused.push((uid, !ok));
            }
        }
        let subscribed: std::collections::HashSet<i64> = st.ssrc_user.values().copied().collect();
        for paused in [true, false] {
            let users: Vec<i64> = want_paused
                .iter()
                .filter(|(u, p)| *p == paused && subscribed.contains(u) && st.muted_locally.get(u).copied().unwrap_or(false) != paused)
                .map(|(u, _)| *u)
                .collect();
            if users.is_empty() {
                continue;
            }
            for u in &users {
                st.muted_locally.insert(*u, paused);
            }
            let sid = st.session_id.clone();
            let mute = if paused { MuteState::Muted } else { MuteState::Unmuted };
            note(st, "subscribe_state_change", json!({"paused": paused, "users": users.len()}));
            send(lua, ctx, st, sig::subscribe_state_change(mute, &users, &sid));
        }
        if !st.culling_open {
            return;
        }
        let listeners = local_listeners(ctx, local_char.as_deref());
        let mut streams: Vec<sig::CullingStream> = st
            .ssrc_user
            .iter()
            .map(|(ssrc, user)| sig::CullingStream {
                ssrc: *ssrc,
                scaled: audibility(ctx, &user_chars, &listeners, *user) * sig::CULLING_AUDIBILITY_SCALAR,
                remote_muted: st.remote_muted.contains(user),
                last_change: st.cull_changed.get(ssrc).copied(),
            })
            .collect();
        let enq = sig::culling_pass(&mut streams, &mut st.culling, now);
        for s in &enq {
            st.cull_changed.insert(*s, now);
        }
        let msgs = st.culling.messages();
        if let Some(e) = st.engine.as_ref() {
            for m in msgs {
                e.send(Command::CullingSend(m));
            }
        }
        if !enq.is_empty() {
            let audible = streams.iter().filter(|s| s.scaled > sig::CULLING_MIN_AUDIBILITY).count();
            let culled: Vec<u32> = enq.iter().copied().filter(|s| streams.iter().any(|x| x.ssrc == *s && x.scaled <= sig::CULLING_MIN_AUDIBILITY)).collect();
            // Why streams are inaudible: no character here (not streamed in / no Player),
            // or a character without an AudioEmitter, or too far.
            let users: Vec<i64> = st.ssrc_user.values().copied().collect();
            let with_char = users.iter().filter(|u| user_chars.contains_key(u)).count();
            let with_emitter = users
                .iter()
                .filter(|u| user_chars.get(u).is_some_and(|c| super::super::world::descendants(ctx, c).iter().any(|d| super::super::world::is_a(ctx, d, "AudioEmitter"))))
                .count();
            note(st, "culling", json!({"enqueued": enq.len(), "culled": culled.len(), "streams": streams.len(), "audible": audible, "listeners": listeners.len(), "with_character": with_char, "with_emitter": with_emitter}));
        }
    }

    type StateRef = Rc<RefCell<State>>;

    fn state(lua: &Lua) -> StateRef {
        if let Some(s) = lua.app_data_ref::<StateRef>() {
            return s.clone();
        }
        let s = StateRef::default();
        lua.set_app_data(s.clone());
        s
    }

    fn note(st: &mut State, kind: &str, detail: Json) {
        if let Some(f) = st.log.as_mut() {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let _ = writeln!(f, "{}", json!({"t": t, "kind": kind, "detail": detail}));
            let _ = f.flush();
        }
    }

    fn service(ctx: &WorldRef) -> Option<String> {
        ctx.borrow().services.get("VoiceChatService").cloned()
    }

    fn send(lua: &Lua, ctx: &WorldRef, st: &mut State, o: Outgoing) {
        let Some(id) = service(ctx) else {
            st.queued.push(o);
            return;
        };
        let shown = redact_args(o.event, &o.args);
        let result = to_lua(lua, &o.args).and_then(|vals| super::super::reflected_signals::queue_typed(lua, ctx, &id, "VoiceChatService", o.event, vals));
        match result {
            Ok(()) => note(st, "sent", json!({"event": o.event, "args": shown})),
            Err(e) => note(st, "send_failed", json!({"event": o.event, "error": e.to_string()})),
        }
    }

    /// What the log keeps of an event's arguments: SDPs with ICE secrets reduced to
    /// their lengths, TURN passwords dropped.
    fn redact_args(event: &str, args: &[Json]) -> Json {
        Json::Array(
            args.iter()
                .enumerate()
                .map(|(i, a)| match a.as_str() {
                    // A compressed SDP: log its expansion, redacted, not the ICE secrets.
                    None if a.get("$bytes_hex").is_some() && (event.starts_with("Publishing") || event.starts_with("Subscription")) => {
                        // (server answers and offers, and our own zstd offers/answers)
                        let bytes = a["$bytes_hex"].as_str().and_then(sig::unhex).unwrap_or_default();
                        match sig::decompress_sdp(&bytes, event.starts_with("Publishing")) {
                            Some(sdp) => json!({"compressed_bytes": bytes.len(), "sdp": sig::redact_sdp(&sdp)}),
                            None => json!({"compressed_bytes": bytes.len()}),
                        }
                    }
                    Some(s) if s.starts_with("v=0") => json!(sig::redact_sdp(s)),
                    Some(_) if event.starts_with("UserTurnAuth") && (i == 1 || i == 2) => json!("<redacted>"),
                    _ => a.clone(),
                })
                .collect(),
        )
    }

    pub(crate) fn step(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        if !enabled() || super::super::world::uses_actor_namespace(ctx) {
            return Ok(());
        }
        let Some(user) = super::super::services::player_user_id_of_local(ctx).filter(|u| *u > 0) else {
            return Ok(());
        };
        let stref = state(lua);
        let mut st = stref.borrow_mut();
        if st.user != user {
            *st = State { user, since: Some(Instant::now()), ..Default::default() };
            let dir = std::env::var_os("ROVE_VOICE_DIR").map(PathBuf::from).unwrap_or_else(|| {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                PathBuf::from(format!("rove-voice-{user}-{t}"))
            });
            let _ = std::fs::create_dir_all(&dir);
            st.log = std::fs::File::create(dir.join("voice-events.jsonl")).ok();
            st.out_dir = Some(dir);
            note(&mut st, "start", json!({"user": user}));
        }
        // Only for an account the voice settings call voice-enabled (the join reads of
        // `voice_chat` primed the answer); the server would refuse anyone else anyway.
        if !st.capability_sent {
            let ready = st.since.is_some_and(|t| t.elapsed() >= CAPABILITY_AFTER);
            let eligible = super::super::voice_chat::cached_enabled(lua, user);
            if ready && eligible == Some(true) && service(ctx).is_some() {
                st.capability_sent = true;
                // The real client always sends the WithConfig form (and so gets UserTurnAuthV2).
                // ROVE_VOICE_CAPABILITY_FLAGS overrides the value; "none" sends the plain event.
                let flags = match std::env::var("ROVE_VOICE_CAPABILITY_FLAGS").ok().as_deref() {
                    Some("none") => None,
                    Some(v) => v.parse::<i64>().ok().or(Some(sig::REAL_CLIENT_SESSION_CONFIG_FLAGS)),
                    None => Some(sig::REAL_CLIENT_SESSION_CONFIG_FLAGS),
                };
                st.compress_sdp = flags.is_some_and(|f| f & 0x80 != 0);
                send(lua, ctx, &mut st, sig::capability(flags));
            } else if ready && eligible == Some(false) {
                st.capability_sent = true;
                note(&mut st, "not_eligible", json!({}));
            }
        }
        let queued = std::mem::take(&mut st.queued);
        for o in queued {
            send(lua, ctx, &mut st, o);
        }
        if !st.session_id.is_empty() {
            control_tick(lua, ctx, &mut st);
        }
        if let Some((at, ttl)) = st.turn_at {
            let life = Duration::from_secs(ttl.max(0) as u64);
            if !st.turn_refreshed && life > TURN_REFRESH_BUFFER && at.elapsed() >= life - TURN_REFRESH_BUFFER {
                st.turn_refreshed = true;
                send(lua, ctx, &mut st, Outgoing { event: "UpdateTurnAuthInfoRequest", args: vec![] });
            }
        }
        send_test(lua, ctx, &mut st);
        let events = st.engine.as_ref().map(|e| e.poll()).unwrap_or_default();
        for ev in events {
            let sid = st.session_id.clone();
            match ev {
                Event::PublishOffer(sdp) => {
                    let mut o = sig::publish_offer(&sdp, MuteState::Muted, &sid);
                    if st.compress_sdp {
                        o.args[0] = sig::compress_client_sdp(&sdp);
                    }
                    send(lua, ctx, &mut st, o)
                }
                Event::Candidates { path, candidates, .. } => {
                    note(&mut st, "candidates_not_sent", json!({"path": format!("{path:?}"), "count": candidates.len()}));
                }
                Event::SubscribeAnswer { event_tag, sdp } => {
                    let mut o = sig::subscribe_answer(event_tag, &sdp, "", &sid);
                    if st.compress_sdp {
                        o.args[1] = sig::compress_client_sdp(&sdp);
                    }
                    send(lua, ctx, &mut st, o)
                }
                Event::FeedStarted { event_tag } => note(&mut st, "first_rtp", json!({"eventTag": event_tag})),
                Event::State { path, state } => {
                    if path == sig::ControlPath::Publish && state == "connected" && st.pub_connected_at.is_none() {
                        st.pub_connected_at = Some(Instant::now());
                    }
                    note(&mut st, "pc_state", json!({"path": format!("{path:?}"), "state": state}))
                }
                Event::Log(s) => note(&mut st, "rtc", json!(s)),
                Event::CullingChannel(open) => {
                    st.culling_open = open;
                    note(&mut st, "culling_channel", json!(open));
                }
                Event::CullingAck(b) => {
                    for (ssrc, _) in st.culling.on_ack(&b) {
                        st.cull_changed.insert(ssrc, Instant::now());
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn receive(lua: &Lua, ctx: &WorldRef, name: &str, args: &[Json]) {
        if !enabled() {
            return;
        }
        let stref = state(lua);
        let mut st = stref.borrow_mut();
        let shown = redact_args(name, args);
        note(&mut st, "received", json!({"event": name, "args": shown}));
        let ev = match sig::decode(name, args) {
            Ok(ev) => ev,
            Err(e) => {
                note(&mut st, "decode_failed", json!({"event": name, "error": e}));
                return;
            }
        };
        match ev {
            ServerEvent::Joined { session_id, .. } => {
                st.session_id = session_id;
                // The server sends no TURN credentials unprompted: ask for them
                // (UpdateTurnAuthInfoRequest, the event the client's TurnAuth operation sends).
                if !st.have_turn && std::env::var("ROVE_VOICE_NO_TURN_REQUEST").is_err() {
                    send(lua, ctx, &mut st, Outgoing { event: "UpdateTurnAuthInfoRequest", args: vec![] });
                }
                if st.engine.is_none() {
                    let dir = st.out_dir.clone().unwrap_or_else(|| PathBuf::from("rove-voice"));
                    let secs = std::env::var("ROVE_VOICE_WAV_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
                    match Engine::start(dir, secs) {
                        Ok(e) => st.engine = Some(e),
                        Err(e) => note(&mut st, "engine_failed", json!(e.to_string())),
                    }
                }
            }
            ServerEvent::TurnAuth { uris, user_name, password, ttl, .. } => {
                // The server answers each UpdateTurnAuthInfoRequest (publish and subscribe
                // operations both ask); the real client allocates both connections on the
                // first answer's server (c11: both Allocates 24 ms apart, same server), so
                // later answers only replace the credentials after a refresh.
                let use_it = !st.have_turn || st.turn_refreshed;
                if st.turn_at.is_none() || st.turn_refreshed {
                    st.turn_at = Some((Instant::now(), ttl));
                    st.turn_refreshed = false;
                }
                let published = st.published;
                let publish = std::env::var("ROVE_VOICE_PUBLISH").map(|v| v != "0").unwrap_or(true);
                let pending = st.pending_sub.take();
                if let Some(e) = st.engine.as_ref() {
                    if use_it {
                        e.send(Command::Turn { uris, user: user_name, password });
                    }
                    if !published && publish {
                        e.send(Command::StartPublish);
                    }
                    if let Some((sdp, event_tag)) = pending {
                        e.send(Command::SubscribeOffer { sdp, event_tag });
                    }
                }
                st.published = true;
                st.have_turn = true;
            }
            ServerEvent::PublishAnswer { sdp, .. } => {
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::PublishAnswer(sdp));
                }
            }
            ServerEvent::SubscribeOffer { sdp, event_tag, states, .. } => {
                let map = sig::ssrc_users(&sdp, &states);
                // The stream set is what this offer carries now.
                st.ssrc_user = map.iter().copied().collect();
                if let (false, Some(e)) = (map.is_empty(), st.engine.as_ref()) {
                    e.send(Command::SsrcMap(map));
                }
                // The subscribe operation asks for its own TURN credentials once, as the
                // real client's does (a second UpdateTurnAuthInfoRequest right after the offer).
                if !st.sub_turn_requested {
                    st.sub_turn_requested = true;
                    send(lua, ctx, &mut st, Outgoing { event: "UpdateTurnAuthInfoRequest", args: vec![] });
                }
                if !st.have_turn {
                    st.pending_sub = Some((sdp, event_tag));
                } else if let Some(e) = st.engine.as_ref() {
                    e.send(Command::SubscribeOffer { sdp, event_tag });
                }
            }
            // The real client sends no SubscriptionFeedStarted and no RelayCandidatesGathered
            // (captured operation log, 28 Dec): nothing to answer here.
            ServerEvent::SubscribeCompleted { .. } => {}
            ServerEvent::SsrcMapping { ssrcs, user_ids, event_tag, .. } => {
                for (s, u) in ssrcs.iter().zip(user_ids.iter()) {
                    st.ssrc_user.insert(*s as u32, *u);
                }
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::SsrcMap(ssrcs.iter().zip(user_ids.iter()).map(|(s, u)| (*s as u32, *u)).collect()));
                }
                let sid = st.session_id.clone();
                send(lua, ctx, &mut st, sig::stream_switch_ack(event_tag, &sid));
            }
            ServerEvent::SetupFailed { .. } | ServerEvent::TurnAuthFailed { .. } | ServerEvent::Migration { .. } | ServerEvent::RetryJoin { .. } => {
                // The prototype does not retry: it leaves and stays out.
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::Leave);
                }
            }
            ServerEvent::MuteStatus { user_id, muted, .. } => {
                if muted {
                    st.remote_muted.insert(user_id);
                } else {
                    st.remote_muted.remove(&user_id);
                }
            }
            _ => {}
        }
    }
}
