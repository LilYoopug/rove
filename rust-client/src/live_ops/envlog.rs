//! Live `envlog.*` requests (DESIGN §9.2): the env logger's runs on this
//! client. Args are capped at 32 KiB and replies at 4 MiB by `LiveOps`.
//!
//! | action | args | reply |
//! |---|---|---|
//! | `envlog.page` | `{run, after, limit≤500, cats?, kinds?, text?, tid?, flags_only?, caller?}` | `{seq, events, cut?, state, restart}` |
//! | `envlog.summary` | `{run}` | `{state, events, total, threads, flags, counts, files, requests, duration_us, cut?, repeats_top}` |
//! | `envlog.get` | `{run, seq}` | `{value}` |
//! | `envlog.lua` / `envlog.text` | `{run, offset?}` | `{text, bytes, offset, complete, total_bytes, ...}` (≤3.5 MiB chunks) |
//! | `envlog.json` | `{run, offset?}` | the same chunking, `enc:"zstd+b64"` |
//! | `envlog.lua_page` / `envlog.text_page` | `{run, page?, line?}` | one page (about 4 MiB) of the paged output (envbig) |
//! | `envlog.search` | `{run, kind, q, from?, limit?}` | `{hits: [[line, excerpt]], next}` |
//! | `envlog.stop` / `envlog.extend` / `envlog.runs` / `envlog.drop` | | |
//!
//! Pushed: `live_event envlog` `{type: started | start_failed | progress | flag | ended, run, ...}`.
//! The run id is not authorisation: rove-web gates every request by owner.
use super::Emit;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};

/// Whether this build answers `envlog.*` requests (reported by `live.status`).
pub const CAPABLE: bool = cfg!(feature = "rust-host");

#[derive(Default)]
pub struct State;

pub fn run(state: &mut State, vm: &mut Runtime, verb: &str, args: &Value, emit: Emit<'_>) -> Result<Value, String> {
    let _ = (state, emit);
    if !CAPABLE {
        return Err("no env log on this client".into());
    }
    if !matches!(verb, "page" | "summary" | "get" | "lua" | "text" | "json" | "lua_page" | "text_page" | "search" | "stop" | "extend" | "runs" | "drop") {
        return Err(format!("Unknown envlog request envlog.{verb}"));
    }
    vm.live_native(&format!("envlog_{verb}"), args)
}

/// Each frame: forward the run's pushes (one atomic load without any).
pub fn tick(state: &mut State, vm: &mut Runtime, emit: Emit<'_>) {
    let _ = state;
    #[cfg(feature = "rust-host")]
    {
        if !crate::rust_host::envlog::PUSHES_PENDING.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        if let Ok(Value::Array(events)) = vm.live_native("envlog_events", &json!({})) {
            for event in events {
                emit("envlog", event);
            }
        }
    }
    #[cfg(not(feature = "rust-host"))]
    {
        let _ = (vm, emit, json!({}));
    }
}
