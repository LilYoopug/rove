//! Live `chat.*` requests: in-game chat: the log this client saw, sending as the chat bar does, and the stream of new messages.
//!
//! Verbs (args -> data), answered on the VM owner thread:
//! - `send {text (1-200), channel? ("general" = the chat bar's target, "team",
//!   or a TextChannel name), to? (a player: whisper), typed? (a person typed
//!   it)}` -> `{status, message_id, channel, chat_version}`: the chat bar's
//!   send (rust_host/live_chat.rs). `status` is the message's status before
//!   the server answers: `Sending` (on its way; the server's own copy then
//!   arrives in the stream with the same `message_id` and its final status),
//!   a local refusal (`Floodchecked`, `MessageTooLong`,
//!   `InvalidTextChannelPermissions`, `Unknown` for an empty one) or
//!   `LocalCommand` (a chat command the client ran itself, like /e dance).
//! - `log {limit? (1-500, 100), since? (Unix seconds)}` -> `{messages}`.
//! - `channels {}` -> `[{name, can_send}]`.
//!
//! The stream: every message the client records (what it sees and sends) is
//! pushed as `live_event chat {message}`, at most 20 a second; when more wait
//! than the outbox holds, `{dropped: n}` says how many were skipped.
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::{json, Map, Value};
use std::time::Instant;

/// Whether this build answers `chat.*` requests (reported by `live.status`).
pub const CAPABLE: bool = true;

/// Messages streamed per second at most (and the burst after a quiet spell).
const EVENTS_PER_SECOND: f64 = 20.0;

pub struct State {
    armed: bool,
    tokens: f64,
    refilled: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        Self { armed: false, tokens: EVENTS_PER_SECOND, refilled: None }
    }
}

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let _ = emit;
    arm(state);
    // Only the fields each verb takes reach the VM.
    let fields: &[&str] = match verb {
        "send" => &["text", "channel", "to", "typed"],
        "log" => &["limit", "since"],
        "channels" => &[],
        _ => return Err(format!("Unknown chat request chat.{verb}")),
    };
    let mut command = Map::new();
    command.insert("op".into(), json!(format!("live_chat_{verb}")));
    for field in fields {
        if let Some(value) = args.get(*field).filter(|v| !v.is_null()) {
            command.insert((*field).into(), value.clone());
        }
    }
    if verb == "send" {
        match args.get("text").and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => {}
            _ => return Err("Give the text to send".into()),
        }
        for field in ["channel", "to"] {
            if args.get(field).is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| s.chars().count() > 100)) {
                return Err(format!("{field} must be a name of at most 100 characters"));
            }
        }
        if args.get("typed").is_some_and(|v| !v.is_null() && !v.is_boolean()) {
            return Err("typed must be true or false".into());
        }
    }
    let mut reply = vm.call(Value::Object(command))?;
    if let Some(refused) = reply["refused"].as_str() {
        return Err(refused.to_owned());
    }
    if reply["ok"] == false {
        return Err(reply["error"].as_str().unwrap_or("The client couldn't do that").to_owned());
    }
    Ok(reply["data"].take())
}

pub fn tick(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    let _ = vm;
    arm(state);
    #[cfg(feature = "rust-host")]
    {
        use crate::rust_host::live_chat;
        if !live_chat::pending() {
            return;
        }
        let now = Instant::now();
        if let Some(at) = state.refilled {
            let earned = now.saturating_duration_since(at).as_secs_f64() * EVENTS_PER_SECOND;
            state.tokens = (state.tokens + earned).min(EVENTS_PER_SECOND);
        }
        state.refilled = Some(now);
        let room = state.tokens.floor() as usize;
        if room == 0 {
            return;
        }
        let (messages, dropped) = live_chat::drain(room);
        if dropped > 0 {
            emit("chat", json!({"dropped": dropped}));
        }
        state.tokens -= messages.len() as f64;
        for message in messages {
            emit("chat", json!({"message": message}));
        }
    }
    #[cfg(not(feature = "rust-host"))]
    let _ = emit;
}

pub fn reset(state: &mut State) {
    *state = State::default();
    #[cfg(feature = "rust-host")]
    crate::rust_host::live_chat::reset();
}

/// Start the stream for this session (on the VM owner thread, where the
/// client records its messages).
fn arm(state: &mut State) {
    if !state.armed {
        state.armed = true;
        #[cfg(feature = "rust-host")]
        crate::rust_host::live_chat::arm();
    }
}

#[cfg(all(test, feature = "rust-host"))]
mod tests {
    use super::*;
    use crate::rust_host::live_chat;
    use std::sync::{Arc, Mutex};

    fn entry(n: usize) -> Value {
        json!({"kind":"received","time":1.0,"channel":"RBXGeneral","from":"Raven","display_name":"R","user_id":7,
            "text":format!("m{n}"),"prefix":"","status":"Success","message_id":format!("7-{n}"),"place_id":1818,"job_id":"j"})
    }

    #[test]
    fn the_stream_is_rate_limited_bounded_and_reports_drops() {
        live_chat::reset();
        let fixture = serde_json::from_str(include_str!("../../../tools/fixtures/rust-rewrite/compact/snapshot.json")).unwrap();
        let mut vm = Runtime::new(fixture, 32).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let emit = move |name: &str, data: Value| seen.lock().unwrap().push((name.to_owned(), data));
        let mut state = State::default();
        // Before the first tick nothing is recorded for the stream.
        live_chat::push_for_test(&entry(0), Some(1));
        tick(&mut state, &mut vm, &emit);
        assert!(events.lock().unwrap().is_empty());
        // Armed: 300 messages overflow the 256-message outbox.
        for n in 1..=300 {
            live_chat::push_for_test(&entry(n), Some(7));
        }
        tick(&mut state, &mut vm, &emit);
        {
            let events = events.lock().unwrap();
            assert_eq!(events[0], ("chat".to_owned(), json!({"dropped": 300 - live_chat::OUTBOX_LIMIT})));
            // At most 20 in one go, the oldest kept first, `mine` from the user id.
            assert_eq!(events.len(), 1 + EVENTS_PER_SECOND as usize);
            assert_eq!(events[1].1["message"]["text"], format!("m{}", 300 - live_chat::OUTBOX_LIMIT + 1));
            assert_eq!(events[1].1["message"]["mine"], true);
        }
        // No tokens left at once; they refill with time.
        tick(&mut state, &mut vm, &emit);
        assert_eq!(events.lock().unwrap().len(), 21);
        state.refilled = state.refilled.map(|t| t - std::time::Duration::from_millis(500));
        tick(&mut state, &mut vm, &emit);
        assert_eq!(events.lock().unwrap().len(), 31);
        reset(&mut state);
        assert!(!live_chat::pending());
    }

    #[test]
    fn requests_take_only_their_own_fields_and_check_the_text() {
        let fixture = serde_json::from_str(include_str!("../../../tools/fixtures/rust-rewrite/compact/snapshot.json")).unwrap();
        let mut vm = Runtime::new(fixture, 32).unwrap();
        let emit = |_: &str, _: Value| {};
        let mut state = State::default();
        assert_eq!(run(&mut state, &mut vm, "send", &json!({}), &emit).unwrap_err(), "Give the text to send");
        assert_eq!(run(&mut state, &mut vm, "send", &json!({"text":"  "}), &emit).unwrap_err(), "Give the text to send");
        assert!(run(&mut state, &mut vm, "send", &json!({"text":"hi","channel":5}), &emit).unwrap_err().contains("channel"));
        assert!(run(&mut state, &mut vm, "send", &json!({"text":"hi","typed":"yes"}), &emit).unwrap_err().contains("typed"));
        assert!(run(&mut state, &mut vm, "shout", &json!({}), &emit).unwrap_err().contains("chat.shout"));
        // A world without chat says so; a log of nothing is empty; extra
        // fields (a budget, service responses) never reach the VM.
        let before = vm.events(0)["events"].as_array().map_or(0, Vec::len);
        let reply = run(&mut state, &mut vm, "send", &json!({"text":"hi","timeout_ms":99999}), &emit);
        assert!(reply.unwrap_err().contains("no chat"));
        // A refusal is an answer, not a script error in the client's console.
        assert_eq!(vm.events(0)["events"].as_array().map_or(0, Vec::len), before);
        let log = run(&mut state, &mut vm, "log", &json!({"limit": 5, "text_service_responses": [1]}), &emit).unwrap();
        assert_eq!(log, json!({"messages": []}));
        assert_eq!(run(&mut state, &mut vm, "channels", &json!({}), &emit).unwrap(), json!([]));
    }
}
