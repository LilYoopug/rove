//! Live `world.*` requests: the world view behind the minimap (features wave
//! A): snapshots of your character and the other players, the map around
//! you, and the stream of snapshots while subscribed; plus the roster, pushed
//! whenever players join or leave. All of it reads the client's own world
//! (rust_host/live_world.rs); nothing is sent to Roblox.
//!
//! - `snapshot {prompts?, radius?, timing?}` → a frame (`v: 1`, see
//!   live_world.rs); `timing: true` adds `cost_us`, its owner-thread time
//! - `map {radius? 50-2000, max_parts? 500-8000}` → the map's parts
//! - `subscribe {hz 0-10, seconds 1-60}` → `{until_ms}`; frames come as
//!   `live_event world` at `hz` until then (`hz: 0` stops; calling again renews)
//! - `roster {}` → `{players, count}`
//! - pushed: `live_event roster` `{initial: true, players, count}` once, then
//!   `{joined, left, count}` when it changes (checked four times a second).
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Whether this build answers `world.*` requests (reported by `live.status`).
pub const CAPABLE: bool = true;

const ROSTER_EVERY: Duration = Duration::from_millis(250);

struct Subscription {
    every: Duration,
    next: Instant,
    until: Instant,
}

#[derive(Default)]
pub struct State {
    seq: u64,
    subscription: Option<Subscription>,
    roster: Option<Vec<Value>>,
    roster_checked: Option<Instant>,
}

fn epoch_ms(at: Instant) -> u64 {
    let now = Instant::now();
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    wall + at.saturating_duration_since(now).as_millis() as u64
}

fn frame(state: &mut State, vm: &mut Runtime, args: &Value) -> Result<Value, String> {
    let mut command = json!({"prompts": args["prompts"] == true});
    if let Some(radius) = args.get("radius").filter(|v| !v.is_null()) {
        let radius = radius.as_f64().filter(|r| r.is_finite() && (1. ..=200.).contains(r)).ok_or("radius is 1 to 200 studs")?;
        command["radius"] = json!(radius);
    }
    let started = Instant::now();
    let mut frame = vm.live_native("world_snapshot", &command)?;
    state.seq += 1;
    frame["seq"] = json!(state.seq);
    if args["timing"] == true {
        // What the frame cost the owner thread (for measuring, not the minimap).
        frame["cost_us"] = json!(started.elapsed().as_micros() as u64);
    }
    Ok(frame)
}

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let _ = emit;
    match verb {
        "snapshot" => frame(state, vm, args),
        "map" => {
            let mut command = json!({});
            if let Some(radius) = args.get("radius").filter(|v| !v.is_null()) {
                command["radius"] = json!(radius.as_f64().filter(|r| (50. ..=2000.).contains(r)).ok_or("radius is 50 to 2000 studs")?);
            }
            if let Some(max) = args.get("max_parts").filter(|v| !v.is_null()) {
                command["max_parts"] = json!(max.as_u64().filter(|m| (500..=8000).contains(m)).ok_or("max_parts is 500 to 8000")?);
            }
            vm.live_native("world_map", &command)
        }
        "subscribe" => {
            let hz = args["hz"].as_f64().filter(|h| h.is_finite() && (0. ..=10.).contains(h)).ok_or("hz is 0 to 10")?;
            if hz < 1. {
                state.subscription = None;
                return Ok(json!({"until_ms": null}));
            }
            let seconds = args["seconds"].as_f64().filter(|s| s.is_finite() && (1. ..=60.).contains(s)).ok_or("seconds is 1 to 60")?;
            let now = Instant::now();
            let until = now + Duration::from_secs_f64(seconds);
            let every = Duration::from_secs_f64(1. / hz.round());
            let next = state.subscription.as_ref().map_or(now, |s| s.next.min(now + every));
            state.subscription = Some(Subscription { every, next, until });
            Ok(json!({"until_ms": epoch_ms(until)}))
        }
        "roster" => {
            let roster = vm.live_native("world_roster", &json!({}))?;
            let players = roster["players"].as_array().cloned().unwrap_or_default();
            Ok(json!({"count": players.len(), "players": players}))
        }
        _ => Err(format!("Unknown live action world.{verb}")),
    }
}

pub fn tick(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    let now = Instant::now();
    if state.roster_checked.is_none_or(|at| now.duration_since(at) >= ROSTER_EVERY) {
        state.roster_checked = Some(now);
        roster(state, vm, emit);
    }
    let Some(sub) = state.subscription.as_mut() else { return };
    if now >= sub.until {
        state.subscription = None;
        return;
    }
    if now < sub.next {
        return;
    }
    // Never more than one frame behind: skip what a slow frame missed.
    sub.next = (sub.next + sub.every).max(now);
    if let Ok(frame) = frame(state, vm, &json!({})) {
        emit("world", frame);
    }
}

fn roster(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    let Ok(roster) = vm.live_native("world_roster", &json!({})) else { return };
    let now: Vec<Value> = roster["players"].as_array().cloned().unwrap_or_default();
    let Some(before) = state.roster.as_ref() else {
        emit("roster", json!({"initial": true, "players": now, "count": now.len()}));
        state.roster = Some(now);
        return;
    };
    let id = |row: &Value| row["user_id"].clone();
    let joined: Vec<Value> = now.iter().filter(|r| !before.iter().any(|b| id(b) == id(r))).cloned().collect();
    let left: Vec<Value> = before.iter().filter(|b| !now.iter().any(|r| id(r) == id(b))).cloned().collect();
    if !joined.is_empty() || !left.is_empty() {
        emit("roster", json!({"joined": joined, "left": left, "count": now.len()}));
        state.roster = Some(now);
    }
}

pub fn reset(state: &mut State) {
    *state = State::default();
}
