//! Voice chat (off unless built with the `voice-listen` feature AND run with ROVE_VOICE=1;
//! the older ROVE_VOICE_LISTEN=1 is the same switch). It does the control plane a 0.751
//! client does with the game server, joins the room muted, hands the media to `voice_rtc`
//! (libwebrtc M154), and talks only when the user asks: a clip played, push-to-talk held,
//! or `voice.play` from a script the user allowed (DESIGN §1.3, `voice_talk`).
//!
//! What it sends, in the order the real client's engine does (VoiceChatService hidden
//! events, ~/relcheck/voice-p1/captures/NOTES.md): the voice capability, one
//! UpdateTurnAuthInfoRequest for the publish operation (after JoinedVoice) and one for the
//! subscribe operation (after the first SubscriptionHandshakeInitiated), the publisher
//! offer (muted), the subscriber answers, and the stream-switch ack; while the user talks,
//! the real client's unmute and mute events (PublishStateChange,
//! VoiceChatPlayerMuteStateChangedClientToServer, the device's Muted). It never sends
//! SubscriberAudioQualitySample (the 5% recording upload of others' audio) or
//! VoiceChatSampleTaggedEventClientToServer.
//!
//! Safety (DESIGN §0, G1-G9): only an account Roblox voice-enabled (its own settings
//! answer; nothing is spoofed); every sample passes the -3.01 dBFS clamp; talks start only
//! on a user's action; stop always works (also from the stdin thread, `voice_ops`); a ban,
//! a removal or a server mute stops the talk at once; received audio becomes levels only
//! (WAVs and the event log only with ROVE_VOICE_DEBUG_DIR).
//!
//! Rove puts no limit of its own on talking (owner decision, 29 Dec: no rate limit, no
//! airtime budget, no push-to-talk cap, no lock; it is the account owner's call). Every
//! moderation-related signal from Roblox (a ban or a removal in its settings answer, a
//! server mute of our player, the server ending voice, a tagged sample) becomes a
//! `warning` event with Roblox's own words and when it came, is kept in the status
//! (`warnings`), and is shown again on the next talk.
use super::world::WorldRef;
use mlua::{Lua, Value};
use serde_json::{json, Value as Json};

pub(crate) fn enabled() -> bool {
    crate::voice_ops::enabled()
}

#[cfg(not(feature = "voice-listen-core"))]
pub(crate) fn step(_: &Lua, _: &WorldRef) -> mlua::Result<()> {
    Ok(())
}

#[cfg(not(feature = "voice-listen-core"))]
pub(crate) fn receive(_: &Lua, _: &WorldRef, _: &str, _: &[Json]) {}

#[cfg(not(feature = "voice-listen-core"))]
pub(crate) fn install(_: &Lua, _: &WorldRef) -> mlua::Result<()> {
    Ok(())
}

/// `live_voice_<verb>` (live_ops `voice.*`): without voice built in, the status says so
/// and everything else is refused (stop always succeeds).
#[cfg(not(feature = "voice-listen-core"))]
pub(crate) fn request(_: &Lua, _: &WorldRef, verb: &str, _: &Json) -> Result<Json, String> {
    let data = match verb {
        "status" => off_status(),
        "stop" => json!({"stopped": false}),
        "events" => json!([]),
        "clip_drop" | "scripts" => json!({}),
        _ => return Err(UNAVAILABLE.into()),
    };
    Ok(json!({"ok": true, "values": [], "data": data}))
}

#[allow(dead_code)]
const UNAVAILABLE: &str = "voice_unavailable: This client has no voice (start it with voice on, on a worker built with voice)";

#[allow(dead_code)]
fn off_status() -> Json {
    json!({"state":"off","enabled":false,"eligible":null,"banned":false,"talking":false,"source":null,"talk_id":null,
           "clip":null,"played_ms":0,"duration_ms":0,"server_muted":false,"scripts_may_talk":false,
           "clips":[],"session_id_set":false,"send":false,"warnings":[],"warning_count":0})
}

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
pub(crate) use imp::{install, receive, request, step};

#[cfg(feature = "voice-listen-core")]
mod imp {
    use super::*;
    use crate::voice_ops;
    use crate::voice_rtc::{Command, Engine, Event, PeerLevel};
    use crate::voice_signal::{self as sig, MuteState, Outgoing, ServerEvent};
    use crate::voice_talk::{CaptureReport, Conditions, EndReason, Refusal, Source, Step, Talk, TxEnd};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Write;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The capability event goes out this long after the local player exists (the real
    /// client's CoreScripts need the voice settings first; ~2-3 s on a Mac).
    const CAPABILITY_AFTER: Duration = Duration::from_secs(3);
    /// A talk starts on a settings answer at most this old; an older one is read again.
    const SETTINGS_FRESH: Duration = Duration::from_secs(30);
    /// While talking and for a minute after, Roblox's settings are read this often (the
    /// stopgap for the realtime moderation channel Rove lacks; DESIGN §1.8.5).
    const SETTINGS_POLL: Duration = Duration::from_secs(60);
    const EVENTS_PER_SECOND: f64 = 10.0;
    const MAX_EVENT_BYTES: usize = 8 * 1024;
    const MAX_OUTBOX: usize = 64;
    /// Warnings kept for the status (the newest last).
    const MAX_WARNINGS: usize = 20;
    /// How many of them the status shows.
    const STATUS_WARNINGS: usize = 5;

    /// Roblox's own `GET voice.roblox.com/v1/settings` answer.
    #[derive(Clone, Debug)]
    struct Settings {
        at: Instant,
        enabled: bool,
        banned: bool,
        until: Json,
        reason: Json,
    }

    impl Settings {
        fn from_row(row: &Json, at: Instant) -> Option<Self> {
            Some(Settings {
                at,
                enabled: row.get("isVoiceEnabled")?.as_bool()?,
                banned: row.get("isBanned").and_then(Json::as_bool).unwrap_or(false),
                until: row.get("bannedUntil").cloned().unwrap_or(Json::Null),
                reason: row.get("banReason").cloned().unwrap_or(Json::Null),
            })
        }
    }

    type Pending<T> = Arc<Mutex<Option<T>>>;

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
        log: Option<std::fs::File>,
        debug_dir: Option<PathBuf>,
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
        /// When the publisher connected (talks need it: "Mute called too soon" otherwise).
        pub_connected_at: Option<Instant>,
        // ---- voice send
        /// off | waiting | connecting | connected | left | failed
        voice_state: &'static str,
        talk: Talk,
        capture: Option<CaptureReport>,
        self_rms: f32,
        self_peak: f32,
        speakers: Vec<PeerLevel>,
        speakers_changed: bool,
        settings: Option<Settings>,
        settings_pending: Option<Pending<Option<Json>>>,
        settings_polled: Option<Instant>,
        last_talk_end: Option<Instant>,
        last_tx: Option<Instant>,
        /// The ACSCleanup a moderation sends was sent (once per VM).
        acs_sent: bool,
        /// Every warning Roblox gave this account in this worker (the newest last).
        warnings: VecDeque<Json>,
        warning_count: u64,
        /// A warning came since the last talk started: the next talk shows it again.
        warn_on_next_talk: bool,
        /// The current ban was warned about (reset when Roblox lifts it).
        ban_warned: bool,
        /// When Rove's own last mute went out (an echo of it is not a server mute).
        own_mute_at: Option<Instant>,
        outbox: VecDeque<Json>,
        tokens: f64,
        tokens_at: Option<Instant>,
        last_status: Json,
        /// Speaking changes for voice.Speaking (fired after the state is released).
        speaking_changes: Vec<(i64, bool)>,
        was_speaking: std::collections::HashMap<i64, bool>,
        /// Tests: act as if a sending engine runs.
        #[cfg(test)]
        fake_engine: bool,
    }

    /// The account's warnings as the last VM left them, so a new VM of the same account
    /// (a teleport) still shows them. Nothing else carries over: Rove keeps no limit.
    #[derive(Clone, Default)]
    struct Carry {
        warnings: VecDeque<Json>,
        count: u64,
        warn_on_next_talk: bool,
    }

    static CARRY: Mutex<Option<(i64, Carry)>> = Mutex::new(None);

    fn carried(user: i64) -> Carry {
        match CARRY.lock().ok().and_then(|c| c.clone()) {
            Some((u, c)) if u == user => c,
            _ => Carry::default(),
        }
    }

    fn save_carry(st: &State) {
        if let Ok(mut c) = CARRY.lock() {
            *c = Some((st.user, Carry { warnings: st.warnings.clone(), count: st.warning_count, warn_on_next_talk: st.warn_on_next_talk }));
        }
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

    /// `RobloxReplicatedStorage.SetUserActive:FireServer(active)`, as the real
    /// client fires it on every mic toggle. The remote is the server's (it exists
    /// in voice places on the new audio API); without it nothing is fired.
    fn set_user_active(lua: &Lua, ctx: &WorldRef, active: bool) -> Result<bool, String> {
        let storage = {
            let world = ctx.borrow();
            world.services.get("RobloxReplicatedStorage").cloned().or_else(|| {
                world.nodes.class_ids("RobloxReplicatedStorage").into_iter().find(|id| world.nodes.is_live(id))
            })
        };
        let Some(storage) = storage else { return Ok(false) };
        let remote = super::super::world::children(ctx, &storage).into_iter().find(|c| {
            super::super::world::is_a(ctx, c, "RemoteEvent") && ctx.borrow().nodes.get(c).is_some_and(|n| n.name == "SetUserActive")
        });
        let Some(remote) = remote else { return Ok(false) };
        let handle = super::super::world::instance(lua, ctx, &remote).map_err(|e| e.to_string())?;
        lua.load("local r, a = ... r:FireServer(a)")
            .call::<()>((handle, active))
            .map(|_| true)
            .map_err(|e| e.to_string())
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


    #[cfg(test)]
    fn fake_engine(st: &State) -> bool {
        st.fake_engine
    }
    #[cfg(not(test))]
    fn fake_engine(_: &State) -> bool {
        false
    }

    fn now_ms() -> u64 {
        voice_ops::now_ms()
    }

    fn conditions(st: &State) -> Conditions {
        Conditions {
            send_engine: crate::voice_ops::can_send() && (st.engine.is_some() || cfg!(test) && fake_engine(st)),
            eligible: st.settings.as_ref().map(|s| s.enabled),
            banned: st.settings.as_ref().is_some_and(|s| s.banned),
            connected: st.pub_connected_at.is_some() && !st.session_id.is_empty() && st.voice_state == "connected",
        }
    }

    // ---------------------------------------------------------------- events

    fn emit(st: &mut State, ty: &str, mut data: Json, critical: bool) {
        data["type"] = json!(ty);
        let now = Instant::now();
        let at = st.tokens_at.get_or_insert(now);
        st.tokens = (st.tokens + now.duration_since(*at).as_secs_f64() * EVENTS_PER_SECOND).min(EVENTS_PER_SECOND);
        st.tokens_at = Some(now);
        if st.tokens < 1.0 && !critical {
            return;
        }
        st.tokens -= 1.0;
        if serde_json::to_vec(&data).map_or(usize::MAX, |b| b.len()) > MAX_EVENT_BYTES {
            if ty != "speakers" {
                return;
            }
            // A crowded room: keep the speaking ones first.
            if let Some(list) = data.get_mut("speakers").and_then(Json::as_array_mut) {
                list.sort_by_key(|s| !s["speaking"].as_bool().unwrap_or(false));
                list.truncate(60);
            }
        }
        if st.outbox.len() >= MAX_OUTBOX {
            st.outbox.pop_front();
        }
        st.outbox.push_back(data);
    }

    fn unix_ms() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }

    /// A moderation-related signal from Roblox: a `warning` event (and the older `notice`
    /// form of it), kept for the status, and shown again when the next talk starts. It
    /// warns; it never blocks anything (what Roblox itself stops is its own state).
    /// `roblox` is what Roblox sent, as it sent it.
    fn warn(st: &mut State, kind: &str, message: &str, extra: Json) {
        st.warning_count += 1;
        let mut data = json!({"kind": kind, "message": message, "at": unix_ms(), "n": st.warning_count});
        if let Json::Object(m) = extra {
            for (k, v) in m {
                data[k] = v;
            }
        }
        if st.warnings.len() >= MAX_WARNINGS {
            st.warnings.pop_front();
        }
        st.warnings.push_back(data.clone());
        st.warn_on_next_talk = true;
        note(st, "warning", data.clone());
        emit(st, "warning", data.clone(), true);
        emit(st, "notice", data, true);
        save_carry(st);
    }

    /// The talk that just started comes after a warning: show the newest one again.
    fn rewarn(st: &mut State, talk_id: &str) -> Option<Json> {
        if !std::mem::take(&mut st.warn_on_next_talk) {
            return None;
        }
        let mut w = st.warnings.back()?.clone();
        w["repeat"] = json!(true);
        w["talk_id"] = json!(talk_id);
        emit(st, "warning", w.clone(), true);
        save_carry(st);
        Some(w)
    }

    fn status(st: &State) -> Json {
        let cur = st.talk.current();
        let clips: Vec<Json> = voice_ops::clips().into_iter().map(|(id, ms)| json!({"id": id, "duration_ms": ms})).collect();
        json!({
            "state": st.voice_state,
            "enabled": true,
            "send": crate::voice_ops::can_send(),
            "eligible": st.settings.as_ref().map(|s| s.enabled),
            "banned": st.settings.as_ref().is_some_and(|s| s.banned),
            "talking": cur.is_some(),
            "source": cur.map(|c| c.source.name()),
            "talk_id": cur.map(|c| c.talk_id.clone()),
            "clip": cur.and_then(|c| c.clip.clone()),
            "played_ms": cur.map(|c| c.played_ms).unwrap_or(0),
            "duration_ms": cur.map(|c| c.duration_ms).unwrap_or(0),
            "server_muted": st.talk.server_muted(),
            "scripts_may_talk": st.talk.scripts_may_talk,
            "warnings": st.warnings.iter().rev().take(STATUS_WARNINGS).rev().cloned().collect::<Vec<_>>(),
            "warning_count": st.warning_count,
            "clips": clips,
            "session_id_set": !st.session_id.is_empty(),
        })
    }

    /// A `state` event when anything but the progress counters changed.
    fn status_event(st: &mut State) {
        voice_ops::set_capability_state(st.settings.as_ref().map(|s| s.enabled), st.voice_state);
        let mut s = status(st);
        let mut key = s.clone();
        key["played_ms"] = Json::Null;
        if key != st.last_status {
            st.last_status = key;
            s["type"] = json!("state");
            emit(st, "state", s, true);
        }
    }

    fn player_names(ctx: &WorldRef) -> std::collections::HashMap<i64, String> {
        player_ids(ctx)
            .into_iter()
            .map(|p| {
                let name = super::super::world::get_property(ctx, &p, "Name").ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
                (super::super::services::player_user_id(ctx, &p), name)
            })
            .collect()
    }

    fn speakers_event(ctx: &WorldRef, st: &mut State) {
        if !st.speakers_changed {
            return;
        }
        st.speakers_changed = false;
        let names = player_names(ctx);
        let list: Vec<Json> = st
            .speakers
            .iter()
            .map(|p| json!({"user_id": p.user_id, "name": names.get(&p.user_id).cloned().unwrap_or_default(), "speaking": p.speaking,
                            "rms_dbfs": (p.rms_dbfs * 10.0).round() / 10.0, "muted": st.remote_muted.contains(&p.user_id)}))
            .collect();
        let talking = st.talk.talking();
        let data = json!({"speakers": list, "self": {"speaking": talking && st.self_rms > crate::voice_rtc::VAD_THRESHOLD_DBFS,
                                                     "rms_dbfs": if talking { (st.self_rms * 10.0).round() / 10.0 } else { -90.0 }}});
        emit(st, "speakers", data, false);
        for p in st.speakers.clone() {
            let was = st.was_speaking.insert(p.user_id, p.speaking).unwrap_or(false);
            if was != p.speaking {
                st.speaking_changes.push((p.user_id, p.speaking));
            }
        }
    }

    // ---------------------------------------------------------------- transitions

    /// Carry out a transition's steps in order (`voice_talk::UNMUTE_STEPS` / `MUTE_STEPS`).
    fn run_steps(lua: &Lua, ctx: &WorldRef, st: &mut State, steps: &[Step]) {
        let sid = st.session_id.clone();
        for s in steps {
            match *s {
                Step::SendEnabled(on) => {
                    if let Some(e) = st.engine.as_ref() {
                        e.send(Command::SetSendEnabled(on));
                    }
                }
                Step::PublishStateChange(m) => send(lua, ctx, st, sig::publish_state_change(m, &sid)),
                Step::MuteStateChanged(m) => {
                    if m == MuteState::Muted {
                        st.own_mute_at = Some(Instant::now());
                    }
                    send(lua, ctx, st, sig::mute_state_changed(m))
                }
                Step::DeviceMuted(muted) => {
                    // The local player's own voice device, the way the real client's mic
                    // toggle (CoreVoiceManager SetAndSyncActive) leaves it: `Active`
                    // follows the microphone, set locally and synced through the
                    // server's `RobloxReplicatedStorage.SetUserActive` RemoteEvent
                    // (ServerCoreScripts/VoiceDefault.lua sets Active on the player's
                    // devices). Other clients pause a stream whose device isn't Active
                    // (SubscribeStateChange), so without it nobody hears us (live MIC UP
                    // 29 Dec: real players' devices flip Active and keep Muted false).
                    // `Muted` is the game's to set and is left alone.
                    let active = !muted;
                    let src = format!(
                        "local p=game:GetService('Players').LocalPlayer local n=0 if p then for _,d in ipairs(p:GetChildren()) do \
                         if d:IsA('AudioDeviceInput') and d.Active ~= {active} then d.Active={active} n=n+1 end end end return n"
                    );
                    let r = lua.load(&src).eval::<i64>().map_err(|e| e.to_string());
                    let synced = set_user_active(lua, ctx, active);
                    note(st, "device_active", json!({"active": active, "result": format!("{r:?}"), "synced": synced}));
                }
                Step::Capture(on) => {
                    if let Some(e) = st.engine.as_ref() {
                        e.send(Command::SetCapture(on));
                    }
                    if !on {
                        st.capture = None;
                    }
                }
                Step::ClearPcm => {
                    if let Some(e) = st.engine.as_ref() {
                        e.send(Command::ClearPcm);
                    }
                }
            }
        }
    }

    fn finish(lua: &Lua, ctx: &WorldRef, st: &mut State, ended: Option<(Vec<Step>, TxEnd)>) {
        finish_warned(lua, ctx, st, ended, |_| {});
    }

    /// `finish` for an end Roblox caused: the mute runs first, then the warning goes out,
    /// then the end and the status, so whoever reads the events (rove-web, the app) has
    /// Roblox's words before the end and the status flags that mean the same thing (they
    /// are folded into it, not shown as a second warning).
    fn finish_warned(lua: &Lua, ctx: &WorldRef, st: &mut State, ended: Option<(Vec<Step>, TxEnd)>, warning: impl FnOnce(&mut State)) {
        let Some((steps, end)) = ended else {
            warning(st);
            return;
        };
        voice_ops::talk_end();
        run_steps(lua, ctx, st, &steps);
        st.last_talk_end = Some(Instant::now());
        warning(st);
        tx_end_event(st, &end);
        status_event(st);
    }

    fn tx_end_event(st: &mut State, end: &TxEnd) {
        let data = json!({"talk_id": end.talk_id, "source": end.source.name(), "played_ms": end.played_ms, "reason": end.reason.name()});
        note(st, "tx_end", data.clone());
        emit(st, "tx_end", data, true);
    }

    fn end_talk(lua: &Lua, ctx: &WorldRef, st: &mut State, reason: EndReason) {
        let ended = st.talk.end(now_ms(), reason);
        finish(lua, ctx, st, ended);
    }

    /// Start talking: every precondition, then the unmute steps (or, over a talk already
    /// going, the queue cleared: the new talk replaces it). A stale settings answer is
    /// read again in the background (and its answer stops the talk if Roblox says so).
    /// Ok: the steps run, and the warning shown again if one came since the last talk.
    fn start_talk(lua: &Lua, ctx: &WorldRef, st: &mut State, source: Source, talk_id: &str, clip: Option<(&str, u32)>, max_ms: Option<u64>) -> Result<(Vec<Step>, Option<Json>), Refusal> {
        // A stop that came before this request (stdin, or a voice.stop earlier in this
        // batch) is for what talked then; it must not mute the talk started now.
        if voice_ops::take_stop() {
            end_talk(lua, ctx, st, EndReason::Stopped);
        }
        if st.settings.as_ref().is_none_or(|s| s.at.elapsed() > SETTINGS_FRESH) {
            read_settings(lua, st);
        }
        let cond = conditions(st);
        if cond.banned {
            ban_warning(st);
        }
        let started = st.talk.start(now_ms(), cond, source, talk_id, clip, max_ms)?;
        let mut warning = None;
        if !started.steps.is_empty() {
            if let Some(old) = &started.replaced {
                // The old talk's audio goes; the microphone stays open for the new one.
                voice_ops::talk_end();
                st.capture = None;
                tx_end_event(st, old);
            }
            run_steps(lua, ctx, st, &started.steps);
            note(st, "talk", json!({"talk_id": talk_id, "source": source.name(), "replaced": started.replaced.as_ref().map(|r| r.talk_id.clone())}));
            st.last_tx = None;
            warning = rewarn(st, talk_id);
        }
        Ok((started.steps, warning))
    }

    /// Roblox's ban, warned about once per ban (the settings answer, Roblox's own words).
    fn ban_warning(st: &mut State) {
        if std::mem::replace(&mut st.ban_warned, true) {
            return;
        }
        let (until, reason) = st.settings.as_ref().map(|s| (s.until.clone(), s.reason.clone())).unwrap_or((Json::Null, Json::Null));
        warn(st, "voice_banned", "Roblox has suspended voice chat on this account", json!({"until": until, "reason": reason, "roblox": {"isBanned": true, "bannedUntil": until, "banReason": reason}}));
    }

    // ---------------------------------------------------------------- moderation

    fn read_settings(lua: &Lua, st: &mut State) {
        if st.settings_pending.is_some() {
            return;
        }
        let Some((_, reader)) = super::super::client_data::award_reader(lua) else { return };
        let slot: Pending<Option<Json>> = Arc::default();
        let out = slot.clone();
        st.settings_polled = Some(Instant::now());
        let spawned = std::thread::Builder::new().name("rove-voice-settings".into()).spawn(move || {
            let row = reader.voice_get("/v1/settings").ok();
            if let Ok(mut o) = out.lock() {
                *o = Some(row);
            }
        });
        if spawned.is_ok() {
            st.settings_pending = Some(slot);
        }
    }

    /// Take in a settings answer: a ban or a removal from voice stops the talk (Roblox's
    /// state) and warns; nothing is locked on Rove's side.
    fn settings_tick(lua: &Lua, ctx: &WorldRef, st: &mut State) {
        if st.settings.is_none() {
            if let Some(s) = super::super::voice_chat::join_settings(lua).and_then(|row| Settings::from_row(&row, Instant::now())) {
                st.settings = Some(s);
            } else if let Some(true) = super::super::voice_chat::cached_enabled(lua, st.user) {
                st.settings = Some(Settings { at: Instant::now(), enabled: true, banned: false, until: Json::Null, reason: Json::Null });
            }
        }
        if let Some(p) = st.settings_pending.clone() {
            let got = p.lock().ok().and_then(|mut g| g.take());
            if let Some(row) = got {
                st.settings_pending = None;
                if let Some(new) = row.as_ref().and_then(|r| Settings::from_row(r, Instant::now())) {
                    let was = st.settings.clone();
                    st.settings = Some(new.clone());
                    if new.banned {
                        let ended = st.talk.end(now_ms(), EndReason::Banned);
                        finish_warned(lua, ctx, st, ended, ban_warning);
                    } else {
                        st.ban_warned = false;
                        if !new.enabled && was.is_some_and(|w| w.enabled) {
                            moderated(lua, ctx, st, "Roblox removed this account from voice chat", json!({"isVoiceEnabled": false, "isBanned": false}));
                        }
                    }
                    status_event(st);
                }
            }
        }
        // While talking, and for a minute after, re-read every minute.
        let recent = st.talk.talking() || st.last_talk_end.is_some_and(|t| t.elapsed() < SETTINGS_POLL);
        if recent && st.settings_polled.is_none_or(|t| t.elapsed() >= SETTINGS_POLL) {
            read_settings(lua, st);
        }
    }

    /// The `LocalPlayerModerated` path: mute now, ACSCleanup once (as
    /// sendOnPlayerModeratedEvent does), leave voice (Roblox took the account out; the
    /// real client leaves too), warn. No Rove-side lock.
    fn moderated(lua: &Lua, ctx: &WorldRef, st: &mut State, message: &str, roblox: Json) {
        let ended = st.talk.end(now_ms(), EndReason::Moderated);
        finish_warned(lua, ctx, st, ended, |st| warn(st, "moderated", message, json!({"roblox": roblox})));
        if !st.acs_sent {
            st.acs_sent = true;
            send(lua, ctx, st, sig::acs_cleanup());
        }
        if let Some(e) = st.engine.as_ref() {
            e.send(Command::Leave);
        }
        st.voice_state = "left";
        status_event(st);
    }

    // ---------------------------------------------------------------- per frame

    pub(crate) fn step(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        if !enabled() || super::super::world::uses_actor_namespace(ctx) {
            return Ok(());
        }
        let Some(user) = super::super::services::player_user_id_of_local(ctx).filter(|u| *u > 0) else {
            return Ok(());
        };
        let stref = state(lua);
        let changes = {
            let mut st = stref.borrow_mut();
            step_inner(lua, ctx, &mut st, user);
            std::mem::take(&mut st.speaking_changes)
        };
        fire_speaking(lua, &changes);
        Ok(())
    }

    fn step_inner(lua: &Lua, ctx: &WorldRef, st: &mut State, user: i64) {
        if st.user != user {
            // A new local player (first frame, or a new VM after a teleport): clips and any
            // talk belonged to the old one.
            voice_ops::clear_clips();
            let c = carried(user);
            *st = State {
                user,
                since: Some(Instant::now()),
                voice_state: "waiting",
                tokens: EVENTS_PER_SECOND,
                warnings: c.warnings,
                warning_count: c.count,
                warn_on_next_talk: c.warn_on_next_talk,
                ..Default::default()
            };
            if let Some(dir) = crate::voice_rtc::debug_dir() {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let dir = dir.join(format!("rove-voice-{user}-{t}"));
                let _ = std::fs::create_dir_all(&dir);
                st.log = std::fs::File::create(dir.join("voice-events.jsonl")).ok();
                st.debug_dir = Some(dir);
            }
            note(st, "start", json!({"user": user}));
        }
        // Only for an account the voice settings call voice-enabled (the join reads of
        // `voice_chat` primed the answer); the server would refuse anyone else anyway.
        if !st.capability_sent {
            let ready = st.since.is_some_and(|t| t.elapsed() >= CAPABILITY_AFTER);
            let eligible = super::super::voice_chat::cached_enabled(lua, user);
            if ready && eligible == Some(true) && service(ctx).is_some() {
                st.capability_sent = true;
                st.voice_state = "connecting";
                // The real client always sends the WithConfig form (and so gets UserTurnAuthV2).
                // ROVE_VOICE_CAPABILITY_FLAGS overrides the value; "none" sends the plain event.
                let flags = match std::env::var("ROVE_VOICE_CAPABILITY_FLAGS").ok().as_deref() {
                    Some("none") => None,
                    Some(v) => v.parse::<i64>().ok().or(Some(sig::REAL_CLIENT_SESSION_CONFIG_FLAGS)),
                    None => Some(sig::REAL_CLIENT_SESSION_CONFIG_FLAGS),
                };
                st.compress_sdp = flags.is_some_and(|f| f & 0x80 != 0);
                send(lua, ctx, st, sig::capability(flags));
            } else if ready && eligible == Some(false) {
                st.capability_sent = true;
                note(st, "not_eligible", json!({}));
            }
        }
        let queued = std::mem::take(&mut st.queued);
        for o in queued {
            send(lua, ctx, st, o);
        }
        if !st.session_id.is_empty() {
            control_tick(lua, ctx, st);
        }
        if let Some((at, ttl)) = st.turn_at {
            let life = Duration::from_secs(ttl.max(0) as u64);
            if !st.turn_refreshed && life > TURN_REFRESH_BUFFER && at.elapsed() >= life - TURN_REFRESH_BUFFER {
                st.turn_refreshed = true;
                send(lua, ctx, st, Outgoing { event: "UpdateTurnAuthInfoRequest", args: vec![] });
            }
        }
        let events = st.engine.as_ref().map(|e| e.poll()).unwrap_or_default();
        for ev in events {
            engine_event(lua, ctx, st, ev);
        }
        settings_tick(lua, ctx, st);
        talk_tick(lua, ctx, st);
        speakers_event(ctx, st);
        status_event(st);
    }

    fn talk_tick(lua: &Lua, ctx: &WorldRef, st: &mut State) {
        if voice_ops::take_stop() {
            end_talk(lua, ctx, st, EndReason::Stopped);
        }
        let ended = st.talk.tick(now_ms(), st.capture, voice_ops::last_frame_ms());
        if ended.is_some() {
            finish(lua, ctx, st, ended);
            return;
        }
        // Draining push-to-talk takes no more frames.
        if st.talk.current().is_some_and(|c| c.draining() && c.source == Source::Ptt) {
            voice_ops::talk_end();
        }
        if let Some(c) = st.talk.current().cloned() {
            if st.last_tx.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
                st.last_tx = Some(Instant::now());
                let queued = st.capture.map(|c| c.queued_ms).unwrap_or(0);
                let data = json!({"talk_id": c.talk_id, "source": c.source.name(), "talking": !c.draining(), "played_ms": c.played_ms,
                                  "queued_ms": queued, "rms_dbfs": (st.self_rms * 10.0).round() / 10.0, "peak_dbfs": (st.self_peak * 10.0).round() / 10.0,
                                  "dropped": voice_ops::dropped_frames()});
                emit(st, "tx", data, false);
            }
        }
    }

    fn engine_event(lua: &Lua, ctx: &WorldRef, st: &mut State, ev: Event) {
        let sid = st.session_id.clone();
        match ev {
            Event::PublishOffer(sdp) => {
                let mut o = sig::publish_offer(&sdp, MuteState::Muted, &sid);
                if st.compress_sdp {
                    o.args[0] = sig::compress_client_sdp(&sdp);
                }
                send(lua, ctx, st, o)
            }
            Event::Candidates { path, candidates, .. } => {
                note(st, "candidates_not_sent", json!({"path": format!("{path:?}"), "count": candidates.len()}));
            }
            Event::SubscribeAnswer { event_tag, sdp } => {
                let mut o = sig::subscribe_answer(event_tag, &sdp, "", &sid);
                if st.compress_sdp {
                    o.args[1] = sig::compress_client_sdp(&sdp);
                }
                send(lua, ctx, st, o)
            }
            Event::FeedStarted { event_tag } => note(st, "first_rtp", json!({"eventTag": event_tag})),
            Event::State { path, state } => {
                if path == sig::ControlPath::Publish {
                    if state == "connected" {
                        if st.pub_connected_at.is_none() {
                            st.pub_connected_at = Some(Instant::now());
                        }
                        if st.voice_state == "connecting" {
                            st.voice_state = "connected";
                        }
                    } else if state == "failed" || state == "closed" {
                        if st.talk.talking() {
                            end_talk(lua, ctx, st, EndReason::Error);
                        }
                        if st.voice_state != "left" {
                            st.voice_state = "failed";
                            emit(st, "error", json!({"code": "voice_publish_failed", "message": format!("The voice connection {state}")}), true);
                        }
                    }
                }
                note(st, "pc_state", json!({"path": format!("{path:?}"), "state": state}))
            }
            Event::Log(s) => note(st, "rtc", json!(s)),
            Event::CullingChannel(open) => {
                st.culling_open = open;
                note(st, "culling_channel", json!(open));
            }
            Event::CullingAck(b) => {
                for (ssrc, _) in st.culling.on_ack(&b) {
                    st.cull_changed.insert(ssrc, Instant::now());
                }
            }
            Event::Capture { queued_ms, sent_frames, rms_dbfs, peak_dbfs, .. } => {
                if st.talk.talking() {
                    st.capture = Some(CaptureReport { queued_ms, sent_frames });
                    st.self_rms = rms_dbfs;
                    st.self_peak = peak_dbfs;
                }
            }
            Event::Peers(peers) => {
                st.speakers = peers;
                st.speakers_changed = true;
            }
        }
    }

    pub(crate) fn receive(lua: &Lua, ctx: &WorldRef, name: &str, args: &[Json]) {
        if !enabled() {
            return;
        }
        let stref = state(lua);
        let mut st = stref.borrow_mut();
        receive_inner(lua, ctx, &mut st, name, args);
    }

    fn receive_inner(lua: &Lua, ctx: &WorldRef, st: &mut State, name: &str, args: &[Json]) {
        let shown = redact_args(name, args);
        note(st, "received", json!({"event": name, "args": shown}));
        let ev = match sig::decode(name, args) {
            Ok(ev) => ev,
            Err(e) => {
                note(st, "decode_failed", json!({"event": name, "error": e}));
                return;
            }
        };
        match ev {
            ServerEvent::Joined { session_id, .. } => {
                st.session_id = session_id;
                if st.voice_state == "waiting" {
                    st.voice_state = "connecting";
                }
                // The server sends no TURN credentials unprompted: ask for them
                // (UpdateTurnAuthInfoRequest, the event the client's TurnAuth operation sends).
                if !st.have_turn && std::env::var("ROVE_VOICE_NO_TURN_REQUEST").is_err() {
                    send(lua, ctx, st, Outgoing { event: "UpdateTurnAuthInfoRequest", args: vec![] });
                }
                if st.engine.is_none() {
                    let secs = std::env::var("ROVE_VOICE_WAV_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
                    match Engine::start(st.debug_dir.clone().map(|d| (d, secs))) {
                        Ok(e) => st.engine = Some(e),
                        Err(e) => {
                            note(st, "engine_failed", json!(e.to_string()));
                            st.voice_state = "failed";
                            emit(st, "error", json!({"code": "voice_engine_failed", "message": e.to_string()}), true);
                        }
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
                    send(lua, ctx, st, Outgoing { event: "UpdateTurnAuthInfoRequest", args: vec![] });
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
                send(lua, ctx, st, sig::stream_switch_ack(event_tag, &sid));
            }
            ServerEvent::SetupFailed { .. } | ServerEvent::TurnAuthFailed { .. } | ServerEvent::Migration { .. } | ServerEvent::RetryJoin { .. } => {
                // No automatic rejoin: stop talking, leave and stay out.
                if st.talk.talking() {
                    end_talk(lua, ctx, st, EndReason::Error);
                }
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::Leave);
                }
                st.voice_state = "failed";
                let kind = if name == "VoiceMigration" { "migration" } else { "setup_failed" };
                warn(st, kind, &format!("Voice stopped: the server sent {name}; Rove does not rejoin voice by itself"), json!({"roblox": {"event": name}}));
            }
            ServerEvent::MuteStatus { user_id, muted, .. } => {
                if muted {
                    st.remote_muted.insert(user_id);
                } else {
                    st.remote_muted.remove(&user_id);
                }
                if user_id == st.user {
                    // Our own player muted by the server without Rove asking (not the echo
                    // of Rove's own mute within a second): stop now and wait for an unmute.
                    let echo = st.own_mute_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1));
                    if muted && !echo && (st.talk.talking() || !st.talk.server_muted()) {
                        let ended = st.talk.server_mute(now_ms());
                        let roblox = json!({"roblox": {"event": "VoiceChatplayerMuteStatusChangedEvent", "userId": user_id, "muted": true}});
                        finish_warned(lua, ctx, st, ended, |st| warn(st, "server_muted", "The game server muted you in voice chat", roblox));
                    } else if !muted {
                        st.talk.server_unmute();
                    }
                    status_event(st);
                }
                st.speakers_changed = true;
            }
            ServerEvent::SampleTagged { tag, value } => {
                // Delivered to scripts too (remotes.rs fires it); Rove never sends the
                // ClientToServer form.
                warn(st, "server_tag", "The voice server tagged a sample", json!({"raw": {"tag": tag, "value": value}, "roblox": {"event": "VoiceChatSampleTaggedEventServerToClient", "tag": tag, "value": value}}));
            }
            ServerEvent::MuteStateServer { muted } => {
                // s2 (28 Dec): this follows other players' own mute changes, so it is
                // recorded, not obeyed as an order about our microphone.
                note(st, "mute_state_server", json!({"muted": muted}));
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- live requests

    fn new_talk_id() -> String {
        let mut b = [0u8; 8];
        let _ = getrandom_fill(&mut b);
        format!("t_{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
    }

    fn getrandom_fill(b: &mut [u8]) -> std::io::Result<()> {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(b)).or_else(|_| {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            for (i, x) in b.iter_mut().enumerate() {
                *x = (t >> (i * 8 % 64)) as u8 ^ (i as u8).wrapping_mul(151);
            }
            Ok(())
        })
    }

    fn talk_id_arg(args: &Json) -> Result<String, String> {
        match args.get("talk_id").and_then(Json::as_str) {
            Some(id) if voice_ops::valid_talk_id(id) => Ok(id.to_owned()),
            Some(_) => Err("bad_request: A talk_id looks like t_ and up to 62 letters, digits, _ or -".into()),
            None => Ok(new_talk_id()),
        }
    }

    /// Play a stored clip (the API, the web app's soundboard, or a script's buffer).
    fn play(lua: &Lua, ctx: &WorldRef, st: &mut State, clip_id: &str, pcm: Arc<Vec<i16>>, talk_id: &str, source: Source) -> Result<Json, String> {
        let duration_ms = (pcm.len() / 48) as u32;
        let (_, warning) = start_talk(lua, ctx, st, source, talk_id, Some((clip_id, duration_ms)), None).map_err(|r| r.wire())?;
        voice_ops::set_playing(Some(clip_id));
        if let Some(e) = st.engine.as_ref() {
            e.send(Command::PushClip(pcm));
        }
        status_event(st);
        let mut r = json!({"talk_id": talk_id, "duration_ms": duration_ms});
        if let Some(w) = warning {
            r["warning"] = w;
        }
        Ok(r)
    }

    pub(crate) fn request(lua: &Lua, ctx: &WorldRef, verb: &str, args: &Json) -> Result<Json, String> {
        let data = if !enabled() {
            match verb {
                "status" => off_status(),
                "stop" => json!({"stopped": false}),
                "events" => json!([]),
                "clip_drop" | "scripts" => json!({}),
                _ => return Err(UNAVAILABLE.into()),
            }
        } else {
            let stref = state(lua);
            let mut st = stref.borrow_mut();
            request_inner(lua, ctx, &mut st, verb, args)?
        };
        Ok(json!({"ok": true, "values": [], "data": data}))
    }

    fn request_inner(lua: &Lua, ctx: &WorldRef, st: &mut State, verb: &str, args: &Json) -> Result<Json, String> {
        if st.user == 0 && !matches!(verb, "status" | "stop" | "events" | "clip_drop" | "scripts") {
            return Err("voice_not_connected: The game hasn't loaded a local player yet".into());
        }
        Ok(match verb {
            "status" => {
                if st.user == 0 {
                    let mut s = off_status();
                    s["state"] = json!("waiting");
                    s["enabled"] = json!(true);
                    s
                } else {
                    status(st)
                }
            }
            "events" => Json::Array(st.outbox.drain(..).collect()),
            "play" => {
                let clip_id = args.get("clip").and_then(Json::as_str).ok_or("bad_request: play needs a clip")?.to_owned();
                let talk_id = talk_id_arg(args)?;
                let pcm = voice_ops::clip(&clip_id).ok_or("voice_clip_missing: That clip isn't on this client; send it again")?;
                play(lua, ctx, st, &clip_id, pcm, &talk_id, Source::Clip)?
            }
            "ptt_start" => {
                let talk_id = talk_id_arg(args)?;
                // No cap of Rove's own: only one the caller asks for itself.
                let max_ms = args.get("max_ms").and_then(Json::as_u64).filter(|m| *m > 0);
                let (steps, warning) = start_talk(lua, ctx, st, Source::Ptt, &talk_id, None, max_ms).map_err(|r| r.wire())?;
                if !steps.is_empty() {
                    voice_ops::talk_begin(&talk_id);
                }
                status_event(st);
                let mut r = json!({"talk_id": talk_id, "max_ms": st.talk.current().and_then(|c| c.max_ms)});
                if let Some(w) = warning {
                    r["warning"] = w;
                }
                r
            }
            "ptt_stop" => {
                let talk_id = args.get("talk_id").and_then(Json::as_str).unwrap_or("");
                let cur = st.talk.current().filter(|c| c.source == Source::Ptt && (talk_id.is_empty() || c.talk_id == talk_id)).map(|c| c.played_ms);
                if cur.is_some() {
                    voice_ops::talk_end();
                    end_talk(lua, ctx, st, EndReason::Released);
                }
                json!({"played_ms": cur.unwrap_or(0)})
            }
            "stop" => {
                let talking = st.talk.talking();
                if let Some(reason) = args.get("reason").and_then(Json::as_str) {
                    note(st, "stop", json!({"reason": reason.chars().take(64).collect::<String>()}));
                }
                end_talk(lua, ctx, st, EndReason::Stopped);
                json!({"stopped": talking})
            }
            "clip_drop" => {
                if let Some(c) = args.get("clip").and_then(Json::as_str) {
                    voice_ops::clip_drop(c);
                }
                status_event(st);
                json!({})
            }
            "scripts" => {
                let allow = args.get("allow").and_then(Json::as_bool).ok_or("bad_request: scripts needs allow: true or false")?;
                st.talk.scripts_may_talk = allow;
                if !allow && st.talk.current().is_some_and(|c| c.source == Source::Script) {
                    end_talk(lua, ctx, st, EndReason::Stopped);
                }
                status_event(st);
                json!({"scripts_may_talk": allow})
            }
            "ack_ban" => {
                if !st.settings.as_ref().is_some_and(|s| s.banned) {
                    return Err("voice_not_banned: Roblox hasn't suspended voice on this account".into());
                }
                let Some((_, reader)) = super::super::client_data::award_reader(lua) else {
                    return Err("voice_unavailable: No account on this client".into());
                };
                let _ = std::thread::Builder::new().name("rove-voice-ack-ban".into()).spawn(move || {
                    let _ = reader.voice_post(super::super::voice_chat::INFORMED_OF_BAN, &json!({"informedOfBan": true}));
                });
                note(st, "ack_ban", json!({}));
                json!({})
            }
            "leave" => {
                end_talk(lua, ctx, st, EndReason::Left);
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::Leave);
                }
                st.voice_state = "left";
                status_event(st);
                json!({})
            }
            _ => return Err(format!("bad_request: Unknown voice request voice.{verb}")),
        })
    }

    // ---------------------------------------------------------------- executor library

    const SCRIPTS_OFF: &str = "Scripts can't talk on this client; turn it on in the Voice tab";
    /// Memory safety for a script's WAV (the same 50 MiB as an upload).
    const MAX_SCRIPT_FILE: usize = 50 * 1024 * 1024;
    /// A clip is at most 10 minutes; 30 s more leaves room for the silence trimmed.
    const MAX_SCRIPT_INPUT_SECS: u64 = 630;

    fn lua_err(msg: impl Into<String>) -> mlua::Error {
        mlua::Error::RuntimeError(msg.into())
    }

    fn speaking_handlers(lua: &Lua) -> mlua::Result<mlua::Table> {
        let reg: Option<mlua::Table> = lua.named_registry_value("rove_voice_speaking")?;
        match reg {
            Some(t) => Ok(t),
            None => {
                let t = lua.create_table()?;
                lua.set_named_registry_value("rove_voice_speaking", &t)?;
                Ok(t)
            }
        }
    }

    fn fire_speaking(lua: &Lua, changes: &[(i64, bool)]) {
        if changes.is_empty() {
            return;
        }
        let Ok(handlers) = speaking_handlers(lua) else { return };
        let fns: Vec<mlua::Function> = handlers.pairs::<Value, mlua::Function>().filter_map(|p| p.ok().map(|(_, f)| f)).collect();
        for (user, speaking) in changes {
            for f in &fns {
                if let Ok(th) = lua.create_thread(f.clone()) {
                    let _ = th.resume::<()>((*user, *speaking));
                }
            }
        }
    }

    /// The executor's `voice` library (executor environment only; installed only on a
    /// worker with voice on). DESIGN §1.7.
    pub(crate) fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        if !enabled() {
            return Ok(());
        }
        let globals = lua.globals();
        let lib = lua.create_table()?;
        macro_rules! reader {
            ($name:literal, $body:expr) => {{
                let f = lua.create_function(move |lua, ()| {
                    let s = state(lua);
                    let st = s.try_borrow().map_err(|_| lua_err("voice is busy; try again"))?;
                    let body: &dyn Fn(&Lua, &State) -> mlua::Result<Value> = &$body;
                    body(lua, &st)
                })?;
                super::super::closures::mark_executor_closure(lua, &f)?;
                lib.set($name, f)?;
            }};
        }
        reader!("isconnected", |_, st: &State| Ok(Value::Boolean(conditions(st).connected)));
        reader!("iseligible", |_, st: &State| Ok(st.settings.as_ref().map(|s| Value::Boolean(s.enabled)).unwrap_or(Value::Nil)));
        reader!("istalking", |_, st: &State| Ok(Value::Boolean(st.talk.talking())));
        reader!("state", |lua: &Lua, st: &State| {
            let mut s = if st.user == 0 { off_status() } else { status(st) };
            if let Json::Object(m) = &mut s {
                m.remove("clips");
            }
            super::super::values::from_json(lua, &s)
        });
        let names_ctx = ctx.clone();
        let names_of = move || player_names(&names_ctx);
        let speakers = lua.create_function(move |lua, ()| {
            let s = state(lua);
            let st = s.try_borrow().map_err(|_| lua_err("voice is busy; try again"))?;
            let names = names_of();
            let t = lua.create_table()?;
            for (i, p) in st.speakers.iter().enumerate() {
                let row = lua.create_table()?;
                row.set("UserId", p.user_id)?;
                row.set("Name", names.get(&p.user_id).cloned().unwrap_or_default())?;
                row.set("Speaking", p.speaking)?;
                row.set("Level", p.rms_dbfs)?;
                t.set(i + 1, row)?;
            }
            Ok(Value::Table(t))
        })?;
        super::super::closures::mark_executor_closure(lua, &speakers)?;
        lib.set("speakers", speakers)?;
        for name in ["stop", "mute"] {
            let f = lua.create_function(|lua, ()| {
                voice_ops::stop_now();
                let s = state(lua);
                let talking = s.try_borrow().map(|st| st.talk.talking()).unwrap_or(false);
                Ok(talking)
            })?;
            super::super::closures::mark_executor_closure(lua, &f)?;
            lib.set(name, f)?;
        }
        let play_ctx = ctx.clone();
        let play = lua.create_function(move |lua, src: Value| {
            let ctx = play_ctx.clone();
            {
                let s = state(lua);
                let st = s.try_borrow().map_err(|_| lua_err("voice is busy; try again"))?;
                if !st.talk.scripts_may_talk {
                    return Err(lua_err(SCRIPTS_OFF));
                }
            }
            let pcm: Vec<i16> = match src {
                Value::String(path) => {
                    let path = path.to_str()?.to_string();
                    if !path.to_ascii_lowercase().ends_with(".wav") {
                        return Err(lua_err("voice.play takes a .wav file in the workspace or a buffer of 48 kHz mono 16-bit samples"));
                    }
                    let readfile: mlua::Function = lua.globals().get("readfile")?;
                    let bytes: mlua::LuaString = readfile.call(path)?;
                    let bytes = bytes.as_bytes();
                    if bytes.len() > MAX_SCRIPT_FILE {
                        return Err(lua_err("voice.play: the file is over 50 MiB"));
                    }
                    let (samples, rate, ch) = voice_dsp::read_wav(&bytes).map_err(|e| lua_err(format!("voice.play: {e}")))?;
                    // Before resampling: a low-rate file under 10 MiB can hold hours, which
                    // would take gigabytes and stall the game at 48 kHz. 630 s leaves room
                    // for the silence normalize_clip trims; it still caps the clip at 10 minutes.
                    let frames = samples.len() / (ch.max(1) as usize);
                    if frames as u64 > rate as u64 * MAX_SCRIPT_INPUT_SECS {
                        return Err(lua_err(format!("voice.play: the file is over {MAX_SCRIPT_INPUT_SECS} s; a clip is at most 10 minutes")));
                    }
                    let mono = voice_dsp::to_mono_48k(&samples, rate, ch);
                    voice_dsp::normalize_clip(&mono).map_err(|e| lua_err(format!("voice.play: {e}")))?.0
                }
                Value::Buffer(b) => {
                    let raw = b.to_vec();
                    if raw.len() % 2 != 0 || raw.len() / 2 > voice_dsp::MAX_CLIP_SAMPLES {
                        return Err(lua_err("voice.play: a buffer holds whole 16-bit samples, at most 10 minutes at 48 kHz"));
                    }
                    let f: Vec<f32> = raw.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
                    voice_dsp::normalize_clip(&f).map_err(|e| lua_err(format!("voice.play: {e}")))?.0
                }
                _ => return Err(lua_err("voice.play takes a .wav file in the workspace or a buffer of 48 kHz mono 16-bit samples")),
            };
            let s = state(lua);
            let mut st = s.try_borrow_mut().map_err(|_| lua_err("voice is busy; try again"))?;
            if st.user == 0 {
                return Err(lua_err("voice_not_connected: not in voice yet"));
            }
            let talk_id = new_talk_id();
            match play(lua, &ctx, &mut st, "script", Arc::new(pcm), &talk_id, Source::Script) {
                Ok(_) => Ok(talk_id),
                Err(e) => Err(lua_err(e)),
            }
        })?;
        super::super::closures::mark_executor_closure(lua, &play)?;
        lib.set("play", play)?;
        // voice.Speaking: Connect(function(userId, speaking)) -> {Disconnect}
        let signal = lua.create_table()?;
        let connect = lua.create_function(|lua, (_self, f): (Value, mlua::Function)| {
            let handlers = speaking_handlers(lua)?;
            let key = lua.create_table()?;
            handlers.set(key.clone(), f)?;
            let conn = lua.create_table()?;
            let disconnect = lua.create_function(move |lua, _: Value| {
                speaking_handlers(lua)?.set(key.clone(), Value::Nil)?;
                Ok(())
            })?;
            conn.set("Disconnect", disconnect)?;
            Ok(conn)
        })?;
        super::super::closures::mark_executor_closure(lua, &connect)?;
        signal.set("Connect", connect)?;
        lib.set("Speaking", signal)?;
        lib.set_readonly(true);
        globals.set("voice", lib)?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::Ordering;

        struct Guard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
        impl Drop for Guard {
            fn drop(&mut self) {
                voice_ops::FORCE_ENABLED.store(false, Ordering::Release);
                voice_ops::test_reset();
            }
        }

        fn on() -> Guard {
            let g = voice_ops::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            voice_ops::FORCE_ENABLED.store(true, Ordering::Release);
            voice_ops::test_reset();
            *CARRY.lock().unwrap() = None;
            Guard(g)
        }

        /// A session in voice: settings say voice-enabled, the publisher is up, an engine
        /// stands in (no libwebrtc), and VoiceChatService is absent so every event Rove
        /// sends waits in `queued` where the test reads it.
        fn connected() -> State {
            State {
                user: 19,
                voice_state: "connected",
                session_id: "sid".into(),
                pub_connected_at: Some(Instant::now()),
                settings: Some(Settings { at: Instant::now(), enabled: true, banned: false, until: Json::Null, reason: Json::Null }),
                tokens: EVENTS_PER_SECOND,
                fake_engine: true,
                ..Default::default()
            }
        }

        fn req(lua: &Lua, ctx: &WorldRef, st: &mut State, verb: &str, args: Json) -> Result<Json, String> {
            request_inner(lua, ctx, st, verb, &args)
        }

        fn sent(st: &mut State) -> Vec<(String, Json)> {
            st.queued.drain(..).map(|o| (o.event.to_owned(), Json::Array(o.args))).collect()
        }

        fn events(st: &mut State, ty: &str) -> Vec<Json> {
            st.outbox.iter().filter(|e| e["type"] == ty).cloned().collect()
        }

        /// Roblox's words go out before the end and the status they explain.
        fn warned_before_end(st: &State) {
            let at = |ty: &str| st.outbox.iter().position(|e| e["type"] == ty);
            let (w, end) = (at("warning").expect("a warning"), at("tx_end").expect("an end"));
            assert!(w < end, "warning at {w}, tx_end at {end}");
            if let Some(state) = at("state") {
                assert!(w < state, "warning at {w}, state at {state}");
            }
        }

        fn setup() -> (Lua, WorldRef) {
            super::super::super::editable_tests::setup().unwrap()
        }

        #[test]
        fn without_an_engine_nothing_talks() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = State { user: 19, voice_state: "connecting", tokens: 10.0, ..Default::default() };
            let s = req(&lua, &ctx, &mut st, "status", json!({})).unwrap();
            assert_eq!((s["state"].clone(), s["talking"].clone(), s["eligible"].clone()), (json!("connecting"), json!(false), Json::Null));
            assert!(req(&lua, &ctx, &mut st, "play", json!({"clip":"c_0123456789ab"})).unwrap_err().starts_with("voice_clip_missing"));
            voice_ops::test_store("c_0123456789ab", &[100; 4800]);
            assert!(req(&lua, &ctx, &mut st, "play", json!({"clip":"c_0123456789ab"})).unwrap_err().starts_with("voice_unavailable"));
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({})).unwrap_err().starts_with("voice_unavailable"));
            assert_eq!(req(&lua, &ctx, &mut st, "stop", json!({})).unwrap(), json!({"stopped": false}));
            assert!(req(&lua, &ctx, &mut st, "ack_ban", json!({})).unwrap_err().starts_with("voice_not_banned"));
            assert_eq!(req(&lua, &ctx, &mut st, "scripts", json!({"allow": true})).unwrap(), json!({"scripts_may_talk": true}));
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"bad id"})).unwrap_err().starts_with("bad_request"));
            assert!(sent(&mut st).is_empty(), "nothing was sent to the server");
        }

        #[test]
        fn a_clip_unmutes_plays_and_mutes_in_the_real_clients_order() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            voice_ops::test_store("c_0123456789ab", &[1000; 9600]);
            let r = req(&lua, &ctx, &mut st, "play", json!({"clip":"c_0123456789ab","talk_id":"t_one"})).unwrap();
            assert_eq!(r, json!({"talk_id":"t_one","duration_ms":200}));
            let out = sent(&mut st);
            let names: Vec<&str> = out.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, ["PublishStateChange", "VoiceChatPlayerMuteStateChangedClientToServer"]);
            assert_eq!(out[0].1[0]["$enum"]["name"], "Unmuted");
            assert_eq!(out[0].1[1], "sid");
            assert_eq!(out[1].1[0]["$enum"]["name"], "Unmuted");
            assert_eq!(req(&lua, &ctx, &mut st, "status", json!({})).unwrap()["source"], "clip");
            // The engine reports the clip fed (20 frames of 10 ms) and the queue empty.
            st.capture = Some(CaptureReport { queued_ms: 200, sent_frames: 5 });
            talk_tick(&lua, &ctx, &mut st);
            st.capture = Some(CaptureReport { queued_ms: 0, sent_frames: 25 });
            talk_tick(&lua, &ctx, &mut st);
            assert!(st.talk.current().unwrap().draining());
            std::thread::sleep(Duration::from_millis(220));
            talk_tick(&lua, &ctx, &mut st);
            assert!(!st.talk.talking());
            let out = sent(&mut st);
            let names: Vec<&str> = out.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, ["PublishStateChange", "VoiceChatPlayerMuteStateChangedClientToServer"]);
            assert!(out.iter().all(|(_, a)| a[0]["$enum"]["name"] == "Muted"));
            let end = events(&mut st, "tx_end");
            assert_eq!((end[0]["reason"].clone(), end[0]["played_ms"].clone()), (json!("done"), json!(200)));
            assert!(!events(&mut st, "tx").is_empty());
        }

        #[test]
        fn the_mic_toggle_sets_active_and_syncs_it_through_set_user_active() {
            let _g = on();
            let snapshot = json!({"version":1,"sequence":0,"persistent":true,"local_player":"me",
                "services":{"Players":"players","RobloxReplicatedStorage":"rrs"},
                "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
                    {"id":"players","class_name":"Players","name":"Players","parent":"game","server_owned":true,"properties":{}},
                    {"id":"me","class_name":"Player","name":"Me","parent":"players","server_owned":true,"properties":{"UserId":19}},
                    {"id":"adi","class_name":"AudioDeviceInput","name":"AudioDeviceInput","parent":"me","server_owned":true,"properties":{"Active":false,"Muted":false}},
                    {"id":"rrs","class_name":"RobloxReplicatedStorage","name":"RobloxReplicatedStorage","parent":"game","server_owned":true,"properties":{}},
                    {"id":"sua","class_name":"RemoteEvent","name":"SetUserActive","parent":"rrs","server_owned":true,"properties":{}}]});
            let ctx = std::rc::Rc::new(std::cell::RefCell::new(super::super::super::world::World::from_snapshot(&snapshot, None).unwrap()));
            let lua = Lua::new();
            super::super::super::install_bindings(&lua, &ctx).unwrap();
            let mut st = connected();
            run_steps(&lua, &ctx, &mut st, &[Step::DeviceMuted(false)]);
            run_steps(&lua, &ctx, &mut st, &[Step::DeviceMuted(true)]);
            let fired = ctx.borrow().effects["remote_server_events"].clone();
            assert_eq!(fired, json!([{"node":"sua","arguments":[true]},{"node":"sua","arguments":[false]}]), "{fired}");
            // Muted is the game's: never touched.
            assert_eq!(super::super::super::world::stored_property(&ctx, "adi", "Muted"), Some(json!(false)));
            // No remote (not a voice place on the new audio API): nothing fired, no error.
            let (lua2, ctx2) = setup();
            assert_eq!(set_user_active(&lua2, &ctx2, true), Ok(false));
        }

        #[test]
        fn the_input_thread_stop_mutes_on_the_next_frame() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_p"})).unwrap();
            sent(&mut st);
            voice_ops::handle(&json!({"op":"voice_stop","id":1}));
            talk_tick(&lua, &ctx, &mut st);
            assert!(!st.talk.talking());
            let names: Vec<String> = sent(&mut st).into_iter().map(|(n, _)| n).collect();
            assert_eq!(names, ["PublishStateChange", "VoiceChatPlayerMuteStateChangedClientToServer"]);
            assert_eq!(events(&mut st, "tx_end")[0]["reason"], "stopped");
        }

        #[test]
        fn a_stop_from_before_a_play_does_not_mute_it() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            voice_ops::test_store("c_0123456789ab", &[1000; 48_000]);
            // Stop pressed while nothing talks (stdin), then play in the same frame.
            voice_ops::handle(&json!({"op":"voice_stop","id":1}));
            req(&lua, &ctx, &mut st, "play", json!({"clip":"c_0123456789ab"})).unwrap();
            talk_tick(&lua, &ctx, &mut st);
            assert!(st.talk.talking(), "the earlier stop muted the new clip");
            assert!(events(&mut st, "tx_end").is_empty());
            // A stop after the play still ends it.
            voice_ops::handle(&json!({"op":"voice_stop","id":2}));
            talk_tick(&lua, &ctx, &mut st);
            assert!(!st.talk.talking());
            assert_eq!(events(&mut st, "tx_end")[0]["reason"], "stopped");
        }

        #[test]
        fn a_new_talk_replaces_the_one_playing_without_a_mute() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            voice_ops::test_store("c_0123456789ab", &[1000; 48_000]);
            voice_ops::test_store("c_bbbbbbbbbbbb", &[1000; 9_600]);
            req(&lua, &ctx, &mut st, "play", json!({"clip":"c_0123456789ab","talk_id":"t_a"})).unwrap();
            sent(&mut st);
            // Straight away, again and again: no spacing, no budget.
            req(&lua, &ctx, &mut st, "play", json!({"clip":"c_bbbbbbbbbbbb","talk_id":"t_b"})).unwrap();
            assert!(sent(&mut st).is_empty(), "the microphone stayed open: no mute or unmute events");
            assert_eq!(events(&mut st, "tx_end")[0], json!({"type":"tx_end","talk_id":"t_a","source":"clip","played_ms":0,"reason":"replaced"}));
            let r = req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_p"})).unwrap();
            assert_eq!(r["max_ms"], Json::Null, "push-to-talk has no cap of Rove's own");
            assert_eq!(st.talk.current().unwrap().source, Source::Ptt);
            for i in 0..20 {
                req(&lua, &ctx, &mut st, "play", json!({"clip":"c_bbbbbbbbbbbb","talk_id":format!("t_r{i}")})).unwrap();
            }
            assert_eq!(st.talk.current().unwrap().talk_id, "t_r19");
            assert!(sent(&mut st).is_empty());
            let s = req(&lua, &ctx, &mut st, "status", json!({})).unwrap();
            assert!(s.get("airtime_left_ms").is_none() && s.get("locked").is_none(), "{s}");
        }

        #[test]
        fn warnings_carry_over_to_the_next_vm_of_the_account() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            receive_inner(&lua, &ctx, &mut st, "VoiceChatplayerMuteStatusChangedEvent", &[json!(19), json!(true), json!("sid")]);
            assert_eq!(st.warnings.len(), 1);
            let c = carried(19);
            assert_eq!((c.warnings.len(), c.count, c.warn_on_next_talk), (1, 1, true));
            assert_eq!(c.warnings[0]["kind"], "server_muted");
            assert!(carried(20).warnings.is_empty(), "another account starts clean");
        }

        #[test]
        fn a_ban_answer_stops_the_talk_and_warns_without_a_lock() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_b"})).unwrap();
            sent(&mut st);
            st.outbox.clear();
            let slot: Pending<Option<Json>> = Arc::new(Mutex::new(Some(Some(json!({"isVoiceEnabled": false, "isBanned": true, "bannedUntil": {"Seconds": 1}, "banReason": 7})))));
            st.settings_pending = Some(slot);
            settings_tick(&lua, &ctx, &mut st);
            assert!(!st.talk.talking());
            assert_eq!(events(&mut st, "tx_end")[0]["reason"], "banned");
            warned_before_end(&st);
            let w = events(&mut st, "warning");
            assert_eq!(w.len(), 1);
            assert_eq!((w[0]["kind"].clone(), w[0]["reason"].clone()), (json!("voice_banned"), json!(7)));
            assert_eq!(w[0]["roblox"], json!({"isBanned": true, "bannedUntil": {"Seconds": 1}, "banReason": 7}));
            assert!(w[0]["at"].as_u64().unwrap() > 1_700_000_000_000);
            // The older notice form goes out too.
            assert_eq!(events(&mut st, "notice")[0]["kind"], "voice_banned");
            assert!(sent(&mut st).iter().any(|(n, a)| n == "VoiceChatPlayerMuteStateChangedClientToServer" && a[0]["$enum"]["name"] == "Muted"));
            // While Roblox says banned it can't transmit (Roblox's state), and that is
            // warned about once, not on every try.
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({})).unwrap_err().starts_with("voice_banned"));
            assert_eq!(events(&mut st, "warning").len(), 1);
            let s = req(&lua, &ctx, &mut st, "status", json!({})).unwrap();
            assert_eq!((s["banned"].clone(), s["warnings"][0]["kind"].clone(), s["warning_count"].clone()), (json!(true), json!("voice_banned"), json!(1)));
            // The person saw the warning: only now is informed-of-ban posted (no account here).
            assert!(req(&lua, &ctx, &mut st, "ack_ban", json!({})).unwrap_err().starts_with("voice_unavailable"));
            // Roblox lifts it: talking works at once, and the first talk shows the warning again.
            st.settings_pending = Some(Arc::new(Mutex::new(Some(Some(json!({"isVoiceEnabled": true, "isBanned": false}))))));
            settings_tick(&lua, &ctx, &mut st);
            let r = req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_c"})).unwrap();
            assert_eq!((r["warning"]["kind"].clone(), r["warning"]["repeat"].clone(), r["warning"]["talk_id"].clone()), (json!("voice_banned"), json!(true), json!("t_c")));
            assert_eq!(events(&mut st, "warning").len(), 2);
            // Only the first talk after it.
            req(&lua, &ctx, &mut st, "ptt_stop", json!({})).unwrap();
            st.talk.end(now_ms(), EndReason::Stopped);
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_d"})).unwrap().get("warning").is_none());
        }

        #[test]
        fn removal_from_voice_sends_acs_cleanup_once_leaves_and_warns() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_m"})).unwrap();
            sent(&mut st);
            st.outbox.clear();
            for _ in 0..2 {
                st.settings = Some(Settings { at: Instant::now(), enabled: true, banned: false, until: Json::Null, reason: Json::Null });
                st.settings_pending = Some(Arc::new(Mutex::new(Some(Some(json!({"isVoiceEnabled": false, "isBanned": false}))))));
                settings_tick(&lua, &ctx, &mut st);
            }
            let names: Vec<String> = sent(&mut st).into_iter().map(|(n, _)| n).collect();
            assert_eq!(names.iter().filter(|n| *n == "ACSCleanup").count(), 1, "{names:?}");
            assert_eq!(st.voice_state, "left");
            assert_eq!(events(&mut st, "tx_end")[0]["reason"], "moderated");
            warned_before_end(&st);
            let w = events(&mut st, "warning");
            assert_eq!((w[0]["kind"].clone(), w[0]["message"].clone()), (json!("moderated"), json!("Roblox removed this account from voice chat")));
            assert_eq!(w[0]["roblox"]["isVoiceEnabled"], false);
            // Roblox turned voice off for the account (its doing, not a Rove lock): a talk
            // can't go until Roblox turns it on again.
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({})).unwrap_err().starts_with("voice_not_eligible"));
        }

        #[test]
        fn server_mutes_of_our_own_player_stop_talks_until_unmuted_and_warn() {
            let _g = on();
            let (lua, ctx) = setup();
            let mut st = connected();
            req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_s"})).unwrap();
            // The broadcast ServerToClient mute state is not an order about our microphone.
            receive_inner(&lua, &ctx, &mut st, "VoiceChatPlayerMuteStateChangedServerToClient", &[json!(1)]);
            assert!(st.talk.talking());
            // Another player's mute changes nothing for us.
            receive_inner(&lua, &ctx, &mut st, "VoiceChatplayerMuteStatusChangedEvent", &[json!(77), json!(true), json!("sid")]);
            assert!(st.talk.talking());
            st.outbox.clear();
            receive_inner(&lua, &ctx, &mut st, "VoiceChatplayerMuteStatusChangedEvent", &[json!(19), json!(true), json!("sid")]);
            assert!(!st.talk.talking());
            assert_eq!(events(&mut st, "tx_end")[0]["reason"], "server_muted");
            warned_before_end(&st);
            let w = events(&mut st, "warning");
            assert_eq!((w[0]["kind"].clone(), w[0]["roblox"]["muted"].clone()), (json!("server_muted"), json!(true)));
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({})).unwrap_err().starts_with("voice_server_muted"));
            assert_eq!(req(&lua, &ctx, &mut st, "status", json!({})).unwrap()["server_muted"], true);
            receive_inner(&lua, &ctx, &mut st, "VoiceChatplayerMuteStatusChangedEvent", &[json!(19), json!(false), json!("sid")]);
            // No wait after an unmute, and the talk carries the warning again.
            let r = req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_t"})).unwrap();
            assert_eq!((r["warning"]["kind"].clone(), r["warning"]["repeat"].clone()), (json!("server_muted"), json!(true)));
            // Muted again and again: every time a warning, never a lock.
            for _ in 0..4 {
                // (Not within a second of Rove's own mute, which would be its echo.)
                st.own_mute_at = None;
                receive_inner(&lua, &ctx, &mut st, "VoiceChatplayerMuteStatusChangedEvent", &[json!(19), json!(true), json!("sid")]);
                receive_inner(&lua, &ctx, &mut st, "VoiceChatplayerMuteStatusChangedEvent", &[json!(19), json!(false), json!("sid")]);
            }
            assert!(req(&lua, &ctx, &mut st, "ptt_start", json!({"talk_id":"t_u"})).is_ok());
            receive_inner(&lua, &ctx, &mut st, "VoiceChatSampleTaggedEventServerToClient", &[json!(3), json!("x")]);
            let tag = events(&mut st, "warning").into_iter().find(|n| n["kind"] == "server_tag").unwrap();
            assert_eq!(tag["raw"], json!({"tag": 3, "value": "x"}));
            assert!(!sent(&mut st).iter().any(|(n, _)| n == "VoiceChatSampleTaggedEventClientToServer"));
            let s = req(&lua, &ctx, &mut st, "status", json!({})).unwrap();
            assert_eq!(s["warnings"].as_array().unwrap().len(), 5, "the status shows the newest five");
            assert_eq!(s["warnings"][4]["kind"], "server_tag");
        }

        #[test]
        fn events_are_rate_limited_but_never_the_important_ones() {
            let _g = on();
            let mut st = connected();
            for i in 0..40 {
                emit(&mut st, "tx", json!({"n": i}), false);
            }
            assert!(st.outbox.len() <= 11, "{}", st.outbox.len());
            for _ in 0..5 {
                emit(&mut st, "notice", json!({"kind":"server_muted"}), true);
            }
            assert_eq!(events(&mut st, "notice").len(), 5);
        }

        #[test]
        fn scripts_may_talk_only_when_the_user_allows_it() {
            let _g = on();
            let (lua, ctx) = setup();
            *state(&lua).borrow_mut() = connected();
            install(&lua, &ctx).unwrap();
            let play = "local b = buffer.create(9600) for i = 0, 4799 do buffer.writei16(b, i * 2, (i % 40 < 20) and 3000 or -3000) end return voice.play(b)";
            let r: mlua::Result<String> = lua.load(play).eval();
            assert!(r.unwrap_err().to_string().contains("Scripts can't talk"));
            assert!(!lua.load("return voice.istalking()").eval::<bool>().unwrap());
            assert!(lua.load("return voice.isconnected()").eval::<bool>().unwrap());
            assert!(lua.load("return voice.iseligible()").eval::<bool>().unwrap());
            state(&lua).borrow_mut().talk.scripts_may_talk = true;
            let id: String = lua.load(play).eval().unwrap();
            assert!(id.starts_with("t_"));
            assert!(lua.load("return voice.istalking()").eval::<bool>().unwrap());
            assert_eq!(lua.load("return voice.state().source").eval::<String>().unwrap(), "script");
            lua.load("voice.stop()").exec().unwrap();
            {
                let s = state(&lua);
                let mut st = s.borrow_mut();
                talk_tick(&lua, &ctx, &mut st);
                assert!(!st.talk.talking());
            }
            let n: i64 = lua.load("local n = 0 local c = voice.Speaking:Connect(function(u, s) n = n + 1 end) c:Disconnect() return n").eval().unwrap();
            assert_eq!(n, 0);
        }

        #[test]
        fn a_long_low_rate_wav_is_refused_before_resampling() {
            let _g = on();
            let (lua, ctx) = setup();
            *state(&lua).borrow_mut() = connected();
            state(&lua).borrow_mut().talk.scripts_may_talk = true;
            install(&lua, &ctx).unwrap();
            // 2 hours of 8-bit mono at 1 kHz is 7.2 MB: under the 50 MiB file cap, but 345 M
            // samples at 48 kHz.
            let (rate, n) = (1_000u32, 7_200_000u32);
            let mut wav = Vec::new();
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + n).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&rate.to_le_bytes());
            wav.extend_from_slice(&rate.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&8u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&n.to_le_bytes());
            wav.extend((0..n).map(|i| if i % 4 < 2 { 160u8 } else { 96u8 }));
            let bytes = lua.create_string(&wav).unwrap();
            lua.globals().set("readfile", lua.create_function(move |_, _: String| Ok(bytes.clone())).unwrap()).unwrap();
            let started = Instant::now();
            let r: mlua::Result<String> = lua.load("return voice.play('long.wav')").eval();
            let e = r.unwrap_err().to_string();
            assert!(e.contains("over 630 s"), "{e}");
            assert!(started.elapsed() < Duration::from_secs(5), "it resampled first");
            assert!(!state(&lua).borrow().talk.talking());
        }
    }
}
