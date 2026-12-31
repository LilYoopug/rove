//! The env logger's engine side (DESIGN ~/relcheck/envlog/DESIGN.md §3).
//!
//! - `raw`: the C side (rust-runtime-sys `vm_envlog.cpp`): the op hook in the
//!   interpreter's single-step dispatch, the pin roots, the raw records.
//! - `flush`: after every resume of a logged thread, the records become
//!   `crate::envlog::model` events (values converted by `convert`).
//! - sinks (`annotate`, `network_*`, `file_op`, ...): the meaning the VM cannot
//!   see, attached to the calling thread's pending call. A sink does no flush,
//!   no World access and no Lua call; when no run is active it costs one
//!   `Cell` load.
//!
//! One run per VM. State is thread-local (the VM thread), keyed by the VM.
#![allow(dead_code)]

mod big;
pub(crate) mod convert;
pub(crate) mod crypto;
pub(crate) mod flush;
pub(crate) mod raw;
pub(crate) mod recon;
pub(crate) mod simulate;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod big_tests;
#[cfg(test)]
mod identity_tests;
#[cfg(test)]
mod crypto_tests;
#[cfg(test)]
mod toggle_tests;

use crate::envlog::{builder::EnvLogBuilder, model::*, redact::SecretMatcher};
use mlua::{Function, Lua, Table, Thread, Value};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

thread_local! {
    /// A run is active on this OS thread's VM (the sinks' one load).
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    /// The running env log (start, flush, stop and the live ops borrow it).
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
    /// Annotations from sinks: (call token, tid, what).
    static ANNOTATIONS: RefCell<Vec<(u32, u32, Annotation)>> = const { RefCell::new(Vec::new()) };
    /// Top-level executor function names of the last set-up run (the .lua
    /// keeps them as known names: no comment per read, never shadowed).
    static EXECUTOR_NAMES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// HTTP response bodies the run received, by (length, hash) -> URL
    /// (DESIGN §7.3/§7.4: a body shows as size + sha256 wherever it appears
    /// whole: a call's result, a loadstring argument, a print).
    static BODIES: RefCell<HashMap<(usize, u64), String>> = RefCell::new(HashMap::new());
    /// The URL of the request being started, for its job's reply.
    static LAST_URL: RefCell<String> = const { RefCell::new(String::new()) };
    static JOB_URLS: RefCell<HashMap<u64, String>> = RefCell::new(HashMap::new());
    /// WebSocket id -> its URL (for Send / Close).
    static SOCKET_URLS: RefCell<HashMap<u64, String>> = RefCell::new(HashMap::new());
    /// The last run id that got a started or start_failed push.
    static REPORTED: RefCell<String> = const { RefCell::new(String::new()) };
    /// Sandbox HTTP replies by fake job id.
    static FAKE_JOBS: RefCell<HashMap<u64, Json>> = RefCell::new(HashMap::new());
    /// Network jobs started by a logged call: job -> (tid, token).
    static JOBS: RefCell<HashMap<u64, (u32, u32)>> = RefCell::new(HashMap::new());
    /// Finished runs kept for `envlog.*` (24 h, at most 3).
    static FINISHED: RefCell<VecDeque<Finished>> = const { RefCell::new(VecDeque::new()) };
    /// Pushes for the app (`live_event envlog`), drained by live_ops.
    static PUSHES: RefCell<Vec<Json>> = const { RefCell::new(Vec::new()) };
    /// The sandbox mode's effects gate (fake network, no clipboard).
    static SANDBOX: Cell<bool> = const { Cell::new(false) };
    static ALLOW_NETWORK: Cell<bool> = const { Cell::new(false) };
    /// Test seam: a fake session cookie for the secret matcher (H16).
    static TEST_COOKIE: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    /// Test seam: real network operations attempted while logging (H14).
    static NETWORK_CALLS: Cell<u64> = const { Cell::new(0) };
    /// VMs that ran a sandbox env log: their effects stay held for the rest
    /// of the VM's life, run over or not (a thread the script left behind
    /// must not reach the network, the clipboard or the real workspace).
    /// vm -> (allow_network, the real workspace, never put back).
    static LATCHED: RefCell<HashMap<usize, (bool, Option<super::source_helpers::WorkspaceOverlay>)>> = RefCell::new(HashMap::new());
    /// The real-network guard's counters (sandbox runs with the network on).
    static NET: RefCell<NetUse> = RefCell::new(NetUse::default());
    /// Some VM on this thread is latched (the sinks' second load).
    static LATCH_ANY: Cell<bool> = const { Cell::new(false) };
}

/// Pushes are pending (checked by live_ops each frame without a VM call).
pub(crate) static PUSHES_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// High bit of a sandbox fake network job id (§6.1).
pub(crate) const FAKE_BIT: u64 = 1 << 62;
/// Sandbox WebSocket ids (exact as Luau numbers, far above real socket ids).
pub(crate) const FAKE_SOCKET: u64 = 1 << 50;

pub(crate) fn is_fake_socket(id: u64) -> bool {
    id >= FAKE_SOCKET && id < FAKE_SOCKET * 2
}
const KEEP_FINISHED: Duration = Duration::from_secs(24 * 3600);
const MAX_FINISHED: usize = 3;

/// Start options (the `envlog` object of the execute op, §3.8).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    pub run: String,
    pub script_name: String,
    pub mode: String,
    pub allow_network: bool,
    pub fake_http: FakeHttp,
    pub max_seconds: u64,
    pub idle_seconds: u64,
    pub detail: String,
    pub env: serde_json::Map<String, Json>,
    pub caps: Caps,
    /// The real-network guard of a sandbox run with `allow_network`.
    pub net: NetCaps,
    /// The data trace (crypto.rs): "normal", "deep" or "off" (none).
    pub trace: String,
    /// Library functions only counted / always traced in full.
    pub quiet: Vec<String>,
    pub loud: Vec<String>,
    /// envbig: where the log goes past its first window (no event cap, no .lua cut). Without
    /// it (an older rove-web, the CLI) the old cap and cut stay.
    pub spill: Option<crate::envlog::spill::SpillOpts>,
    /// The reconstruction trace (recon/): "on" (default in sandbox runs), "off", "deep".
    pub recon: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            run: String::new(),
            script_name: "script.lua".into(),
            mode: "sandbox".into(),
            allow_network: false,
            fake_http: FakeHttp::default(),
            max_seconds: 60,
            idle_seconds: 5,
            detail: "api".into(),
            env: Default::default(),
            caps: Caps::default(),
            net: NetCaps::default(),
            trace: "normal".into(),
            quiet: Vec::new(),
            loud: Vec::new(),
            spill: None,
            recon: "on".into(),
        }
    }
}

/// Longest run (s): env.rove.wtf runs go up to 30 minutes (owner, 30 Dec).
pub const MAX_RUN_SECONDS: u64 = 1800;

/// The abuse guard of a sandbox run whose requests really go out (env.rove.wtf: anonymous
/// visitors, the runner's address). Requests are HTTP calls, WebSocket connects and sends; bytes
/// are request bodies, WebSocket messages sent and HTTP reply bodies. Past a cap the request is
/// refused (the script gets an error, nothing is sent) and the run is flagged `network_cap`.
/// 0 turns a cap off. It holds on the VM after the run too (a thread left behind).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default)]
pub struct NetCaps {
    pub per_minute: u32,
    pub requests: u32,
    pub bytes: u64,
}

impl Default for NetCaps {
    fn default() -> Self {
        Self { per_minute: 60, requests: 1000, bytes: 25 << 20 }
    }
}

/// A sandbox VM's real-network use (the guard's counters).
#[derive(Default)]
struct NetUse {
    caps: Option<NetCaps>,
    window: VecDeque<Instant>,
    requests: u64,
    bytes: u64,
    hit: Option<&'static str>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default)]
pub struct FakeHttp {
    pub status: u16,
    pub body: String,
    pub headers: serde_json::Map<String, Json>,
}

impl Default for FakeHttp {
    fn default() -> Self {
        Self { status: 200, body: String::new(), headers: Default::default() }
    }
}

/// What a Rust sink attaches to the calling thread's pending call.
#[derive(Clone, Debug)]
pub(crate) enum Annotation {
    Api(ApiDetail),
    /// Response facts of an HTTP call (async: from the network pump).
    HttpResult { status: Option<u16>, resp_headers: Vec<String>, resp_len: u64, resp_sha256: String },
    /// A loaded chunk (loadstring, loadfile): its id, origin and size.
    Load { chunk: u32, origin: CodeOrigin, size: u64, sha256: String, ok: bool, error: Option<String> },
    Flag(Flag),
    Note(String),
}

pub(crate) struct Finished {
    pub log: EnvLog,
    pub ended: Instant,
    /// The rendered .lua, made once on first request (a finished log does
    /// not change; chunked reads and the line map come from one render).
    pub lua: Option<std::rc::Rc<crate::envlog::LuaOutput>>,
    /// The same without the data trace (the page's "Data trace: off" view).
    pub lua_plain: Option<std::rc::Rc<crate::envlog::LuaOutput>>,
    pub json: Option<std::rc::Rc<String>>,
    /// envbig: the run's log on disk (its outputs are read from there).
    pub spill: Option<crate::envlog::spill::Spill>,
    pub total: u64,
}

/// Run state on the VM thread.
pub(crate) struct Run {
    pub vm: usize,
    pub opts: Options,
    pub builder: EnvLogBuilder,
    pub secrets: SecretMatcher,
    pub started: Instant,
    pub last_event: Instant,
    /// When the scheduler last resumed a logged thread: a thread waiting on
    /// something that never comes (a dead coroutine, a console read, a
    /// remote reply in the sandbox) does not keep the run from ending idle.
    pub last_resume: Instant,
    pub max_seconds: u64,
    /// The run's own Lua roots (Rove-internal: not visible to scripts).
    pub root: Option<Function>,
    pub root_thread: Option<Thread>,
    pub root_done: bool,
    /// The root thread died of an uncaught error.
    pub root_error: bool,
    pub pending_root: bool,
    /// Closure / proto pointer -> public name (§3.7.2 name map).
    pub names: HashMap<usize, Name>,
    pub watched: Vec<(usize, EnvTable)>,
    pub vids: HashMap<usize, Vid>,
    pub next_vid: Vid,
    pub chunks: u32,
    pub flush: flush::FlushState,
    pub flagged: HashSet<Flag>,
    pub last_progress: Instant,
    pub literal_strs: HashSet<usize>,
    pub hidden_frames: HashSet<usize>,
    /// The real workspace while a sandbox run writes to a scratch copy.
    pub workspace: Option<super::source_helpers::WorkspaceOverlay>,
    /// Simulated input after idle (sandbox).
    pub sim: simulate::SimState,
}

/// A name-map entry.
#[derive(Clone, Debug)]
pub(crate) struct Name {
    pub name: String,
    pub executor: bool,
}

/// The VM's identity: its callback table (one per VM, shared by its threads).
fn vm_key(lua: &Lua) -> usize {
    unsafe { mlua::ffi::lua_callbacks(lua.current_state_ptr()) as usize }
}

/// Whether a run is active (any VM on this thread).
#[inline]
pub(crate) fn active() -> bool {
    ACTIVE.with(Cell::get)
}

/// Whether the effect gates must look: a run is active or a VM on this
/// thread ran a sandbox env log (two `Cell` loads when off).
#[inline]
pub(crate) fn gate() -> bool {
    ACTIVE.with(Cell::get) || LATCH_ANY.with(Cell::get)
}

/// `Some(allow_network)` when `lua`'s VM ran a sandbox env log.
fn latched(lua: &Lua) -> Option<bool> {
    if !LATCH_ANY.with(Cell::get) {
        return None;
    }
    let vm = vm_key(lua);
    LATCHED.with(|l| l.borrow().get(&vm).map(|(allow, _)| *allow))
}

/// Whether `state` (the calling Lua state) is a thread of the running env log.
#[inline]
pub(crate) fn traced_raw(state: *mut mlua::ffi::lua_State) -> bool {
    if !ACTIVE.with(Cell::get) || state.is_null() {
        return false;
    }
    // rovecalls sits right after `singlestep` (lstate.h): use the C side.
    unsafe { raw::rove_envlog_tid(state) != 0 }
}

/// Whether the code calling into Rust right now (inside a callback, the
/// calling thread) is the logged script.
#[inline]
pub(crate) fn traced(lua: &Lua) -> bool {
    ACTIVE.with(Cell::get) && traced_raw(lua.current_state_ptr())
}

/// Attach `annotation` to `state`'s innermost pending call (no flush).
pub(crate) fn annotate(state: *mut mlua::ffi::lua_State, annotation: Annotation) {
    if !traced_raw(state) {
        return;
    }
    let (tid, token) = unsafe { (raw::rove_envlog_tid(state), raw::rove_envlog_token(state)) };
    ANNOTATIONS.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            if a.len() < 1_000_000 {
                a.push((token, tid, annotation));
            }
        }
    });
}

pub(crate) fn annotate_lua(lua: &Lua, annotation: Annotation) {
    if ACTIVE.with(Cell::get) {
        annotate(lua.current_state_ptr(), annotation);
    }
}

/// The calling thread's (tid, pending token), if logged.
pub(crate) fn call_site(lua: &Lua) -> Option<(u32, u32)> {
    if !ACTIVE.with(Cell::get) {
        return None;
    }
    let state = lua.current_state_ptr();
    let tid = unsafe { raw::rove_envlog_tid(state) };
    (tid != 0).then(|| (tid, unsafe { raw::rove_envlog_token(state) }))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Start and stop.

/// Starts a run around the root `function` (already loaded, marked as an
/// executor closure, with its environment set). Called by the session's
/// execute before the root thread is created.
pub(crate) fn start(lua: &Lua, function: &Function, env: &Table, source: &str, opts: Options) -> Result<(), String> {
    let run = opts.run.clone();
    let result = start_checked(lua, function, env, source, opts);
    if let Err(error) = &result {
        start_failed(&run, error);
    }
    result
}

/// Tells the app a run never started (also for a script that does not
/// compile: the execute fails before the logger is reached).
pub(crate) fn start_failed(run: &str, error: &str) {
    REPORTED.with(|r| *r.borrow_mut() = run.to_owned());
    push(json!({"type":"start_failed","run":run,"error":error}));
}

/// Whether `run` already got its started or start_failed push.
pub(crate) fn reported(run: &str) -> bool {
    REPORTED.with(|r| *r.borrow() == run)
}

fn start_checked(lua: &Lua, function: &Function, env: &Table, source: &str, opts: Options) -> Result<(), String> {
    if RUN.with(|r| r.borrow().is_some()) {
        return Err("busy: an env log is running".into());
    }
    if opts.run.is_empty() || opts.run.len() > 64 {
        return Err("an env log needs a run id".into());
    }
    let begun = unsafe { lua.exec_raw::<i32>((), |state| { mlua::ffi::lua_pushinteger(state, raw::rove_envlog_begin(state) as _) }) }
        .map_err(|e| e.to_string())?;
    if begun == 0 {
        return Err("busy: an env log is running".into());
    }
    let result = start_inner(lua, function, env, source, opts);
    if result.is_err() {
        unsafe {
            let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_end(state));
        }
        ACTIVE.with(|a| a.set(false));
        RUN.with(|r| r.borrow_mut().take());
    }
    result
}

/// The live client's place id and the first 8 characters of its server's
/// JobId, read from the DataModel (None in a world without them).
fn client_place(lua: &Lua) -> (Option<i64>, Option<String>) {
    let Some(world) = flush::world_ref(lua) else { return (None, None) };
    let game = world.borrow().nodes.class_ids_unordered(&["DataModel"]).into_iter().next();
    let Some(game) = game else { return (None, None) };
    let get = |key: &str| crate::rust_host::world::get_property(&world, &game, key).ok();
    let place_id = get("PlaceId").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))).filter(|p| *p > 0);
    let job_prefix = get("JobId")
        .and_then(|v| v.as_str().map(|s| s.chars().take(8).collect::<String>()))
        .filter(|s| !s.is_empty());
    (place_id, job_prefix)
}

fn start_inner(lua: &Lua, function: &Function, env: &Table, source: &str, mut opts: Options) -> Result<(), String> {
    let e = |e: mlua::Error| e.to_string();
    // The data trace: "off", "normal" (default) or "deep"; anything else is "normal".
    if !matches!(opts.trace.as_str(), "off" | "normal" | "deep") {
        opts.trace = "normal".into();
    }
    // The prelude's keys (Execute's prelude, instances.rs), set as it does:
    // in getgenv(), falling back to _G, before the run starts.
    // (The genv the VM was built with: no Luau call a script could hook.)
    if !opts.env.is_empty() {
        let target: Table = match vm_tables(lua).and_then(|t| t.genv) {
            Some(genv) => genv,
            None => env.raw_get::<Table>("_G").map_err(e)?,
        };
        for (key, value) in &opts.env {
            let value = super::values::from_json(lua, value).map_err(e)?;
            target.raw_set(key.as_str(), value).map_err(e)?;
        }
    }
    let sandbox = opts.mode != "client";
    let mode = if sandbox {
        ModeInfo::Sandbox { allow_network: opts.allow_network, fake_status: opts.fake_http.status }
    } else {
        // The place and server this client is in (the .lua header names them).
        let (place_id, job_prefix) = client_place(lua);
        ModeInfo::Client { place_id, place_name: None, job_prefix, account_display: None }
    };
    let script = ScriptInfo {
        name: sanitize_name(&opts.script_name),
        size: source.len() as u64,
        sha256: sha256_hex(source.as_bytes()),
        source_shown: true,
    };
    // ROVE_ENVLOG_TEST_COOKIE: a stand-in cookie for the corpus runner's
    // leak checks (it only adds a value to redact).
    let env_test_cookie = std::env::var("ROVE_ENVLOG_TEST_COOKIE").ok().filter(|v| v.len() >= 8).map(String::into_bytes);
    let cookie = TEST_COOKIE.with(|c| c.borrow().clone()).or(env_test_cookie).or_else(|| {
        if sandbox {
            None
        } else {
            crate::account_auth::session_cookie_for_redaction()
        }
    });
    let extra: Vec<Vec<u8>> = std::env::vars()
        .filter(|(k, v)| k.starts_with("ROVE_") && (k.contains("TOKEN") || k.contains("KEY") || k.contains("SECRET")) && v.len() >= 8)
        .map(|(_, v)| v.into_bytes())
        .collect();
    let extra_refs: Vec<&[u8]> = extra.iter().map(Vec::as_slice).collect();
    // The HWID and cookies are shown as they are (owner, 29 Dec); a cookie still raises the `cookie` flag.
    let secrets = SecretMatcher::new(cookie.as_deref(), &extra_refs);
    let mut builder = EnvLogBuilder::new(opts.run.clone(), script, mode, opts.caps.clone());
    if let Some(spill) = opts.spill.as_ref().filter(|s| !s.dir.is_empty()) {
        match crate::envlog::spill::Spill::open(&opts.run, Some(spill)) {
            Ok(sp) => builder.enable_spill(sp, spill_lua_options()),
            Err(e) => eprintln!("envlog: no spill for {}: {e}", opts.run),
        }
    }
    builder.set_source(source);
    builder.chunk(ChunkInfo {
        id: 0,
        name: sanitize_name(&opts.script_name),
        origin: CodeOrigin::Literal { text: None },
        size: source.len() as u64,
        sha256: sha256_hex(source.as_bytes()),
        loaded_by: Caller::default(),
    });
    let now = Instant::now();
    let mut run = Run {
        vm: vm_key(lua),
        max_seconds: opts.max_seconds.clamp(5, MAX_RUN_SECONDS),
        opts,
        builder,
        secrets,
        started: now,
        last_event: now,
        last_resume: now,
        root: Some(function.clone()),
        root_thread: None,
        root_done: false,
        root_error: false,
        pending_root: true,
        names: HashMap::new(),
        watched: Vec::new(),
        vids: HashMap::new(),
        next_vid: 1,
        chunks: 1,
        flush: flush::FlushState::default(),
        flagged: HashSet::new(),
        last_progress: now,
        literal_strs: HashSet::new(),
        hidden_frames: HashSet::new(),
        workspace: None,
        sim: simulate::SimState::default(),
    };
    run.flush.source = Some(source.to_owned());
    run.flush.literal_text = crate::envlog::insights::revealed::source_literals(source).join("\0");
    crypto::start(lua, &run.opts);
    collect_names(lua, env, &mut run).map_err(e)?;
    let recon_mode = if run.opts.trace == "deep" && run.opts.recon == "on" { "deep".to_string() } else { run.opts.recon.clone() };
    if let Some(mult) = recon::wanted(&run.opts.mode, &recon_mode, source.len()) {
        recon::start(lua, mult);
    }
    // Mark the root tree (chunk 0); calls into it are not events.
    unsafe {
        lua.exec_raw::<()>((function.clone(),), |state| {
            raw::rove_envlog_mark(state, -1, 0, 0);
        })
        .map_err(e)?;
    }
    if sandbox {
        let vm = run.vm;
        let already = LATCHED.with(|l| l.borrow().contains_key(&vm));
        if !already {
            run.workspace = super::source_helpers::sandbox_workspace_begin(lua);
        }
        let allow = run.opts.allow_network;
        LATCHED.with(|l| {
            let mut l = l.borrow_mut();
            let entry = l.entry(vm).or_insert((allow, None));
            // Network stays fake if any sandbox run on this VM said so.
            entry.0 = entry.0 && allow;
        });
        LATCH_ANY.with(|a| a.set(true));
        NET.with(|n| {
            let mut n = n.borrow_mut();
            *n = NetUse { caps: allow.then(|| run.opts.net.clone()), ..NetUse::default() };
        });
        if allow {
            // Real requests from a sandbox reach public addresses only (network.rs).
            crate::network::set_public_only();
        }
    }
    SANDBOX.with(|s| s.set(sandbox));
    ALLOW_NETWORK.with(|s| s.set(run.opts.allow_network));
    REPORTED.with(|r| *r.borrow_mut() = run.opts.run.clone());
    push(json!({"type":"started","run":run.opts.run,"mode":if sandbox {"sandbox"} else {"client"},"tid":1}));
    RUN.with(|r| *r.borrow_mut() = Some(run));
    ACTIVE.with(|a| a.set(true));
    Ok(())
}

fn sanitize_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(128)
        .collect();
    if s.is_empty() { "script.lua".into() } else { s }
}

/// Canonical names for aliases (§6.6): (alias, shown).
const ALIASES: &[(&str, &str)] = &[
    ("ypcall", "pcall"),
    ("saveplace", "saveinstance"),
    ("synsaveinstance", "saveinstance"),
    ("http_request", "request"),
    ("http.request", "request"),
    ("syn.request", "request"),
    ("fluxus.request", "request"),
    ("toclipboard", "setclipboard"),
    ("setrbxclipboard", "setclipboard"),
    ("queueonteleport", "queue_on_teleport"),
    ("queueontp", "queue_on_teleport"),
    ("replaceclosure", "hookfunction"),
    ("debug.getrawmetatable", "getrawmetatable"),
    ("get_namecall_method", "getnamecallmethod"),
    ("setidentity", "setthreadidentity"),
    ("setthreadcontext", "setthreadidentity"),
    ("getidentity", "getthreadidentity"),
    ("getthreadcontext", "getthreadidentity"),
    ("checkclosure", "isexecutorclosure"),
    ("isourclosure", "isexecutorclosure"),
    ("clonefunc", "clonefunction"),
    ("clonereference", "cloneref"),
    ("setsimradius", "setsimulationradius"),
    ("getsimradius", "getsimulationradius"),
    ("base64_encode", "base64.encode"),
    ("base64encode", "base64.encode"),
    ("crypt.base64encode", "base64.encode"),
    ("base64_decode", "base64.decode"),
    ("base64decode", "base64.decode"),
    ("crypt.base64decode", "base64.decode"),
    ("websocket.connect", "WebSocket.connect"),
    ("ws.connect", "WebSocket.connect"),
    ("Websocket.connect", "WebSocket.connect"),
    ("getreg", "getregistry"),
    ("HttpGet", "httpget"),
    ("consoleprint", "rconsoleprint"),
    ("printconsole", "rconsoleprint"),
    ("fs.writefile", "writefile"),
    ("filesystem.writefile", "writefile"),
    ("fs.readfile", "readfile"),
    ("filesystem.readfile", "readfile"),
];

pub(crate) fn canonical(name: &str) -> &str {
    ALIASES.iter().find(|(a, _)| *a == name).map_or(name, |(_, c)| c)
}

/// Libraries whose functions are counted, not logged (§3.3.3 quiet builtins).
const QUIET_LIBS: &[&str] = &["math", "string", "table", "bit32", "utf8", "buffer", "vector", "Vector3", "Vector2", "CFrame", "Color3",
    "UDim", "UDim2", "BrickColor", "Ray", "Rect", "NumberRange", "NumberSequence", "NumberSequenceKeypoint", "ColorSequence",
    "ColorSequenceKeypoint", "TweenInfo", "Random", "DateTime", "Region3", "Region3int16", "Vector3int16", "Vector2int16", "Font",
    "PhysicalProperties", "RaycastParams", "OverlapParams", "Faces", "Axes"];
const QUIET_FNS: &[&str] = &["type", "typeof", "tostring", "tonumber", "select", "pairs", "ipairs", "next", "rawlen", "unpack", "assert",
    "tick", "time", "elapsedTime", "os.clock", "os.time", "os.date", "os.difftime"];
/// Libraries whose functions get dotted names in the name map.
const NAMED_LIBS: &[&str] = &["crypt", "base64", "Drawing", "debug", "http", "fs", "filesystem", "cache", "WebSocket", "websocket", "task",
    "coroutine", "os", "syn", "fluxus", "lz4", "zstd", "Instance", "game"];
/// Internal names hidden from the log (§6.5).
pub(crate) fn hidden_name(name: &str) -> bool {
    name.starts_with("__rove_") || name.starts_with("__mlua_") || matches!(name, "__network_start" | "__network_abandon" | "__socket_read" | "__network_refused" | "__game_http_get" | "__game_http_post")
}

/// What the env logger reads from a VM at start, taken when the VM was built
/// (before any script ran): starting a run calls no Luau function, so a
/// script that ran earlier cannot see or steer it (DESIGN §3.7.2).
#[derive(Clone, Default)]
pub(crate) struct VmTables {
    pub genv: Option<Table>,
    pub renv: Option<Table>,
    /// One value of each datatype (their metatables are quiet).
    pub samples: Vec<Value>,
}

fn vm_tables(lua: &Lua) -> Option<VmTables> {
    lua.app_data_ref::<VmTables>().map(|t| t.clone())
}

/// Called once when the VM's bindings are installed, before any script.
pub(crate) fn vm_installed(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let table_of = |name: &str| -> Option<Table> {
        match globals.raw_get::<Value>(name).ok()? {
            Value::Function(f) => f.call::<Value>(()).ok().and_then(|v| v.as_table().cloned()),
            _ => None,
        }
    };
    let genv = table_of("getgenv");
    let renv = table_of("getrenv");
    // Datatype userdata are not tracked (cf.Position.X in a loop is no event).
    let source = "local out = {}
        local function add(f, ...) local ok, v = pcall(f, ...) if ok and type(v) == 'userdata' then out[#out + 1] = v end end
        add(Vector3.new) add(Vector2.new) add(CFrame.new) add(Color3.new) add(UDim.new) add(UDim2.new)
        add(BrickColor.new, 1) add(Ray.new, Vector3.new(), Vector3.new()) add(Rect.new) add(NumberRange.new, 0)
        add(NumberSequence.new, 0) add(ColorSequence.new, Color3.new()) add(TweenInfo.new) add(Random.new)
        add(DateTime.now) add(Region3.new, Vector3.new(), Vector3.new()) add(Vector3int16.new) add(Vector2int16.new)
        add(PhysicalProperties.new, 1, 1, 1) add(RaycastParams.new) add(OverlapParams.new) add(Font.fromEnum, Enum.Font.Arial)
        add(NumberSequenceKeypoint.new, 0, 0) add(ColorSequenceKeypoint.new, 0, Color3.new()) add(Faces.new) add(Axes.new)
        add(function() return CatalogSearchParams.new() end) add(function() return PathWaypoint.new() end)
        return out";
    // Only their metatables are kept (the registry holds those anyway; no
    // new object stays alive for getgc to find).
    let mut samples = Vec::new();
    if let Ok(list) = lua.load(source).set_name("=[C]").call::<Table>(()) {
        for v in list.sequence_values::<Value>().flatten() {
            let mt = unsafe {
                lua.exec_raw::<Value>((v,), |state| {
                    if mlua::ffi::lua_getmetatable(state, -1) == 0 {
                        mlua::ffi::lua_pushnil(state);
                    }
                    mlua::ffi::lua_remove(state, -2);
                })
            };
            if let Ok(Value::Table(mt)) = mt {
                if !samples.iter().any(|s: &Value| s.to_pointer() == mt.to_pointer()) {
                    samples.push(Value::Table(mt));
                }
            }
        }
    }
    lua.set_app_data(VmTables { genv, renv, samples });
    Ok(())
}

fn collect_names(lua: &Lua, env: &Table, run: &mut Run) -> mlua::Result<()> {
    // The executor env, the Roblox env, _G and shared are watched tables
    // (read raw, from what the VM was built with).
    let tables = vm_tables(lua).unwrap_or_default();
    let genv: Option<Table> = tables.genv.clone();
    let renv: Option<Table> = tables.renv.clone();
    let raw_table = |name: &str| -> Option<Table> {
        env.raw_get::<Value>(name).ok().and_then(|v| v.as_table().cloned())
            .or_else(|| genv.as_ref().and_then(|g| g.raw_get::<Value>(name).ok()).and_then(|v| v.as_table().cloned()))
            .or_else(|| lua.globals().raw_get::<Value>(name).ok().and_then(|v| v.as_table().cloned()))
    };
    let g: Option<Table> = raw_table("_G");
    let shared: Option<Table> = raw_table("shared");
    let watch = |t: &Table, which: EnvTable, run: &mut Run| -> mlua::Result<()> {
        let ptr = t.to_pointer() as usize;
        if !run.watched.iter().any(|(p, _)| *p == ptr) {
            run.watched.push((ptr, which));
            unsafe { lua.exec_raw::<()>((t.clone(),), |state| raw::rove_envlog_watch(state, -1))? };
        }
        Ok(())
    };
    if let Some(t) = &genv {
        watch(t, EnvTable::Genv, run)?;
    }
    if let Some(t) = &renv {
        watch(t, EnvTable::Renv, run)?;
    }
    if let Some(t) = &g {
        watch(t, EnvTable::G, run)?;
    }
    if let Some(t) = &shared {
        watch(t, EnvTable::Shared, run)?;
    }
    // The script's own function environment (getfenv()): its table, not
    // getgenv() (unless the two are one table: genv is watched first).
    watch(env, EnvTable::Fenv { vid: 0 }, run)?;

    // Executor functions are the ones Rove marked (the C check behind
    // isexecutorclosure, called directly).
    let is_executor = |f: &Function| -> bool {
        let mut yes = false;
        unsafe {
            let _ = lua.exec_raw::<()>((f.clone(),), |state| yes = raw::rove_vm_is_executor_closure(state, -1) != 0);
        }
        yes
    };
    let mut quiet: Vec<Function> = Vec::new();
    let mut light: Vec<(String, Function)> = Vec::new();
    let mut fold: Vec<(Function, i32)> = Vec::new();
    let add = |name: String, f: &Function, run: &mut Run| {
        let ptr = f.to_pointer() as usize;
        let executor = !QUIET_FNS.contains(&name.as_str()) && is_executor(f);
        // One function under several names: the canonical one is shown.
        let shown = canonical(&name).to_owned();
        // A library function keeps its dotted name (string.format); an
        // executor function also reachable as a global keeps the global
        // (dofile, not filesystem.dofile).
        let score = |n: &str| (canonical(n) == n) as u8 * 2 + if executor { !n.contains('.') as u8 } else { n.contains('.') as u8 };
        let better = run.names.get(&ptr).is_none_or(|old| score(&name) > score(&old.name));
        if better {
            run.names.insert(ptr, Name { name: if score(&name) >= 2 { name } else { shown }, executor });
        }
    };
    // Library functions first, so `string.format` keeps its dotted name.
    for source in [Some(env.clone()), genv.clone(), renv.clone(), Some(lua.globals())].into_iter().flatten() {
        for pair in source.pairs::<Value, Value>() {
            let (key, value) = pair?;
            let Value::String(key) = key else { continue };
            let Ok(key) = key.to_str().map(|s| s.to_string()) else { continue };
            if hidden_name(&key) {
                continue;
            }
            match value {
                Value::Table(lib) if QUIET_LIBS.contains(&key.as_str()) || NAMED_LIBS.contains(&key.as_str()) => {
                    let is_quiet = QUIET_LIBS.contains(&key.as_str());
                    for item in lib.pairs::<Value, Value>() {
                        let (k, v) = item?;
                        let (Value::String(k), Value::Function(f)) = (k, v) else { continue };
                        let Ok(k) = k.to_str().map(|s| s.to_string()) else { continue };
                        let full = format!("{key}.{k}");
                        if (is_quiet || QUIET_FNS.contains(&full.as_str())) && crypto::is_light(&full, &run.opts) {
                            light.push((full.clone(), f.clone()));
                        } else if is_quiet || QUIET_FNS.contains(&full.as_str()) {
                            quiet.push(f.clone());
                        }
                        add(full, &f, run);
                    }
                }
                Value::Function(f) => {
                    if QUIET_FNS.contains(&key.as_str()) && crypto::is_light(&key, &run.opts) {
                        light.push((key.clone(), f.clone()));
                    } else if QUIET_FNS.contains(&key.as_str()) {
                        quiet.push(f.clone());
                    }
                    // Past a site's budget these are only counted by the VM
                    // (no record) while their values cannot matter.
                    match canonical(&key) {
                        "pcall" | "xpcall" | "ypcall" => fold.push((f.clone(), 2)),
                        "rawget" | "rawset" | "rawequal" => fold.push((f.clone(), 1)),
                        "setmetatable" => fold.push((f.clone(), 6)),
                        _ => {}
                    }
                    add(key, &f, run);
                }
                _ => {}
            }
        }
    }
    // The iterators pairs() / ipairs() hand out: a VM-style obfuscator
    // (Prometheus) calls them itself on every loop step (`it(t, k)`), so past
    // the budget they are only counted, like rawget.
    for name in ["pairs", "ipairs"] {
        if let Ok(Value::Function(f)) = lua.globals().raw_get::<Value>(name) {
            if let Ok((Value::Function(it), _, _)) = f.call::<(Value, Value, Value)>(lua.create_table()?) {
                fold.push((it, 1));
            }
        }
    }
    for f in quiet {
        unsafe { lua.exec_raw::<()>((f,), |state| raw::rove_envlog_quiet_fn(state, -1))? };
    }
    for (f, cls) in fold {
        if cls == 6 {
            unsafe { lua.exec_raw::<()>((f,), |state| raw::rove_envlog_setmt_fn(state, -1))? };
        } else {
            unsafe { lua.exec_raw::<()>((f,), |state| raw::rove_envlog_fold_fn(state, -1, cls))? };
        }
    }
    crypto::register(lua, light)?;
    // A slot folds once the Rust side folds it too (`call_seen` past
    // budget + 1); a string that could hold a secret is never folded.
    let after = run.builder.caps().site_budget as u32 + 1;
    let min_str = run.secrets.min_len().max(1) as u32;
    unsafe { lua.exec_raw::<()>((), |state| raw::rove_envlog_fold_config(state, after, min_str))? };
    // A named function that is freed (a script overwrote the only global
    // holding it) must not name what is made at its address next.
    for p in run.names.keys() {
        flush::track(lua, *p);
    }
    let mut exec_names: Vec<String> = run.names.values().filter(|n| n.executor && !n.name.contains('.')).map(|n| n.name.clone()).collect();
    exec_names.sort();
    exec_names.dedup();
    EXECUTOR_NAMES.with(|e| *e.borrow_mut() = exec_names);
    for v in tables.samples {
        unsafe { lua.exec_raw::<()>((v,), |state| raw::rove_envlog_quiet_mt(state, -1))? };
    }
    Ok(())
}

/// The run's root thread was just created (unresumed). Also adopts any
/// thread the scheduler makes for a marked function or a logged parent.
pub(crate) fn on_enqueue(lua: &Lua, parent: &Thread, child: &Thread, function: &Function) {
    let vm = vm_key(lua);
    let root = RUN.with(|r| {
        let Ok(mut r) = r.try_borrow_mut() else { return None };
        let run = r.as_mut().filter(|run| run.vm == vm)?;
        Some(std::mem::replace(&mut run.pending_root, false))
    });
    let Some(root) = root else { return };
    let parent_ptr = parent.to_pointer() as *mut mlua::ffi::lua_State;
    let child_ptr = child.to_pointer() as *mut mlua::ffi::lua_State;
    let function = function.clone();
    let mut marked = false;
    let mut is_c = false;
    unsafe {
        let _ = lua.exec_raw::<()>((function.clone(),), |state| {
            marked = raw::rove_envlog_fn_marked(state, -1) != 0;
            is_c = mlua::ffi::lua_iscfunction(state, -1) != 0;
        });
    }
    let parent_logged = traced_raw(parent_ptr);
    if !(root || marked || (parent_logged && is_c)) {
        return;
    }
    let how = if root {
        9
    } else if parent_logged {
        raw::HOW_UNKNOWN
    } else {
        8 // a callback (a connection, OnClientInvoke, ...)
    };
    let mut tid = 0;
    unsafe {
        let _ = lua.exec_raw::<()>((function,), |state| {
            tid = raw::rove_envlog_adopt_fn(if parent_logged || root { parent_ptr } else { std::ptr::null_mut() }, child_ptr, how, state, -1);
        });
    }
    // A handler run the simulated input started.
    if tid != 0 && !root {
        if let Some(label) = simulate::FIRING.with(|f| f.borrow().clone()) {
            RUN.with(|r| {
                if let Ok(mut r) = r.try_borrow_mut() {
                    if let Some(run) = r.as_mut() {
                        if run.flush.sim_tids.len() < 4096 {
                            run.flush.sim_tids.insert(tid, label);
                        }
                    }
                }
            });
        }
    }
    if root {
        RUN.with(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                if let Some(run) = r.as_mut() {
                    run.root_thread = Some(child.clone());
                }
            }
        });
    }
}

/// After a scheduler resume of `thread`: close its end if it ended, flush.
pub(crate) fn after_resume(lua: &Lua, thread: &Thread, result: &mlua::Result<mlua::MultiValue>) {
    let state = thread.to_pointer() as *mut mlua::ffi::lua_State;
    let logged = traced_raw(state);
    if logged {
        RUN.with(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                if let Some(run) = r.as_mut() {
                    run.last_resume = Instant::now();
                }
            }
        });
        let message = match result {
            Err(error) => Some(error.to_string()),
            Ok(_) => None,
        };
        let finished = thread.is_finished() || thread.is_error() || message.is_some();
        if finished {
            let tid = unsafe { raw::rove_envlog_tid(state) };
            unsafe {
                let _ = lua.exec_raw::<()>((), |_| {
                    raw::rove_envlog_thread_end(state, if message.is_some() { 3 } else { 0 });
                });
            }
            RUN.with(|r| {
                if let Ok(mut r) = r.try_borrow_mut() {
                    if let Some(run) = r.as_mut() {
                        run.flush.end_messages.insert(tid, message.clone());
                        if tid == 1 {
                            run.root_done = true;
                            run.root_error = message.is_some();
                        }
                    }
                }
            });
        }
    }
    flush_now(lua);
}

/// Turn what the hook recorded into events (VM thread, never in a hook or sink).
pub(crate) fn flush_now(lua: &Lua) {
    let vm = vm_key(lua);
    RUN.with(|r| {
        let Ok(mut r) = r.try_borrow_mut() else { return };
        let Some(run) = r.as_mut().filter(|run| run.vm == vm) else { return };
        flush::flush(lua, run);
    });
    check_limits(lua);
}

/// Time limit and idle end (§3.8).
fn check_limits(lua: &Lua) {
    let vm = vm_key(lua);
    let reason = RUN.with(|r| {
        let mut r = r.try_borrow_mut().ok()?;
        let run = r.as_mut().filter(|run| run.vm == vm)?;
        let now = Instant::now();
        simulate::note_connects(run, now);
        if now.duration_since(run.started) >= Duration::from_secs(run.max_seconds) {
            return Some("time_limit");
        }
        // Nothing of the script is left: every logged thread ended and it
        // left no handler, hook or reply that could run later. End at once
        // (after a short grace for the last flush), not after the idle wait.
        let nothing_left = run.root_done
            && run.flush.live_threads() == 0
            && !run.flush.lingering
            && JOBS.with(|j| j.borrow().is_empty())
            && now.duration_since(run.last_event) >= Duration::from_millis(250);
        if nothing_left {
            return Some(if run.root_error { "error" } else { "finished" });
        }
        let mut idle = Duration::from_secs(run.opts.idle_seconds.max(1));
        // After simulated input, a round (and the run) ends after a short quiet.
        if run.sim.round > 0 && run.sim.from_idle {
            idle = idle.min(simulate::ROUND_QUIET);
        }
        let quiet_threads = run.flush.live_threads() == 0 || now.duration_since(run.last_resume) >= idle;
        // idle_seconds 0: "Stop when idle" is off (the app's switch).
        if run.opts.idle_seconds > 0 && run.root_done && quiet_threads && now.duration_since(run.last_event) >= idle {
            // Sandbox: before ending, fire the handlers that wait for input.
            if simulate::wanted(run) {
                if run.sim.round == 0 {
                    run.sim.from_idle = true;
                }
                return Some("simulate");
            }
            return Some(if run.root_error { "error" } else { "idle" });
        }
        // Never idle (Stop when idle off, a loop that keeps logging, a main
        // thread that never ends): the handlers still get simulated input,
        // and the run goes on.
        if simulate::wanted_busy(run, now) {
            return Some("simulate");
        }
        // The simulation's own time bound (a run it ends: the idle one).
        if run.sim.from_idle && run.sim.started.is_some_and(|t| now.duration_since(t) >= simulate::MAX_SIM_TIME) {
            return Some(if run.root_error { "error" } else { "idle" });
        }
        let memory = if run.builder.spill().is_some() {
            run.flush.memory_estimate_spilled(run.builder.window_bytes(), run.builder.snapshot().events.len()) + run.vids.len() * 48 + run.names.len() * 64
        } else {
            run.flush.memory_estimate()
        };
        if memory > 256 << 20 {
            return Some("memory");
        }
        None
    });
    match reason {
        Some("simulate") => {
            if !simulate::round(lua) {
                // Nothing to fire after all: the next check ends the run.
                RUN.with(|r| {
                    if let Ok(mut r) = r.try_borrow_mut() {
                        if let Some(run) = r.as_mut() {
                            run.sim.exhausted = true;
                        }
                    }
                });
            }
        }
        Some(reason) => {
            stop(lua, reason);
        }
        None => {}
    }
}

/// Called every frame by the session (also without scheduler work): limits.
pub(crate) fn tick(lua: &Lua) {
    if ACTIVE.with(Cell::get) {
        flush_now(lua);
    }
}

/// Ends the run with `reason`; the finished log is kept for 24 h.
pub(crate) fn stop(lua: &Lua, reason: &str) -> Option<String> {
    let vm = vm_key(lua);
    let run = RUN.with(|r| {
        let mut r = r.try_borrow_mut().ok()?;
        if r.as_ref().is_some_and(|run| run.vm == vm) { r.take() } else { None }
    })?;
    let mut run = run;
    // Counted calls still running get their records: the log says what was
    // running when it ended.
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_materialize_all(state));
    }
    flush::flush(lua, &mut run);
    flush::finish(lua, &mut run, reason);
    crypto::finish(lua, &mut run);
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_end(state));
    }
    ACTIVE.with(|a| a.set(false));
    SANDBOX.with(|s| s.set(false));
    // A sandbox run's workspace is never put back: the VM keeps the scratch
    // copy (and no disk) for the rest of its life, so a thread the script
    // left behind cannot write the person's real files.
    if let Some(saved) = run.workspace.take() {
        let vm = run.vm;
        LATCHED.with(|l| {
            if let Some(entry) = l.borrow_mut().get_mut(&vm) {
                entry.1 = Some(saved);
            }
        });
    }
    ANNOTATIONS.with(|a| a.borrow_mut().clear());
    JOBS.with(|j| j.borrow_mut().clear());
    BODIES.with(|b| b.borrow_mut().clear());
    JOB_URLS.with(|j| j.borrow_mut().clear());
    SOCKET_URLS.with(|j| j.borrow_mut().clear());
    LAST_URL.with(|u| u.borrow_mut().clear());
    let id = run.opts.run.clone();
    let duration = run.started.elapsed().as_micros() as u64;
    run.builder.set_duration(duration);
    let total_now = run.builder.total_events();
    let spill = run.builder.seal_final();
    let insights = run.builder.take_insights();
    let mut log = run.builder.finish(RunStateKind::Ended { reason: reason.into() });
    log.crypto = crypto::take_report(&id);
    // envmore: made from every event, with the run's end and data trace.
    log.insights = Some(Box::new(insights.report(&log, false)));
    let flags: Vec<Json> = log.flags.iter().map(|f| json!({"flag":f.flag,"n":f.n})).collect();
    // `total`: every event the run made (past the cut too), `events`: kept.
    let mut total = log.cut.as_ref().map_or(log.events.len() as u64, |c| c.total);
    let mut kept = log.events.len() as u64;
    let spill = spill.map(|mut sp| {
        sp.drain();
        let st = sp.state.lock().unwrap();
        total = log.cut.as_ref().map_or(st.events, |c| c.total).max(total_now);
        kept = st.events;
        drop(st);
        if let Err(e) = finish_spill(&mut sp, &log, total) {
            eprintln!("envlog: spill of {id} not finished: {e}");
        }
        sp
    });
    push(json!({"type":"ended","run":id,"reason":reason,"events":kept,"total":total,"flags":flags,"spilled":spill.is_some()}));
    FINISHED.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|x| x.ended.elapsed() < KEEP_FINISHED && x.log.run != id);
        while f.len() >= MAX_FINISHED {
            f.pop_front();
        }
        f.push_back(Finished { log, ended: Instant::now(), lua: None, lua_plain: None, json: None, spill, total });
    });
    Some(id)
}

pub(crate) fn push(event: Json) {
    PUSHES.with(|p| {
        let mut p = p.borrow_mut();
        if p.len() < 256 {
            p.push(event);
        }
    });
    PUSHES_PENDING.store(true, std::sync::atomic::Ordering::Release);
}

pub(crate) fn take_pushes() -> Vec<Json> {
    PUSHES_PENDING.store(false, std::sync::atomic::Ordering::Release);
    PUSHES.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

// ---------------------------------------------------------------------------
// Sinks (§3.7.2). Each starts with the one-load gate.

/// The sandbox gate for a logged network operation: `Some(fake job id)`
/// when the request must not be sent (§6.1). Annotates the call.
fn body_key(bytes: &[u8]) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    (bytes.len(), h.finish())
}

/// A response body to treat as protected from now on (16 bytes or more).
fn remember_body(bytes: &[u8], url: &str) {
    if bytes.len() < 16 {
        return;
    }
    BODIES.with(|b| {
        let mut b = b.borrow_mut();
        if b.len() < 4096 {
            b.insert(body_key(bytes), url.to_owned());
        }
    });
}

/// The URL whose response body `bytes` is, if it is one (whole).
pub(crate) fn body_url(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 16 {
        return None;
    }
    BODIES.with(|b| {
        let b = b.borrow();
        if b.is_empty() {
            return None;
        }
        b.get(&body_key(bytes)).cloned()
    })
}


/// A network request the host refused before it started (an option over
/// the size limit): logged as an HTTP call that was not sent.
pub(crate) fn network_refused(lua: &Lua, request: &mlua::Value, error: &str) {
    if !ACTIVE.with(Cell::get) {
        return;
    }
    let state = lua.current_state_ptr();
    if !traced_raw(state) {
        return;
    }
    let mlua::Value::Table(t) = request else { return };
    let text = |k: &str| -> Option<String> {
        match t.raw_get::<mlua::Value>(k).ok()? {
            mlua::Value::String(s) if s.as_bytes().len() <= 8192 => Some(s.to_string_lossy().to_string()),
            _ => None,
        }
    };
    let operation = text("operation").unwrap_or_else(|| "http".into());
    let url = text("Url").unwrap_or_default();
    let method = text("Method").unwrap_or_else(|| "GET".into());
    let mut headers = Vec::new();
    if let Ok(mlua::Value::Table(h)) = t.raw_get::<mlua::Value>("Headers") {
        for (k, v) in h.pairs::<String, mlua::Value>().flatten().take(64) {
            if let mlua::Value::String(v) = v {
                if v.as_bytes().len() <= 8192 {
                    headers.push((k, v.to_string_lossy().to_string()));
                }
            }
        }
    }
    let detail = flush::http_detail(&operation, &url, &method, headers, Vec::new(), None, Vec::new(), false, false);
    annotate(state, Annotation::Api(detail));
    annotate(state, Annotation::Note(format!("refused before sending: {error}")));
}

pub(crate) fn network_start(lua: &Lua, request: &Json) -> Option<u64> {
    let operation = request.get("operation").and_then(Json::as_str).unwrap_or("");
    let latch = latched(lua);
    let state = lua.current_state_ptr();
    if !traced(lua) {
        // Not the logged script (or the run is over): a sandbox VM still
        // answers with fake replies, unlogged.
        return match latch {
            Some(false) if operation != "decompile" => Some(fake_job(None, request, operation)),
            Some(true) => net_guard(request, operation, None),
            _ => None,
        };
    }
    let sandboxed = latch == Some(false) && operation != "decompile";
    if latch == Some(true) {
        if let Some(refused) = net_guard(request, operation, Some(state)) {
            return Some(refused);
        }
    }
    let socket = request.get("id").and_then(Json::as_u64);
    let url = match (operation, socket) {
        ("send" | "close", Some(id)) => SOCKET_URLS.with(|u| u.borrow().get(&id).cloned()).unwrap_or_default(),
        _ => request.get("Url").and_then(Json::as_str).unwrap_or("").to_owned(),
    };
    let method = match operation {
        "send" => "SEND".to_owned(),
        "close" => "CLOSE".to_owned(),
        "connect" => "CONNECT".to_owned(),
        _ => request.get("Method").and_then(Json::as_str).unwrap_or("GET").to_owned(),
    };
    let mut headers = Vec::new();
    let mut cookies = Vec::new();
    if let Some(h) = request.get("Headers").and_then(Json::as_object) {
        for (k, v) in h {
            let text = v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string());
            if k.eq_ignore_ascii_case("cookie") {
                cookies.extend(text.split(';').filter_map(|c| c.split('=').next()).map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()));
            }
            headers.push((k.clone(), text));
        }
    }
    let body = request.get("BodyBase64").and_then(Json::as_str).and_then(|b| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(b).ok()
    }).or_else(|| {
        // A WebSocket message.
        ["Message", "message", "Data", "data"].iter().find_map(|k| request.get(*k).and_then(Json::as_str)).map(|m| m.as_bytes().to_vec())
    });
    let rove_added: Vec<String> = if request.get("Identify").and_then(Json::as_bool) == Some(true) {
        vec!["Rove-Fingerprint".into(), "Rove-User-Identifier".into()]
    } else {
        Vec::new()
    }
    .into_iter()
    .chain(if request.get("RobloxHeaders").and_then(Json::as_bool) == Some(true) {
        vec!["Roblox-Session-Id".to_owned(), "Roblox-Game-Id".to_owned()]
    } else {
        Vec::new()
    })
    .collect();
    let detail = flush::http_detail(operation, &url, &method, headers, cookies, body.as_deref(), rove_added, !sandboxed, sandboxed);
    annotate(state, Annotation::Api(detail));
    LAST_URL.with(|u| *u.borrow_mut() = url.clone());
    if !sandboxed {
        NETWORK_CALLS.with(|n| n.set(n.get() + 1));
        return None;
    }
    Some(fake_job(Some(state), request, operation))
}

/// The real-network guard (NetCaps): None lets the request go; Some(job) is a refusal the script
/// gets as an error, nothing sent. `state`: the logged call, to annotate.
fn net_guard(request: &Json, operation: &str, state: Option<*mut mlua::ffi::lua_State>) -> Option<u64> {
    if !matches!(operation, "http" | "connect" | "send") {
        return None;
    }
    let size = request.get("BodyBase64").and_then(Json::as_str).map(|b| b.len() as u64 * 3 / 4).unwrap_or(0)
        + ["Message", "message", "Data", "data"].iter().find_map(|k| request.get(*k).and_then(Json::as_str)).map_or(0, |m| m.len() as u64);
    let now = Instant::now();
    let refused = NET.with(|n| {
        let mut n = n.borrow_mut();
        let caps = n.caps.clone()?;
        while n.window.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
            n.window.pop_front();
        }
        let why = if caps.requests > 0 && n.requests >= caps.requests as u64 {
            Some(format!("env log: this run's network cap is reached ({} requests); nothing was sent", caps.requests))
        } else if caps.bytes > 0 && n.bytes + size > caps.bytes {
            Some(format!("env log: this run's network cap is reached ({} MB); nothing was sent", caps.bytes >> 20))
        } else if caps.per_minute > 0 && n.window.len() >= caps.per_minute as usize {
            Some(format!("env log: too many requests ({} a minute at most); nothing was sent", caps.per_minute))
        } else {
            None
        };
        if why.is_none() {
            n.window.push_back(now);
            n.requests += 1;
            n.bytes += size;
        } else if n.hit.is_none() {
            n.hit = Some("network_cap");
        }
        why
    })?;
    if let Some(state) = state {
        annotate(state, Annotation::Note(refused.clone()));
        annotate(state, Annotation::Flag(Flag::NetworkCap));
    } else {
        // Not a logged call (a thread the script left behind): the run is still flagged.
        RUN.with(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                if let Some(run) = r.as_mut() {
                    if run.flagged.insert(Flag::NetworkCap) {
                        push(json!({"type":"flag","run":run.opts.run,"flag":Flag::NetworkCap,"seq":0,"label":crate::envlog::classify::flag_label(Flag::NetworkCap)}));
                    }
                }
            }
        });
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = FAKE_BIT | (1 << 41) | (NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & ((1 << 40) - 1));
    FAKE_JOBS.with(|j| j.borrow_mut().insert(id, json!({"error": refused})));
    Some(id)
}

/// A real network reply on a guarded VM: its body counts toward the byte cap.
pub(crate) fn net_received(result: &Json) {
    if !LATCH_ANY.with(Cell::get) {
        return;
    }
    let size = result.get("BodyBase64").and_then(Json::as_str).map_or(0, |b| b.len() as u64 * 3 / 4);
    if size > 0 {
        NET.with(|n| {
            let mut n = n.borrow_mut();
            if n.caps.is_some() {
                n.bytes += size;
            }
        });
    }
}

/// Test seam: the guard's counters (requests, bytes).
#[cfg(test)]
pub(crate) fn net_use() -> (u64, u64) {
    NET.with(|n| {
        let n = n.borrow();
        (n.requests, n.bytes)
    })
}

/// The sandbox's fake answer to a network operation; `state`: the logged
/// call to annotate (None once the run is over or for unlogged threads).
fn fake_job(state: Option<*mut mlua::ffi::lua_State>, request: &Json, operation: &str) -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & ((1 << 40) - 1);
    if operation == "http" {
        let url = request.get("Url").and_then(Json::as_str).unwrap_or("");
        let fake = RUN.with(|r| r.try_borrow().ok().and_then(|r| r.as_ref().map(|run| run.opts.fake_http.clone()))).unwrap_or_default();
        let body = fake_body(&fake, url);
        if state.is_some() {
            remember_body(body.as_bytes(), url);
        }
        use base64::Engine as _;
        let reply = json!({
            "StatusCode": fake.status,
            "StatusMessage": if fake.status < 400 { "OK" } else { "Error" },
            "Success": (200..300).contains(&fake.status),
            "Headers": fake.headers,
            "BodyBase64": base64::engine::general_purpose::STANDARD.encode(body.as_bytes()),
        });
        if let Some(state) = state {
            annotate(state, Annotation::HttpResult { status: Some(fake.status), resp_headers: Vec::new(), resp_len: body.len() as u64, resp_sha256: sha256_hex(body.as_bytes()) });
        }
        let id = FAKE_BIT | n;
        FAKE_JOBS.with(|j| j.borrow_mut().insert(id, reply));
        return id;
    }
    let id = FAKE_BIT | n;
    if operation == "connect" {
        // A fake socket (§6.1): Send is logged and dropped, OnMessage never fires.
        if let Some(state) = state {
            annotate(state, Annotation::Note("sandbox: fake socket".into()));
        }
        let socket = FAKE_SOCKET + (n & 0xffff_ffff);
        let url = request.get("Url").and_then(Json::as_str).unwrap_or("").to_owned();
        SOCKET_URLS.with(|u| {
            let mut u = u.borrow_mut();
            if u.len() < 1024 {
                u.insert(socket, url);
            }
        });
        FAKE_JOBS.with(|j| j.borrow_mut().insert(id, json!({"id": socket})));
        return id;
    }
    // send / close on a socket the sandbox never made: answered at once.
    FAKE_JOBS.with(|j| j.borrow_mut().insert(id, json!({})));
    id
}

/// The sandbox's fake reply body. With none configured each request gets
/// its own short Luau comment (16 bytes or more, valid code), so a
/// `loadstring(game:HttpGet(url))` is still seen as remote code from `url`.
fn fake_body(fake: &FakeHttp, url: &str) -> String {
    if !fake.body.is_empty() {
        return fake.body.clone();
    }
    let shown: String = url.chars().filter(|c| !c.is_control() && *c != ']').take(200).collect();
    format!("-- Rove sandbox: fake reply, nothing fetched from {shown}\n")
}

/// A network job a logged call started (async results come back to it).
pub(crate) fn network_job(lua: &Lua, id: u64) {
    let url = LAST_URL.with(|u| std::mem::take(&mut *u.borrow_mut()));
    if !url.is_empty() && id & FAKE_BIT == 0 {
        JOB_URLS.with(|j| {
            let mut j = j.borrow_mut();
            if j.len() < 4096 {
                j.insert(id, url);
            }
        });
    }
    if let Some((tid, token)) = call_site(lua) {
        JOBS.with(|j| j.borrow_mut().insert(id, (tid, token)));
    }
}

/// The sandbox's answer to a fake job (`pump`); None for real jobs.
pub(crate) fn fake_result(id: u64) -> Option<Json> {
    if id & FAKE_BIT == 0 {
        return None;
    }
    Some(FAKE_JOBS.with(|j| j.borrow_mut().remove(&id)).unwrap_or_else(|| json!({"error":"sandbox job gone"})))
}

/// A real job's result came back (network pump): attribute it.
pub(crate) fn network_result(id: u64, result: &Json) {
    if !ACTIVE.with(Cell::get) {
        return;
    }
    let url = JOB_URLS.with(|j| j.borrow_mut().remove(&id));
    let job = JOBS.with(|j| j.borrow_mut().remove(&id));
    let body = result.get("BodyBase64").and_then(Json::as_str).and_then(|b| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(b).ok()
    }).unwrap_or_default();
    if let Some(url) = &url {
        remember_body(&body, url);
        // A real WebSocket opened: its id, for Send / Close.
        if let Some(socket) = result.get("id").and_then(Json::as_u64) {
            SOCKET_URLS.with(|u| {
                let mut u = u.borrow_mut();
                if u.len() < 1024 {
                    u.insert(socket, url.clone());
                }
            });
        }
    }
    let Some((tid, token)) = job else { return };
    let resp_headers = result.get("Headers").and_then(Json::as_object).map(|h| h.keys().cloned().collect()).unwrap_or_default();
    let status = result.get("StatusCode").and_then(Json::as_u64).map(|s| s as u16);
    ANNOTATIONS.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            a.push((token, tid, Annotation::HttpResult { status, resp_headers, resp_len: body.len() as u64, resp_sha256: sha256_hex(&body) }));
        }
    });
}

/// Whether effects that leave the VM are held back for the calling thread
/// (sandbox: clipboard, teleport, remotes, purchases).
pub(crate) fn sandboxed(lua: &Lua) -> bool {
    latched(lua).is_some() || (ACTIVE.with(Cell::get) && SANDBOX.with(Cell::get) && traced(lua))
}

/// A file operation by the logged script.
pub(crate) fn file_op(lua: &Lua, op: &str, path: &str, data: Option<&[u8]>) {
    if !traced(lua) {
        return;
    }
    let head = data.map(|d| preview(d, 512));
    let detail = ApiDetail::File {
        op: op.into(),
        path: path.into(),
        size: data.map(|d| d.len() as u64),
        sha256: data.map(sha256_hex),
        head: if op == "read" { None } else { head },
    };
    annotate_lua(lua, Annotation::Api(detail));
    let lower = path.to_ascii_lowercase();
    if ["cookie", "roblosecurity", "local state", "login data", "credentials"].iter().any(|p| lower.contains(p)) {
        annotate_lua(lua, Annotation::Flag(Flag::Cookie));
    }
    if (op == "write" || op == "append") && lower.starts_with("autoexec") {
        annotate_lua(lua, Annotation::Flag(Flag::Persistence));
    }
}

/// A sink's bounded view of bytes the script handed over: an HTTP response
/// body as size + sha256 + URL (never its text), anything else redacted
/// whole first and cut after, so a secret cut at the edge cannot survive.
pub(crate) fn preview(bytes: &[u8], max: usize) -> crate::envlog::model::Value {
    use crate::envlog::model::Value as V;
    let secrets = |f: &dyn Fn(&SecretMatcher) -> (Vec<u8>, Option<Redaction>)| -> Option<(Vec<u8>, Option<Redaction>)> {
        RUN.with(|r| r.try_borrow().ok().and_then(|r| r.as_ref().map(|run| f(&run.secrets))))
    };
    if let Some(url) = body_url(bytes) {
        let url = secrets(&|m| crate::envlog::redact::redact_str(m, url.as_bytes())).map(|(u, _)| String::from_utf8_lossy(&u).into_owned()).unwrap_or_default();
        return V::Body { size: bytes.len() as u64, sha256: sha256_hex(bytes), url: Some(url), text: None };
    }
    let (clean, redaction) = secrets(&|m| crate::envlog::redact::redact_str(m, bytes)).unwrap_or_else(|| {
        // No run to redact with: show nothing rather than something unchecked.
        (Vec::new(), Some(Redaction::Secret))
    });
    let shown = &clean[..clean.len().min(max)];
    let text = match std::str::from_utf8(shown) {
        Ok(t) => t,
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&shown[..e.valid_up_to()]).unwrap_or(""),
        Err(_) => return V::Buffer { len: bytes.len() as u64, sha256: sha256_hex(bytes), head: None },
    };
    V::Str { s: text.into(), len: bytes.len() as u64, cut: clean.len() > text.len(), sha256: Some(sha256_hex(bytes)), taint: None, redacted: redaction, bin: false }
}

#[allow(non_snake_case)]
fn Value_str(text: &str, len: usize) -> crate::envlog::model::Value {
    crate::envlog::model::Value::Str { s: text.into(), len: len as u64, cut: len > text.len(), sha256: None, taint: None, redacted: None, bin: false }
}

/// A remote call by the logged script, with what Rove did with it.
pub(crate) fn remote(lua: &Lua, path: &str, class: &str, outcome: &str) {
    if traced(lua) {
        annotate_lua(lua, Annotation::Api(ApiDetail::Remote { path: path.into(), class: class.into(), outcome: outcome.into(), reply: None }));
    }
}

/// A teleport request by the logged script.
pub(crate) fn teleport(lua: &Lua, place_id: Option<i64>, job_id: Option<String>, performed: bool) {
    if traced(lua) {
        annotate_lua(lua, Annotation::Api(ApiDetail::Teleport { place_id, job_id, performed }));
    }
}

/// setclipboard by the logged script; `forwarded`: it reached the OS.
pub(crate) fn clipboard(lua: &Lua, text: &[u8], forwarded: bool) {
    if traced(lua) {
        annotate_lua(lua, Annotation::Api(ApiDetail::Clipboard { text: preview(text, 512), forwarded }));
    }
}

/// hookfunction / hookmetamethod by the logged script.
pub(crate) fn hook(lua: &Lua, target: &str, hook: &Value) {
    if !traced(lua) {
        return;
    }
    let line = match hook {
        Value::Function(f) => f.info().line_defined.map_or(-1, |l| l as i32),
        _ => -1,
    };
    let vid = (hook.to_pointer() as usize) as u32;
    annotate_lua(lua, Annotation::Api(ApiDetail::Hook { target: target.into(), hook: vid, line }));
}

/// getrawmetatable(x) returned `mt` to the logged script: watch it.
pub(crate) fn watch_metatable(lua: &Lua, mt: &Table) {
    if !traced(lua) {
        return;
    }
    let ptr = mt.to_pointer() as usize;
    let added = RUN.with(|r| {
        let Ok(mut r) = r.try_borrow_mut() else { return false };
        let Some(run) = r.as_mut() else { return false };
        if run.watched.iter().any(|(p, _)| *p == ptr) || run.watched.len() >= 16 {
            return false;
        }
        run.watched.push((ptr, EnvTable::Metatable { of: Box::new(crate::envlog::model::Value::Nil) }));
        true
    });
    if added {
        let state = lua.current_state_ptr();
        // The table is on no stack here: push it through the main state.
        unsafe {
            let _ = state;
            let _ = lua.exec_raw::<()>((mt.clone(),), |s| raw::rove_envlog_watch(s, -1));
        }
    }
}

/// loadfile's chunk name (`@path`, a workspace-relative path).
fn is_loadfile_name(name: &str) -> bool {
    name.len() > 1 && name.len() <= 512 && !name.contains('\n')
}

/// The same rule as the flush's: a string of the script's own source.
fn is_script_literal(source: &[u8]) -> bool {
    source.len() <= 512
        && std::str::from_utf8(source).is_ok_and(|text| {
            RUN.with(|r| {
                r.try_borrow().ok().and_then(|r| {
                    r.as_ref().and_then(|run| run.flush.source.as_deref().map(|src| src.contains(text) || (!text.is_empty() && run.flush.literal_text.contains(text))))
                })
            })
            .unwrap_or(false)
        })
}

/// loadstring / loadfile by the logged script: mark the chunk as its code
/// and record what was loaded (code is never kept, only size + sha256).
pub(crate) fn loaded(lua: &Lua, function: Option<&Function>, source: &[u8], name: &str, origin_hint: Option<CodeOrigin>, error: Option<&str>) {
    if !traced(lua) {
        return;
    }
    // Code Rove's own helpers load on the script's thread (the bundled
    // saveinstance, …) is not the script's: not marked, no Load event.
    if unsafe { raw::rove_envlog_caller_marked(lua.current_state_ptr()) } == 0 {
        return;
    }
    let chunk = RUN.with(|r| {
        let Ok(mut r) = r.try_borrow_mut() else { return None };
        let run = r.as_mut()?;
        let id = run.chunks;
        run.chunks += 1;
        Some(id)
    });
    let Some(chunk) = chunk else { return };
    if let Some(f) = function {
        unsafe {
            let _ = lua.exec_raw::<()>((f.clone(),), |state| {
                raw::rove_envlog_mark(state, -1, chunk, 1);
                raw::rove_envlog_hold(state, -1);
            });
        }
    }
    let origin = origin_hint.unwrap_or_else(|| {
        if let Some(url) = body_url(source) {
            let url = RUN.with(|r| {
                let r = r.try_borrow().ok()?;
                let run = r.as_ref()?;
                Some(String::from_utf8_lossy(&crate::envlog::redact::redact_str(&run.secrets, url.as_bytes()).0).into_owned())
            });
            CodeOrigin::Http { url: url.unwrap_or_default() }
        } else if let Some(path) = name.strip_prefix('@').filter(|_| unsafe { raw::rove_envlog_caller_marked(lua.current_state_ptr()) } != 0 && is_loadfile_name(name)) {
            CodeOrigin::File { path: path.to_owned() }
        } else if is_script_literal(source) {
            CodeOrigin::Literal { text: None }
        } else {
            CodeOrigin::Built
        }
    });
    // Code built at run time that looks packed (§7.4 `built`).
    if matches!(origin, CodeOrigin::Built) && crate::envlog::classify::looks_obfuscated(source) {
        annotate_lua(lua, Annotation::Flag(Flag::Obfuscated));
    }
    let sha = sha256_hex(source);
    RUN.with(|r| {
        if let Ok(mut r) = r.try_borrow_mut() {
            if let Some(run) = r.as_mut() {
                run.builder.chunk(ChunkInfo { id: chunk, name: sanitize_name(name), origin: origin.clone(), size: source.len() as u64, sha256: sha.clone(), loaded_by: Caller::default() });
            }
        }
    });
    annotate_lua(lua, Annotation::Load { chunk, origin, size: source.len() as u64, sha256: sha, ok: error.is_none(), error: error.map(str::to_owned) });
}

// ---------------------------------------------------------------------------
// The live group (`envlog.*`, §9.2), through the session's live requests.

fn find_log<R>(id: &str, f: impl FnOnce(&EnvLog, Option<&EnvLogBuilder>) -> R) -> Option<R> {
    let running = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let _run = r.as_ref().filter(|run| run.opts.run == id)?;
        Some(())
    });
    if running.is_some() {
        return RUN.with(|r| {
            let r = r.borrow();
            let run = r.as_ref()?;
            Some(f(run.builder.snapshot(), Some(&run.builder)))
        });
    }
    FINISHED.with(|fin| {
        let mut fin = fin.borrow_mut();
        fin.retain(|x| x.ended.elapsed() < KEEP_FINISHED);
        fin.iter().find(|x| x.log.run == id).map(|x| f(&x.log, None))
    })
}

use big::{finish_spill, spill_lua_options};

fn lua_options(data_trace: bool) -> crate::envlog::LuaOptions {
    crate::envlog::LuaOptions { executor_names: EXECUTOR_NAMES.with(|e| e.borrow().clone()), data_trace, ..Default::default() }
}

/// A read's view option: `trace: "off"` leaves the data trace and the
/// crypto section out of the .lua / .txt (the log keeps them).
fn view_trace(args: &Json) -> bool {
    args.get("trace").and_then(Json::as_str) != Some("off")
}

/// The run's .lua: rendered from the live snapshot while it runs (a
/// preview), once per view and kept for a finished run.
fn lua_output(id: &str, data_trace: bool) -> Option<std::rc::Rc<crate::envlog::LuaOutput>> {
    let live = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let run = r.as_ref().filter(|run| run.opts.run == id)?;
        Some(std::rc::Rc::new(crate::envlog::render(run.builder.snapshot(), &lua_options(data_trace))))
    });
    if live.is_some() {
        return live;
    }
    FINISHED.with(|fin| {
        let mut fin = fin.borrow_mut();
        let x = fin.iter_mut().find(|x| x.log.run == id)?;
        // A log with no data trace renders the same either way.
        let plain = !data_trace && x.log.crypto.is_some();
        let slot = if plain { &mut x.lua_plain } else { &mut x.lua };
        if slot.is_none() {
            *slot = Some(std::rc::Rc::new(crate::envlog::render(&x.log, &lua_options(!plain))));
        }
        slot.clone()
    })
}

/// The run's JSON export: kept for a finished run while it is being read.
fn json_output(id: &str) -> Option<std::rc::Rc<String>> {
    let live = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let run = r.as_ref().filter(|run| run.opts.run == id)?;
        Some(std::rc::Rc::new(crate::envlog::json_out::render(run.builder.snapshot())))
    });
    if live.is_some() {
        return live;
    }
    FINISHED.with(|fin| {
        let mut fin = fin.borrow_mut();
        let x = fin.iter_mut().find(|x| x.log.run == id)?;
        if x.json.is_none() {
            x.json = Some(std::rc::Rc::new(crate::envlog::json_out::render(&x.log)));
        }
        x.json.clone()
    })
}

const CHUNK: usize = 3_500_000;

fn chunked(text: &str, offset: usize) -> Json {
    let start = offset.min(text.len());
    let mut end = (start + CHUNK).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({"text":&text[start..end],"bytes":end - start,"offset":start,"complete":end == text.len(),"total_bytes":text.len()})
}

pub(crate) fn live_request(lua: &Lua, verb: &str, args: &Json) -> Result<Json, String> {
    let run = args.get("run").and_then(Json::as_str).unwrap_or("");
    let missing = || format!("run not found: {run}");
    match verb {
        "runs" => {
            let mut out = Vec::new();
            RUN.with(|r| {
                if let Some(run) = r.borrow().as_ref() {
                    let log = run.builder.snapshot();
                    out.push(json!({"run":log.run,"state":log.state,"events":run.builder.total_events(),"started":log.started_unix_ms,"script_name":log.script.name,"mode":log.mode}));
                }
            });
            FINISHED.with(|f| {
                for x in f.borrow().iter().filter(|x| x.ended.elapsed() < KEEP_FINISHED) {
                    out.push(json!({"run":x.log.run,"state":x.log.state,"events":x.total.max(x.log.events.len() as u64),"started":x.log.started_unix_ms,"script_name":x.log.script.name,"mode":x.log.mode}));
                }
            });
            Ok(Json::Array(out))
        }
        "page" => {
            let after = args.get("after").and_then(Json::as_u64).unwrap_or(0);
            let limit = args.get("limit").and_then(Json::as_u64).unwrap_or(200).min(500) as usize;
            let filter: PageFilter = serde_json::from_value(args.clone()).unwrap_or_default();
            if let Some(page) = big::page_reply_spilled(run, after, limit.max(1), &filter) {
                return Ok(page);
            }
            find_log(run, |log, builder| {
                let page = match builder {
                    Some(b) => b.page(after, limit, &filter),
                    None => {
                        let b = EnvLogBuilder::new(String::new(), log.script.clone(), log.mode.clone(), Caps::default());
                        let _ = b;
                        page_of(log, after, limit, &filter)
                    }
                };
                serde_json::to_value(page).unwrap_or(Json::Null)
            })
            .ok_or_else(missing)
        }
        "summary" => {
            let data_trace = view_trace(args);
            match big::summary_spilled(run, data_trace) {
                Some(s) => Ok(s),
                None => find_log(run, |log, b| {
                    let mut out = if data_trace { summary(log) } else { summary_base(log) };
                    // envmore: the finished run's insights, or a running one's so far.
                    if let Some(i) = log.insights.as_deref().cloned().or_else(|| b.map(EnvLogBuilder::insights_now)) {
                        out["insights"] = serde_json::to_value(i).unwrap_or(Json::Null);
                    }
                    out
                })
                .ok_or_else(missing),
            }
        }
        "get" => {
            let seq = args.get("seq").and_then(Json::as_u64).unwrap_or(0);
            let found = find_log(run, |log, _| {
                log.events.iter().chain(log.tail.iter()).chain(log.flagged_after_cut.iter()).find(|e| e.seq == seq).cloned()
            })
            .ok_or_else(missing)?;
            let event = found.or_else(|| big::get_spilled(run, seq));
            Ok(json!({"value": event}))
        }
        "lua_page" | "text_page" => big::page_reply(run, verb, args),
        "search" => big::search_reply(run, args),
        "lua" | "text" | "json" if big::chunk_reply(run, verb, 0, view_trace(args)).is_some() => {
            let offset = args.get("offset").and_then(Json::as_u64).unwrap_or(0);
            big::chunk_reply(run, verb, offset, view_trace(args)).unwrap_or_else(|| Err(missing()))
        }
        "lua" => {
            let offset = args.get("offset").and_then(Json::as_u64).unwrap_or(0) as usize;
            let out = lua_output(run, view_trace(args)).ok_or_else(missing)?;
            let mut reply = chunked(&out.text, offset);
            reply["cut_at_seq"] = json!(out.cut_at_seq);
            if offset == 0 {
                reply["line_map"] = json!(out.line_map);
            }
            Ok(reply)
        }
        "text" | "json" => {
            let offset = args.get("offset").and_then(Json::as_u64).unwrap_or(0) as usize;
            if verb == "json" {
                let text = json_output(run).ok_or_else(missing)?;
                let start = offset.min(text.len());
                let end = (start + CHUNK).min(text.len());
                let compressed = zstd::encode_all(&text.as_bytes()[start..end], 3).unwrap_or_default();
                use base64::Engine as _;
                let complete = end == text.len();
                if complete {
                    // Read to the end: the copy goes (it is made again if asked).
                    FINISHED.with(|f| {
                        if let Some(x) = f.borrow_mut().iter_mut().find(|x| x.log.run == run) {
                            x.json = None;
                        }
                    });
                }
                return Ok(json!({"enc":"zstd+b64","data":base64::engine::general_purpose::STANDARD.encode(compressed),"bytes":end - start,"offset":start,"complete":complete,"total_bytes":text.len()}));
            }
            let data_trace = view_trace(args);
            find_log(run, |log, _| chunked(&crate::envlog::text_out::render_with(log, data_trace), offset))
            .ok_or_else(missing)
        }
        "stop" => {
            let running = RUN.with(|r| r.borrow().as_ref().is_some_and(|x| x.opts.run == run));
            if !running {
                return find_log(run, |_, _| json!({"state":"ended"})).ok_or_else(missing);
            }
            stop(lua, "stopped");
            Ok(json!({"state":"ended"}))
        }
        "extend" => {
            let seconds = args.get("seconds").and_then(Json::as_u64).unwrap_or(60).min(MAX_RUN_SECONDS);
            RUN.with(|r| {
                let mut r = r.borrow_mut();
                let x = r.as_mut().filter(|x| x.opts.run == run).ok_or_else(missing)?;
                x.max_seconds = (x.max_seconds + seconds).min(MAX_RUN_SECONDS);
                Ok(json!({"max_seconds":x.max_seconds}))
            })
        }
        "drop" => {
            let running = RUN.with(|r| r.borrow().as_ref().is_some_and(|x| x.opts.run == run));
            if running {
                stop(lua, "stopped");
            }
            FINISHED.with(|f| f.borrow_mut().retain(|x| x.log.run != run));
            Ok(json!({}))
        }
        "events" => Ok(Json::Array(take_pushes())),
        _ => Err(format!("Unknown envlog request envlog.{verb}")),
    }
}

fn page_of(log: &EnvLog, after: u64, limit: usize, filter: &PageFilter) -> Page {
    // A finished log has no builder: page it the same way.
    let mut b = EnvLogBuilder::new(log.run.clone(), log.script.clone(), log.mode.clone(), Caps::default());
    let _ = &mut b;
    let text = filter.text.as_deref().map(str::to_lowercase);
    let events: Vec<Event> = log
        .events
        .iter()
        .chain(log.tail.iter())
        .filter(|e| e.seq > after)
        .filter(|e| filter.cats.as_ref().is_none_or(|c| c.contains(&e.cat)))
        .filter(|e| filter.kinds.as_ref().is_none_or(|k| k.iter().any(|k| k == e.kind.tag())))
        .filter(|e| filter.tid.is_none_or(|t| t == e.tid))
        .filter(|e| !filter.flags_only || !e.flags.is_empty())
        .filter(|e| text.as_ref().is_none_or(|t| serde_json::to_string(e).is_ok_and(|s| s.to_lowercase().contains(t))))
        .take(limit)
        .cloned()
        .collect();
    Page { seq: events.last().map_or(after, |e| e.seq), events, cut: log.cut.clone(), state: log.state.clone(), restart: false }
}

fn summary(log: &EnvLog) -> Json {
    let mut out = summary_base(log);
    // Optional (envcrypto): the page ignores fields it does not know.
    if let Some(c) = log.crypto.as_deref() {
        out["crypto"] = crypto::summary(c);
        // Optional (envrecon): the reconstructed algorithms, by name and status.
        if !c.recon.is_empty() && out["crypto"].is_object() {
            out["crypto"]["recon"] = Json::Array(
                c.recon
                    .iter()
                    .map(|a| serde_json::json!({"name": a.name, "status": a.status, "detail": a.detail, "structure": a.structure, "calls": a.calls, "matched": a.matched}))
                    .collect(),
            );
        }
    }
    out
}

fn summary_base(log: &EnvLog) -> Json {
    let mut counts: HashMap<String, u64> = HashMap::new();
    let mut files = Vec::new();
    let mut requests = Vec::new();
    for e in log.events.iter().chain(log.tail.iter()) {
        *counts.entry(serde_json::to_value(e.cat).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()).or_default() += 1;
        if let EventKind::Call { api: Some(api), .. } = &e.kind {
            match api {
                ApiDetail::File { op, path, size, sha256, head } if op != "read" => files.push(json!({"op":op,"path":path,"size":size,"sha256":sha256,"head":head,"seq":e.seq})),
                ApiDetail::Http { url, method, sent, fake, status, url_class, .. } => requests.push(json!({"url":url,"method":method,"sent":sent,"fake":fake,"status":status,"url_class":url_class,"seq":e.seq})),
                _ => {}
            }
        }
    }
    json!({
        "state": log.state,
        "events": log.events.len(),
        // After a cut the kept events are only part of the run: the cut
        // knows the real total (the ended push and the .lua say the same).
        "total": log.cut.as_ref().map_or((log.events.len() + log.tail.len()) as u64, |c| c.total),
        "threads": log.threads.len(),
        "flags": log.flags,
        "counts": counts,
        "files": files,
        "requests": requests,
        "duration_us": log.duration_us,
        "cut": log.cut,
        // The page reads {site, n, display?, seq?}: seq is the latest Repeat
        // on that line (busiest lines are per line, pc 0) (the row it jumps to), display what it repeated.
        "repeats_top": log.counters.repeats.iter().take(10).map(|(site, n)| {
            let rep = log.events.iter().chain(log.tail.iter()).rev().find(|e| matches!(&e.kind, EventKind::Repeat { site: s, .. } if s.chunk == site.chunk && s.line == site.line));
            let display = rep.and_then(|e| match &e.kind {
                EventKind::Repeat { of, .. } => serde_json::to_value(of.as_ref()).ok().and_then(|v| {
                    let c = v.get("callee")?;
                    c.get("name").or_else(|| c.get("method")).and_then(|x| x.as_str()).map(str::to_owned)
                }),
                _ => None,
            });
            let mut o = json!({"site": site, "n": n});
            if let Some(e) = rep { o["seq"] = json!(e.seq); }
            if let Some(d) = display { o["display"] = json!(d); }
            o
        }).collect::<Vec<_>>(),
    })
}

/// Test seam (H16): the cookie the secret matcher uses.
#[cfg(test)]
pub(crate) fn set_test_cookie(cookie: Option<&[u8]>) {
    TEST_COOKIE.with(|c| *c.borrow_mut() = cookie.map(<[u8]>::to_vec));
}

#[cfg(test)]
pub(crate) fn network_calls() -> u64 {
    NETWORK_CALLS.with(Cell::get)
}

/// The finished log of `run` (tests and the session's end).
pub(crate) fn finished_log(run: &str) -> Option<EnvLog> {
    FINISHED.with(|f| f.borrow().iter().find(|x| x.log.run == run).map(|x| x.log.clone()))
}

/// Forget everything (the VM ends).
pub(crate) fn vm_closed(lua: &Lua) {
    if RUN.with(|r| r.borrow().as_ref().is_some_and(|run| run.vm == vm_key(lua))) {
        stop(lua, "client_ended");
    }
    if LATCH_ANY.with(Cell::get) {
        let vm = vm_key(lua);
        LATCHED.with(|l| {
            let mut l = l.borrow_mut();
            l.remove(&vm);
            LATCH_ANY.with(|a| a.set(!l.is_empty()));
        });
    }
}
