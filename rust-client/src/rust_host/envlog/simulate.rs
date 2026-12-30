//! Simulated input after idle (sandbox runs only): handlers that only run on
//! user or game input (a button click, a key, a player joining, a touch, a
//! remote from the server) never run in the sandbox. When the script goes
//! idle, the logger fires each signal the script connected to once with fake
//! input, then once more per key the handlers turned out to check. Bounded by
//! rounds, fires and time; every handler run it causes is marked as
//! simulated in the log (`ThreadInfo::simulated`), never as the script's.
//!
//! Firing goes through the host's `firesignal` (no Luau call: a script's
//! `__index` / `__namecall` hooks never see it). Arguments are host-made
//! objects (InputObjects, the local player, a stand-in Part / Model).
use super::{flush, Run, RUN};
use mlua::{Lua, MultiValue, Value as LValue};
use serde_json::json;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

/// Rounds of firing (1: every signal; then the keys the handlers read).
const MAX_ROUNDS: u8 = 3;
/// Fires per run.
const MAX_FIRES: usize = 64;
/// How long the simulation may keep the run going after its first round.
pub(crate) const MAX_SIM_TIME: Duration = Duration::from_secs(15);
/// The quiet time that ends a round (and the run after the last one).
pub(crate) const ROUND_QUIET: Duration = Duration::from_millis(1500);

thread_local! {
    /// What is being fired right now: the handler threads born meanwhile are
    /// the simulation's (read by `on_enqueue`).
    pub(super) static FIRING: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(crate) struct SimState {
    pub round: u8,
    pub started: Option<Instant>,
    pub fires: usize,
    /// Input enum items already pressed.
    keys_done: BTreeSet<String>,
    /// Signals (instance id, event) already fired in round 1.
    signals_done: HashSet<(String, String)>,
    /// Nothing left to fire.
    pub exhausted: bool,
}

/// One planned fire.
struct Fire {
    signal: LValue,
    label: String,
    args: Vec<Arg>,
}

enum Arg {
    Num(f64),
    Bool(bool),
    Str(&'static str),
    /// An InputObject: (UserInputType, KeyCode, UserInputState).
    Input(String, String, &'static str),
    LocalPlayer,
    Character,
    Part,
}

/// Whether the run should fire (another round of) simulated input now
/// instead of ending idle.
pub(crate) fn wanted(run: &Run) -> bool {
    run.opts.mode != "client" && !run.sim.exhausted && run.sim.round < MAX_ROUNDS && run.sim.fires < MAX_FIRES && !run.flush.connected.is_empty()
}

fn input_signal(event: &str) -> bool {
    matches!(event, "InputBegan" | "InputEnded")
}

/// The fake arguments for `event` on an object of `class` (None: not an
/// input signal; it is left alone).
fn args_for(class: &str, event: &str) -> Option<Vec<Arg>> {
    let pointer = || vec![Arg::Num(120.0), Arg::Num(80.0)];
    Some(match event {
        "MouseButton1Click" | "MouseButton2Click" | "Focused" | "OnClientEvent" => vec![],
        "MouseButton1Down" | "MouseButton1Up" | "MouseButton2Down" | "MouseButton2Up" | "MouseEnter" | "MouseLeave" | "MouseMoved" => pointer(),
        "Activated" if class == "Tool" || class == "HopperBin" => vec![],
        "Activated" => vec![Arg::Input("MouseButton1".into(), "Unknown".into(), "End"), Arg::Num(1.0)],
        "FocusLost" => vec![Arg::Bool(true), Arg::Input("Keyboard".into(), "Return".into(), "Begin")],
        "PlayerAdded" | "PlayerRemoving" => vec![Arg::LocalPlayer],
        "CharacterAdded" | "CharacterRemoving" | "CharacterAppearanceLoaded" => vec![Arg::Character],
        "Chatted" => vec![Arg::Str("hello")],
        "Touched" | "TouchEnded" => vec![Arg::Part],
        "Triggered" | "TriggerEnded" | "PromptButtonHoldBegan" | "PromptButtonHoldEnded" => vec![Arg::LocalPlayer],
        "MouseClick" | "RightMouseClick" | "MouseHoverEnter" | "MouseHoverLeave" if class == "ClickDetector" => vec![Arg::LocalPlayer],
        // Per key: filled by the caller.
        "InputBegan" | "InputEnded" => vec![],
        _ => return None,
    })
}

/// (UserInputType, KeyCode) for an input enum item the script read.
fn key_input(item: &str) -> Option<(String, String)> {
    if let Some(k) = item.strip_prefix("Enum.KeyCode.") {
        // No key: the neutral press already covered it.
        if matches!(k, "Unknown" | "None") {
            return None;
        }
        let kind = match k {
            "ButtonA" | "ButtonB" | "ButtonX" | "ButtonY" | "ButtonL1" | "ButtonR1" | "ButtonL2" | "ButtonR2" | "ButtonL3" | "ButtonR3" | "ButtonStart"
            | "ButtonSelect" | "DPadUp" | "DPadDown" | "DPadLeft" | "DPadRight" | "Thumbstick1" | "Thumbstick2" => "Gamepad1",
            _ => "Keyboard",
        };
        return Some((kind.into(), k.into()));
    }
    item.strip_prefix("Enum.UserInputType.").map(|t| (t.to_string(), "Unknown".to_string()))
}

fn arg_text(a: &Arg) -> String {
    match a {
        Arg::Num(n) => format!("{n}"),
        Arg::Bool(b) => b.to_string(),
        Arg::Str(s) => format!("{s:?}"),
        Arg::Input(t, k, s) if k == "Unknown" => format!("InputObject {{{t}, no key, {s}}}"),
        Arg::Input(t, k, s) => format!("InputObject {{{t}, KeyCode.{k}, {s}}}"),
        Arg::LocalPlayer => "LocalPlayer".into(),
        Arg::Character => "LocalPlayer.Character".into(),
        Arg::Part => "a stand-in Part".into(),
    }
}

/// Fires one round. Returns whether anything was fired.
pub(crate) fn round(lua: &Lua) -> bool {
    let Some(world) = flush::world_ref(lua) else { return false };
    // What to fire, planned under the run's borrow; fired after it.
    let plan = RUN.with(|r| {
        let Ok(mut r) = r.try_borrow_mut() else { return None };
        let run = r.as_mut()?;
        run.sim.round += 1;
        run.sim.started.get_or_insert_with(Instant::now);
        let first = run.sim.round == 1;
        let new_keys: Vec<String> = run.flush.input_enums.iter().filter(|k| !run.sim.keys_done.contains(*k)).cloned().collect();
        let mut fires = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for (signal, _) in &run.flush.connected {
            let Some((id, event)) = super::super::signals::signal_target(signal) else { continue };
            if !seen.insert((id.clone(), event.clone())) {
                continue;
            }
            let class = world.borrow().nodes.class_name(&id).map(str::to_owned).unwrap_or_default();
            let Some(args) = args_for(&class, &event) else { continue };
            let owner = world.borrow().nodes.header_name(&id).map(|n| n.into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| class.clone());
            let what = format!("{owner}.{event}");
            if input_signal(&event) {
                let state = if event == "InputBegan" { "Begin" } else { "End" };
                let processed = class == "UserInputService";
                let mut presses: Vec<(String, String)> = Vec::new();
                if first {
                    // A neutral press first: the handler's own checks name the keys.
                    presses.push(("Keyboard".into(), "Unknown".into()));
                    presses.extend(run.flush.input_enums.iter().filter_map(|k| key_input(k)));
                } else {
                    presses.extend(new_keys.iter().filter_map(|k| key_input(k)));
                }
                presses.dedup();
                for (kind, key) in presses {
                    let mut args = vec![Arg::Input(kind, key, state)];
                    if processed {
                        args.push(Arg::Bool(false));
                    }
                    fires.push(Fire { signal: signal.clone(), label: what.clone(), args });
                }
            } else if first && run.sim.signals_done.insert((id, event)) {
                fires.push(Fire { signal: signal.clone(), label: what, args });
            }
        }
        let room = MAX_FIRES.saturating_sub(run.sim.fires);
        fires.truncate(room);
        run.sim.fires += fires.len();
        run.sim.keys_done.extend(run.flush.input_enums.iter().cloned());
        if fires.is_empty() {
            run.sim.exhausted = true;
        }
        Some(fires)
    });
    let Some(plan) = plan else { return false };
    if plan.is_empty() {
        return false;
    }
    let local_player = world.borrow().snapshot.get("local_player").and_then(|v| v.as_str()).map(str::to_owned);
    let mut inputs = 0u32;
    let mut stand_in_part: Option<LValue> = None;
    let mut fired = 0usize;
    for fire in plan {
        let mut args = MultiValue::new();
        let mut text = Vec::new();
        let mut ok = true;
        for a in &fire.args {
            text.push(arg_text(a));
            let v = match a {
                Arg::Num(n) => Ok(LValue::Number(*n)),
                Arg::Bool(b) => Ok(LValue::Boolean(*b)),
                Arg::Str(s) => lua.create_string(s).map(LValue::String),
                Arg::Input(t, k, s) => {
                    inputs += 1;
                    let n = RUN.with(|r| r.try_borrow().ok().and_then(|r| r.as_ref().map(|run| run.sim.fires as u32)).unwrap_or(0)) * 64 + inputs;
                    super::super::input::simulated_input_object(lua, &world, n, t, k, s)
                }
                Arg::LocalPlayer => match &local_player {
                    Some(id) => super::super::world::instance(lua, &world, id),
                    None => Ok(LValue::Nil),
                },
                Arg::Character => character(lua, &world, local_player.as_deref()),
                Arg::Part => match &stand_in_part {
                    Some(p) => Ok(p.clone()),
                    None => {
                        let p = stand_in(lua, &world, "Part", "SimulatedPart");
                        if let Ok(v) = &p {
                            stand_in_part = Some(v.clone());
                        }
                        p
                    }
                },
            };
            match v {
                Ok(v) => args.push_back(v),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let label = format!("{}({})", fire.label, text.join(", "));
        FIRING.with(|f| *f.borrow_mut() = Some(label));
        let result = super::super::signals::firesignal_value(lua, fire.signal, args);
        FIRING.with(|f| f.borrow_mut().take());
        if result.is_ok() {
            fired += 1;
        }
    }
    RUN.with(|r| {
        if let Ok(mut r) = r.try_borrow_mut() {
            if let Some(run) = r.as_mut() {
                // The idle wait starts over from the fire.
                run.last_event = Instant::now();
                run.last_resume = Instant::now();
            }
        }
    });
    fired > 0
}

fn stand_in(lua: &Lua, world: &super::super::world::WorldRef, class: &str, name: &str) -> mlua::Result<LValue> {
    let v = super::super::world::create_internal_instance(lua, world, class, None)?;
    if let Some(id) = super::super::world::instance_id(&v) {
        let _ = super::super::world::set_property(lua, world, &id, "Name", json!(name));
    }
    Ok(v)
}

/// The local player's character, or a stand-in Model.
fn character(lua: &Lua, world: &super::super::world::WorldRef, player: Option<&str>) -> mlua::Result<LValue> {
    if let Some(id) = player {
        if let Ok(v) = super::super::world::get_property(world, id, "Character") {
            if let Ok(c @ LValue::UserData(_)) = super::super::values::from_json(lua, &v) {
                return Ok(c);
            }
        }
    }
    stand_in(lua, world, "Model", "SimulatedCharacter")
}
