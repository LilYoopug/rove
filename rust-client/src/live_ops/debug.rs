//! Live `debug.*` requests: the app's script debugger (DESIGN
//! ~/relcheck/debugger/DESIGN.md). A debug run starts with the ordinary
//! `{"op":"execute","source",...,"debug":{...}}` op (the source can be up to
//! 1 MiB, past the 32 KiB live args cap); everything else is a live request:
//! `set_breakpoints`, `set_options`, `pause`, `resume`, `threads`, `stack`,
//! `scopes`, `children`, `string`, `eval`, `detach`, `stop`, `runs`.
//!
//! The engine side (rust_host/debugger.rs) answers on the VM owner thread,
//! between frames; what happens meanwhile (a thread stopping, a logpoint, the
//! run ending) goes out as `{"kind":"live_event","event":"debug","data":{...}}`
//! from this group's tick.
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};

/// Whether this build answers `debug.*` requests (reported by `live.status`).
pub const CAPABLE: bool = cfg!(feature = "rust-host");

#[derive(Default)]
pub struct State {
    /// The attached run, as the events said (for `terminated session_ended`).
    run: Option<String>,
}

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let result = request(vm, verb, args);
    tick(state, vm, emit);
    result
}

#[cfg(feature = "rust-host")]
fn request(vm: &mut Runtime, verb: &str, args: &Value) -> Result<Value, String> {
    vm.with_host_world(|lua, world| crate::rust_host::debugger::request(lua, world, verb, args))?
        .ok_or_else(|| super::WAITING.to_owned())
}

#[cfg(not(feature = "rust-host"))]
fn request(vm: &mut Runtime, verb: &str, args: &Value) -> Result<Value, String> {
    let _ = (vm, verb, args);
    Err("no debugger on this client".into())
}

/// Sends what the engine queued (stops, logpoints, the run's end).
pub fn tick(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    #[cfg(feature = "rust-host")]
    {
        if !crate::rust_host::debugger::wants_tick() {
            return;
        }
        let events = vm.with_host_world(|lua, _| Ok(crate::rust_host::debugger::tick(lua))).ok().flatten().unwrap_or_default();
        for event in events {
            match event["type"].as_str() {
                Some("started") => state.run = event["run"].as_str().map(str::to_owned),
                Some("terminated") if state.run.as_deref() == event["run"].as_str() => state.run = None,
                _ => {}
            }
            emit("debug", event);
        }
    }
    #[cfg(not(feature = "rust-host"))]
    let _ = (state, vm, emit);
}

/// The session ended (teleport, leave, the VM closed): the run did too.
pub fn reset(state: &mut State) -> Option<Value> {
    state.run.take().map(|run| json!({"type":"terminated","run":run,"reason":"session_ended"}))
}

#[cfg(all(test, feature = "rust-host"))]
#[path = "debug_tests.rs"]
mod tests;
