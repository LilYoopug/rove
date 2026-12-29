//! Live `voice.*` requests (DESIGN §1.4 a): voice chat status, playing a stored clip,
//! push-to-talk start/stop, stop, the "scripts may talk" switch, the ban acknowledgement
//! and leaving voice. They run on the VM thread (`rust_host::voice_listen`); push-to-talk
//! audio, clip uploads and the instant stop go through the stdin thread (`voice_ops`).
//!
//! Errors are `<code>: <message>` (codes as DESIGN §2.7, e.g. `voice_not_eligible`,
//! `voice_server_muted`; Rove has no rate limit, airtime budget or lock of its own). Events
//! go out as `live_event` `voice` with `data.type` in state | tx | tx_end | speakers |
//! warning | notice | error (`warning`: a moderation-related signal from Roblox, with its
//! words and `at`; `notice` is the older form of the same).
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};

/// Whether this build answers `voice.*` requests (reported by `live.status`).
pub const CAPABLE: bool = true;

const VERBS: &[&str] = &["status", "play", "ptt_start", "ptt_stop", "stop", "clip_drop", "scripts", "ack_ban", "leave"];

#[derive(Default)]
pub struct State;

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let _ = state;
    if !VERBS.contains(&verb) {
        return Err(format!("bad_request: Unknown voice request voice.{verb}"));
    }
    // A stop also takes the stdin fast path first: the microphone is off before the VM
    // gets to the mute events.
    if verb == "stop" {
        crate::voice_ops::stop_now();
    }
    let reply = vm.live_native(&format!("voice_{verb}"), args);
    drain(vm, emit);
    reply
}

/// Push what voice chat has to say (≤ 10 a second, from the VM thread's outbox).
pub fn tick(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    let _ = state;
    if crate::voice_ops::enabled() {
        drain(vm, emit);
    }
}

fn drain(vm: &mut Runtime, emit: Emit<'_>) {
    if let Ok(Value::Array(events)) = vm.live_native("voice_events", &json!({})) {
        for data in events {
            emit("voice", data);
        }
    }
}

/// The session ended: the microphone goes off at once.
pub fn reset(state: &mut State) {
    let _ = state;
    crate::voice_ops::stop_now();
    let _ = crate::voice_ops::take_stop();
}
