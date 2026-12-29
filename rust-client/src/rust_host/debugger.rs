//! The app's script debugger, for scripts the user runs through Rove (the
//! editor's Debug button): breakpoints, pause, step over/into/out, the call
//! stack, locals/upvalues/globals, watch expressions and pause on errors.
//! Design: ~/relcheck/debugger/DESIGN.md (contract v1).
//!
//! How a pause works. Luau's own debug hooks (`debugbreak` for breakpoints,
//! `debugstep` for single steps) are installed only while a run is attached.
//! A hook that decides to stop yields the thread the way the deadline
//! interrupt preempts it (the host's private preemption marker), so every
//! resume site already passes it up: a coroutine's resumer yields the marker
//! on, up to the scheduler. The scheduler sees the debugger's note
//! (`take_paused_in_resume`) and parks that task instead of queueing it again:
//! only that script's thread waits, the frame loop, other scripts and the
//! network go on. Continuing resumes the parked task; the VM restarts the
//! instruction the hook stopped at, the hook fires there once more and lets
//! it run (the "skip once" below).
//!
//! What a game script can see: nothing. Without a run the hooks are NULL, no
//! proto holds a break instruction and no thread single-steps. With one, only
//! the run's own protos are patched and only the run's own threads (the
//! "debug set") ever stop; the hooks return at once for every other thread.
//!
//! Threading: everything here lives on the VM owner thread. The hooks touch
//! only raw Luau API calls and this module's state (never the World), and
//! every VM callback borrows the state with `try_borrow_mut`.
use super::world::{self, WorldRef};
use mlua::{ffi, Function, Lua, MultiValue, Table, Thread, Value};
use serde_json::{json, Value as Json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_void};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn rove_dbg_where(l: *mut ffi::lua_State, proto: *mut *const c_void, pc: *mut c_int) -> c_int;
    fn rove_dbg_closure_proto(closure: *const c_void) -> *const c_void;
    fn rove_dbg_proto_tree(proto: *const c_void, out: *mut *const c_void, cap: c_int) -> c_int;
    fn rove_dbg_proto_has_break(proto: *const c_void) -> c_int;
    fn rove_dbg_lone_final_return(proto: *const c_void, pc: c_int) -> c_int;
    fn rove_dbg_singlestep(l: *mut ffi::lua_State) -> c_int;
    fn rove_dbg_lift_top(l: *mut ffi::lua_State) -> c_int;
    fn rove_dbg_flags(l: *mut ffi::lua_State) -> c_int;
    fn rove_dbg_set_flags(l: *mut ffi::lua_State, set: c_int, clear: c_int);
    fn rove_dbg_costatus(l: *mut ffi::lua_State) -> c_int;
    fn rove_vm_preempt_held() -> c_int;
    fn rove_mark_preempted(l: *mut ffi::lua_State);
}

// lstate.h ROVE_THREAD_DEBUG*.
const FLAG_PAUSED: c_int = 4;
const FLAG_MOVED: c_int = 16;
const FLAG_ALL: c_int = 4 | 8 | 16;

/// The deadline interrupt's preemption marker (scheduler/deadline_interrupt.rs).
const MARKER_KEY: &[u8] = b"__rove_host_deadline_interrupt";

const MAX_BREAKPOINTS: usize = 256;
const MAX_EXPR: usize = 1024;
const MAX_EVAL_EXPR: usize = 4096;
const MAX_PAUSED: usize = 8;
const MAX_FRAMES: usize = 64;
const MAX_WALK: i32 = 200;
const MAX_LISTED: usize = 200;
const MAX_KEYS: usize = 10_000;
const MAX_REFS: usize = 20_000;
const VALUE_CHARS: usize = 200;
const STRING_PAGE: usize = 65_536;
const STRING_READABLE: usize = 1024 * 1024;
const LOGS_PER_SECOND: u32 = 50;
const THREAD_EVENTS_PER_SECOND: u32 = 20;
const CAUGHT_LIFETIME: Duration = Duration::from_secs(60);
const CAUGHT_PER_SECOND: u32 = 20;
const MAX_CAUGHT_HELD: usize = 256;
const WATCH_BUDGET: Duration = Duration::from_millis(50);
const CONDITION_BUDGET: Duration = Duration::from_millis(10);
const DEFAULT_IDLE: Duration = Duration::from_secs(600);
const MAX_EVENTS: usize = 1024;
/// The eval chunk's name: hidden as host glue (ldo.cpp) and from stacks here.
const EVAL_CHUNK: &str = "=rove-debug-eval";

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static EVALUATING: Cell<bool> = const { Cell::new(false) };
    /// The thread a hook paused in the running scheduler resume.
    static PAUSED_IN_RESUME: Cell<usize> = const { Cell::new(0) };
    /// The scheduler task being resumed right now (its thread's address).
    static RESUMING: Cell<usize> = const { Cell::new(0) };
    static STATE: RefCell<Option<Debugger>> = const { RefCell::new(None) };
    /// Threads the VM freed while the state was borrowed.
    static FREED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// Events or a run are waiting for the live group's tick.
    static HAS_WORK: Cell<bool> = const { Cell::new(false) };
}

/// Whether a debug run is attached on this OS thread (the scheduler's and the
/// VM callbacks' one check when off).
#[inline]
pub fn active() -> bool {
    ACTIVE.with(Cell::get)
}

/// Whether the live group's tick has something to do.
pub fn wants_tick() -> bool {
    HAS_WORK.with(Cell::get)
}

fn idle_limit() -> Duration {
    std::env::var("ROVE_DEBUG_IDLE_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_IDLE)
}

/// Marks the scheduler task being resumed, for the length of one resume.
pub struct ResumeGuard(usize);

impl ResumeGuard {
    pub fn enter(key: usize) -> Self {
        Self(RESUMING.with(|r| r.replace(key)))
    }
}

impl Drop for ResumeGuard {
    fn drop(&mut self) {
        RESUMING.with(|r| r.set(self.0));
    }
}

/// A thread the debugger paused in a scheduler resume.
#[derive(Debug)]
pub struct PausedToken(usize);

pub fn take_paused_in_resume() -> Option<PausedToken> {
    let thread = PAUSED_IN_RESUME.with(|p| p.replace(0));
    (thread != 0).then_some(PausedToken(thread))
}

// ---------------------------------------------------------------- state

struct Debugger {
    callbacks: usize,
    main: usize,
    run: Option<Run>,
    events: Vec<Json>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StepKind {
    Over,
    Into,
    Out,
}

struct Step {
    thread: usize,
    kind: StepKind,
    depth0: i32,
    line0: i32,
}

#[derive(Clone)]
enum Hit {
    Eq(u64),
    AtLeast(u64),
    Every(u64),
}

impl Hit {
    fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let number = |s: &str| {
            s.trim().parse::<u64>().ok().filter(|n| (1..=1_000_000_000).contains(n)).ok_or_else(|| format!("hit count {text:?} is not N, >=N or %N"))
        };
        if let Some(rest) = text.strip_prefix(">=") {
            Ok(Hit::AtLeast(number(rest)?))
        } else if let Some(rest) = text.strip_prefix('%') {
            Ok(Hit::Every(number(rest)?))
        } else {
            Ok(Hit::Eq(number(text.strip_prefix("==").unwrap_or(text))?))
        }
    }
    fn passes(&self, hits: u64) -> bool {
        match *self {
            Hit::Eq(n) => hits == n,
            Hit::AtLeast(n) => hits >= n,
            Hit::Every(n) => hits % n == 0,
        }
    }
}

#[derive(Clone)]
struct Bp {
    bp: u64,
    line: i32,
    actual: Option<i32>,
    enabled: bool,
    cond: Option<String>,
    hit: Option<Hit>,
    log: Option<String>,
    hits: u64,
    message: Option<String>,
}

impl Bp {
    fn state(&self) -> Json {
        let mut row = json!({"bp": self.bp, "line": self.line, "actual_line": self.actual,
            "verified": self.actual.is_some() && self.message.is_none()});
        if let Some(message) = &self.message {
            row["message"] = json!(message);
        }
        row
    }
}

struct ThreadInfo {
    tid: u32,
    name: String,
    /// The stop of its uncaught error (a post-mortem stop), if any.
    dead_stop: Option<u32>,
}

struct Paused {
    thread: usize,
    tid: u32,
    stop: u32,
    reason: &'static str,
    line: i32,
    /// (stack depth, proto, instruction) the hook stopped at: the hook fires
    /// there once more when the thread runs again.
    point: (i32, usize, i32),
    root_key: usize,
    root: Option<Thread>,
    /// The debugger let it go; its next hook at `point` is the restart.
    releasing: bool,
}

impl Paused {
    fn clone_light(&self) -> Paused {
        Paused { root: self.root.clone(), ..*self }
    }
}

/// A script resumed a thread the debugger had paused (a coroutine.resume of
/// it): the pause is over. Its parked parent is let go at the next tick, and
/// the coroutine.resume it waits in returns (rove_debug_relay_moved).
fn moved_by_script(run: &mut Run, paused: Paused, events: &mut Vec<Json>, free: impl Fn(&Holder)) {
    if let Some(holder) = run.holders.remove(&paused.stop) {
        free(&holder);
    }
    run.refs.retain(|_, r| r.owner != paused.stop);
    if let Some(root) = paused.root.clone() {
        if paused.root_key != paused.thread {
            run.pending_release.push((paused.root_key, root));
        } else {
            run.pending_unpark.push(paused.root_key);
        }
    }
    events.push(json!({"type":"continued","run":run.id,"thread":paused.tid,"by":"script"}));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Locals,
    Upvalues,
    Varargs,
    Globals,
}

enum Target {
    Scope { frame: usize, kind: ScopeKind },
    /// A Lua value pinned in the holder's pins (`keys`: the pinned key list
    /// of a table, taken at its first expansion).
    Pinned { pin: i64, keys: Option<(i64, usize)> },
    FnUpvalues { pin: i64 },
    Instance { id: String },
    InstanceChildren { id: String },
}

struct RefEntry {
    owner: u32,
    target: Target,
}

#[derive(Clone)]
struct FrameInfo {
    name: String,
    source: &'static str,
    line: Option<i32>,
    chunk: Option<String>,
    /// Index of its table in the snapshot (1-based), Lua frames only.
    slot: Option<i64>,
    locals: Vec<String>,
    upvalues: Vec<String>,
    varargs: usize,
}

/// What one stop (or caught-error snapshot, or eval result) keeps alive: a
/// registry table with the frames' values (`[i]` per frame) and the pins of
/// values the UI expanded (`[0]`).
struct Holder {
    reg: c_int,
    frames: Vec<FrameInfo>,
    total: usize,
    tid: u32,
    expires: Option<Instant>,
}

struct Run {
    id: String,
    script_name: String,
    /// The run's root function, in the store (`store_put`).
    root_fn: c_int,
    job: u64,
    root_thread: usize,
    root_done: bool,
    protos: HashSet<usize>,
    threads: HashMap<usize, ThreadInfo>,
    next_tid: u32,
    paused: Vec<Paused>,
    next_stop: u32,
    step: Option<Step>,
    pause_requested: bool,
    entry: bool,
    breakpoints: Vec<Bp>,
    patched: Vec<i32>,
    uncaught: bool,
    caught: bool,
    holders: HashMap<u32, Holder>,
    refs: HashMap<u32, RefEntry>,
    next_ref: u32,
    eval_holder: Option<u32>,
    last_command: Instant,
    started_at: u64,
    state_sent: &'static str,
    skipped_at: HashMap<(u64, i32), Instant>,
    logs: (Instant, u32, u32),
    thread_events: (Instant, u32, u32),
    last_exception: Option<Instant>,
    last_caught: Option<(usize, i32, Instant)>,
    /// Parked tasks to let go at the next tick: their paused coroutine was
    /// resumed by the script itself, so the coroutine.resume they wait in
    /// returns (see rove_debug_relay_moved).
    pending_release: Vec<(usize, Thread)>,
    /// Parked tasks a script resumed itself: only the debugger's hold goes.
    pending_unpark: Vec<usize>,
    /// The proto of the run's root function (the script's body).
    root_proto: usize,
    /// Whether the run's threads single-step (`set_singlestep`).
    stepping: bool,
    /// Caught-error snapshots this second (start, count).
    caught_window: (Instant, u32),
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn callbacks_of(lua: &Lua) -> (usize, usize) {
    let mut out = (0usize, 0usize);
    let _ = unsafe {
        lua.exec_raw::<()>((), |state| {
            out = (ffi::lua_callbacks(state) as usize, ffi::lua_mainthread(state) as usize);
        })
    };
    out
}

/// Runs `f` on this VM's debugger state (made on first use).
fn with_state<R>(lua: &Lua, f: impl FnOnce(&mut Debugger) -> R) -> Result<R, String> {
    let (callbacks, main) = callbacks_of(lua);
    STATE.with(|state| {
        let mut state = state.try_borrow_mut().map_err(|_| "busy".to_owned())?;
        if state.as_ref().is_some_and(|d| d.callbacks != callbacks) {
            // Another VM's debugger on this OS thread: v1 keeps one.
            if state.as_ref().is_some_and(|d| d.run.is_some()) {
                return Err("busy".to_owned());
            }
            *state = None;
        }
        let d = state.get_or_insert_with(|| Debugger { callbacks, main, run: None, events: Vec::new() });
        d.settle_freed();
        Ok(f(d))
    })
}

/// The state from inside a VM callback: `None` when it is borrowed (the
/// callback then does nothing) or belongs to another VM.
fn with_state_raw<R>(l: *mut ffi::lua_State, f: impl FnOnce(&mut Debugger) -> R) -> Option<R> {
    let callbacks = unsafe { ffi::lua_callbacks(l) } as usize;
    STATE.with(|state| {
        let mut state = state.try_borrow_mut().ok()?;
        let d = state.as_mut().filter(|d| d.callbacks == callbacks)?;
        d.settle_freed();
        Some(f(d))
    })
}

impl Debugger {
    fn settle_freed(&mut self) {
        match self.run.as_mut() {
            Some(run) => run.settle_freed(),
            None => FREED.with(|f| {
                let _ = f.try_borrow_mut().map(|mut f| f.clear());
            }),
        }
    }

    fn push(&mut self, event: Json) {
        if self.events.len() >= MAX_EVENTS {
            self.events.remove(0);
        }
        self.events.push(event);
        HAS_WORK.with(|w| w.set(true));
    }
}

impl Run {
    /// Forgets the threads the VM freed while the state was borrowed. Any
    /// allocation (a snapshot's tables, a resume) can run a GC step that
    /// frees one of `threads`: call this before touching their pointers
    /// after Lua may have run.
    fn settle_freed(&mut self) {
        let freed = FREED.with(|f| f.try_borrow_mut().map(|mut f| std::mem::take(&mut *f)).unwrap_or_default());
        for thread in freed {
            self.forget_thread(thread);
        }
    }

    fn forget_thread(&mut self, thread: usize) {
        if self.threads.remove(&thread).is_some() {
            self.paused.retain(|p| p.thread != thread);
            if self.step.as_ref().is_some_and(|s| s.thread == thread) {
                self.step = None;
            }
        }
    }

    fn tid(&self, thread: usize) -> Option<u32> {
        self.threads.get(&thread).map(|t| t.tid)
    }

    fn thread_of(&self, tid: u32) -> Option<usize> {
        self.threads.iter().find(|(_, info)| info.tid == tid).map(|(ptr, _)| *ptr)
    }

    fn live_paused(&self) -> usize {
        self.paused.iter().filter(|p| !p.releasing).count()
    }

    fn state(&self) -> &'static str {
        if self.live_paused() > 0 {
            "paused"
        } else if self.root_done {
            "idle"
        } else {
            "running"
        }
    }

    fn add_thread(&mut self, thread: usize, name: String) -> Option<u32> {
        if self.threads.contains_key(&thread) {
            return None;
        }
        let tid = self.next_tid;
        self.next_tid += 1;
        self.threads.insert(thread, ThreadInfo { tid, name, dead_stop: None });
        if self.pause_requested || self.step.as_ref().is_some_and(|s| s.kind == StepKind::Into) {
            unsafe { ffi::lua_singlestep(thread as *mut ffi::lua_State, 1) };
        }
        Some(tid)
    }

    fn set_singlestep(&mut self, on: bool) {
        self.settle_freed();
        self.stepping = on;
        for thread in self.threads.keys() {
            unsafe { ffi::lua_singlestep(*thread as *mut ffi::lua_State, on as c_int) };
        }
    }

    /// A `thread` event, at most 20 per second (then one "many").
    fn thread_event(&mut self, events: &mut Vec<Json>, tid: u32, reason: &str, name: &str) {
        let now = Instant::now();
        if now.duration_since(self.thread_events.0) >= Duration::from_secs(1) {
            if self.thread_events.2 > 0 {
                events.push(json!({"type":"thread","run":self.id,"reason":"many","count":self.thread_events.2}));
            }
            self.thread_events = (now, 0, 0);
        }
        if self.thread_events.1 < THREAD_EVENTS_PER_SECOND {
            self.thread_events.1 += 1;
            events.push(json!({"type":"thread","run":self.id,"thread":tid,"reason":reason,"name":name}));
        } else {
            self.thread_events.2 += 1;
        }
    }

    fn skipped(&mut self, events: &mut Vec<Json>, bp: Option<u64>, line: i32, why: &str) {
        let key = (bp.unwrap_or(0), line);
        let now = Instant::now();
        if self.skipped_at.get(&key).is_some_and(|at| now.duration_since(*at) < Duration::from_secs(5)) {
            return;
        }
        if self.skipped_at.len() > 1024 {
            self.skipped_at.clear();
        }
        self.skipped_at.insert(key, now);
        let mut event = json!({"type":"skipped","run":self.id,"line":line,"why":why});
        if let Some(bp) = bp {
            event["bp"] = json!(bp);
        }
        events.push(event);
    }

    fn next_stop(&mut self) -> u32 {
        self.next_stop += 1;
        self.next_stop
    }
}

// ------------------------------------------------------- starting a run

/// A debug run's options, read from the execute op's `debug` object.
pub struct Begin {
    run: String,
    script_name: String,
    breakpoints: Vec<Bp>,
    stop_on_entry: bool,
    uncaught: bool,
    caught: bool,
}

/// A run whose root function is loaded and patched, not yet started.
pub struct Prepared {
    begin: Begin,
    protos: HashSet<usize>,
    /// The run's root function, in the store (`store_put`).
    root_fn: c_int,
    patched: Vec<i32>,
}

fn parse_breakpoints(rows: Option<&Json>) -> Result<Vec<Bp>, String> {
    let Some(rows) = rows.filter(|r| !r.is_null()) else { return Ok(Vec::new()) };
    let rows = rows.as_array().ok_or("breakpoints must be a list")?;
    if rows.len() > MAX_BREAKPOINTS {
        return Err(format!("at most {MAX_BREAKPOINTS} breakpoints"));
    }
    let text = |row: &Json, key: &str| -> Result<Option<String>, String> {
        match row.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::String(s)) if s.len() <= MAX_EXPR => Ok((!s.trim().is_empty()).then(|| s.clone())),
            Some(Json::String(_)) => Err(format!("a breakpoint's {key} is at most 1 KiB")),
            Some(_) => Err(format!("a breakpoint's {key} must be text")),
        }
    };
    rows.iter()
        .map(|row| {
            let bp = row["bp"].as_u64().ok_or("a breakpoint needs a number bp")?;
            let line = row["line"].as_i64().filter(|l| (1..=10_000_000).contains(l)).ok_or("a breakpoint needs a line")? as i32;
            let hit = text(row, "hit")?.map(|h| Hit::parse(&h)).transpose()?;
            Ok(Bp {
                bp,
                line,
                actual: None,
                enabled: row["enabled"].as_bool().unwrap_or(true),
                cond: text(row, "condition")?,
                hit,
                log: text(row, "log")?,
                hits: 0,
                message: None,
            })
        })
        .collect()
}

fn run_id(args: &Json) -> Result<String, String> {
    args["run"]
        .as_str()
        .filter(|r| !r.is_empty() && r.len() <= 64 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        .map(str::to_owned)
        .ok_or_else(|| "run not found".to_owned())
}

/// Reads the `debug` object of an execute op. Refuses (with a `start_failed`
/// event) when a run is already attached on this client.
pub fn begin(lua: &Lua, debug: &Json) -> Result<Begin, String> {
    let run = run_id(debug).map_err(|_| "a debug run needs a run id".to_owned())?;
    let fail = |message: String| {
        let _ = with_state(lua, |d| d.push(json!({"type":"start_failed","run":run,"error":"refused","message":message})));
        message
    };
    let breakpoints = parse_breakpoints(debug.get("breakpoints")).map_err(fail)?;
    let busy = with_state(lua, |d| d.run.is_some()).unwrap_or(true);
    if busy {
        return Err(fail("busy".into()));
    }
    Ok(Begin {
        script_name: debug["script_name"].as_str().unwrap_or("script").chars().take(200).collect(),
        breakpoints,
        stop_on_entry: debug["stop_on_entry"].as_bool().unwrap_or(false),
        uncaught: debug["pause_on"]["uncaught"].as_bool().unwrap_or(true),
        caught: debug["pause_on"]["caught"].as_bool().unwrap_or(false),
        run,
    })
}

/// The run did not start (`error`: "compile" or "refused").
pub fn start_failed(lua: &Lua, begin: Begin, error: &str, message: &str) {
    let mut event = json!({"type":"start_failed","run":begin.run,"error":error,"message":first_line(message)});
    if error == "compile" {
        if let Some(line) = error_line(message) {
            event["line"] = json!(line);
        }
    }
    let _ = with_state(lua, |d| d.push(event));
}

/// The line of a compile error ("chunk:12: message").
fn error_line(message: &str) -> Option<u32> {
    let mut rest = message;
    while let Some(at) = rest.find(':') {
        let after = &rest[at + 1..];
        let after = after.strip_prefix(' ').unwrap_or(after);
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() && after[digits.len()..].starts_with(':') {
            return digits.parse().ok();
        }
        rest = after;
    }
    None
}

fn function_protos(function: &Function) -> HashSet<usize> {
    let proto = unsafe { rove_dbg_closure_proto(function.to_pointer()) };
    let mut out = vec![std::ptr::null::<c_void>(); 4096];
    let n = unsafe { rove_dbg_proto_tree(proto, out.as_mut_ptr(), out.len() as c_int) } as usize;
    if n > out.len() {
        out = vec![std::ptr::null(); n];
        unsafe { rove_dbg_proto_tree(proto, out.as_mut_ptr(), out.len() as c_int) };
    }
    out.into_iter().take(n).map(|p| p as usize).collect()
}

/// lua_breakpoint on the root function: the line it set (the next line with
/// code), or None.
fn patch_line(lua: &Lua, function: &Function, line: i32, on: bool) -> Option<i32> {
    let mut set = -1;
    let _ = unsafe {
        lua.exec_raw::<()>(function.clone(), |state| {
            set = ffi::lua_breakpoint(state, -1, line, on as c_int);
        })
    };
    (set > 0).then_some(set)
}

/// Patch `breakpoints` into the root function (lines already patched are
/// cleared first). Returns the patched lines.
fn apply_breakpoints(lua: &Lua, function: &Function, old: &[i32], breakpoints: &mut [Bp]) -> Vec<i32> {
    for line in old {
        patch_line(lua, function, *line, false);
    }
    let mut patched = Vec::new();
    for bp in breakpoints.iter_mut() {
        bp.message = None;
        if !bp.enabled {
            bp.actual = None;
            continue;
        }
        bp.actual = patch_line(lua, function, bp.line, true);
        match bp.actual {
            Some(line) => {
                if !patched.contains(&line) {
                    patched.push(line);
                }
            }
            None => bp.message = Some("no code on or after this line".into()),
        }
    }
    patched
}

/// Patches the run's breakpoints into its freshly loaded root function.
pub fn prepare(lua: &Lua, mut begin: Begin, function: &Function) -> Prepared {
    let protos = function_protos(function);
    let patched = apply_breakpoints(lua, function, &[], &mut begin.breakpoints);
    let root_fn = store_put(lua, function.clone());
    Prepared { begin, protos, root_fn, patched }
}

/// The run's job could not be queued: undo the patches.
pub fn abort(lua: &Lua, prepared: Prepared, error: &str) {
    if let Ok(function) = store_get::<Function>(lua, prepared.root_fn) {
        for line in &prepared.patched {
            patch_line(lua, &function, *line, false);
        }
    }
    store_drop(lua);
    start_failed(lua, prepared.begin, "refused", error);
}

unsafe extern "C-unwind" fn dbg_break(l: *mut ffi::lua_State, ar: *mut ffi::lua_Debug) {
    unsafe { hook(l, ar, true) }
}

unsafe extern "C-unwind" fn dbg_step(l: *mut ffi::lua_State, ar: *mut ffi::lua_Debug) {
    unsafe { hook(l, ar, false) }
}

fn install_hooks(lua: &Lua, on: bool, caught: bool) {
    let _ = unsafe {
        lua.exec_raw::<()>((), |state| {
            let cb = ffi::lua_callbacks(state);
            (*cb).debugbreak = on.then_some(dbg_break as unsafe extern "C-unwind" fn(_, _));
            (*cb).debugstep = on.then_some(dbg_step as unsafe extern "C-unwind" fn(_, _));
            (*cb).debugprotectederror = (on && caught).then_some(dbg_caught as unsafe extern "C-unwind" fn(_));
        })
    };
}

/// Starts the run: its root thread joins the debug set, the hooks go in and
/// `started` is sent. The root has not run yet.
pub fn attach(lua: &Lua, prepared: Prepared, root: Option<Thread>, job: u64) {
    let Prepared { begin, protos, root_fn, patched } = prepared;
    let Some(root) = root else {
        abort(lua, Prepared { begin, protos, root_fn, patched }, "the run has no thread");
        return;
    };
    let root_ptr = root.to_pointer() as usize;
    let caught = begin.caught;
    let result = with_state(lua, |d| {
        let mut run = Run {
            id: begin.run.clone(),
            script_name: begin.script_name.clone(),
            root_fn,
            job,
            root_thread: root_ptr,
            root_done: false,
            protos,
            threads: HashMap::new(),
            next_tid: 1,
            paused: Vec::new(),
            next_stop: 0,
            step: None,
            pause_requested: begin.stop_on_entry,
            entry: begin.stop_on_entry,
            breakpoints: begin.breakpoints.clone(),
            patched,
            uncaught: begin.uncaught,
            caught,
            holders: HashMap::new(),
            refs: HashMap::new(),
            next_ref: 1,
            eval_holder: None,
            last_command: Instant::now(),
            started_at: now_ms(),
            state_sent: "running",
            skipped_at: HashMap::new(),
            logs: (Instant::now(), 0, 0),
            thread_events: (Instant::now(), 0, 0),
            last_exception: None,
            last_caught: None,
            pending_release: Vec::new(),
            pending_unpark: Vec::new(),
            root_proto: 0,
            stepping: false,
            caught_window: (Instant::now(), 0),
        };
        if let Ok(function) = store_get::<Function>(lua, run.root_fn) {
            run.root_proto = unsafe { rove_dbg_closure_proto(function.to_pointer()) } as usize;
        }
        run.add_thread(root_ptr, "main".into());
        let states: Vec<Json> = run.breakpoints.iter().map(Bp::state).collect();
        d.push(json!({"type":"started","run":run.id,"breakpoints":states,"state":"running"}));
        d.run = Some(run);
    });
    if result.is_ok() {
        ACTIVE.with(|a| a.set(true));
        HAS_WORK.with(|w| w.set(true));
        install_hooks(lua, true, caught);
    }
}

// ------------------------------------------------------ VM callbacks

/// A thread made (`parent` set) or freed: the debug set follows coroutines
/// its own threads create.
pub fn on_thread_event(parent: *mut ffi::lua_State, thread: *mut ffi::lua_State) {
    let key = thread as usize;
    if EVALUATING.with(Cell::get) && !parent.is_null() {
        return;
    }
    let done = with_state_raw(thread, |d| {
        let Some(run) = d.run.as_mut() else { return };
        if parent.is_null() {
            run.forget_thread(key);
        } else if run.threads.contains_key(&(parent as usize)) {
            if let Some(tid) = run.add_thread(key, "coroutine".into()) {
                let mut events = Vec::new();
                run.thread_event(&mut events, tid, "started", "coroutine");
                for e in events {
                    d.push(e);
                }
            }
        }
    });
    if done.is_none() && parent.is_null() {
        let _ = FREED.with(|f| f.try_borrow_mut().map(|mut f| f.push(key)));
    }
}

/// The scheduler queues a new thread for `function`: it joins the debug set
/// when one of the set's threads made it (task.spawn, task.defer, task.delay)
/// or when it runs one of the run's own closures for an executor-owned
/// creator (an event handler the script connected).
pub fn on_enqueue(parent: &Thread, thread: &Thread, function: &Function, owner: &str) {
    if EVALUATING.with(Cell::get) {
        return;
    }
    let parent = parent.to_pointer() as usize;
    let key = thread.to_pointer() as usize;
    let proto = unsafe { rove_dbg_closure_proto(function.to_pointer()) } as usize;
    let _ = with_state_raw(key as *mut ffi::lua_State, |d| {
        let Some(run) = d.run.as_mut() else { return };
        let ours = proto != 0 && run.protos.contains(&proto);
        let kind = if run.threads.contains_key(&parent) {
            "task"
        } else if ours && !owner.starts_with("script:") {
            // A handler of the run's code (a connection it made): every
            // later fire is a thread of the run too.
            "handler"
        } else {
            return;
        };
        let line = function.info().line_defined.unwrap_or(0);
        let name = format!("{kind} @{line}");
        let tid = match run.threads.get_mut(&key) {
            Some(info) => {
                info.name = name.clone();
                info.tid
            }
            None => match run.add_thread(key, name.clone()) {
                Some(tid) => tid,
                None => return,
            },
        };
        let mut events = Vec::new();
        run.thread_event(&mut events, tid, "started", &name);
        for e in events {
            d.push(e);
        }
    });
}

#[derive(Default)]
struct Pending {
    hits: Vec<u64>,
    checks: Vec<(u64, Option<String>, Option<String>)>,
    step_reason: Option<&'static str>,
    stop_tid: u32,
}

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

unsafe fn hook(l: *mut ffi::lua_State, ar: *mut ffi::lua_Debug, is_break: bool) {
    if EVALUATING.with(Cell::get) || !active() {
        return;
    }
    let mut proto: *const c_void = std::ptr::null();
    let mut pc: c_int = 0;
    if unsafe { rove_dbg_where(l, &mut proto, &mut pc) } == 0 {
        return;
    }
    let line = unsafe { (*ar).currentline };
    let depth = unsafe { ffi::lua_stackdepth(l) };
    let key = l as usize;
    let proto = proto as usize;
    let point = (depth, proto, pc);
    let yieldable = unsafe { ffi::lua_isyieldable(l) != 0 && rove_vm_preempt_held() == 0 } && RESUMING.with(Cell::get) != 0;

    // Phase 1: what this hook is (state borrowed; no Lua runs).
    let pending = with_state_raw(l, |d| -> Option<Pending> {
        let run = d.run.as_mut()?;
        let mut events = Vec::new();
        let result = (|| {
            if !run.threads.contains_key(&key) {
                if is_break && run.protos.contains(&proto) {
                    let bp = run.breakpoints.iter().find(|b| b.actual == Some(line)).map(|b| b.bp);
                    run.skipped(&mut events, bp, line, "game_thread");
                }
                return None;
            }
            // A thread that had stopped runs again. Its first hook at the
            // stop point is the restart of that instruction: let it run.
            if let Some(at) = run.paused.iter().position(|p| p.thread == key) {
                let paused = run.paused.remove(at);
                unsafe { rove_dbg_set_flags(l, 0, FLAG_PAUSED) };
                if !paused.releasing {
                    // Not the debugger's doing: a script resumed it itself.
                    if paused.root_key != key {
                        unsafe { rove_dbg_set_flags(l, FLAG_MOVED, 0) };
                    }
                    if PAUSED_IN_RESUME.with(Cell::get) == key {
                        PAUSED_IN_RESUME.with(|p| p.set(0));
                    }
                    moved_by_script(run, paused.clone_light(), &mut events, |h| free_holder_raw(l, h));
                }
                if paused.point == point {
                    return None;
                }
            }
            let tid = run.tid(key)?;
            let in_script = run.protos.contains(&proto);
            let mut pending = Pending { stop_tid: tid, ..Pending::default() };
            if is_break && in_script {
                let matching: Vec<usize> =
                    (0..run.breakpoints.len()).filter(|i| run.breakpoints[*i].enabled && run.breakpoints[*i].actual == Some(line)).collect();
                if !matching.is_empty() && !yieldable {
                    let bp = run.breakpoints[matching[0]].bp;
                    run.skipped(&mut events, Some(bp), line, "not_yieldable");
                    return None;
                }
                for i in matching {
                    let bp = &mut run.breakpoints[i];
                    bp.hits += 1;
                    if bp.hit.as_ref().is_some_and(|h| !h.passes(bp.hits)) {
                        continue;
                    }
                    if bp.cond.is_none() && bp.log.is_none() {
                        pending.hits.push(bp.bp);
                    } else {
                        pending.checks.push((bp.bp, bp.cond.clone(), bp.log.clone()));
                    }
                }
            }
            if !yieldable || !in_script {
                return (!pending.hits.is_empty() || !pending.checks.is_empty()).then_some(pending);
            }
            if run.pause_requested {
                pending.step_reason = Some(if run.entry { "entry" } else { "pause" });
            } else if let Some(step) = &run.step {
                let stop = match step.kind {
                    StepKind::Into => key != step.thread || line != step.line0 || depth != step.depth0,
                    StepKind::Over => key == step.thread && (depth < step.depth0 || (depth == step.depth0 && line != step.line0)),
                    StepKind::Out => key == step.thread && depth < step.depth0,
                };
                if stop && !(proto == run.root_proto && unsafe { rove_dbg_lone_final_return(proto as *const c_void, pc) } != 0) {
                    pending.step_reason = Some("step");
                }
            }
            (!pending.hits.is_empty() || !pending.checks.is_empty() || pending.step_reason.is_some()).then_some(pending)
        })();
        for e in events {
            d.push(e);
        }
        result
    })
    .flatten();
    let Some(mut pending) = pending else { return };

    // Phase 2: conditions and logpoints (Lua runs; the state is free).
    let mut text = None;
    if !pending.checks.is_empty() {
        let Some(lua) = weak_lua(l) else { return };
        for (bp, cond, log) in std::mem::take(&mut pending.checks) {
            if let Some(log) = log {
                let message = interpolate(&lua, l, &log);
                let _ = with_state_raw(l, |d| {
                    if let Some(run) = d.run.as_mut() {
                        if let Some(event) = log_event(run, bp, line, message) {
                            d.push(event);
                        }
                    }
                });
                continue;
            }
            let Some(cond) = cond else { continue };
            match eval_in_hook(&lua, l, &cond, CONDITION_BUDGET) {
                Ok(value) if truthy(&value) => pending.hits.push(bp),
                Ok(_) => {}
                Err(error) => {
                    pending.hits.push(bp);
                    text = Some(format!("condition error: {error}"));
                }
            }
        }
    }
    if pending.hits.is_empty() && pending.step_reason.is_none() {
        return;
    }
    if !yieldable {
        return;
    }

    // Phase 3: stop.
    let stopped = with_state_raw(l, |d| -> bool {
        let Some(run) = d.run.as_mut() else { return false };
        let mut events = Vec::new();
        if run.live_paused() >= MAX_PAUSED {
            let bp = pending.hits.first().copied();
            run.skipped(&mut events, bp, line, "paused_limit");
            for e in events {
                d.push(e);
            }
            return false;
        }
        if unsafe { ffi::lua_checkstack(l, 4) } == 0 {
            return false;
        }
        let reason = if pending.hits.is_empty() { pending.step_reason.unwrap_or("step") } else { "breakpoint" };
        let stop = run.next_stop();
        let Some(holder) = (unsafe { snapshot(l, &run.protos, pending.stop_tid) }) else { return false };
        let frame0 = holder.frames.first().map_or(json!({"name":"?","line":line}), |f| json!({"name":f.name,"line":f.line}));
        // Stops before this one let their caught-error and eval values go.
        let stale: Vec<u32> = run.holders.iter().filter(|(_, h)| h.expires.is_some()).map(|(id, _)| *id).collect();
        for id in stale {
            if let Some(h) = run.holders.remove(&id) {
                free_holder_raw(l, &h);
            }
            run.refs.retain(|_, r| r.owner != id);
        }
        if let Some(eval) = run.eval_holder.take() {
            if let Some(h) = run.holders.remove(&eval) {
                free_holder_raw(l, &h);
            }
            run.refs.retain(|_, r| r.owner != eval);
        }
        run.holders.insert(stop, holder);
        run.paused.push(Paused {
            thread: key,
            tid: pending.stop_tid,
            stop,
            reason,
            line,
            point,
            root_key: RESUMING.with(Cell::get),
            root: None,
            releasing: false,
        });
        run.step = None;
        run.pause_requested = false;
        run.entry = false;
        run.set_singlestep(false);
        let mut event = json!({"type":"stopped","run":run.id,"thread":pending.stop_tid,"stop":stop,"reason":reason,
            "line":line,"hit":pending.hits,"resumable":true,"frame0":frame0});
        if let Some(text) = &text {
            event["text"] = json!(text);
        }
        events.push(event);
        if run.state_sent != "paused" {
            run.state_sent = "paused";
            events.push(json!({"type":"state","run":run.id,"state":"paused"}));
        }
        for e in events {
            d.push(e);
        }
        true
    })
    .unwrap_or(false);
    if !stopped {
        return;
    }
    // Yield like a preemption: the marker goes up to the scheduler.
    unsafe {
        ffi::lua_pushlstring_(l, MARKER_KEY.as_ptr().cast(), MARKER_KEY.len());
        ffi::lua_rawget(l, ffi::LUA_REGISTRYINDEX);
        if ffi::lua_type(l, -1) != ffi::LUA_TTABLE {
            ffi::lua_settop(l, -2);
            let _ = with_state_raw(l, |d| {
                if let Some(run) = d.run.as_mut() {
                    run.paused.retain(|p| p.thread != key);
                }
            });
            return;
        }
        rove_dbg_set_flags(l, FLAG_PAUSED, FLAG_MOVED);
        PAUSED_IN_RESUME.with(|p| p.set(key));
        rove_mark_preempted(l);
        ffi::lua_yield(l, 1);
    }
}

/// The scheduler parked the task of a paused thread.
pub fn on_parked(token: PausedToken, root: Thread) {
    let ptr = root.to_pointer() as *mut ffi::lua_State;
    let release = with_state_raw(ptr, |d| {
        let Some(run) = d.run.as_mut() else { return true };
        match run.paused.iter_mut().find(|p| p.thread == token.0 && !p.releasing) {
            Some(paused) => {
                paused.root_key = root.to_pointer() as usize;
                paused.root = Some(root.clone());
                false
            }
            None => true,
        }
    })
    .unwrap_or(true);
    if release {
        // Nothing waits for this pause any more: let the task go.
        let lua = weak_lua(ptr);
        if let Some(lua) = lua {
            super::scheduler::debug_release(&lua, root.to_pointer() as usize);
            let _ = super::scheduler::resume(&lua, root, MultiValue::new());
        }
    }
}

/// A pause that never reached the scheduler (a host function resumed the
/// thread itself): the thread ran on, so the debugger forgets it.
pub fn pause_lost(token: PausedToken) {
    let l = token.0 as *mut ffi::lua_State;
    let _ = with_state_raw(l, |d| {
        let Some(run) = d.run.as_mut() else { return };
        if let Some(at) = run.paused.iter().position(|p| p.thread == token.0 && !p.releasing) {
            let paused = run.paused.remove(at);
            if let Some(holder) = run.holders.remove(&paused.stop) {
                free_holder_raw(l, &holder);
            }
            run.refs.retain(|_, r| r.owner != paused.stop);
            unsafe { rove_dbg_set_flags(l, 0, FLAG_PAUSED) };
            let event = json!({"type":"continued","run":run.id,"thread":paused.tid,"by":"script"});
            d.push(event);
        }
    });
}

/// An uncaught error ended a scheduler task: a post-mortem stop when the
/// thread is the run's and pause on uncaught errors is on.
pub fn on_uncaught(lua: &Lua, thread: &Thread, error: &mlua::Error) {
    let l = thread.to_pointer() as *mut ffi::lua_State;
    let key = l as usize;
    let text = first_line(&error.to_string());
    let _ = with_state(lua, |d| {
        let Some(run) = d.run.as_mut() else { return };
        if !run.uncaught || !run.threads.contains_key(&key) {
            return;
        }
        let now = Instant::now();
        if run.last_exception.is_some_and(|at| now.duration_since(at) < Duration::from_millis(500)) {
            return;
        }
        run.last_exception = Some(now);
        let tid = run.tid(key).unwrap_or(0);
        let Some(holder) = (unsafe { snapshot(l, &run.protos, tid) }) else { return };
        let line = holder.frames.iter().find_map(|f| f.line).unwrap_or(0);
        let frame0 = holder.frames.first().map_or(json!(null), |f| json!({"name":f.name,"line":f.line}));
        // The previous post-mortem stops go.
        let dead: Vec<u32> = run.threads.values_mut().filter_map(|t| t.dead_stop.take()).collect();
        for stop in dead {
            if let Some(h) = run.holders.remove(&stop) {
                free_holder_raw(l, &h);
            }
            run.refs.retain(|_, r| r.owner != stop);
        }
        let stop = run.next_stop();
        run.holders.insert(stop, holder);
        if let Some(info) = run.threads.get_mut(&key) {
            info.dead_stop = Some(stop);
        }
        let event = json!({"type":"stopped","run":run.id,"thread":tid,"stop":stop,"reason":"exception","line":line,
            "text":text,"hit":[],"resumable":false,"frame0":frame0});
        d.push(event);
    });
}

unsafe extern "C-unwind" fn dbg_caught(l: *mut ffi::lua_State) {
    if EVALUATING.with(Cell::get) || !active() {
        return;
    }
    let key = l as usize;
    let _ = with_state_raw(l, |d| {
        let Some(run) = d.run.as_mut() else { return };
        if !run.caught || !run.threads.contains_key(&key) {
            return;
        }
        // The innermost Luau frame must be the script's own code.
        let mut ar: ffi::lua_Debug = unsafe { std::mem::zeroed() };
        let mut level = 0;
        let mut line = 0;
        let mut found = false;
        while level < 8 && unsafe { ffi::lua_getinfo(l, level, c"sl".as_ptr(), &mut ar) } != 0 {
            let source = unsafe { cstr(ar.source) };
            if source.starts_with("=rove-") || source.starts_with("=__mlua_") {
                return;
            }
            if unsafe { cstr(ar.what) } != "C" && source != "=[C]" {
                if unsafe { ffi::lua_checkstack(l, 2) } == 0 || unsafe { ffi::lua_getinfo(l, level, c"f".as_ptr(), &mut ar) } == 0 {
                    return;
                }
                let proto = unsafe { rove_dbg_closure_proto(ffi::lua_topointer(l, -1)) } as usize;
                unsafe { ffi::lua_settop(l, -2) };
                if !run.protos.contains(&proto) {
                    return;
                }
                line = ar.currentline;
                found = true;
                break;
            }
            level += 1;
        }
        if !found {
            return;
        }
        let now = Instant::now();
        if run.last_caught.is_some_and(|(t, ln, at)| t == key && ln == line && now.duration_since(at) < Duration::from_millis(100)) {
            return;
        }
        run.last_caught = Some((key, line, now));
        // Each snapshot holds a whole stack for a minute: past 20 a second
        // or 256 held, more caught errors give none (a script catching
        // errors at many lines, or in many threads, would hold gigabytes).
        if now.duration_since(run.caught_window.0) >= Duration::from_secs(1) {
            run.caught_window = (now, 0);
        }
        if run.caught_window.1 >= CAUGHT_PER_SECOND || run.holders.values().filter(|h| h.expires.is_some()).count() >= MAX_CAUGHT_HELD {
            return;
        }
        run.caught_window.1 += 1;
        let text = unsafe {
            if ffi::lua_type(l, -1) == ffi::LUA_TSTRING {
                let mut len = 0usize;
                let p = ffi::lua_tolstring(l, -1, &mut len);
                String::from_utf8_lossy(std::slice::from_raw_parts(p as *const u8, len)).into_owned()
            } else {
                "(an error value that is not a string)".to_owned()
            }
        };
        let tid = run.tid(key).unwrap_or(0);
        let Some(mut holder) = (unsafe { snapshot(l, &run.protos, tid) }) else { return };
        holder.expires = Some(now + CAUGHT_LIFETIME);
        let stop = run.next_stop();
        let frames: Vec<Json> = holder.frames.iter().enumerate().map(|(i, f)| frame_json(i, f)).collect();
        run.holders.insert(stop, holder);
        let event = json!({"type":"caught","run":run.id,"thread":tid,"line":line,"text":first_line(&text),
            "snapshot":{"stop":stop,"frames":frames}});
        d.push(event);
    });
}

fn first_line(text: &str) -> String {
    let text = text.split("\nstack traceback:").next().unwrap_or(text);
    let text = text.strip_prefix("runtime error: ").unwrap_or(text);
    cut(text.trim_end(), 2000)
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut s: String = text.chars().take(max).collect();
    s.push('…');
    s
}

fn weak_lua(l: *mut ffi::lua_State) -> Option<Lua> {
    // SAFETY: the VM of a running hook is alive; mlua made it.
    Some(unsafe { Lua::get_or_init_from_ptr(l) }.clone())
}

// ------------------------------------------------------------ snapshots

fn hidden_source(source: &str) -> bool {
    source.starts_with("=__mlua_") || source.starts_with("=rove-")
}

/// The frames of `l` (running in a hook, or dead after an error), their
/// locals, upvalues, varargs, function and environment pinned in one
/// registry table. Raw API only.
unsafe fn snapshot(l: *mut ffi::lua_State, protos: &HashSet<usize>, tid: u32) -> Option<Holder> {
    unsafe {
        // A thread dead of a VM-raised error can have its top inside its last
        // frame's registers: lift it first so nothing below is pushed over.
        let old_top = ffi::lua_gettop(l);
        rove_dbg_lift_top(l);
        if ffi::lua_checkstack(l, 8) == 0 {
            ffi::lua_settop(l, old_top);
            return None;
        }
        let base = ffi::lua_gettop(l);
        ffi::lua_createtable(l, 8, 0);
        let snap = base + 1;
        let mut frames = Vec::new();
        let mut total = 0usize;
        let mut ar: ffi::lua_Debug = std::mem::zeroed();
        let mut level = 0;
        let mut slot = 0i64;
        while level < MAX_WALK && ffi::lua_getinfo(l, level, c"slna".as_ptr(), &mut ar) != 0 {
            let source = cstr(ar.source);
            if hidden_source(&source) {
                level += 1;
                continue;
            }
            total += 1;
            if frames.len() >= MAX_FRAMES {
                level += 1;
                continue;
            }
            let what = cstr(ar.what);
            let is_c = what == "C" || source == "=[C]";
            let name = cstr(ar.name);
            let name = if !name.is_empty() {
                name
            } else if what == "main" {
                "main chunk".to_owned()
            } else if is_c {
                "[C]".to_owned()
            } else {
                "anonymous function".to_owned()
            };
            if is_c {
                frames.push(FrameInfo { name, source: "C", line: None, chunk: None, slot: None, locals: vec![], upvalues: vec![], varargs: 0 });
                level += 1;
                continue;
            }
            let line = (ar.currentline > 0).then_some(ar.currentline);
            let nparams = ar.nparams as c_int;
            let isvararg = ar.isvararg != 0;
            // The frame's table: [1] locals, [2] upvalues, [3] varargs, [4] function, [5] env.
            ffi::lua_createtable(l, 5, 0);
            let ft = ffi::lua_gettop(l);
            if ffi::lua_getinfo(l, level, c"f".as_ptr(), &mut ar) == 0 {
                ffi::lua_pushnil(l);
            }
            let func = ffi::lua_gettop(l);
            let proto = if ffi::lua_type(l, func) == ffi::LUA_TFUNCTION { rove_dbg_closure_proto(ffi::lua_topointer(l, func)) as usize } else { 0 };
            let kind = if protos.contains(&proto) { "script" } else { "other" };
            // Locals.
            ffi::lua_createtable(l, 8, 0);
            let lt = ffi::lua_gettop(l);
            let mut locals = Vec::new();
            for n in 1..=255 {
                let lname = ffi::lua_getlocal(l, level, n);
                if lname.is_null() {
                    break;
                }
                let lname = cstr(lname);
                if lname.starts_with("__rove_") || lname.starts_with('(') || locals.len() >= MAX_LISTED {
                    ffi::lua_settop(l, -2);
                    continue;
                }
                locals.push(lname);
                ffi::lua_rawseti_(l, lt, locals.len() as c_int);
            }
            ffi::lua_rawseti_(l, ft, 1);
            // Upvalues.
            ffi::lua_createtable(l, 4, 0);
            let ut = ffi::lua_gettop(l);
            let mut upvalues = Vec::new();
            if proto != 0 {
                for n in 1..=255 {
                    let uname = ffi::lua_getupvalue(l, func, n);
                    if uname.is_null() {
                        break;
                    }
                    let uname = cstr(uname);
                    if upvalues.len() >= MAX_LISTED || uname.starts_with("__rove_") {
                        ffi::lua_settop(l, -2);
                        continue;
                    }
                    upvalues.push(if uname.is_empty() { format!("upvalue {n}") } else { uname });
                    ffi::lua_rawseti_(l, ut, upvalues.len() as c_int);
                }
            }
            ffi::lua_rawseti_(l, ft, 2);
            // Varargs.
            ffi::lua_createtable(l, 0, 0);
            let vt = ffi::lua_gettop(l);
            let mut varargs = 0;
            if isvararg {
                let mut n = nparams + 1;
                while varargs < MAX_LISTED && ffi::lua_getargument(l, level, n) != 0 {
                    varargs += 1;
                    ffi::lua_rawseti_(l, vt, varargs as c_int);
                    n += 1;
                }
            }
            ffi::lua_rawseti_(l, ft, 3);
            // Function and environment.
            if proto != 0 {
                ffi::lua_getfenv(l, func);
            } else {
                ffi::lua_pushnil(l);
            }
            ffi::lua_rawseti_(l, ft, 5);
            ffi::lua_rawseti_(l, ft, 4); // pops the function
            slot += 1;
            ffi::lua_rawseti_(l, snap, slot as c_int); // pops the frame table
            let chunk = (kind == "other").then(|| source.trim_start_matches(['=', '@']).to_owned());
            frames.push(FrameInfo { name, source: kind, line, chunk, slot: Some(slot), locals, upvalues, varargs });
            level += 1;
        }
        let reg = store_put_raw(l, snap);
        ffi::lua_settop(l, old_top);
        Some(Holder { reg, frames, total, tid, expires: None })
    }
}


// The debugger's values (snapshots, the run's root function, watch
// environments) live in one table under a string key of the registry, not in
// lua_ref slots: a slot, once taken, stays in the registry's array part for
// good (#getreg() would tell a debug run had happened). The table goes when
// the run ends.
const STORE: &std::ffi::CStr = c"Rove.DebugStore";

thread_local! {
    static NEXT_SLOT: Cell<c_int> = const { Cell::new(0) };
}

/// Puts the value at `idx` in the store; its key (> 0). Leaves the stack as it was.
unsafe fn store_put_raw(l: *mut ffi::lua_State, idx: c_int) -> c_int {
    unsafe {
        let idx = ffi::lua_absindex(l, idx);
        if ffi::lua_rawgetfield(l, ffi::LUA_REGISTRYINDEX, STORE.as_ptr()) != ffi::LUA_TTABLE {
            ffi::lua_settop(l, -2);
            ffi::lua_createtable(l, 8, 0);
            ffi::lua_pushvalue(l, -1);
            ffi::lua_rawsetfield(l, ffi::LUA_REGISTRYINDEX, STORE.as_ptr());
        }
        let key = NEXT_SLOT.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        ffi::lua_pushvalue(l, idx);
        ffi::lua_rawseti_(l, -2, key);
        ffi::lua_settop(l, -2);
        key
    }
}

/// Pushes the stored value (nil once freed).
unsafe fn store_get_raw(l: *mut ffi::lua_State, key: c_int) {
    unsafe {
        if ffi::lua_rawgetfield(l, ffi::LUA_REGISTRYINDEX, STORE.as_ptr()) == ffi::LUA_TTABLE {
            ffi::lua_rawgeti_(l, -1, key);
            ffi::lua_remove(l, -2);
        } else {
            ffi::lua_settop(l, -2);
            ffi::lua_pushnil(l);
        }
    }
}

unsafe fn store_free_raw(l: *mut ffi::lua_State, key: c_int) {
    unsafe {
        if ffi::lua_rawgetfield(l, ffi::LUA_REGISTRYINDEX, STORE.as_ptr()) == ffi::LUA_TTABLE {
            ffi::lua_pushnil(l);
            ffi::lua_rawseti_(l, -2, key);
        }
        ffi::lua_settop(l, -2);
    }
}

fn store_put(lua: &Lua, value: impl mlua::IntoLua) -> c_int {
    let mut key = 0;
    let _ = unsafe { lua.exec_raw::<()>(value, |state| key = store_put_raw(state, -1)) };
    key
}

fn store_get<T: mlua::FromLua>(lua: &Lua, key: c_int) -> mlua::Result<T> {
    unsafe { lua.exec_raw::<T>((), |state| store_get_raw(state, key)) }
}

fn store_free(lua: &Lua, key: c_int) {
    let _ = unsafe { lua.exec_raw::<()>((), |state| store_free_raw(state, key)) };
}

/// The run is over: the whole store goes.
fn store_drop(lua: &Lua) {
    let _ = unsafe {
        lua.exec_raw::<()>((), |state| {
            ffi::lua_pushnil(state);
            ffi::lua_rawsetfield(state, ffi::LUA_REGISTRYINDEX, STORE.as_ptr());
        })
    };
    NEXT_SLOT.with(|n| n.set(0));
}

fn free_holder_raw(l: *mut ffi::lua_State, holder: &Holder) {
    if holder.reg > 0 {
        unsafe { store_free_raw(l, holder.reg) };
    }
}

fn free_holder(lua: &Lua, holder: &Holder) {
    if holder.reg > 0 {
        store_free(lua, holder.reg);
    }
}

fn holder_table(lua: &Lua, holder: &Holder) -> Result<Table, String> {
    store_get::<Table>(lua, holder.reg).map_err(|_| "stale ref".to_owned())
}

/// A new holder for values with no stop (an eval while running).
fn new_holder(lua: &Lua, tid: u32) -> Result<Holder, String> {
    let table = lua.create_table().map_err(|e| e.to_string())?;
    let reg = store_put(lua, table);
    Ok(Holder { reg, frames: Vec::new(), total: 0, tid, expires: Some(Instant::now() + CAUGHT_LIFETIME) })
}

fn frame_json(level: usize, frame: &FrameInfo) -> Json {
    let mut row = json!({"level":level,"name":frame.name,"source":frame.source,"line":frame.line});
    if let Some(chunk) = &frame.chunk {
        row["chunk"] = json!(chunk);
    }
    row
}

// ------------------------------------------------------------- values

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Nil | Value::Boolean(false))
}

fn number_text(n: f64) -> String {
    if n.is_nan() {
        "nan".into()
    } else if n.is_infinite() {
        if n > 0.0 { "inf".into() } else { "-inf".into() }
    } else if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else if n.abs() >= 1e15 || n.abs() < 1e-4 {
        format!("{n:e}")
    } else {
        format!("{n}")
    }
}

/// A Luau-quoted string of at most VALUE_CHARS characters.
fn quote(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    let mut chars = 0;
    let text = String::from_utf8_lossy(bytes);
    let valid = std::str::from_utf8(bytes).is_ok();
    if valid {
        for c in text.chars() {
            if chars >= VALUE_CHARS {
                out.push('…');
                return out;
            }
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 32 || c as u32 == 127 => out.push_str(&format!("\\x{:02X}", c as u32)),
                c => out.push(c),
            }
            chars += 1;
        }
    } else {
        let mut i = 0;
        while i < bytes.len() {
            if chars >= VALUE_CHARS {
                out.push('…');
                return out;
            }
            let rest = &bytes[i..];
            let len = match std::str::from_utf8(&rest[..rest.len().min(4)]) {
                Ok(s) => s.chars().next().map_or(1, char::len_utf8),
                Err(e) if e.valid_up_to() > 0 => std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap().chars().next().map_or(1, char::len_utf8),
                Err(_) => 0,
            };
            if len == 0 || rest[0] < 32 || rest[0] == b'"' || rest[0] == b'\\' {
                match rest[0] {
                    b'"' => out.push_str("\\\""),
                    b'\\' => out.push_str("\\\\"),
                    b'\n' => out.push_str("\\n"),
                    b => out.push_str(&format!("\\x{b:02X}")),
                }
                i += 1;
            } else {
                out.push_str(std::str::from_utf8(&rest[..len]).unwrap());
                i += len;
            }
            chars += 1;
        }
    }
    out.push('"');
    out
}

/// The raw field of a value's metatable (no metamethod runs).
fn meta_field(lua: &Lua, value: &Value, field: &'static CStr) -> Value {
    unsafe {
        lua.exec_raw::<Value>(value.clone(), |state| {
            if ffi::lua_getmetatable(state, -1) != 0 {
                ffi::lua_rawgetfield(state, -1, field.as_ptr());
            } else {
                ffi::lua_pushnil(state);
            }
            ffi::lua_insert(state, 1);
            ffi::lua_settop(state, 1);
        })
    }
    .unwrap_or(Value::Nil)
}

fn is_c_function(lua: &Lua, f: &Function) -> bool {
    let mut c = false;
    let _ = unsafe {
        lua.exec_raw::<()>(f.clone(), |state| {
            c = ffi::lua_iscfunction(state, -1) != 0;
        })
    };
    c
}

fn type_name(lua: &Lua, value: &Value) -> String {
    match value {
        Value::Nil => "nil".into(),
        Value::Boolean(_) => "boolean".into(),
        Value::Integer(_) | Value::Number(_) => "number".into(),
        Value::Vector(_) => "Vector3".into(),
        Value::String(_) => "string".into(),
        Value::Table(_) => "table".into(),
        Value::Function(_) => "function".into(),
        Value::Thread(_) => "thread".into(),
        Value::Buffer(_) => "buffer".into(),
        Value::LightUserData(_) => "userdata".into(),
        Value::UserData(_) => {
            if world::instance_id(value).is_some() {
                return "Instance".into();
            }
            match meta_field(lua, value, c"__type") {
                Value::String(s) => s.to_string_lossy().to_string(),
                _ => "userdata".into(),
            }
        }
        _ => "userdata".into(),
    }
}

fn table_count(table: &Table) -> (usize, bool) {
    let mut n = 0usize;
    let _ = table.for_each::<Value, Value>(|_, _| {
        n += 1;
        if n > MAX_KEYS {
            return Err(mlua::Error::RuntimeError("enough".into()));
        }
        Ok(())
    });
    (n.min(MAX_KEYS), n > MAX_KEYS)
}

fn function_text(f: &Function) -> String {
    let info = f.info();
    let name = info.name.unwrap_or_else(|| "anonymous".into());
    if info.what == "C" || info.source.as_deref() == Some("=[C]") {
        format!("function {name} [C]")
    } else {
        format!("function {name} (line {})", info.line_defined.unwrap_or(0))
    }
}

fn thread_status_text(thread: &Thread) -> &'static str {
    match unsafe { rove_dbg_costatus(thread.to_pointer() as *mut ffi::lua_State) } {
        0 => "running",
        1 => "suspended",
        2 => "normal",
        3 => "dead",
        _ => "dead (error)",
    }
}

/// The display text of a value (no user metamethod runs; a host type's own
/// native __tostring does).
fn value_text(lua: &Lua, w: Option<&world::World>, value: &Value) -> String {
    match value {
        Value::Nil => "nil".into(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => number_text(*n),
        Value::Vector(v) => format!("{}, {}, {}", number_text(v.x() as f64), number_text(v.y() as f64), number_text(v.z() as f64)),
        Value::String(s) => quote(&s.as_bytes()),
        Value::Table(t) => {
            let (n, more) = table_count(t);
            if n == 0 {
                "{}".into()
            } else {
                format!("{{…}} ({n}{} {})", if more { "+" } else { "" }, if n == 1 { "entry" } else { "entries" })
            }
        }
        Value::Function(f) => function_text(f),
        Value::Thread(t) => format!("thread: {}", thread_status_text(t)),
        Value::Buffer(b) => format!("buffer ({} bytes)", b.len()),
        Value::UserData(ud) => {
            if let Some(id) = world::instance_id(value) {
                return w.map_or_else(|| "Instance".into(), |w| instance_text(w, &id));
            }
            let kind = type_name(lua, value);
            // Only a host type's own __tostring runs. A script's userdata
            // (newproxy) can carry any native function there (a
            // coroutine.wrap of its own code, print): looking at it must
            // run nothing.
            if ud.type_id().is_none() || !ud.rove_typeof_is_own() {
                return kind;
            }
            if let Value::Function(tostring) = meta_field(lua, value, c"__tostring") {
                if is_c_function(lua, &tostring) {
                    if let Ok(text) = tostring.call::<mlua::String>(value.clone()) {
                        return cut(&text.to_string_lossy(), VALUE_CHARS);
                    }
                }
            }
            kind
        }
        _ => "userdata".into(),
    }
}

fn instance_text(w: &world::World, id: &str) -> String {
    match w.nodes.header_fields(id) {
        Some((class, name, _, destroyed)) => {
            let text = format!("{class} {}", quote(name.as_bytes()));
            if destroyed || !w.nodes.is_live(id) { format!("{text} (destroyed)") } else { text }
        }
        None => "Instance (destroyed)".into(),
    }
}

fn key_name(lua: &Lua, key: &Value) -> String {
    match key {
        Value::String(s) => {
            let bytes = s.as_bytes();
            let ident = !bytes.is_empty()
                && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
                && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_');
            if ident { String::from_utf8_lossy(&bytes).into_owned() } else { format!("[{}]", quote(&bytes)) }
        }
        other => format!("[{}]", value_text(lua, None, other)),
    }
}

/// Builds `Var`s, pinning expandable values in one holder.
struct Vars<'a> {
    lua: &'a Lua,
    world: Option<std::cell::Ref<'a, world::World>>,
    run: &'a mut Run,
    owner: u32,
    pins: Option<Table>,
    next_pin: i64,
}

impl<'a> Vars<'a> {
    fn new(lua: &'a Lua, world: &'a WorldRef, run: &'a mut Run, owner: u32) -> Result<Self, String> {
        let holder = run.holders.get(&owner).ok_or("stale ref")?;
        let snap = holder_table(lua, holder)?;
        let pins = match snap.raw_get::<Value>(0).map_err(|e| e.to_string())? {
            Value::Table(t) => t,
            _ => {
                let t = lua.create_table().map_err(|e| e.to_string())?;
                snap.raw_set(0, t.clone()).map_err(|e| e.to_string())?;
                t
            }
        };
        let next_pin = pins.raw_len() as i64 + 1;
        Ok(Self { lua, world: world.try_borrow().ok(), run, owner, pins: Some(pins), next_pin })
    }

    fn pin(&mut self, value: Value) -> Result<i64, String> {
        let pins = self.pins.as_ref().ok_or("stale ref")?;
        let n = self.next_pin;
        pins.raw_set(n, value).map_err(|e| e.to_string())?;
        self.next_pin += 1;
        Ok(n)
    }

    fn pinned(&self, pin: i64) -> Result<Value, String> {
        self.pins.as_ref().ok_or("stale ref")?.raw_get::<Value>(pin).map_err(|e| e.to_string())
    }

    fn new_ref(&mut self, target: Target) -> Result<u32, String> {
        if self.run.refs.len() >= MAX_REFS {
            return Err("too many values open".into());
        }
        let id = self.run.next_ref;
        self.run.next_ref += 1;
        self.run.refs.insert(id, RefEntry { owner: self.owner, target });
        Ok(id)
    }

    fn instance(&mut self, name: String, id: &str) -> Result<Json, String> {
        let Some(w) = self.world.as_deref() else {
            return Ok(json!({"name":name,"type":"Instance","value":"Instance","raw":{"$ref":id}}));
        };
        let value = instance_text(w, id);
        let class = w.nodes.header_fields(id).map(|(c, ..)| c.to_owned());
        let full_name = world::instance_full_name(w, id).ok();
        let live = w.nodes.is_live(id);
        let mut row = json!({"name":name,"type":"Instance","value":value,"raw":{"$ref":id},"class":class,"full_name":full_name});
        if live {
            row["ref"] = json!(self.new_ref(Target::Instance { id: id.to_owned() })?);
            row["count"] = json!(4);
        }
        Ok(row)
    }

    fn var(&mut self, name: String, value: Value) -> Result<Json, String> {
        let lua = self.lua;
        if let Some(id) = world::instance_id(&value) {
            return self.instance(name, &id);
        }
        let kind = type_name(lua, &value);
        let text = value_text(lua, self.world.as_deref(), &value);
        let mut row = json!({"name":name,"type":kind,"value":text});
        match &value {
            Value::Integer(i) => row["raw"] = json!(i),
            Value::Number(n) if n.is_finite() => row["raw"] = json!(n),
            Value::Number(n) => row["raw"] = json!({"$number": number_text(*n)}),
            Value::Boolean(b) => row["raw"] = json!(b),
            Value::Vector(v) => row["raw"] = json!({"$vector3":[v.x(), v.y(), v.z()]}),
            Value::String(s) => {
                let len = s.as_bytes().len();
                if len > VALUE_CHARS {
                    row["len"] = json!(len);
                    let pin = self.pin(value.clone())?;
                    row["ref"] = json!(self.new_ref(Target::Pinned { pin, keys: None })?);
                }
            }
            Value::Table(t) => {
                let (n, _) = table_count(t);
                let extra = usize::from(t.metatable().is_some());
                if n + extra > 0 {
                    let pin = self.pin(value.clone())?;
                    row["ref"] = json!(self.new_ref(Target::Pinned { pin, keys: None })?);
                    row["count"] = json!(n + extra);
                }
            }
            Value::Function(f) => {
                if !is_c_function(lua, f) {
                    let pin = self.pin(value.clone())?;
                    row["ref"] = json!(self.new_ref(Target::Pinned { pin, keys: None })?);
                    row["count"] = json!(2);
                }
            }
            Value::UserData(_) if kind == "userdata" => {
                if !matches!(meta_field(lua, &value, c"__index"), Value::Nil) || has_metatable(lua, &value) {
                    let pin = self.pin(value.clone())?;
                    row["ref"] = json!(self.new_ref(Target::Pinned { pin, keys: None })?);
                    row["count"] = json!(1);
                }
            }
            _ => {}
        }
        Ok(row)
    }
}

fn has_metatable(lua: &Lua, value: &Value) -> bool {
    let mut has = false;
    let _ = unsafe {
        lua.exec_raw::<()>(value.clone(), |state| {
            has = ffi::lua_getmetatable(state, -1) != 0;
        })
    };
    has
}

fn metatable_of(lua: &Lua, value: &Value) -> Value {
    unsafe {
        lua.exec_raw::<Value>(value.clone(), |state| {
            if ffi::lua_getmetatable(state, -1) == 0 {
                ffi::lua_pushnil(state);
            }
            ffi::lua_insert(state, 1);
            ffi::lua_settop(state, 1);
        })
    }
    .unwrap_or(Value::Nil)
}

fn function_upvalues(lua: &Lua, f: &Function) -> Vec<(String, Value)> {
    let values = unsafe {
        lua.exec_raw::<MultiValue>(f.clone(), |state| {
            let func = ffi::lua_gettop(state);
            let mut n = 1;
            while n <= 255 && ffi::lua_checkstack(state, 3) != 0 {
                let name = ffi::lua_getupvalue(state, func, n);
                if name.is_null() {
                    break;
                }
                let name = cstr(name);
                let label = if name.is_empty() { format!("upvalue {n}") } else { name };
                ffi::lua_pushlstring_(state, label.as_ptr().cast(), label.len());
                ffi::lua_insert(state, -2);
                n += 1;
            }
            ffi::lua_remove(state, func);
        })
    }
    .unwrap_or_default();
    let mut out = Vec::new();
    let mut it = values.into_iter();
    while let (Some(Value::String(name)), Some(value)) = (it.next(), it.next()) {
        out.push((name.to_string_lossy().to_string(), value));
    }
    out
}

/// Sort rank of a table key: array part first, then numbers, strings, booleans, the rest.
fn key_rank(key: &Value) -> u8 {
    match key {
        Value::Integer(_) | Value::Number(_) => 1,
        Value::String(_) => 2,
        Value::Boolean(_) => 3,
        _ => 4,
    }
}

fn key_number(key: &Value) -> Option<f64> {
    match key {
        Value::Integer(i) => Some(*i as f64),
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

// -------------------------------------------------------- evaluation

struct EvalGuard(bool);

impl EvalGuard {
    fn enter() -> Self {
        Self(EVALUATING.with(|e| e.replace(true)))
    }
}

impl Drop for EvalGuard {
    fn drop(&mut self) {
        EVALUATING.with(|e| e.set(self.0));
    }
}

fn eval_message(error: &mlua::Error) -> String {
    let text = first_line(&error.to_string());
    let text = text.strip_prefix("syntax error: ").unwrap_or(&text).to_owned();
    // "rove-debug-eval:1: x" reads better as "x".
    match text.find("rove-debug-eval:") {
        Some(at) => {
            let rest = &text[at + "rove-debug-eval:".len()..];
            let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            rest.strip_prefix(": ").unwrap_or(rest).to_owned()
        }
        None => text,
    }
}

/// Runs `expr` with `env` on a fresh executor thread (hooks off) under a
/// deadline; a yield or the deadline fails it.
fn run_eval(lua: &Lua, env: &Table, expr: &str, budget: Duration) -> Result<MultiValue, String> {
    let _guard = EvalGuard::enter();
    let load = |source: String| {
        lua.load(source).set_name(EVAL_CHUNK).set_environment(env.clone()).into_function()
    };
    let function = match load(format!("return ({expr})")) {
        Ok(f) => f,
        Err(_) => load(expr.to_owned()).map_err(|e| eval_message(&e))?,
    };
    let thread = lua.create_thread(function).map_err(|e| e.to_string())?;
    unsafe { ffi::lua_singlestep(thread.to_pointer() as *mut ffi::lua_State, 0) };
    let (result, cut) = super::scheduler::with_eval_deadline(lua, budget, || thread.resume::<MultiValue>(())).map_err(|e| e.to_string())?;
    match result {
        Ok(values) if thread.status() == mlua::thread::ThreadStatus::Finished => Ok(values),
        Ok(_) if cut => Err("watch expression took too long".into()),
        Ok(_) => Err("attempt to yield in a watch expression".into()),
        Err(_) if cut => Err("watch expression took too long".into()),
        Err(error) => Err(eval_message(&error)),
    }
}

/// An eval environment over a frame: its upvalues, then its locals by name,
/// `__varargs`, and the frame function's environment behind them.
fn frame_env(lua: &Lua, names: &[(String, Value)], varargs: Option<Table>, fenv: Value) -> mlua::Result<Table> {
    let env = lua.create_table()?;
    for (name, value) in names {
        env.raw_set(name.as_str(), value.clone())?;
    }
    if let Some(varargs) = varargs {
        env.raw_set("__varargs", varargs)?;
    }
    if let Value::Table(fenv) = fenv {
        let meta = lua.create_table()?;
        meta.raw_set("__index", fenv.clone())?;
        meta.raw_set("__newindex", fenv)?;
        env.set_metatable(Some(meta))?;
    }
    Ok(env)
}

/// Level 0 of the hooked thread as an eval environment: built raw on that
/// thread (its upvalues, then its locals, over the function's environment).
fn hook_env(lua: &Lua, l: *mut ffi::lua_State) -> Result<Table, String> {
    let reg = unsafe {
        if ffi::lua_checkstack(l, 8) == 0 {
            return Err("no frame".into());
        }
        let base = ffi::lua_gettop(l);
        ffi::lua_createtable(l, 0, 8);
        let env = base + 1;
        let mut ar: ffi::lua_Debug = std::mem::zeroed();
        if ffi::lua_getinfo(l, 0, c"f".as_ptr(), &mut ar) != 0 {
            let func = env + 1;
            for n in 1..=255 {
                let name = ffi::lua_getupvalue(l, func, n);
                if name.is_null() {
                    break;
                }
                if *name == 0 {
                    ffi::lua_settop(l, -2);
                    continue;
                }
                ffi::lua_rawsetfield(l, env, name);
            }
            for n in 1..=255 {
                let name = ffi::lua_getlocal(l, 0, n);
                if name.is_null() {
                    break;
                }
                if *name == 0 || *name == b'(' as c_char {
                    ffi::lua_settop(l, -2);
                    continue;
                }
                ffi::lua_rawsetfield(l, env, name);
            }
            ffi::lua_createtable(l, 0, 2);
            ffi::lua_getfenv(l, func);
            ffi::lua_pushvalue(l, -1);
            ffi::lua_rawsetfield(l, -3, c"__index".as_ptr());
            ffi::lua_rawsetfield(l, -2, c"__newindex".as_ptr());
            ffi::lua_setmetatable(l, env);
        }
        let reg = store_put_raw(l, env);
        ffi::lua_settop(l, base);
        reg
    };
    let table = store_get::<Table>(lua, reg);
    unsafe { store_free_raw(l, reg) };
    table.map_err(|e| e.to_string())
}

fn eval_in_hook(lua: &Lua, l: *mut ffi::lua_State, expr: &str, budget: Duration) -> Result<Value, String> {
    let env = hook_env(lua, l)?;
    run_eval(lua, &env, expr, budget).map(|values| values.into_iter().next().unwrap_or(Value::Nil))
}

/// A logpoint's text: `{expr}` parts evaluated in the frame.
fn interpolate(lua: &Lua, l: *mut ffi::lua_State, text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut env = None;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let expr = &after[..close];
        if env.is_none() {
            env = hook_env(lua, l).ok();
        }
        let value = match &env {
            Some(env) => run_eval(lua, env, expr, CONDITION_BUDGET)
                .map(|v| v.into_iter().next().unwrap_or(Value::Nil)),
            None => Err("no frame".to_owned()),
        };
        match value {
            Ok(Value::String(s)) => out.push_str(&s.to_string_lossy()),
            Ok(value) => out.push_str(&value_text(lua, None, &value)),
            Err(error) => out.push_str(&format!("<{error}>")),
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

fn log_event(run: &mut Run, bp: u64, line: i32, text: String) -> Option<Json> {
    let now = Instant::now();
    let mut out = None;
    if now.duration_since(run.logs.0) >= Duration::from_secs(1) {
        if run.logs.2 > 0 {
            out = Some(json!({"type":"log","run":run.id,"bp":bp,"line":line,
                "text":format!("(logpoint output dropped: {} lines)", run.logs.2)}));
        }
        run.logs = (now, 0, 0);
    }
    if run.logs.1 < LOGS_PER_SECOND {
        run.logs.1 += 1;
        if out.is_none() {
            return Some(json!({"type":"log","run":run.id,"bp":bp,"line":line,"text":cut(&text, 4000)}));
        }
    } else {
        run.logs.2 += 1;
    }
    out
}

// ------------------------------------------------------- live requests

/// `live_debug_<verb>`: the app's debugger commands (live_ops/debug.rs).
pub fn request(lua: &Lua, world: &WorldRef, verb: &str, args: &Json) -> Result<Json, String> {
    if verb == "runs" {
        return with_state(lua, |d| {
            let runs: Vec<Json> = d.run.iter().map(run_info).collect();
            json!({"runs": runs})
        });
    }
    let id = run_id(args)?;
    let result = STATE.with(|state| -> Result<Json, String> {
        let mut guard = state.try_borrow_mut().map_err(|_| "busy".to_owned())?;
        let d = guard.as_mut().ok_or("run not found")?;
        d.settle_freed();
        let mut events = Vec::new();
        let result = match d.run.as_mut() {
            Some(run) if run.id == id => {
                run.last_command = Instant::now();
                command(lua, world, run, verb, args, &mut events)
            }
            _ => Err("run not found".into()),
        };
        for e in events {
            d.push(e);
        }
        result
    });
    // Detach and stop end the run outside the borrow (they resume threads).
    match (verb, &result) {
        ("detach", Ok(_)) => end_run(lua, "detached", false),
        ("stop", Ok(_)) => end_run(lua, "stopped", true),
        _ => {}
    }
    result
}

fn run_info(run: &Run) -> Json {
    json!({"run":run.id,"script_name":run.script_name,"job":run.job,"state":run.state(),
        "threads":threads_json(run),"breakpoints":run.breakpoints.iter().map(Bp::state).collect::<Vec<_>>(),
        "pause_on":{"uncaught":run.uncaught,"caught":run.caught},"started_at":run.started_at})
}

fn threads_json(run: &Run) -> Vec<Json> {
    let mut rows: Vec<(u32, Json)> = run
        .threads
        .iter()
        .map(|(ptr, info)| {
            let paused = run.paused.iter().find(|p| p.thread == *ptr && !p.releasing);
            let mut row = json!({"thread":info.tid,"name":info.name});
            if let Some(p) = paused {
                row["state"] = json!("paused");
                row["line"] = json!(p.line);
                row["stop"] = json!(p.stop);
                row["reason"] = json!(p.reason);
            } else if let Some(stop) = info.dead_stop {
                row["state"] = json!("dead");
                row["stop"] = json!(stop);
                row["reason"] = json!("exception");
            } else {
                let status = unsafe { rove_dbg_costatus(*ptr as *mut ffi::lua_State) };
                row["state"] = json!(match status {
                    0 | 2 => "running",
                    1 => "waiting",
                    _ => "dead",
                });
            }
            (info.tid, row)
        })
        .collect();
    rows.sort_by_key(|(tid, _)| *tid);
    rows.into_iter().map(|(_, row)| row).collect()
}

fn mode_of(text: &str) -> Result<Option<StepKind>, String> {
    match text {
        "continue" => Ok(None),
        "over" => Ok(Some(StepKind::Over)),
        "into" => Ok(Some(StepKind::Into)),
        "out" => Ok(Some(StepKind::Out)),
        other => Err(format!("mode must be continue, over, into or out, not {other}")),
    }
}

fn free_owner(lua: &Lua, run: &mut Run, owner: u32) {
    if let Some(holder) = run.holders.remove(&owner) {
        free_holder(lua, &holder);
    }
    run.refs.retain(|_, r| r.owner != owner);
}

/// Lets a paused thread go: its next hook at the stop point is the restart.
fn release(lua: &Lua, run: &mut Run, at: usize, events: &mut Vec<Json>, by: &str) {
    let paused = &mut run.paused[at];
    paused.releasing = true;
    let (stop, tid, root_key, root) = (paused.stop, paused.tid, paused.root_key, paused.root.clone());
    unsafe { rove_dbg_set_flags(paused.thread as *mut ffi::lua_State, 0, FLAG_PAUSED | FLAG_MOVED) };
    free_owner(lua, run, stop);
    events.push(json!({"type":"continued","run":run.id,"thread":tid,"by":by}));
    if let Some(root) = root {
        super::scheduler::debug_release(lua, root_key);
        let _ = super::scheduler::resume(lua, root, MultiValue::new());
    }
}

fn frame_arg(args: &Json) -> Option<(u32, u32, usize)> {
    let frame = args.get("frame")?;
    Some((frame["stop"].as_u64()? as u32, frame["thread"].as_u64()? as u32, frame["level"].as_u64()? as usize))
}

fn page(args: &Json, default: usize, max: usize) -> (usize, usize) {
    let start = args["start"].as_u64().unwrap_or(0) as usize;
    let count = (args["count"].as_u64().unwrap_or(default as u64) as usize).clamp(1, max);
    (start, count)
}

fn command(lua: &Lua, world: &WorldRef, run: &mut Run, verb: &str, args: &Json, events: &mut Vec<Json>) -> Result<Json, String> {
    match verb {
        "set_breakpoints" => {
            let mut breakpoints = parse_breakpoints(args.get("breakpoints"))?;
            let function: Function = store_get(lua, run.root_fn).map_err(|e| e.to_string())?;
            // Keep the hit counts of breakpoints that stay.
            for bp in breakpoints.iter_mut() {
                if let Some(old) = run.breakpoints.iter().find(|o| o.bp == bp.bp && o.line == bp.line) {
                    bp.hits = old.hits;
                }
            }
            run.patched = apply_breakpoints(lua, &function, &run.patched, &mut breakpoints);
            run.breakpoints = breakpoints;
            Ok(json!({"breakpoints": run.breakpoints.iter().map(Bp::state).collect::<Vec<_>>()}))
        }
        "set_options" => {
            run.uncaught = args["pause_on"]["uncaught"].as_bool().unwrap_or(run.uncaught);
            run.caught = args["pause_on"]["caught"].as_bool().unwrap_or(run.caught);
            install_hooks(lua, true, run.caught);
            Ok(json!({}))
        }
        "pause" => {
            if run.live_paused() > 0 {
                return Ok(json!({"state":"paused"}));
            }
            run.pause_requested = true;
            run.set_singlestep(true);
            Ok(json!({"state":"pausing"}))
        }
        "resume" => {
            let mode = mode_of(args["mode"].as_str().unwrap_or("continue"))?;
            let tid = args["thread"].as_u64().map(|t| t as u32);
            match (mode, tid) {
                (None, None) => {
                    run.step = None;
                    if !run.pause_requested {
                        run.set_singlestep(false);
                    }
                    let all: Vec<usize> = (0..run.paused.len()).filter(|i| !run.paused[*i].releasing).collect();
                    if all.is_empty() {
                        return Err("not paused".into());
                    }
                    for at in all {
                        release(lua, run, at, events, "debugger");
                    }
                }
                (kind, Some(tid)) => {
                    let at = run.paused.iter().position(|p| p.tid == tid && !p.releasing).ok_or("not paused")?;
                    let (thread, depth0, line0) = (run.paused[at].thread, run.paused[at].point.0, run.paused[at].line);
                    run.step = kind.map(|kind| Step { thread, kind, depth0, line0 });
                    run.set_singlestep(kind.is_some() || run.pause_requested);
                    release(lua, run, at, events, "debugger");
                }
                (Some(_), None) => return Err("name the thread to step".into()),
            }
            if run.live_paused() == 0 && run.state_sent != run.state() {
                run.state_sent = run.state();
                events.push(json!({"type":"state","run":run.id,"state":run.state_sent}));
            }
            Ok(json!({}))
        }
        "threads" => Ok(json!({"threads": threads_json(run)})),
        "stack" => {
            let tid = args["thread"].as_u64().ok_or("name the thread")? as u32;
            let stop = current_stop(run, tid).ok_or("not paused")?;
            let holder = run.holders.get(&stop).ok_or("not paused")?;
            let start = args["start"].as_u64().unwrap_or(0) as usize;
            let levels = (args["levels"].as_u64().unwrap_or(64) as usize).clamp(1, MAX_FRAMES);
            let frames: Vec<Json> = holder.frames.iter().enumerate().skip(start).take(levels).map(|(i, f)| frame_json(i, f)).collect();
            Ok(json!({"stop":stop,"frames":frames,"total":holder.total}))
        }
        "scopes" => {
            let (stop, _tid, level) = frame_arg(args).ok_or("name the frame")?;
            let holder = run.holders.get(&stop).ok_or("stale ref")?;
            let frame = holder.frames.get(level).ok_or("no such frame")?.clone();
            if frame.slot.is_none() {
                return Ok(json!({"scopes": []}));
            }
            let mut scopes = Vec::new();
            let mut vars = Vars::new(lua, world, run, stop)?;
            for (name, kind, count) in [
                ("Locals", ScopeKind::Locals, frame.locals.len()),
                ("Upvalues", ScopeKind::Upvalues, frame.upvalues.len()),
                ("Varargs", ScopeKind::Varargs, frame.varargs),
                ("Globals", ScopeKind::Globals, 0),
            ] {
                if kind == ScopeKind::Varargs && count == 0 {
                    continue;
                }
                let count = if kind == ScopeKind::Globals { globals_of(lua, &vars, &frame)?.len() } else { count };
                let r = vars.new_ref(Target::Scope { frame: level, kind })?;
                scopes.push(json!({"name":name,"ref":r,"count":count}));
            }
            Ok(json!({"scopes": scopes}))
        }
        "children" => {
            let r = args["ref"].as_u64().ok_or("name the ref")? as u32;
            let (start, count) = page(args, 100, 200);
            children(lua, world, run, r, start, count)
        }
        "string" => {
            let r = args["ref"].as_u64().ok_or("name the ref")? as u32;
            let entry = run.refs.get(&r).ok_or("stale ref")?;
            let Target::Pinned { pin, .. } = entry.target else { return Err("that value is not a string".into()) };
            let owner = entry.owner;
            let vars = Vars::new(lua, world, run, owner)?;
            let Value::String(s) = vars.pinned(pin)? else { return Err("that value is not a string".into()) };
            let bytes = s.as_bytes();
            let total = bytes.len();
            let start = (args["start"].as_u64().unwrap_or(0) as usize).min(total).min(STRING_READABLE);
            let count = (args["count"].as_u64().unwrap_or(STRING_PAGE as u64) as usize).clamp(1, STRING_PAGE);
            let end = (start + count).min(total).min(STRING_READABLE);
            Ok(json!({"text": String::from_utf8_lossy(&bytes[start..end]), "total": total}))
        }
        "eval" => eval_command(lua, world, run, args),
        "detach" | "stop" => Ok(json!({})),
        other => Err(format!("This Rove worker doesn't support debug.{other}")),
    }
}

fn current_stop(run: &Run, tid: u32) -> Option<u32> {
    run.paused
        .iter()
        .find(|p| p.tid == tid && !p.releasing)
        .map(|p| p.stop)
        .or_else(|| run.threads.values().find(|t| t.tid == tid).and_then(|t| t.dead_stop))
        .or_else(|| run.holders.iter().filter(|(_, h)| h.tid == tid && h.expires.is_some() && !h.frames.is_empty()).map(|(s, _)| *s).max())
}

fn frame_table(vars: &Vars<'_>, frame: &FrameInfo) -> Result<Option<Table>, String> {
    let Some(slot) = frame.slot else { return Ok(None) };
    let holder = vars.run.holders.get(&vars.owner).ok_or("stale ref")?;
    let snap = holder_table(vars.lua, holder)?;
    match snap.raw_get::<Value>(slot).map_err(|e| e.to_string())? {
        Value::Table(t) => Ok(Some(t)),
        _ => Ok(None),
    }
}

fn frame_values(vars: &Vars<'_>, frame: &FrameInfo, index: i64, names: &[String]) -> Result<Vec<(String, Value)>, String> {
    let Some(ft) = frame_table(vars, frame)? else { return Ok(Vec::new()) };
    let Value::Table(t) = ft.raw_get::<Value>(index).map_err(|e| e.to_string())? else { return Ok(Vec::new()) };
    names
        .iter()
        .enumerate()
        .map(|(i, name)| Ok((name.clone(), t.raw_get::<Value>(i as i64 + 1).map_err(|e| e.to_string())?)))
        .collect()
}

fn frame_env_value(vars: &Vars<'_>, frame: &FrameInfo) -> Result<Value, String> {
    let Some(ft) = frame_table(vars, frame)? else { return Ok(Value::Nil) };
    ft.raw_get::<Value>(5).map_err(|e| e.to_string())
}

/// The Globals scope: the frame environment's own raw keys (what the script
/// set), sorted.
fn globals_of(lua: &Lua, vars: &Vars<'_>, frame: &FrameInfo) -> Result<Vec<(Value, Value)>, String> {
    let Value::Table(env) = frame_env_value(vars, frame)? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    env.for_each::<Value, Value>(|k, v| {
        if let Value::String(s) = &k {
            if s.as_bytes().starts_with(b"__rove_") {
                return Ok(());
            }
        }
        if out.len() < MAX_KEYS {
            out.push((k, v));
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    sort_pairs(lua, &mut out);
    Ok(out)
}

fn sort_pairs(lua: &Lua, pairs: &mut [(Value, Value)]) {
    pairs.sort_by(|a, b| {
        let (ra, rb) = (key_rank(&a.0), key_rank(&b.0));
        ra.cmp(&rb).then_with(|| match (key_number(&a.0), key_number(&b.0)) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            _ => key_name(lua, &a.0).cmp(&key_name(lua, &b.0)),
        })
    });
}

fn paged(rows: Vec<Json>, start: usize, count: usize, total: usize, more: bool) -> Json {
    let truncated = start + rows.len() < total;
    let mut children = rows;
    if more && !truncated {
        children.push(json!({"name":"…","type":"","value":format!("more keys not listed (over {MAX_KEYS})")}));
    }
    json!({"children": children, "total": total, "truncated": truncated, "start": start, "count": count})
}

fn children(lua: &Lua, world: &WorldRef, run: &mut Run, r: u32, start: usize, count: usize) -> Result<Json, String> {
    let entry = run.refs.get(&r).ok_or("stale ref")?;
    let owner = entry.owner;
    let target = match &entry.target {
        Target::Scope { frame, kind } => Target::Scope { frame: *frame, kind: *kind },
        Target::Pinned { pin, keys } => Target::Pinned { pin: *pin, keys: *keys },
        Target::FnUpvalues { pin } => Target::FnUpvalues { pin: *pin },
        Target::Instance { id } => Target::Instance { id: id.clone() },
        Target::InstanceChildren { id } => Target::InstanceChildren { id: id.clone() },
    };
    let mut vars = Vars::new(lua, world, run, owner)?;
    match target {
        Target::Scope { frame, kind } => {
            let info = vars.run.holders.get(&owner).and_then(|h| h.frames.get(frame)).cloned().ok_or("stale ref")?;
            let pairs: Vec<(String, Value)> = match kind {
                ScopeKind::Locals => frame_values(&vars, &info, 1, &info.locals)?,
                ScopeKind::Upvalues => frame_values(&vars, &info, 2, &info.upvalues)?,
                ScopeKind::Varargs => {
                    let names: Vec<String> = (1..=info.varargs).map(|i| format!("[{i}]")).collect();
                    frame_values(&vars, &info, 3, &names)?
                }
                ScopeKind::Globals => {
                    let mut rows: Vec<(String, Value)> =
                        globals_of(lua, &vars, &info)?.into_iter().map(|(k, v)| (key_name(lua, &k), v)).collect();
                    // [[all globals]]: what getgenv/_G hold behind the script's own.
                    if let Value::Table(env) = frame_env_value(&vars, &info)? {
                        if let Some(meta) = env.metatable() {
                            if let Ok(Value::Table(base)) = meta.raw_get::<Value>("__index") {
                                rows.push(("[[all globals]]".into(), Value::Table(base)));
                            }
                        }
                    }
                    rows
                }
            };
            let total = pairs.len();
            let rows = pairs.into_iter().skip(start).take(count).map(|(n, v)| vars.var(n, v)).collect::<Result<Vec<_>, _>>()?;
            Ok(paged(rows, start, count, total, false))
        }
        Target::Pinned { pin, keys } => {
            let value = vars.pinned(pin)?;
            match value {
                Value::Table(table) => {
                    let (keys_pin, total, more) = match keys {
                        Some((kp, n)) => (kp, n, n >= MAX_KEYS),
                        None => {
                            let mut pairs = Vec::new();
                            let mut more = false;
                            table
                                .for_each::<Value, Value>(|k, v| {
                                    if pairs.len() >= MAX_KEYS {
                                        more = true;
                                        return Err(mlua::Error::RuntimeError("enough".into()));
                                    }
                                    pairs.push((k, v));
                                    Ok(())
                                })
                                .ok();
                            let border = table.raw_len() as i64;
                            let (mut array, mut rest): (Vec<_>, Vec<_>) = pairs.into_iter().partition(|(k, _)| {
                                matches!(k, Value::Integer(i) if *i >= 1 && *i <= border)
                                    || matches!(k, Value::Number(n) if *n >= 1.0 && *n <= border as f64 && n.fract() == 0.0)
                            });
                            array.sort_by(|a, b| key_number(&a.0).unwrap_or(0.0).total_cmp(&key_number(&b.0).unwrap_or(0.0)));
                            sort_pairs(lua, &mut rest);
                            let list = lua.create_table().map_err(|e| e.to_string())?;
                            let mut n = 0;
                            for (k, _) in array.into_iter().chain(rest) {
                                n += 1;
                                list.raw_set(n, k).map_err(|e| e.to_string())?;
                            }
                            let kp = vars.pin(Value::Table(list))?;
                            if let Some(entry) = vars.run.refs.get_mut(&r) {
                                entry.target = Target::Pinned { pin, keys: Some((kp, n as usize)) };
                            }
                            (kp, n as usize, more)
                        }
                    };
                    let Value::Table(list) = vars.pinned(keys_pin)? else { return Err("stale ref".into()) };
                    let meta = table.metatable();
                    let total_all = total + usize::from(meta.is_some());
                    let mut rows = Vec::new();
                    for i in start..(start + count).min(total) {
                        let key: Value = list.raw_get(i as i64 + 1).map_err(|e| e.to_string())?;
                        let value: Value = table.raw_get(key.clone()).map_err(|e| e.to_string())?;
                        rows.push(vars.var(key_name(lua, &key), value)?);
                    }
                    if let Some(meta) = meta {
                        if start + count > total {
                            rows.push(vars.var("[[metatable]]".into(), Value::Table(meta))?);
                        }
                    }
                    Ok(paged(rows, start, count, total_all, more))
                }
                Value::Function(f) => {
                    let info = f.info();
                    let pin_f = vars.pin(Value::Function(f.clone()))?;
                    let ups = function_upvalues(lua, &f).len();
                    let up_ref = vars.new_ref(Target::FnUpvalues { pin: pin_f })?;
                    let source = format!("{}:{}", info.short_src.unwrap_or_default(), info.line_defined.unwrap_or(0));
                    let rows = vec![
                        json!({"name":"[[upvalues]]","type":"","value":format!("{ups} upvalues"),"ref":up_ref,"count":ups}),
                        json!({"name":"[[source]]","type":"string","value":source}),
                    ];
                    Ok(paged(rows.into_iter().skip(start).take(count).collect(), start, count, 2, false))
                }
                other @ Value::UserData(_) => {
                    let meta = metatable_of(lua, &other);
                    let rows = if matches!(meta, Value::Nil) { vec![] } else { vec![vars.var("[[metatable]]".into(), meta)?] };
                    let total = rows.len();
                    Ok(paged(rows, start, count, total, false))
                }
                _ => Ok(paged(vec![], start, count, 0, false)),
            }
        }
        Target::FnUpvalues { pin } => {
            let Value::Function(f) = vars.pinned(pin)? else { return Err("stale ref".into()) };
            let ups = function_upvalues(lua, &f);
            let total = ups.len();
            let rows = ups.into_iter().skip(start).take(count).map(|(n, v)| vars.var(n, v)).collect::<Result<Vec<_>, _>>()?;
            Ok(paged(rows, start, count, total, false))
        }
        Target::Instance { id } => {
            let (name, class, parent, kids) = {
                let w = vars.world.as_deref().ok_or("The client is busy; try again")?;
                let (class, name, parent, _) = w.nodes.header_fields(&id).ok_or("That instance no longer exists")?;
                (name.into_owned(), class.to_owned(), parent.map(|p| p.into_owned()), w.child_count(&id))
            };
            let mut rows = vec![
                json!({"name":"Name","type":"string","value":quote(name.as_bytes())}),
                json!({"name":"ClassName","type":"string","value":quote(class.as_bytes())}),
            ];
            match parent.filter(|p| vars.world.as_deref().is_some_and(|w| w.nodes.is_live(p))) {
                Some(parent) => rows.push(vars.instance("Parent".into(), &parent)?),
                None => rows.push(json!({"name":"Parent","type":"nil","value":"nil"})),
            }
            let kids_ref = vars.new_ref(Target::InstanceChildren { id: id.clone() })?;
            let mut kid_row = json!({"name":"[[children]]","type":"","value":format!("{kids} children"),"count":kids});
            if kids > 0 {
                kid_row["ref"] = json!(kids_ref);
            }
            rows.push(kid_row);
            let total = rows.len();
            Ok(paged(rows.into_iter().skip(start).take(count).collect(), start, count, total, false))
        }
        Target::InstanceChildren { id } => {
            let ids = vars.world.as_deref().map(|w| w.children_indexed(&id)).unwrap_or_default();
            let total = ids.len();
            let mut rows = Vec::new();
            for child in ids.iter().skip(start).take(count) {
                let name = vars.world.as_deref().and_then(|w| w.nodes.header_fields(child).map(|(_, n, ..)| n.into_owned())).unwrap_or_default();
                rows.push(vars.instance(name, child)?);
            }
            Ok(paged(rows, start, count, total, false))
        }
    }
}

/// Resolves a plain name chain (`a.b["c"][1]`) with raw reads only.
fn hover(lua: &Lua, vars: &mut Vars<'_>, frame: Option<&FrameInfo>, expr: &str) -> Result<Json, String> {
    let mut parts = Vec::new();
    let s = expr.trim();
    let bytes = s.as_bytes();
    let ident = |i: usize| -> usize {
        let mut j = i;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        j
    };
    if bytes.is_empty() || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return Err("not a plain name".into());
    }
    let mut i = ident(0);
    let first = s[..i].to_owned();
    while i < bytes.len() {
        match bytes[i] {
            b'.' => {
                let j = ident(i + 1);
                if j == i + 1 || bytes[i + 1].is_ascii_digit() {
                    return Err("not a plain name".into());
                }
                parts.push(Json::String(s[i + 1..j].to_owned()));
                i = j;
            }
            b'[' => {
                let close = s[i..].find(']').map(|c| c + i).ok_or("not a plain name")?;
                let inner = s[i + 1..close].trim();
                if let Some(q) = inner.strip_prefix('"').and_then(|x| x.strip_suffix('"')).or_else(|| inner.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))) {
                    if q.contains(['"', '\'', '\\']) {
                        return Err("not a plain name".into());
                    }
                    parts.push(Json::String(q.to_owned()));
                } else if let Ok(n) = inner.parse::<f64>() {
                    parts.push(json!(n));
                } else {
                    return Err("not a plain name".into());
                }
                i = close + 1;
            }
            _ => return Err("not a plain name".into()),
        }
    }
    // The name: locals (the last one wins), upvalues, then the environment.
    let mut value = None;
    if let Some(frame) = frame {
        let locals = frame_values(vars, frame, 1, &frame.locals)?;
        value = locals.into_iter().rev().find(|(n, _)| *n == first).map(|(_, v)| v);
        if value.is_none() {
            value = frame_values(vars, frame, 2, &frame.upvalues)?.into_iter().find(|(n, _)| *n == first).map(|(_, v)| v);
        }
        if value.is_none() {
            let mut env = frame_env_value(vars, frame)?;
            for _ in 0..4 {
                let Value::Table(t) = env else { break };
                let v: Value = t.raw_get(first.as_str()).map_err(|e| e.to_string())?;
                if !v.is_nil() {
                    value = Some(v);
                    break;
                }
                env = t.metatable().map_or(Value::Nil, |m| m.raw_get::<Value>("__index").unwrap_or(Value::Nil));
            }
        }
    }
    let mut value = value.unwrap_or(Value::Nil);
    let mut instance: Option<String> = None;
    for part in &parts {
        if let Some(id) = instance.clone().or_else(|| world::instance_id(&value)) {
            let Json::String(name) = part else { return Err("not a plain name".into()) };
            let child = vars.world.as_deref().and_then(|w| w.first_child_named(&id, name));
            match child {
                Some(child) => instance = Some(child),
                None => return Ok(json!({"result": {"name": expr, "type": "nil", "value": "nil"}})),
            }
            continue;
        }
        let Value::Table(t) = &value else { return Ok(json!({"result": {"name": expr, "type": "nil", "value": "nil"}})) };
        let key = match part {
            Json::String(s) => Value::String(lua.create_string(s).map_err(|e| e.to_string())?),
            Json::Number(n) => {
                let n = n.as_f64().unwrap_or(0.0);
                if n.fract() == 0.0 { Value::Integer(n as i64) } else { Value::Number(n) }
            }
            _ => Value::Nil,
        };
        value = t.raw_get(key).map_err(|e| e.to_string())?;
    }
    let result = match instance {
        Some(id) => vars.instance(expr.to_owned(), &id)?,
        None => vars.var(expr.to_owned(), value)?,
    };
    Ok(json!({"result": result}))
}

fn eval_command(lua: &Lua, world: &WorldRef, run: &mut Run, args: &Json) -> Result<Json, String> {
    let expr = args["expr"].as_str().ok_or("give an expression")?;
    if expr.len() > MAX_EVAL_EXPR {
        return Err("an expression is at most 4 KiB".into());
    }
    let context = args["context"].as_str().unwrap_or("watch");
    let frame = frame_arg(args);
    let (owner, info) = match frame {
        Some((stop, _tid, level)) => {
            let holder = run.holders.get(&stop).ok_or("stale ref")?;
            (stop, holder.frames.get(level).cloned())
        }
        None => {
            let owner = match run.eval_holder.filter(|h| run.holders.contains_key(h)) {
                Some(h) => h,
                None => {
                    let holder = new_holder(lua, 0)?;
                    let stop = run.next_stop();
                    run.holders.insert(stop, holder);
                    run.eval_holder = Some(stop);
                    stop
                }
            };
            (owner, None)
        }
    };
    let root_env = store_get::<Function>(lua, run.root_fn).ok().and_then(|f| f.environment());
    let mut vars = Vars::new(lua, world, run, owner)?;
    if context == "hover" {
        return match hover(lua, &mut vars, info.as_ref(), expr) {
            Ok(result) => Ok(result),
            Err(error) => Ok(json!({"error": error})),
        };
    }
    let env = match &info {
        Some(frame) if frame.slot.is_some() => {
            let mut names = frame_values(&vars, frame, 2, &frame.upvalues)?;
            names.extend(frame_values(&vars, frame, 1, &frame.locals)?);
            let varargs = frame_table(&vars, frame)?.and_then(|ft| ft.raw_get::<Option<Table>>(3).ok().flatten());
            frame_env(lua, &names, varargs, frame_env_value(&vars, frame)?).map_err(|e| e.to_string())?
        }
        _ => frame_env(lua, &[], None, root_env.map_or(Value::Nil, Value::Table)).map_err(|e| e.to_string())?,
    };
    // The world is free while the expression runs (it may read it).
    vars.world = None;
    let result = run_eval(lua, &env, expr, WATCH_BUDGET);
    vars.world = world.try_borrow().ok();
    match result {
        Ok(values) => {
            let value = values.into_iter().next().unwrap_or(Value::Nil);
            Ok(json!({"result": vars.var(expr.chars().take(200).collect(), value)?}))
        }
        Err(error) => Ok(json!({"error": error})),
    }
}

/// Ends the run: clears every breakpoint and step, lets every paused thread
/// go (and with `stop`, cancels the run's threads), removes the hooks.
fn end_run(lua: &Lua, reason: &str, stop: bool) {
    let taken = with_state(lua, |d| d.run.take()).ok().flatten();
    let Some(mut run) = taken else { return };
    // The run's threads, held, before any Lua runs: once the run is out of
    // the state a GC step's frees are not seen, and closing one thread runs
    // Lua (a raw pointer kept past that could be a freed thread).
    let cancel: Vec<Thread> = if stop { run.threads.keys().filter_map(|ptr| thread_from_ptr(lua, *ptr)).collect() } else { Vec::new() };
    if let Ok(function) = store_get::<Function>(lua, run.root_fn) {
        for line in &run.patched {
            patch_line(lua, &function, *line, false);
        }
    }
    run.patched.clear();
    run.set_singlestep(false);
    for thread in run.threads.keys() {
        unsafe { rove_dbg_set_flags(*thread as *mut ffi::lua_State, 0, FLAG_ALL) };
    }
    install_hooks(lua, false, false);
    ACTIVE.with(|a| a.set(false));
    let mut events = Vec::new();
    let holders: Vec<u32> = run.holders.keys().copied().collect();
    for h in holders {
        free_owner(lua, &mut run, h);
    }
    let paused = std::mem::take(&mut run.paused);
    let mut resumed = false;
    for p in &paused {
        if p.releasing {
            continue;
        }
        resumed = true;
        if let Some(root) = &p.root {
            super::scheduler::debug_release(lua, p.root_key);
            if !stop {
                let _ = super::scheduler::resume(lua, root.clone(), MultiValue::new());
            }
        }
    }
    if resumed && !stop {
        events.push(json!({"type":"continued","run":run.id,"thread":"all","by":"detach"}));
    }
    if stop {
        // Cancel the run's threads (event handlers it connected stay).
        for thread in &cancel {
            let _ = super::scheduler::debug_cancel(lua, thread);
        }
    }
    store_drop(lua);
    events.push(json!({"type":"terminated","run":run.id,"reason":reason}));
    let _ = with_state(lua, |d| {
        for e in events {
            d.push(e);
        }
    });
}

fn thread_from_ptr(lua: &Lua, ptr: usize) -> Option<Thread> {
    let l = ptr as *mut ffi::lua_State;
    let status = unsafe { rove_dbg_costatus(l) };
    if status != 1 {
        return None;
    }
    unsafe {
        lua.exec_raw::<Thread>((), |state| {
            if ffi::lua_checkstack(l, 1) != 0 {
                ffi::lua_pushthread(l);
                ffi::lua_xmove(l, state, 1);
            } else {
                ffi::lua_pushnil(state);
            }
        })
    }
    .ok()
}

/// The live group's per-frame work: threads that ended, the idle limit,
/// expired snapshots; returns the events to send.
pub fn tick(lua: &Lua) -> Vec<Json> {
    let mut idle = false;
    // Paused coroutines a script resumed itself (the VM cleared their mark).
    let _ = with_state(lua, |d| {
        let Some(run) = d.run.as_mut() else { return };
        let mut events = Vec::new();
        while let Some(at) = run.paused.iter().position(|p| {
            !p.releasing && p.root.is_some() && unsafe { rove_dbg_flags(p.thread as *mut ffi::lua_State) } & FLAG_PAUSED == 0
        }) {
            let paused = run.paused.remove(at);
            moved_by_script(run, paused, &mut events, |h| free_holder(lua, h));
        }
        for e in events {
            d.push(e);
        }
    });
    let (release, unpark) = with_state(lua, |d| {
        d.run.as_mut().map(|r| (std::mem::take(&mut r.pending_release), std::mem::take(&mut r.pending_unpark))).unwrap_or_default()
    })
    .unwrap_or_default();
    for key in unpark {
        super::scheduler::debug_release(lua, key);
    }
    for (key, root) in release {
        super::scheduler::debug_release(lua, key);
        let _ = super::scheduler::resume(lua, root, MultiValue::new());
    }
    let _ = with_state(lua, |d| {
        let Some(run) = d.run.as_mut() else { return };
        let mut events = Vec::new();
        // A main thread that died of an error keeps its row for its post-mortem
        // stop, but the main thread is done: the run is idle, not running.
        if !run.root_done && run.threads.get(&run.root_thread).is_some_and(|t| t.dead_stop.is_some()) {
            run.root_done = true;
        }
        let dead: Vec<usize> = run
            .threads
            .iter()
            .filter(|(ptr, info)| info.dead_stop.is_none() && unsafe { rove_dbg_costatus(**ptr as *mut ffi::lua_State) } >= 3)
            .map(|(ptr, _)| *ptr)
            .collect();
        for ptr in dead {
            let (tid, name) = run.threads.get(&ptr).map(|t| (t.tid, t.name.clone())).unwrap_or_default();
            if ptr == run.root_thread {
                run.root_done = true;
            }
            run.thread_event(&mut events, tid, "exited", &name);
            run.forget_thread(ptr);
        }
        // A step whose thread ended (a handler stepped past its end) is over:
        // the run's threads stop single-stepping.
        if run.stepping && run.step.is_none() && !run.pause_requested {
            run.set_singlestep(false);
        }
        // Threads with a post-mortem stop leave once it has.
        let now = Instant::now();
        let expired: Vec<u32> = run.holders.iter().filter(|(_, h)| h.expires.is_some_and(|at| now >= at)).map(|(id, _)| *id).collect();
        for id in expired {
            free_owner(lua, run, id);
            if run.eval_holder == Some(id) {
                run.eval_holder = None;
            }
        }
        let state = run.state();
        if state != run.state_sent {
            run.state_sent = state;
            events.push(json!({"type":"state","run":run.id,"state":state}));
        }
        if now.duration_since(run.last_command) >= idle_limit() {
            idle = true;
        }
        for e in events {
            d.push(e);
        }
    });
    if idle {
        end_run(lua, "idle", false);
    }
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else { return Vec::new() };
        let Some(d) = state.as_mut() else {
            HAS_WORK.with(|w| w.set(false));
            return Vec::new();
        };
        let events = std::mem::take(&mut d.events);
        HAS_WORK.with(|w| w.set(d.run.is_some()));
        events
    })
}

/// The VM is closing (teleport, leave): forget its run. No Lua call.
pub fn vm_closing(lua: &Lua) {
    let (callbacks, _) = callbacks_of(lua);
    STATE.with(|state| {
        if let Ok(mut state) = state.try_borrow_mut() {
            if state.as_ref().is_some_and(|d| d.callbacks == callbacks) {
                if let Some(d) = state.take() {
                    if d.run.is_some() {
                        ACTIVE.with(|a| a.set(false));
                    }
                    // Its store goes with the VM.
                    drop(d.run);
                }
                HAS_WORK.with(|w| w.set(false));
            }
        }
    });
    PAUSED_IN_RESUME.with(|p| p.set(0));
}

// ------------------------------------------------------------- tests

/// Test probes: the off-state invariants (DESIGN 5.3).
#[cfg(test)]
pub(crate) mod probe {
    use super::*;

    /// Whether any debug callback is installed on this VM.
    pub fn hooks_installed(lua: &Lua) -> bool {
        let mut on = false;
        let _ = unsafe {
            lua.exec_raw::<()>((), |state| {
                let cb = ffi::lua_callbacks(state);
                on = (*cb).debugbreak.is_some() || (*cb).debugstep.is_some() || (*cb).debugprotectederror.is_some();
            })
        };
        on
    }

    /// Whether any proto of `function`'s tree holds a break instruction.
    pub fn has_break(function: &Function) -> bool {
        function_protos(function).into_iter().any(|p| unsafe { rove_dbg_proto_has_break(p as *const c_void) } != 0)
    }

    pub fn singlestep(thread: &Thread) -> bool {
        unsafe { rove_dbg_singlestep(thread.to_pointer() as *mut ffi::lua_State) != 0 }
    }

    pub fn flags(thread: &Thread) -> i32 {
        unsafe { rove_dbg_flags(thread.to_pointer() as *mut ffi::lua_State) }
    }

    pub fn is_active() -> bool {
        active()
    }

    /// The root function of the attached run.
    pub fn root_function(lua: &Lua) -> Option<Function> {
        STATE.with(|s| s.borrow().as_ref().and_then(|d| d.run.as_ref().and_then(|r| store_get::<Function>(lua, r.root_fn).ok())))
    }
}
