//! Live `hud.*` requests: what the real client's CoreGui draws over the game
//! that the UI frame doesn't carry, for the 3D view's play mode (the page
//! draws a Roblox-like hotbar and chat bubbles from it).
//!
//! - `state {}` -> `{slots: [{index 1-10, id, name, icon, tip, equipped}],
//!   more, equipped, backpack_enabled, chat_enabled, bubble_chat,
//!   chat_version}` (rust_host/live_hud.rs). The page presses a slot's key
//!   (One..Nine, Zero) through its drive lease to equip it, as a person would.
//!
//! Reads only; nothing is sent to Roblox.
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};

/// Whether this build answers `hud.*` requests (reported by `live.status`).
pub const CAPABLE: bool = true;

#[derive(Default)]
pub struct State;

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let _ = (state, args, emit);
    match verb {
        "state" => vm.live_native("hud_state", &json!({})),
        _ => Err(format!("Unknown hud request hud.{verb}")),
    }
}
