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
    cfg!(feature = "voice-listen") && std::env::var("ROVE_VOICE_LISTEN").is_ok_and(|v| v == "1")
}

#[cfg(not(feature = "voice-listen"))]
pub(crate) fn step(_: &Lua, _: &WorldRef) -> mlua::Result<()> {
    Ok(())
}

#[cfg(not(feature = "voice-listen"))]
pub(crate) fn receive(_: &Lua, _: &WorldRef, _: &str, _: &[Json]) {}

#[cfg(feature = "voice-listen")]
pub(crate) use imp::{receive, step};

#[allow(dead_code)]
fn to_lua(lua: &Lua, args: &[Json]) -> mlua::Result<Vec<Value>> {
    args.iter().map(|a| super::values::from_json(lua, a)).collect()
}

#[cfg(feature = "voice-listen")]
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
                let flags = std::env::var("ROVE_VOICE_CAPABILITY_FLAGS").ok().and_then(|v| v.parse::<i64>().ok());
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
        let events = st.engine.as_ref().map(|e| e.poll()).unwrap_or_default();
        for ev in events {
            let sid = st.session_id.clone();
            match ev {
                Event::PublishOffer(sdp) => send(lua, ctx, &mut st, sig::publish_offer(&sdp, MuteState::Muted, &sid)),
                Event::Candidates { path, candidates, .. } => {
                    note(&mut st, "candidates_not_sent", json!({"path": format!("{path:?}"), "count": candidates.len()}));
                }
                Event::SubscribeAnswer { event_tag, sdp } => send(lua, ctx, &mut st, sig::subscribe_answer(event_tag, &sdp, "", &sid)),
                Event::FeedStarted { event_tag } => note(&mut st, "first_rtp", json!({"eventTag": event_tag})),
                Event::State { path, state } => note(&mut st, "pc_state", json!({"path": format!("{path:?}"), "state": state})),
                Event::Log(s) => note(&mut st, "rtc", json!(s)),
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
            ServerEvent::TurnAuth { uris, user_name, password, .. } => {
                let published = st.published;
                let publish = std::env::var("ROVE_VOICE_PUBLISH").map(|v| v != "0").unwrap_or(true);
                let pending = st.pending_sub.take();
                if let Some(e) = st.engine.as_ref() {
                    e.send(Command::Turn { uris, user: user_name, password });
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
            _ => {}
        }
    }
}
