//! The flush (DESIGN §3.4): raw records -> `model::Event`s, after each resume
//! of a logged thread, on the VM thread with full mlua/World access. Never
//! runs inside a hook or a sink.
use super::convert::{self, Conv};
use super::raw::{self, Rec, RawVal};
use super::{Annotation, Run, ANNOTATIONS};
use crate::envlog::{classify, model::*};
use mlua::{Lua, Value as LValue};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Builtin ids of the fastcalls the hook records (Bytecode.h LuauBuiltinFunction).
fn builtin_name(bfid: u32) -> &'static str {
    match bfid {
        49 => "rawset",
        50 => "rawget",
        51 => "rawequal",
        60 => "getmetatable",
        61 => "setmetatable",
        _ => "builtin",
    }
}

#[derive(Debug)]
enum PendKind {
    Global { name: String },
    Import { path: Vec<String> },
    Key { target: Value, key: Value, env: Option<EnvTable> },
    Call { callee: Callee, callee_ptr: usize, self_: Option<Value>, args: Vec<Value>, raw_args: Vec<LValue>, name: Option<String> },
    Fast { name: &'static str, args: Vec<Value> },
}

#[derive(Debug)]
struct PendingEv {
    order: u64,
    token: u32,
    tid: u32,
    caller: Caller,
    site: Site,
    t_us: u64,
    kind: PendKind,
    api: Option<ApiDetail>,
    flags: Vec<Flag>,
    notes: Vec<String>,
    loads: Vec<EventKind>,
    redacted: bool,
    /// Past its site budget: the args and results were not converted (the
    /// event only counts toward its Repeat).
    light: bool,
    /// A light call whose arguments were plain values (numbers, booleans,
    /// short strings) and were converted after all: its Repeat can show
    /// the last ones and tell a counted loop (`SetAttribute("Step", i)`).
    light_args: bool,
    /// The VM's fold slot of this call + 1 (0: none).
    fold: u32,
}

/// A VM fold slot (one call site and callee) as the log knows it: where its
/// counted calls go.
struct FoldMeta {
    site_key: Site,
    of: EventKind,
    tid: u32,
    caller: Caller,
    t_us: u64,
}

#[derive(Default)]
struct RepeatAgg {
    n: u64,
    first_seq: u64,
    last_seq: u64,
    of: Option<EventKind>,
    tid: u32,
    caller: Caller,
    /// When its first event came (`FlushState::agg_order`): open
    /// aggregates land in the order they started.
    started: u64,
    t_us: u64,
    /// `of` is a light event (no values).
    light: bool,
    /// The aggregate's only event, whole (converted): a "Repeat" of one
    /// lands as that event.
    single: Option<Event>,
    /// The first instance, while every one so far differed from the one
    /// before it only in numbers stepping by one fixed amount (a counted
    /// loop); None once one did not, or had no values.
    first: Option<EventKind>,
    counted: bool,
    /// Two instances in a row had different receivers or arguments.
    varied: bool,
    step: Option<(f64, Vec<usize>)>,
    /// Some of its calls were only counted by the VM (no values).
    vm_counted: bool,
    note: Option<String>,
}

#[derive(Default)]
pub(crate) struct FlushState {
    pending: HashMap<u32, PendingEv>,
    pub end_messages: HashMap<u32, Option<String>>,
    alive: HashSet<u32>,
    closure_chunk: HashMap<usize, u32>,
    site_counts: HashMap<Site, u64>,
    /// Over-budget events folded since the last kept event, per site. They
    /// land as `Repeat` events in place: before the next kept event (or at
    /// the end of the run), never all at the bottom.
    repeats: HashMap<Site, RepeatAgg>,
    agg_order: u64,
    /// The last converted sample of each site's landed Repeat: a new
    /// aggregate whose events are all light (not converted) shows it.
    samples: HashMap<Site, EventKind>,
    /// The seq of the last event pushed.
    last_seq: u64,
    /// How often each site's kept events landed the open aggregates.
    land_triggers: HashMap<Site, u32>,
    /// A __namecall hook was installed by the script.
    pub namecall_hooked: bool,
    /// The last `_G` read: (tid, table pointer).
    pub g_alias: Option<(u32, usize)>,
    /// Functions read as `instance.Method`, by pointer.
    pub method_names: HashMap<usize, String>,
    /// sha256 of decoder outputs (base64, crypt, lz4, zstd).
    pub decoded: std::collections::HashSet<String>,
    /// irefs of the Instances the run created.
    pub created: std::collections::HashSet<String>,
    prop_writes: HashMap<(String, String), u64>,
    /// The last write of each (object, property): its site, its value and the
    /// step of the counted loop it is in, if any.
    prop_last: HashMap<(String, String), (Site, Value, Option<f64>)>,
    read_names: HashMap<usize, String>,
    born: HashMap<u32, Vec<(u32, u32)>>,
    threads: HashMap<u32, ThreadInfo>,
    order: u64,
    events: usize,
    /// Value bytes the kept events hold (an estimate).
    kept_bytes: usize,
    /// REC_CALLs seen per site key (before conversion: decides `light`).
    call_seen: HashMap<Site, u64>,
    /// Orders of light events in the current flush.
    light: HashSet<u64>,
    /// Per thread, the pcall / xpcall calls still running a script
    /// function: (call token, call depth, the function's vid), innermost
    /// last. What runs inside one belongs in that function's body.
    protected: HashMap<u32, Vec<(u32, u32, Vid)>>,
    /// Per thread, the calls of hooked functions still running (call token,
    /// depth, the hook replacement's vid): what runs inside one is the hook's.
    hooked_runs: HashMap<u32, Vec<(u32, u32, Vid)>>,
    /// Hooked functions (by address) -> their replacement's vid.
    pub hooked: HashMap<usize, Vid>,
    /// The script's __namecall hook replacement, once it hooked one.
    pub namecall_hook: Option<Vid>,
    /// Its __index / __newindex hook replacements (hookmetamethod on an
    /// Instance): a logged instance read / write runs them.
    index_hook: Option<Vid>,
    newindex_hook: Option<Vid>,
    /// Events kept on their own past a site's budget because they ran a
    /// body or raised an error, per site key.
    kept_extra: HashMap<Site, u32>,
    /// Calls (tokens) of pcall-like functions something was logged inside:
    /// their Call has a body to show.
    bodied_tokens: HashSet<u32>,
    /// The same, by the event's order once its Call is made.
    bodied_orders: HashSet<u64>,
    /// The next submitted event is a pcall with a body.
    next_bodied: bool,
    /// The last submitted event was kept past its site's budget only for
    /// its body or its error (the VM may still count the plain ones).
    kept_for_body: bool,
    /// The script left something that can run later (a connection, a
    /// callback, a hook): the run cannot end just because its threads did.
    pub lingering: bool,
    pub source: Option<String>,
    /// The source's string literals with their escapes read as Luau reads them, `\0`-joined
    /// (E2 #11: `loadstring("print(\'x\')")` is a string in the script, not one built at run time).
    pub literal_text: String,
    /// Signals the script connected a handler to (the signal value and its
    /// event name), for the sandbox's simulated input after idle.
    pub connected: Vec<(LValue, String)>,
    /// Handler threads the simulated input started: tid -> what was fired.
    pub sim_tids: HashMap<u32, String>,
    /// `Enum.KeyCode.*` / `Enum.UserInputType.*` items the script read (the
    /// keys its input handlers check).
    pub input_enums: std::collections::BTreeSet<String>,
    /// The VM's fold slots seen folded here, by slot id.
    fold_meta: HashMap<u32, FoldMeta>,
    /// Counts of slots with no folded event yet (their calls are all still
    /// running): applied when one lands.
    fold_stash: HashMap<u32, u64>,
    /// Orders of this flush's events that came from a fold slot.
    fold_orders: HashMap<u64, u32>,
    /// Folded calls per line, for the summary.
    line_totals: HashMap<(u32, i32), u64>,
}

impl FlushState {
    pub fn live_threads(&self) -> usize {
        self.alive.len()
    }
    /// What the run keeps (events and their values): the memory end.
    pub fn memory_estimate(&self) -> usize {
        self.events * 256 + self.kept_bytes
    }
    /// envbig: with a spill only the open window is kept (the rest is on disk).
    pub fn memory_estimate_spilled(&self, window_bytes: usize, window_events: usize) -> usize {
        window_events * 256 + window_bytes + self.alive.len() * 256
    }
    pub fn chunk_of_function(&self, ptr: usize) -> Option<u32> {
        self.closure_chunk.get(&ptr).copied()
    }
}

fn str_of(v: &LValue) -> Option<String> {
    match v {
        LValue::String(s) => Some(String::from_utf8_lossy(&s.as_bytes()).into_owned()),
        _ => None,
    }
}

fn ptr_of(v: &LValue) -> usize {
    v.to_pointer() as usize
}

/// The HTTP detail of a network start (sink), with redaction applied later.
pub(crate) fn http_detail(
    op: &str,
    url: &str,
    method: &str,
    headers: Vec<(String, String)>,
    cookies: Vec<String>,
    body: Option<&[u8]>,
    added_by_rove: Vec<String>,
    sent: bool,
    fake: bool,
) -> ApiDetail {
    let headers = headers
        .into_iter()
        .map(|(k, v)| {
            let value = match crate::envlog::redact::secret_header(&k) {
                // A Cookie header is shown as it is, only flagged (see redact_str).
                Some(kind) if kind == Redaction::Cookie => Value::Str { len: v.len() as u64, s: v, cut: false, sha256: None, taint: None, redacted: Some(kind), bin: false },
                Some(kind) => Value::Str { s: crate::envlog::redact::placeholder(kind).into(), len: v.len() as u64, cut: false, sha256: None, taint: None, redacted: Some(kind), bin: false },
                None => Value::str(v),
            };
            (k, value)
        })
        .collect();
    ApiDetail::Http {
        op: op.into(),
        url: url.into(),
        method: method.into(),
        headers,
        cookies,
        body: body.map(|b| super::preview(b, 512)),
        added_by_rove,
        sent,
        fake,
        status: None,
        resp_headers: Vec::new(),
        resp_len: None,
        resp_sha256: None,
        url_class: classify::url_class(url),
    }
}

pub(super) fn world_ref(lua: &Lua) -> Option<std::rc::Rc<std::cell::RefCell<crate::rust_host::world::World>>> {
    lua.app_data_ref::<std::rc::Weak<std::cell::RefCell<crate::rust_host::world::World>>>()?.upgrade()
}

/// The per-run identity of the object at `ptr`. A vid is never handed out
/// twice: the VM says when a tracked object is freed (`forget_freed`), and
/// an object later made at the same address gets a new one.
pub(crate) fn vid_of(lua: &Lua, run: &mut Run, ptr: usize) -> Vid {
    if let Some(v) = run.vids.get(&ptr) {
        return *v;
    }
    let v = run.next_vid;
    run.next_vid += 1;
    if run.vids.len() < 1_000_000 {
        run.vids.insert(ptr, v);
        track(lua, ptr);
    }
    v
}

/// Ask the VM to report when the object at `ptr` is freed.
pub(crate) fn track(lua: &Lua, ptr: usize) {
    if ptr != 0 {
        unsafe { raw::rove_envlog_track(lua.current_state_ptr(), ptr as *const std::ffi::c_void) };
    }
}

/// Forget everything kept by the address of an object the GC freed: its
/// vid, the method or global name it was read as, its chunk. The address
/// may now hold a different function, table or thread.
pub(crate) fn forget_freed(lua: &Lua, run: &mut Run) {
    let mut freed: Vec<usize> = Vec::new();
    unsafe extern "C" fn take(p: *const std::ffi::c_void, user: *mut std::ffi::c_void) {
        let out = unsafe { &mut *(user as *mut Vec<usize>) };
        out.push(p as usize);
    }
    unsafe { raw::rove_envlog_take_freed(lua.current_state_ptr(), take, &mut freed as *mut _ as *mut std::ffi::c_void) };
    for p in freed {
        run.vids.remove(&p);
        run.names.remove(&p);
        run.flush.method_names.remove(&p);
        run.flush.read_names.remove(&p);
        run.flush.closure_chunk.remove(&p);
    }
}

pub(crate) fn flush(lua: &Lua, run: &mut Run) {
    super::crypto::drain(lua, run);
    let mut drain = raw::Drain { recs: std::ptr::null(), nrecs: 0, vals: std::ptr::null(), nvals: 0, reads_dropped: 0, overflow: 0, unpinned: 0, mm_dropped: 0 };
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_drain(state, &mut drain));
    }
    let annotations = ANNOTATIONS.with(|a| a.try_borrow_mut().map(|mut a| std::mem::take(&mut *a)).unwrap_or_default());
    if drain.nrecs == 0 && annotations.is_empty() {
        return;
    }
    // Before any address of this flush is looked up: what was freed since
    // the last one is no longer what its address holds.
    forget_freed(lua, run);
    let recs: Vec<Rec> = if drain.nrecs == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(drain.recs, drain.nrecs) }.to_vec() };
    let raws: Vec<RawVal> = if drain.nvals == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(drain.vals, drain.nvals) }.to_vec() };
    // Proto facts while every proto is still pinned (through its closure).
    let mut protos: HashMap<usize, (u32, i32, Option<String>)> = HashMap::new();
    for r in &recs {
        if r.proto.is_null() || protos.contains_key(&(r.proto as usize)) {
            continue;
        }
        let (mut chunk, mut line, mut name, mut len) = (0u32, 0i32, std::ptr::null(), 0usize);
        let ok = unsafe {
            let mut ok = 0;
            let _ = lua.exec_raw::<()>((), |state| ok = raw::rove_envlog_proto_info(state, r.proto, &mut chunk, &mut line, &mut name, &mut len));
            ok
        };
        if ok != 0 {
            let name = (!name.is_null()).then(|| String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(name as *const u8, len) }).into_owned());
            protos.insert(r.proto as usize, (chunk, line, name));
            run.flush.closure_chunk.insert(r.closure as usize, chunk);
        }
    }
    // Caller identities while every caller closure is still pinned. A hook
    // replacement's copy first seen here gets the replacement's vid when its
    // hookfunction result is read (`hook_copy_alias`), before it runs.
    for r in &recs {
        if !r.closure.is_null() {
            vid_of(lua, run, r.closure as usize);
        }
    }
    // The values, as mlua values (refs keep them alive past the pins).
    let mut values: Vec<LValue> = Vec::with_capacity(raws.len());
    let mut at = 0usize;
    while at < raws.len() {
        let n = (raws.len() - at).min(200);
        let from = at;
        let got = unsafe { lua.exec_raw::<mlua::MultiValue>((), |state| { raw::rove_envlog_push_vals(state, from, n); }) };
        match got {
            Ok(mv) if mv.len() == n => values.extend(mv),
            _ => values.extend((0..n).map(|_| LValue::Nil)),
        }
        at += n;
    }
    let mut quiet: Vec<(usize, u64)> = Vec::new();
    unsafe extern "C" fn take(key: *const std::ffi::c_void, n: u64, user: *mut std::ffi::c_void) {
        let out = unsafe { &mut *(user as *mut Vec<(usize, u64)>) };
        out.push((key as usize, n));
    }
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_quiet_counts(state, take, &mut quiet as *mut _ as *mut std::ffi::c_void));
        let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_clear(state));
    }
    for (key, n) in quiet {
        let name = run.names.get(&key).map(|n| n.name.as_str()).unwrap_or("method");
        run.builder.bump_n(name, n);
    }
    run.builder.bumps_done();
    run.builder.reads(drain.reads_dropped);
    run.builder.raw_overflow(drain.overflow);
    run.builder.unpinned(drain.unpinned);
    run.builder.mm_dropped(drain.mm_dropped);

    let world_rc = world_ref(lua);
    let world_guard = world_rc.as_ref().and_then(|w| w.try_borrow().ok());
    let world = world_guard.as_deref();
    let mut conv = Conv::new(lua, world, run);
    let mut by_token: HashMap<u32, Vec<Annotation>> = HashMap::new();
    let mut token_tid: HashMap<u32, u32> = HashMap::new();
    for (token, tid, a) in annotations {
        token_tid.entry(token).or_insert(tid);
        by_token.entry(token).or_default().push(a);
    }
    // Annotations for calls still pending from an earlier flush.
    let tokens: Vec<u32> = by_token.keys().copied().filter(|t| run.flush.pending.contains_key(t)).collect();
    for t in tokens {
        let list = by_token.remove(&t).unwrap_or_default();
        if let Some(mut p) = run.flush.pending.remove(&t) {
            for a in list {
                apply_annotation(run, &mut p, a);
            }
            run.flush.pending.insert(t, p);
        }
    }
    let mut done: Vec<(u64, Event)> = Vec::new();
    // VM-counted calls of fold slots: (order, slot, n).
    let mut counts: Vec<(u64, u32, u64)> = Vec::new();
    let unpinned_ty = |raw: &RawVal| raw.unpinned_tt().map(tt_name);
    let val = |conv: &mut Conv, run: &mut Run, i: usize| -> Value {
        if let Some(ty) = raws.get(i).and_then(unpinned_ty) {
            return Value::Unpinned { ty: ty.into() };
        }
        match values.get(i) {
            Some(v) => conv.value(run, v),
            None => Value::Nil,
        }
    };
    for (index, r) in recs.iter().enumerate() {
        let (chunk, linedefined, func) = protos.get(&(r.proto as usize)).cloned().unwrap_or((0, -1, None));
        // A record at or above a run's depth is after it: the runs it was in
        // are over (a metamethod's, which has no result record of its own).
        if matches!(r.op, raw::REC_GETGLOBAL | raw::REC_SETGLOBAL | raw::REC_GETIMPORT | raw::REC_GETKEY | raw::REC_SETKEY | raw::REC_CALL | raw::REC_FASTCALL | raw::REC_ITERATE) {
            for stack in [&mut run.flush.protected, &mut run.flush.hooked_runs] {
                if let Some(l) = stack.get_mut(&r.tid) {
                    while l.last().is_some_and(|(token, depth, _)| (*token == 0 || *token != r.token) && r.depth <= *depth) {
                        l.pop();
                    }
                }
            }
        }
        let caller = Caller {
            chunk,
            line: r.line,
            func,
            linedefined,
            closure: (!r.closure.is_null()).then(|| vid_of(lua, run, r.closure as usize)),
            within: run.flush.protected.get(&r.tid).and_then(|l| l.last()).filter(|(token, depth, _)| (*token == 0 || *token != r.token) && r.depth > *depth).map(|(_, _, vid)| *vid),
            hook: run.flush.hooked_runs.get(&r.tid).and_then(|l| l.last()).filter(|(token, depth, _)| (*token == 0 || *token != r.token) && r.depth > *depth).map(|(_, _, vid)| *vid),
        };
        if caller.within.is_some() && !matches!(r.op, raw::REC_RESULT | raw::REC_COUNT) {
            // Every pcall still open around it has something inside.
            if let Some(l) = run.flush.protected.get(&r.tid) {
                for (token, depth, _) in l.iter().rev() {
                    if *token == 0 || *token == r.token || r.depth <= *depth {
                        continue;
                    }
                    if !run.flush.bodied_tokens.insert(*token) {
                        break;
                    }
                }
            }
        }
        // A call's snapshots are its own (a light call skips the clearing).
        if !conv.snaps.is_empty() {
            conv.snaps.clear();
        }
        conv.strip_mt = None;
        let site = Site { chunk, line: r.line, pc: r.pc };
        let v0 = r.val0 as usize;
        let n = r.nvals as usize;
        conv.reset(run);
        conv.redacted = None;
        let order = run.flush.order + index as u64 + 1;
        let fold = if r.op == raw::REC_CALL { r.extra } else { 0 };
        let new_pending = |kind: PendKind| PendingEv { order, token: r.token, tid: r.tid, caller: caller.clone(), site, t_us: r.t_us, kind, api: None, flags: Vec::new(), notes: Vec::new(), loads: Vec::new(), redacted: false, light: false, light_args: false, fold };
        match r.op {
            raw::REC_GETGLOBAL if n >= 1 => {
                let name = values.get(v0).and_then(str_of).unwrap_or_default();
                if super::hidden_name(&name) {
                    continue;
                }
                run.flush.pending.insert(r.token, new_pending(PendKind::Global { name }));
            }
            raw::REC_GETIMPORT => {
                let path: Vec<String> = (0..n).filter_map(|i| values.get(v0 + i).and_then(str_of)).collect();
                if path.first().is_some_and(|p| super::hidden_name(p)) {
                    continue;
                }
                run.flush.pending.insert(r.token, new_pending(PendKind::Import { path }));
            }
            raw::REC_SETGLOBAL if n >= 2 => {
                let name = values.get(v0).and_then(str_of).unwrap_or_default();
                let value = val(&mut conv, run, v0 + 1);
                done.push((order, event(r, caller.clone(), EventKind::GlobalWrite { name, value }, &conv)));
            }
            raw::REC_GETKEY if n >= 2 => {
                let et = conv.env_table(run, ptr_of(&values[v0]));
                let env = g_alias(run, r.tid, ptr_of(&values[v0]), et);
                let target = if env.is_some() { Value::Nil } else { val(&mut conv, run, v0) };
                let key = val(&mut conv, run, v0 + 1);
                // `proxy.Key` that runs the script's __index: what the
                // metamethod does until the read returns is its body.
                if r.aux == 2 {
                    if let Some(vid) = metamethod_vid(lua, run, &values[v0], "__index") {
                        run.flush.protected.entry(r.tid).or_default().push((r.token, r.depth, vid));
                    }
                }
                // An instance read with the script's __index hook in place.
                if let (Some(hv), Value::Instance { .. }) = (run.flush.index_hook, &target) {
                    run.flush.hooked_runs.entry(r.tid).or_default().push((r.token, r.depth, hv));
                }
                run.flush.pending.insert(r.token, new_pending(PendKind::Key { target, key, env }));
            }
            raw::REC_SETKEY if n >= 3 => {
                let et = conv.env_table(run, ptr_of(&values[v0]));
                let env = g_alias(run, r.tid, ptr_of(&values[v0]), et);
                let key = val(&mut conv, run, v0 + 1);
                let value = val(&mut conv, run, v0 + 2);
                // `proxy.Key = v` that runs the script's __newindex: its run
                // lasts until the next record at this depth (no result record).
                if r.aux == 2 {
                    if let Some(vid) = metamethod_vid(lua, run, &values[v0], "__newindex") {
                        run.flush.protected.entry(r.tid).or_default().push((0, r.depth, vid));
                    }
                }
                // An instance write with the script's __newindex hook in place.
                if let (Some(hv), true, LValue::UserData(_)) = (run.flush.newindex_hook, env.is_none(), &values[v0]) {
                    run.flush.hooked_runs.entry(r.tid).or_default().push((0, r.depth, hv));
                }
                let kind = match env {
                    Some(table) => EventKind::EnvWrite { table, key, value },
                    None => {
                        let target = val(&mut conv, run, v0);
                        let key = key_text(&key);
                        // Callback members (OnInvoke = fn) are connections (§4.2).
                        let callback = matches!(key.as_str(), "OnInvoke" | "OnClientInvoke" | "OnServerInvoke")
                            && matches!(target, Value::Instance { .. })
                            && matches!(value, Value::Func { .. });
                        if callback {
                            let signal = Value::Signal { owner: Box::new(target.clone()), event: key.clone() };
                            EventKind::Connect { signal, how: ConnectHow::Callback { member: key }, func: value, conn: Value::Nil }
                        } else {
                            EventKind::NewIndex { target, key, value, old: None }
                        }
                    }
                };
                done.push((order, event(r, caller.clone(), kind, &conv)));
            }
            raw::REC_CALL if n >= 2 => {
                let callee_v = &values[v0];
                let method = values.get(v0 + 1).and_then(str_of);
                let (nv, snaps) = take_snaps(r, &values, v0, 2);
                let raw_args: Vec<LValue> = values[v0 + 2..v0 + nv.max(2)].to_vec();
                let mut args: Vec<Value> = Vec::with_capacity(raw_args.len());
                let callee_ptr = ptr_of(callee_v);
                let named = run.names.get(&callee_ptr).cloned();
                conv.snaps = snaps;
                if named.as_ref().is_some_and(|n| n.name == "setmetatable") {
                    conv.strip_mt = raw_args.first().map(ptr_of);
                }
                let used = run.flush.read_names.get(&callee_ptr).cloned();
                let code_arg = matches!(named.as_ref().map(|n| super::canonical(&n.name)), Some("loadstring" | "load" | "queue_on_teleport" | "run_on_actor"));
                let namecall = r.flags & raw::F_NAMECALL != 0;
                // Past the site's budget a plain call only counts toward its
                // Repeat: skip converting its values (P3), unless it may be
                // kept on its own (a secret in a string argument, a table).
                // Per callee: an obfuscator's VM makes every call from one
                // line (often one CALL), and one budget for all of them would
                // fold a single print into thousands of other calls.
                let callee_tag = if namecall { tag_pc(method.as_deref().unwrap_or("")) } else { callee_ptr as u32 ^ (callee_ptr >> 32) as u32 };
                let seen = site_count_add(&mut run.flush.call_seen, Site { pc: tag_pc("call") ^ callee_tag.rotate_left(7), ..site }, 1);
                let light = seen > run.builder.caps().site_budget as u64 + 1
                    && light_callee(namecall, method.as_deref(), named.as_ref())
                    && raw_args.iter().all(|a| match a {
                        LValue::Table(_) | LValue::Function(_) | LValue::Thread(_) => false,
                        LValue::String(s) => run.secrets.scan(&s.as_bytes()).is_empty() && super::body_url(&s.as_bytes()).is_none(),
                        _ => true,
                    });
                if light {
                    let self_v = if namecall { raw_args.first().map(|a| conv.value(run, a)) } else { None };
                    // Plain arguments are cheap to keep: the Repeat then shows
                    // the last ones, and a counted loop shows as one.
                    let plain = raw_args.iter().skip(namecall as usize).all(|a| match a {
                        LValue::Nil | LValue::Boolean(_) | LValue::Integer(_) | LValue::Number(_) => true,
                        LValue::String(s) => s.as_bytes().len() <= 64,
                        _ => false,
                    });
                    let light_args: Vec<Value> = if plain { raw_args.iter().skip(namecall as usize).map(|a| conv.value(run, a)).collect() } else { Vec::new() };
                    let callee = if namecall {
                        let class = match &self_v {
                            Some(Value::Instance { class, .. }) => class.clone(),
                            Some(Value::Userdata { ty, .. }) => ty.clone(),
                            Some(Value::Table { .. }) => "table".into(),
                            _ => "Instance".into(),
                        };
                        Callee::Method { class, method: method.clone().unwrap_or_default(), through_hook: r.flags & raw::F_THROUGH_HOOK != 0 || run.flush.namecall_hooked }
                    } else {
                        callee_of(&mut conv, run, callee_v, named.as_ref(), used.clone())
                    };
                    let name = match &callee {
                        Callee::Executor { name, .. } | Callee::Builtin { name } => Some(name.clone()),
                        _ => method.clone(),
                    };
                    let mut p = new_pending(PendKind::Call { callee, callee_ptr, self_: self_v, args: light_args, raw_args: Vec::new(), name });
                    p.light = true;
                    p.light_args = plain;
                    run.flush.pending.insert(r.token, p);
                    continue;
                }
                for (i, a) in raw_args.iter().enumerate() {
                    let idx = v0 + 2 + i;
                    if code_arg && i == if named.as_ref().is_some_and(|n| n.name == "run_on_actor") { 1 } else { 0 } {
                        if let LValue::String(s) = a {
                            let bytes = s.as_bytes().to_vec();
                            let literal = bytes.len() <= 512
                                && std::str::from_utf8(&bytes).is_ok_and(|b| run.flush.source.as_deref().is_some_and(|src| src.contains(b)) || (!b.is_empty() && run.flush.literal_text.contains(b)));
                            if literal {
                                args.push(conv.string(run, &bytes));
                            } else {
                                let origin = match super::body_url(&bytes) {
                                    Some(url) => CodeOrigin::Http { url: redact_text(run, &url) },
                                    // The output of a decoder the script called (base64 of a literal).
                                    None if run.flush.decoded.contains(&super::sha256_hex(&bytes)) => CodeOrigin::Decoded { from: Box::new(CodeOrigin::Built) },
                                    None => CodeOrigin::Built,
                                };
                                args.push(convert::code(&bytes, origin));
                            }
                            continue;
                        }
                    }
                    args.push(val(&mut conv, run, idx));
                }
                conv.snaps.clear();
                conv.strip_mt = None;
                let (callee, self_) = if namecall {
                    let self_v = args.first().cloned();
                    let class = match &self_v {
                        Some(Value::Instance { class, .. }) => class.clone(),
                        Some(Value::Userdata { ty, .. }) => ty.clone(),
                        Some(Value::Table { .. }) => "table".into(),
                        _ => "Instance".into(),
                    };
                    if !args.is_empty() {
                        args.remove(0);
                    }
                    (Callee::Method { class, method: method.clone().unwrap_or_default(), through_hook: r.flags & raw::F_THROUGH_HOOK != 0 || run.flush.namecall_hooked }, self_v)
                } else {
                    let c = callee_of(&mut conv, run, callee_v, named.as_ref(), used);
                    // `sig.Connect(sig, f)` (an obfuscator's VM calls every
                    // method through its function value): the same connection
                    // as `sig:Connect(f)`, so it becomes a Connect event and
                    // its signal gets simulated input.
                    match connect_by_value(&c, &args) {
                        Some(m) => {
                            let self_v = args.remove(0);
                            let class = match &self_v {
                                Value::Userdata { ty, .. } => ty.clone(),
                                _ => "RBXScriptSignal".into(),
                            };
                            (Callee::Method { class, method: m, through_hook: false }, Some(self_v))
                        }
                        // `game.HttpGet(game, url)`: the method called
                        // through its value is `game:HttpGet(url)`.
                        None => match method_by_value(&c, run.flush.method_names.get(&callee_ptr), &args) {
                            Some(m) => {
                                let self_v = args.remove(0);
                                let class = match &self_v {
                                    Value::Instance { class, .. } => class.clone(),
                                    _ => "Instance".into(),
                                };
                                (Callee::Method { class, method: m, through_hook: false }, Some(self_v))
                            }
                            None => (c, None),
                        },
                    }
                };
                if let Callee::Executor { name, .. } | Callee::Builtin { name } = &callee {
                    if super::hidden_name(name) {
                        continue;
                    }
                }
                let name = match &callee {
                    Callee::Executor { name, .. } | Callee::Builtin { name } => Some(name.clone()),
                    Callee::Method { method: m, .. } => Some(m.clone()),
                    _ => method.clone(),
                };
                // pcall(f, …) / xpcall(f, h, …) running a script function:
                // what the function does until the call returns ran inside it.
                if matches!(name.as_deref().map(super::canonical), Some("pcall" | "xpcall" | "ypcall")) {
                    if let Some(Value::Func { vid, kind: FuncKind::Script | FuncKind::LoadedChunk { .. }, .. }) = args.first() {
                        run.flush.protected.entry(r.tid).or_default().push((r.token, r.depth, *vid));
                    }
                }
                // hookmetamethod(x, "__namecall", …): later namecalls run the
                // script's hook (Rove wraps it in a C closure, so the VM's own
                // through-hook test misses them).
                if name.as_deref().is_some_and(|n| super::canonical(n) == "hookmetamethod")
                    && matches!(raw_args.get(1), Some(LValue::String(m)) if m.as_bytes() == b"__namecall".as_slice())
                {
                    run.flush.namecall_hooked = true;
                    if let Some(f @ LValue::Function(_)) = raw_args.get(2) {
                        run.flush.namecall_hook = Some(vid_of(lua, run, ptr_of(f)));
                    }
                }
                // hookmetamethod(game, "__index" / "__newindex", hook): a
                // logged instance read / write runs it. A VM-style
                // obfuscator runs the hook's code in its own closures, so
                // only this says what is the hook's.
                if name.as_deref().is_some_and(|n| super::canonical(n) == "hookmetamethod") && matches!(raw_args.first(), Some(LValue::UserData(_))) {
                    if let (Some(LValue::String(m)), Some(f @ LValue::Function(_))) = (raw_args.get(1), raw_args.get(2)) {
                        let hv = vid_of(lua, run, ptr_of(f));
                        match m.as_bytes().as_ref() {
                            b"__index" => run.flush.index_hook = Some(hv),
                            b"__newindex" => run.flush.newindex_hook = Some(hv),
                            _ => {}
                        }
                    }
                }
                // hookfunction(target, hook): a later call of target runs
                // hook, so what happens until it returns is the hook's.
                if name.as_deref().is_some_and(|n| matches!(super::canonical(n), "hookfunction" | "replaceclosure")) {
                    if let (Some(t @ LValue::Function(_)), Some(h @ LValue::Function(_))) = (raw_args.first(), raw_args.get(1)) {
                        if run.flush.hooked.len() < 4096 {
                            let hv = vid_of(lua, run, ptr_of(h));
                            run.flush.hooked.insert(ptr_of(t), hv);
                        }
                    }
                }
                let hook_run = if namecall {
                    (r.flags & raw::F_THROUGH_HOOK != 0 || run.flush.namecall_hooked).then_some(run.flush.namecall_hook).flatten()
                } else {
                    run.flush.hooked.get(&callee_ptr).copied()
                };
                if let Some(hv) = hook_run {
                    run.flush.hooked_runs.entry(r.tid).or_default().push((r.token, r.depth, hv));
                }
                // proxy(...) on a table with the script's __call: what runs
                // until it returns is that function's.
                if matches!(callee_v, LValue::Table(_)) {
                    if let Some(vid) = metamethod_vid(lua, run, callee_v, "__call") {
                        run.flush.protected.entry(r.tid).or_default().push((r.token, r.depth, vid));
                    }
                }
                let env_flags = raw_env_flags(&mut conv, run, name.as_deref(), &raw_args, |c, run, i| val_of(c, run, &raw_args, i));
                let mut p = new_pending(PendKind::Call { callee, callee_ptr, self_, args, raw_args, name });
                for (f, w) in env_flags {
                    if !p.flags.contains(&f) {
                        p.flags.push(f);
                    }
                    if let Some(kind) = w {
                        done.push((order, event(r, caller.clone(), kind, &conv)));
                    }
                }
                // Only the cookie counts here: a secret in the args raises
                // `secret` below (with the results' redactions).
                p.redacted = conv.redacted == Some(Redaction::Cookie);
                if conv.redacted == Some(Redaction::Secret) && !p.flags.contains(&Flag::Secret) {
                    p.flags.push(Flag::Secret);
                }
                run.flush.pending.insert(r.token, p);
            }
            raw::REC_FASTCALL => {
                let (nv, snaps) = take_snaps(r, &values, v0, 0);
                conv.snaps = snaps;
                if builtin_name(r.aux) == "setmetatable" {
                    conv.strip_mt = values.get(v0).map(ptr_of);
                }
                let args: Vec<Value> = (0..nv).map(|i| val(&mut conv, run, v0 + i)).collect();
                conv.snaps.clear();
                conv.strip_mt = None;
                let raw_args: Vec<LValue> = values[v0..v0 + nv].to_vec();
                let env_flags = raw_env_flags(&mut conv, run, Some(builtin_name(r.aux)), &raw_args, |c, run, i| val_of(c, run, &raw_args, i));
                let mut p = new_pending(PendKind::Fast { name: builtin_name(r.aux), args });
                for (f, w) in env_flags {
                    if !p.flags.contains(&f) {
                        p.flags.push(f);
                    }
                    if let Some(kind) = w {
                        done.push((order, event(r, caller.clone(), kind, &conv)));
                    }
                }
                run.flush.pending.insert(r.token, p);
            }
            raw::REC_ITERATE if n >= 1 => {
                let entries = match &values[v0] {
                    LValue::Table(t) => t.pairs::<LValue, LValue>().count() as u64,
                    _ => 0,
                };
                if let Some(table) = conv.env_table(run, ptr_of(&values[v0])) {
                    done.push((order, event(r, caller.clone(), EventKind::Iterate { table, entries }, &conv)));
                }
            }
            raw::REC_COUNT => {
                counts.push((order, r.aux, r.t_us));
            }
            raw::REC_RESULT => {
                for stack in [&mut run.flush.protected, &mut run.flush.hooked_runs] {
                    if let Some(list) = stack.get_mut(&r.tid) {
                        if let Some(at) = list.iter().rposition(|(token, ..)| *token == r.token) {
                            list.truncate(at);
                        }
                    }
                }
                let Some(mut p) = run.flush.pending.remove(&r.token) else { continue };
                if r.aux == raw::RES_DROP {
                    // The VM took the fallback of a fast call after a yield:
                    // the fallback's own CALL is the event.
                    by_token.remove(&r.token);
                    continue;
                }
                if let Some(list) = by_token.remove(&r.token) {
                    for a in list {
                        apply_annotation(run, &mut p, a);
                    }
                }
                let (results, raw_results): (Vec<LValue>, Vec<RawVal>) =
                    if p.light { (Vec::new(), Vec::new()) } else { (values[v0..v0 + n].to_vec(), raws[v0..v0 + n].to_vec()) };
                if p.light && !p.light_args {
                    run.flush.light.insert(p.order);
                }
                let waited = (r.pc > 1000).then_some(r.pc as u64);
                finish_pending(&mut conv, run, p, r.aux, &results, &raw_results, waited, &mut done);
            }
            raw::REC_BORN => {
                let func = if n >= 1 { val(&mut conv, run, v0) } else { Value::Nil };
                let how = match r.aux {
                    0 => SpawnHow::TaskSpawn,
                    1 => SpawnHow::TaskDefer,
                    2 => SpawnHow::TaskDelay,
                    3 => SpawnHow::Spawn,
                    4 => SpawnHow::Delay,
                    5 => SpawnHow::CoroutineCreate,
                    6 => SpawnHow::CoroutineWrap,
                    7 => SpawnHow::Actor,
                    8 => SpawnHow::Callback,
                    9 => SpawnHow::Root,
                    // A logged parent made it outside a spawn call (it fired
                    // a signal or a callback): a handler run. A spawn call
                    // sets the real kind when it returns (spawn_how).
                    _ => SpawnHow::Callback,
                };
                let info = ThreadInfo { tid: r.tid, parent: (r.extra != 0).then_some(r.extra), how, at: caller.clone(), func, runs: 0, ended: None, simulated: run.flush.sim_tids.get(&r.tid).cloned() };
                run.flush.alive.insert(r.tid);
                run.flush.threads.insert(r.tid, info.clone());
                run.builder.thread(info);
                if r.token != 0 {
                    run.flush.born.entry(r.token).or_default().push((r.tid, r.aux));
                }
            }
            raw::REC_END => {
                run.flush.alive.remove(&r.tid);
                run.flush.protected.remove(&r.tid);
                run.flush.hooked_runs.remove(&r.tid);
                let message = run.flush.end_messages.remove(&r.tid).flatten().or_else(|| {
                    (r.aux == 1 && n >= 1).then(|| values.get(v0).and_then(str_of)).flatten()
                });
                let result = match r.aux {
                    0 => ThreadResult::Returned { values: vec![] },
                    2 => ThreadResult::Killed,
                    _ => ThreadResult::Errored { message: redact_text(run, message.as_deref().unwrap_or("error")) },
                };
                if let Some(m) = message.as_deref().filter(|_| r.aux != 0 && r.aux != 2) {
                    let text = redact_text(run, m);
                    done.push((order, Event { seq: 0, t_us: r.t_us, tid: r.tid, cat: Category::Errors, caller: Caller::default(), kind: EventKind::Error { message: text, uncaught: true, traceback_line: None }, flags: vec![], note: None, waited_us: None, errored: None }));
                }
                run.builder.thread_end(r.tid, result.clone());
                done.push((order, Event { seq: 0, t_us: r.t_us, tid: r.tid, cat: Category::Tasks, caller: Caller::default(), kind: EventKind::ThreadEnd { result }, flags: vec![], note: None, waited_us: None, errored: None }));
            }
            _ => {}
        }
    }
    run.flush.order += recs.len() as u64 + 1;
    // Annotations for a call still waiting (a request that yields until the
    // reply) land on it now; the rest had no call to land on (a sink
    // outside any logged call).
    for (token, list) in by_token {
        if let Some(mut p) = run.flush.pending.remove(&token) {
            for a in list {
                apply_annotation(run, &mut p, a);
            }
            run.flush.pending.insert(token, p);
            continue;
        }
        for a in list {
            if let Annotation::Api(mut api) = a {
                redact_api(run, &mut api);
                let kind = EventKind::Call { callee: Callee::Builtin { name: api_name(&api).into() }, self_: None, args: vec![], ret: None, api: Some(api) };
                let tid = token_tid.get(&token).copied().unwrap_or(0);
                done.push((u64::MAX, Event { seq: 0, t_us: 0, tid, cat: Category::Other, caller: Caller::default(), kind, flags: vec![], note: Some("outside a logged call".into()), waited_us: None, errored: None }));
            }
        }
    }
    drop(conv);
    drop(world_guard);
    if !done.is_sorted_by_key(|(o, _)| *o) {
        done.sort_by_key(|(o, _)| *o);
    }
    let budget = run.builder.caps().site_budget as u64;
    let mut ci = 0usize;
    for (o, ev) in done {
        while ci < counts.len() && counts[ci].0 < o {
            fold_count(run, counts[ci].1, counts[ci].2);
            ci += 1;
        }
        let light = !run.flush.light.is_empty() && run.flush.light.remove(&o);
        run.flush.next_bodied = !run.flush.bodied_orders.is_empty() && run.flush.bodied_orders.remove(&o);
        let slot = if run.flush.fold_orders.is_empty() { None } else { run.flush.fold_orders.remove(&o) };
        let Some(slot) = slot else {
            submit_inner(run, ev, light, false);
            continue;
        };
        let flagged = !ev.flags.is_empty();
        let sample = (!run.flush.fold_meta.contains_key(&slot)).then(|| (ev.kind.clone(), ev.caller.clone(), ev.tid, ev.t_us));
        let (site_key, folded) = submit_inner(run, ev, light, false);
        let over = run.flush.site_counts.get(&site_key).is_some_and(|n| *n > budget);
        if (flagged || (!folded && over)) && !run.flush.kept_for_body {
            // Kept on its own past the budget (a flag): the VM must not
            // count its calls without the log seeing them.
            unsafe {
                let _ = lua.exec_raw::<()>((), |state| raw::rove_envlog_fold_veto(state, slot - 1));
            }
        } else if folded || run.flush.kept_for_body {
            // (Kept for its body, it still stands for the VM's counted
            // calls of its slot that had none.)
            if let Some((of, caller, tid, t_us)) = sample {
                run.flush.fold_meta.insert(slot, FoldMeta { site_key, of, tid, caller, t_us });
                if let Some(n) = run.flush.fold_stash.remove(&slot) {
                    fold_count(run, slot, n);
                }
            }
        }
    }
    for &(_, slot, n) in &counts[ci..] {
        fold_count(run, slot, n);
    }
    run.flush.light.clear();
    run.flush.fold_orders.clear();
    if run.last_progress.elapsed().as_millis() >= 500 {
        run.last_progress = Instant::now();
        let total = run.builder.total_events();
        let log = run.builder.snapshot();
        let kept = if run.builder.spill().is_some() { total.min(run.builder.spilled() + log.events.len() as u64) } else { log.events.len() as u64 };
        super::push(json!({"type":"progress","run":log.run,"events":kept,"total":total,"threads":log.threads.len(),"state":"running"}));
    }
}

fn tt_name(tt: i32) -> &'static str {
    match tt {
        t if t == mlua::ffi::LUA_TSTRING => "string",
        t if t == mlua::ffi::LUA_TTABLE => "table",
        t if t == mlua::ffi::LUA_TFUNCTION => "function",
        t if t == mlua::ffi::LUA_TUSERDATA => "userdata",
        t if t == mlua::ffi::LUA_TTHREAD => "thread",
        _ => "value",
    }
}

fn api_name(api: &ApiDetail) -> &'static str {
    match api {
        ApiDetail::Http { .. } => "http",
        ApiDetail::Remote { .. } => "remote",
        ApiDetail::File { .. } => "file",
        ApiDetail::Teleport { .. } => "teleport",
        ApiDetail::Clipboard { .. } => "clipboard",
        ApiDetail::Hook { .. } => "hook",
        ApiDetail::Input { .. } => "input",
        ApiDetail::Purchase { .. } => "purchase",
        ApiDetail::Setting { .. } => "setting",
    }
}

fn redact_text(run: &Run, s: &str) -> String {
    let (out, _) = crate::envlog::redact::redact_str(&run.secrets, s.as_bytes());
    String::from_utf8_lossy(&out).into_owned()
}

fn key_text(key: &Value) -> String {
    match key {
        Value::Str { s, .. } => s.clone(),
        Value::Num { v } => format!("{v}"),
        _ => "?".into(),
    }
}

fn event(r: &Rec, caller: Caller, kind: EventKind, conv: &Conv) -> Event {
    let mut flags = Vec::new();
    if conv.redacted == Some(Redaction::Cookie) {
        flags.push(Flag::Cookie);
    } else if conv.redacted == Some(Redaction::Secret) {
        flags.push(Flag::Secret);
    }
    Event { seq: 0, t_us: r.t_us, tid: r.tid, cat: Category::Other, caller, kind, flags, note: None, waited_us: None, errored: None }
}

/// Points the copy of a hook's replacement (see `rove_vm_hook_copy`) at the
/// replacement's vid, so the copy's frames are the hook's body.
fn hook_copy_alias(lua: &Lua, run: &mut Run, call_name: &str, raw_args: &[LValue], args: &[Value]) {
    let metamethod = super::canonical(call_name) == "hookmetamethod";
    let (target, at) = if metamethod { (raw_args.first(), 2) } else { (raw_args.first(), 1) };
    let Some(target) = target.cloned() else { return };
    let Some(Value::Func { vid, kind: FuncKind::Script | FuncKind::LoadedChunk { .. }, .. }) = args.get(at) else { return };
    let name = match (metamethod, raw_args.get(1)) {
        (false, _) => None,
        (true, Some(LValue::String(m))) => match std::ffi::CString::new(m.as_bytes().to_vec()) {
            Ok(c) => Some(c),
            Err(_) => return,
        },
        (true, _) => return,
    };
    let mut copy: *const std::ffi::c_void = std::ptr::null();
    unsafe {
        let _ = lua.exec_raw::<()>((target,), |s| copy = raw::rove_vm_hook_copy(s, -1, name.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())));
    }
    if !copy.is_null() && run.vids.len() < 1_000_000 {
        run.vids.insert(copy as usize, *vid);
        track(lua, copy as usize);
    }
}

/// The method a call through a function value is (`sig.Connect(sig, f)`):
/// Connect / Once / ConnectParallel handed a signal as its first argument.
/// An Instance method called through its function value with the instance
/// first (`game.HttpGet(game, url)`, how an obfuscator's VM calls them all):
/// the method's name. `read_as`: the name the function was read off an
/// Instance under.
fn method_by_value(callee: &Callee, read_as: Option<&String>, args: &[Value]) -> Option<String> {
    let Some(Value::Instance { class, .. }) = args.first() else { return None };
    if let Some(m) = read_as {
        return Some(m.clone());
    }
    // Rove's DataModel methods are the executor's functions: by their name.
    let name = match callee {
        Callee::Executor { name, .. } | Callee::Builtin { name } => name.as_str(),
        _ => return None,
    };
    let m = match name.rsplit(['.', ':']).next().unwrap_or(name) {
        "httpget" | "HttpGet" => "HttpGet",
        "HttpGetAsync" => "HttpGetAsync",
        "httppost" | "HttpPost" => "HttpPost",
        "HttpPostAsync" => "HttpPostAsync",
        "GetObjects" => "GetObjects",
        _ => return None,
    };
    (class == "DataModel").then(|| m.to_string())
}

fn connect_by_value(callee: &Callee, args: &[Value]) -> Option<String> {
    let Callee::Builtin { name } = callee else { return None };
    let m = match name.rsplit(['.', ':']).next().unwrap_or(name) {
        m @ ("Connect" | "connect" | "Once" | "ConnectParallel") => m,
        _ => return None,
    };
    let signal = matches!(args.first(), Some(Value::Signal { .. })) || matches!(args.first(), Some(Value::Userdata { ty, .. }) if ty == "RBXScriptSignal");
    signal.then(|| m.to_string())
}

fn callee_of(conv: &mut Conv, run: &mut Run, v: &LValue, named: Option<&super::Name>, used: Option<String>) -> Callee {
    if let Some(n) = named {
        // The name the script used, when it is a name of its own (one
        // function can have several); an alias shows its canonical name.
        let shown = match &used {
            Some(u) if super::canonical(u) == u.as_str() => u.clone(),
            Some(u) => super::canonical(u).to_owned(),
            None => super::canonical(&n.name).to_owned(),
        };
        let alias = used.filter(|u| u != &shown);
        return if n.executor { Callee::Executor { name: shown, alias } } else { Callee::Builtin { name: shown } };
    }
    match conv.value(run, v) {
        Value::Func { vid, kind, name, line, .. } => match kind {
            FuncKind::Game { script } => Callee::GameFunc { name, script, line },
            FuncKind::LoadedChunk { .. } | FuncKind::Script => Callee::ScriptFunc { vid, name, line },
            FuncKind::Executor => Callee::Executor { name: name.unwrap_or_default(), alias: None },
            FuncKind::Builtin | FuncKind::C => match name {
                Some(name) => Callee::Builtin { name: super::canonical(&name).to_owned() },
                None => Callee::Unknown { vid },
            },
        },
        Value::Table { vid, .. } | Value::Userdata { vid, .. } => Callee::Unknown { vid },
        _ => Callee::Unknown { vid: 0 },
    }
}

/// Redacts a sink's values (URL, headers, bodies, clipboard, file data).
fn redact_value(run: &Run, v: &mut Value) -> Option<Redaction> {
    match v {
        Value::Str { s, redacted, .. } => {
            let (clean, r) = crate::envlog::redact::redact_str(&run.secrets, s.as_bytes());
            if r.is_some() {
                *s = String::from_utf8_lossy(&clean).into_owned();
                *redacted = r;
            }
            // A sink's preview was redacted before it was cut.
            r.or(*redacted)
        }
        _ => None,
    }
}

fn redact_string(run: &Run, s: &mut String) -> Option<Redaction> {
    let (clean, r) = crate::envlog::redact::redact_str(&run.secrets, s.as_bytes());
    if r.is_some() {
        *s = String::from_utf8_lossy(&clean).into_owned();
    }
    r
}

fn redact_api(run: &Run, api: &mut ApiDetail) -> Option<Redaction> {
    let mut found = None;
    let mut note = |r: Option<Redaction>| {
        if r == Some(Redaction::Cookie) || found.is_none() {
            found = r.or(found);
        }
    };
    match api {
        ApiDetail::Http { url, headers, cookies, body, .. } => {
            note(redact_string(run, url));
            for (_, v) in headers.iter_mut() {
                // Values already replaced by key (Authorization, Cookie, …).
                if let Value::Str { redacted: Some(k), .. } = v {
                    note(Some(*k));
                }
                note(redact_value(run, v));
            }
            for c in cookies.iter_mut() {
                note(redact_string(run, c));
            }
            if let Some(b) = body {
                note(redact_value(run, b));
            }
        }
        ApiDetail::File { path, head, .. } => {
            note(redact_string(run, path));
            if let Some(h) = head {
                note(redact_value(run, h));
            }
        }
        ApiDetail::Clipboard { text, .. } => note(redact_value(run, text)),
        ApiDetail::Remote { path, .. } => note(redact_string(run, path)),
        _ => {}
    }
    found
}

fn apply_annotation(run: &Run, p: &mut PendingEv, a: Annotation) {
    let a = match a {
        Annotation::Api(mut api) => {
            match redact_api(run, &mut api) {
                Some(Redaction::Cookie) => p.redacted = true,
                Some(Redaction::Secret) => {
                    if !p.flags.contains(&Flag::Secret) {
                        p.flags.push(Flag::Secret);
                    }
                }
                _ => {}
            }
            Annotation::Api(api)
        }
        Annotation::Note(mut n) => {
            redact_string(run, &mut n);
            Annotation::Note(n)
        }
        other => other,
    };
    match a {
        Annotation::Api(api) => {
            // A second network start in one call (a redirect) keeps the first.
            if p.api.is_none() {
                p.api = Some(api);
            } else if let (Some(ApiDetail::Remote { outcome, .. }), ApiDetail::Remote { outcome: o2, .. }) = (&mut p.api, &api) {
                *outcome = o2.clone();
            }
        }
        Annotation::HttpResult { status: s, resp_headers: h, resp_len: l, resp_sha256: sha } => {
            if let Some(ApiDetail::Http { status, resp_headers, resp_len, resp_sha256, .. }) = &mut p.api {
                *status = s;
                *resp_headers = h;
                *resp_len = Some(l);
                *resp_sha256 = Some(sha);
            }
        }
        Annotation::Load { chunk, origin, size, sha256, ok, error } => {
            p.loads.push(EventKind::Load { chunk, origin, size, sha256, ok, error });
        }
        Annotation::Flag(f) => {
            if !p.flags.contains(&f) {
                p.flags.push(f);
            }
        }
        Annotation::Note(n) => p.notes.push(n),
    }
}

/// `_G` is getgenv() in Rove: an access right after a `_G` read on the
/// same thread shows as `_G.X`, the way the script wrote it.
fn g_alias(run: &mut Run, tid: u32, ptr: usize, env: Option<EnvTable>) -> Option<EnvTable> {
    match (env, run.flush.g_alias.take()) {
        (Some(EnvTable::Genv), Some((t, p))) if t == tid && p == ptr => Some(EnvTable::G),
        (env, _) => env,
    }
}

/// Where a record's own values end (its snapshot section follows them, see
/// `snap_table` in vm_envlog.cpp) and the snapshots, by table address.
/// `args_at`: where the call's arguments start among its values.
fn take_snaps(r: &Rec, values: &[LValue], v0: usize, args_at: usize) -> (usize, HashMap<usize, convert::Snap>) {
    let n = r.nvals as usize;
    let mut snaps = HashMap::new();
    if r.flags & raw::F_SNAP == 0 || n == 0 {
        return (n, snaps);
    }
    let num = |i: usize| -> Option<usize> {
        match values.get(i) {
            Some(LValue::Number(x)) if *x >= 0.0 => Some(*x as usize),
            Some(LValue::Integer(x)) if *x >= 0 => Some(*x as usize),
            _ => None,
        }
    };
    let Some(len) = num(v0 + n - 1) else { return (n, snaps) };
    if len == 0 || len > n {
        return (n, snaps);
    }
    let end = n - len;
    let stop = v0 + n - 1;
    let mut at = v0 + end;
    while at + 3 <= stop {
        let (Some(argi), Some(cnt)) = (num(at), num(at + 1)) else { break };
        if at + 3 + 2 * cnt > stop {
            break;
        }
        let mt = match values.get(at + 2) {
            Some(LValue::Table(t)) => Some(t.clone()),
            _ => None,
        };
        let entries: Vec<(LValue, LValue)> = (0..cnt).map(|j| (values[at + 3 + 2 * j].clone(), values[at + 4 + 2 * j].clone())).collect();
        if args_at + argi < end {
            if let Some(t @ LValue::Table(_)) = values.get(v0 + args_at + argi) {
                snaps.insert(ptr_of(t), convert::Snap { entries, mt });
            }
        }
        at += 3 + 2 * cnt;
    }
    (end, snaps)
}

/// The vid of the script function `t`'s metatable has as `name`.
fn metamethod_vid(lua: &Lua, run: &mut Run, t: &LValue, name: &str) -> Option<Vid> {
    let LValue::Table(t) = t else { return None };
    let f = t.metatable()?.raw_get::<LValue>(name).ok()?;
    matches!(f, LValue::Function(_)).then(|| vid_of(lua, run, ptr_of(&f)))
}

fn val_of(conv: &mut Conv, run: &mut Run, raw: &[LValue], i: usize) -> Value {
    raw.get(i).map_or(Value::Nil, |v| conv.value(run, v))
}

/// rawset / setmetatable on a watched env table (getgenv(), _G, shared):
/// the write is an EnvWrite, the metatable change raises `metatable`.
fn raw_env_flags(
    conv: &mut Conv,
    run: &mut Run,
    name: Option<&str>,
    raw: &[LValue],
    val: impl Fn(&mut Conv, &mut Run, usize) -> Value,
) -> Vec<(Flag, Option<EventKind>)> {
    let Some(name) = name else { return vec![] };
    let Some(first) = raw.first() else { return vec![] };
    let Some(table) = conv.env_table(run, ptr_of(first)) else { return vec![] };
    match name {
        "rawset" if raw.len() >= 3 => {
            let key = val(conv, run, 1);
            let value = val(conv, run, 2);
            vec![(Flag::Env, Some(EventKind::EnvWrite { table, key, value }))]
        }
        "setmetatable" | "setrawmetatable" => vec![(Flag::Metatable, None), (Flag::Env, None)],
        _ => vec![],
    }
}

fn spawn_how(name: &str) -> Option<SpawnHow> {
    Some(match name {
        "task.spawn" => SpawnHow::TaskSpawn,
        "task.defer" => SpawnHow::TaskDefer,
        "task.delay" => SpawnHow::TaskDelay,
        "spawn" => SpawnHow::Spawn,
        "delay" => SpawnHow::Delay,
        "coroutine.create" => SpawnHow::CoroutineCreate,
        "coroutine.wrap" => SpawnHow::CoroutineWrap,
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn finish_pending(conv: &mut Conv, run: &mut Run, p: PendingEv, status: u32, results: &[LValue], raw_results: &[RawVal], waited: Option<u64>, done: &mut Vec<(u64, Event)>) {
    if !run.flush.bodied_tokens.is_empty() && run.flush.bodied_tokens.remove(&p.token) {
        run.flush.bodied_orders.insert(p.order);
    }
    conv.reset(run);
    conv.redacted = None;
    let errored = matches!(status, raw::RES_ERRORED).then(|| "error".to_owned());
    let mut values: Vec<Value> = Vec::new();
    let body_len = match &p.api {
        Some(ApiDetail::Http { resp_len, .. }) => *resp_len,
        _ => None,
    };
    for (i, v) in results.iter().enumerate() {
        if let Some(ty) = raw_results.get(i).and_then(|r| r.unpinned_tt()) {
            values.push(Value::Unpinned { ty: tt_name(ty).into() });
            continue;
        }
        values.push(body_safe(conv, run, v, body_len, &p.api));
    }
    // Decoder output (base64, crypt, lz4/zstd): code later loaded from it is
    // `decoded` (§7.4), flagged obfuscated.
    if let PendKind::Call { name: Some(n), .. } = &p.kind {
        let short = n.rsplit('.').next().unwrap_or(n);
        if matches!(short, "base64decode" | "base64_decode" | "decode" | "decrypt" | "lz4decompress" | "zstddecompress" | "decompress" | "unbase64") {
            if let Some(LValue::String(out)) = results.first() {
                let bytes = out.as_bytes();
                if bytes.len() >= 8 && run.flush.decoded.len() < 10_000 {
                    run.flush.decoded.insert(super::sha256_hex(&bytes));
                }
            }
        }
    }
    let mut flags = p.flags.clone();
    if (p.redacted || conv.redacted == Some(Redaction::Cookie)) && !flags.contains(&Flag::Cookie) {
        flags.push(Flag::Cookie);
    }
    if conv.redacted == Some(Redaction::Secret) && !flags.contains(&Flag::Secret) {
        flags.push(Flag::Secret);
    }
    let note = (!p.notes.is_empty()).then(|| p.notes.join("; "));
    let mk = |kind: EventKind, flags: Vec<Flag>, note: Option<String>, errored: Option<String>| Event {
        seq: 0,
        t_us: p.t_us,
        tid: p.tid,
        cat: Category::Other,
        caller: p.caller.clone(),
        kind,
        flags,
        note,
        waited_us: waited,
        errored,
    };
    let value0 = values.first().cloned().unwrap_or(Value::Nil);
    match p.kind {
        PendKind::Global { name } => {
            if status != raw::RES_OK {
                return;
            }
            if let LValue::Function(_) | LValue::Table(_) = results.first().unwrap_or(&LValue::Nil) {
                let ptr = results.first().map(ptr_of).unwrap_or(0);
                run.flush.read_names.insert(ptr, name.clone());
                track(conv.lua, ptr);
            }
            if name == "_G" {
                if let Some(t @ LValue::Table(_)) = results.first() {
                    run.flush.g_alias = Some((p.tid, ptr_of(t)));
                }
            }
            done.push((p.order, mk(EventKind::GlobalRead { name, value: value0 }, flags, note, None)));
        }
        PendKind::Import { path } => {
            if status != raw::RES_OK {
                return;
            }
            if let Some(v) = results.first().filter(|v| matches!(v, LValue::Function(_))) {
                run.flush.read_names.insert(ptr_of(v), path.join("."));
                track(conv.lua, ptr_of(v));
            }
            if path.len() == 1 && path[0] == "_G" {
                if let Some(t @ LValue::Table(_)) = results.first() {
                    run.flush.g_alias = Some((p.tid, ptr_of(t)));
                }
            }
            done.push((p.order, mk(EventKind::ImportRead { path, value: value0 }, flags, note, None)));
        }
        PendKind::Key { target, key, env } => {
            if status != raw::RES_OK {
                return;
            }
            // `channel.SendAsync` read off an Instance: the function is that
            // method (pcall(channel.SendAsync, channel, …) classifies as it).
            if let (Value::Instance { .. }, Value::Str { s: method, .. }, Some(f @ LValue::Function(_))) = (&target, &key, results.first()) {
                if run.flush.method_names.len() < 10_000 {
                    run.flush.method_names.insert(ptr_of(f), method.clone());
                    track(conv.lua, ptr_of(f));
                }
            }
            let kind = match env {
                Some(table) => EventKind::EnvRead { table, key, value: value0 },
                None => EventKind::Index { target, key: key_text(&key), value: value0 },
            };
            done.push((p.order, mk(kind, flags, note, None)));
        }
        PendKind::Fast { name, args } => {
            if status == raw::RES_LOST {
                return; // the fastcall fell back: its CALL is logged instead
            }
            let kind = EventKind::Call { callee: Callee::Builtin { name: name.into() }, self_: None, args, ret: (status == raw::RES_OK).then_some(values), api: None };
            done.push((p.order, mk(kind, flags, note, errored)));
        }
        PendKind::Call { callee, self_, args, raw_args, name, .. } => {
            let ok = status == raw::RES_OK;
            let note = match (note, status) {
                (n, raw::RES_NEVER) => Some(n.map_or("never returned".into(), |n| format!("{n}; never returned"))),
                (n, raw::RES_LOST) => Some(n.map_or("lost".into(), |n| format!("{n}; lost"))),
                (n, _) => n,
            };
            // Connections become Connect events (§4.2).
            if let Callee::Method { method, .. } = &callee {
                let how = match method.as_str() {
                    "Connect" | "connect" => Some(ConnectHow::Connect),
                    "Once" => Some(ConnectHow::Once),
                    "ConnectParallel" => Some(ConnectHow::ConnectParallel),
                    _ => None,
                };
                if let (Some(how), Some(signal)) = (how, self_.clone()) {
                    if matches!(signal, Value::Userdata { ref ty, .. } if ty == "RBXScriptSignal") || matches!(signal, Value::Signal { .. }) {
                        if ok && run.flush.connected.len() < 512 {
                            if let Some(sig @ LValue::UserData(_)) = raw_args.first() {
                                let event = match &signal {
                                    Value::Signal { event, .. } => event.clone(),
                                    _ => String::new(),
                                };
                                run.flush.connected.push((sig.clone(), event));
                            }
                        }
                        let func = args.first().cloned().unwrap_or(Value::Nil);
                        let kind = EventKind::Connect { signal, how, func, conn: value0.clone() };
                        done.push((p.order, mk(kind, flags, note, errored)));
                        return;
                    }
                }
            }
            let mut api = p.api.clone();
            if api.is_none() {
                if let (Callee::Method { class, method, .. }, Some(Value::Instance { path, .. })) = (&callee, &self_) {
                    if matches!(class.as_str(), "RemoteEvent" | "RemoteFunction" | "UnreliableRemoteEvent") && matches!(method.as_str(), "FireServer" | "InvokeServer") {
                        let path = path.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(".");
                        api = Some(ApiDetail::Remote { path, class: class.clone(), outcome: "called".into(), reply: None });
                    }
                }
            }
            let call_name = name.clone().unwrap_or_default();
            // A WebSocket: its Send / Close / OnMessage are logged calls
            // on it (the hook only records methods of watched tables).
            if super::canonical(&call_name) == "WebSocket.connect" && ok {
                if let Some(LValue::Table(t)) = results.first() {
                    unsafe {
                        let _ = conv.lua.exec_raw::<()>((t.clone(),), |s| raw::rove_envlog_watch(s, -1));
                    }
                }
            }
            // A hook replacement that runs as a copy (hookfunction of a Lua
            // replacement; hookmetamethod of a Lua metamethod): the copy's
            // frames are the replacement's body. Matched by the copy's own
            // address, never by prototype: in an obfuscator's VM every
            // script function shares one prototype.
            if ok && matches!(super::canonical(&call_name), "hookfunction" | "hookmetamethod") {
                hook_copy_alias(conv.lua, run, &call_name, &raw_args, &args);
            }
            // hookfunction(f, hook) returns the original: it keeps f's name
            // (task.spawn, not the legacy `spawn` its C name reads as).
            if super::canonical(&call_name) == "hookfunction" && ok {
                if let (Some(target), Some(LValue::Function(orig))) = (raw_args.first(), results.first()) {
                    if let Some(n) = run.names.get(&ptr_of(target)).cloned() {
                        run.names.entry(orig.to_pointer() as usize).or_insert(n);
                    }
                }
            }
            // Instances the run makes are its own (not game code: destroying
            // or disabling them raises nothing).
            if matches!(call_name.as_str(), "Instance.new" | "Clone" | "fromExisting") {
                for v in values.iter_mut() {
                    if let Value::Instance { iref, created_by_run, .. } = v {
                        *created_by_run = true;
                        if run.flush.created.len() < 200_000 {
                            run.flush.created.insert(iref.clone());
                        }
                    }
                }
            }
            let order = p.order;
            let children = run.flush.born.remove(&p.token).unwrap_or_default();
            let how = spawn_how(&call_name);
            let more = !p.loads.is_empty() || (how.is_some() && !children.is_empty()) || call_name == "coroutine.resume";
            if p.fold != 0 && run.flush.fold_meta.len() < 1_000_000 {
                run.flush.fold_orders.insert(order, p.fold);
            }
            if !more && call_name != "coroutine.yield" {
                // The common case: one event, moved (no copies).
                let kind = EventKind::Call { callee, self_, args, ret: ok.then_some(values), api };
                done.push((order, mk(kind, flags, note, if ok { None } else { errored.or(Some("error".into())) })));
                return;
            }
            let kind = EventKind::Call { callee, self_, args: args.clone(), ret: ok.then(|| values.clone()), api };
            let mut ev = mk(kind, flags, note, if ok { None } else { errored.or(Some("error".into())) });
            done.push((order, ev.clone()));
            for mut load in p.loads {
                if let EventKind::Load { origin, sha256, .. } = &mut load {
                    if matches!(origin, CodeOrigin::Built | CodeOrigin::Literal { .. }) && run.flush.decoded.contains(sha256.as_str()) {
                        *origin = CodeOrigin::Decoded { from: Box::new(CodeOrigin::Built) };
                    }
                }
                ev.kind = load;
                ev.flags.clear();
                done.push((order, ev.clone()));
            }
            // Spawns: the threads born during this call.
            if let Some(how) = how {
                for (child, _) in children {
                    if let Some(info) = run.flush.threads.get_mut(&child) {
                        info.how = how;
                        run.builder.thread(info.clone());
                    }
                    let delay_s = (how == SpawnHow::TaskDelay || how == SpawnHow::Delay).then(|| match raw_args.first() {
                        Some(LValue::Number(n)) => *n,
                        Some(LValue::Integer(i)) => *i as f64,
                        _ => 0.0,
                    });
                    let (func, rest) = if delay_s.is_some() { (args.get(1).cloned(), args.get(2..).map(<[Value]>::to_vec)) } else { (args.first().cloned(), args.get(1..).map(<[Value]>::to_vec)) };
                    let kind = EventKind::Spawn { how, child, func: func.unwrap_or(Value::Nil), delay_s, args: rest.unwrap_or_default() };
                    done.push((order, Event { kind, flags: vec![], note: None, errored: None, ..ev.clone() }));
                }
            }
            if call_name == "coroutine.yield" {
                // The yield is the event (§4.2), not a call to coroutine.yield.
                if let Some((_, last)) = done.iter_mut().rev().find(|(o, e)| *o == order && matches!(e.kind, EventKind::Call { .. })) {
                    last.kind = EventKind::Yield { values: args.clone() };
                }
            }
            if call_name == "coroutine.resume" {
                if let Some(LValue::Thread(t)) = raw_args.first() {
                    let tid = unsafe { raw::rove_envlog_tid(t.to_pointer() as *mut mlua::ffi::lua_State) };
                    if tid != 0 {
                        let kind = EventKind::Resume { child: tid, args: args.get(1..).map(<[Value]>::to_vec).unwrap_or_default() };
                        done.push((order, Event { kind, flags: vec![], note: None, errored: None, ..ev }));
                    }
                }
            }
        }
    }
}

/// HTTP response bodies are shown as size + sha256, never their text (§7.3).
fn body_safe(conv: &mut Conv, run: &mut Run, v: &LValue, body_len: Option<u64>, api: &Option<ApiDetail>) -> Value {
    let url = match api {
        Some(ApiDetail::Http { url, .. }) => Some(url.clone()),
        _ => None,
    };
    let Some(len) = body_len else { return conv.value(run, v) };
    match v {
        LValue::String(s) if s.as_bytes().len() as u64 == len => {
            let bytes = s.as_bytes();
            Value::Body { size: len, sha256: super::sha256_hex(&bytes), url, text: None }
        }
        LValue::Table(t) => {
            let mut out = conv.value(run, v);
            if let (Value::Table { hash, .. }, Ok(LValue::String(body))) = (&mut out, t.raw_get::<LValue>("Body")) {
                for (k, val) in hash.iter_mut() {
                    if matches!(k, Value::Str { s, .. } if s == "Body") {
                        let bytes = body.as_bytes();
                        *val = Value::Body { size: bytes.len() as u64, sha256: super::sha256_hex(&bytes), url: url.clone(), text: None };
                    }
                }
            }
            out
        }
        _ => conv.value(run, v),
    }
}

/// Calls that may be counted without converting their values once their
/// site is over budget: nothing about them but the count is used then.
fn light_callee(namecall: bool, method: Option<&str>, named: Option<&super::Name>) -> bool {
    if namecall {
        return !matches!(
            method.unwrap_or(""),
            "Connect" | "connect" | "Once" | "ConnectParallel" | "Clone" | "HttpGet" | "HttpGetAsync" | "HttpPost" | "HttpPostAsync"
                | "GetObjects" | "Teleport" | "TeleportAsync" | "TeleportToPlaceInstance" | "TeleportToPrivateServer" | "TeleportPartyAsync"
                | "Kick" | "Destroy" | "Remove" | "Wait" | "wait" | "InvokeServer" | "Invoke" | "SetCore" | "PromptPurchase"
                | "PromptProductPurchase" | "PromptGamePassPurchase" | "PromptPremiumPurchase" | "PromptBundlePurchase"
        ) && !method.unwrap_or("").starts_with("Prompt");
    }
    match named {
        Some(n) if !n.executor => {
            let c = super::canonical(&n.name);
            !(c.starts_with("task.") || c.starts_with("coroutine.") || matches!(c, "Instance.new" | "spawn" | "delay" | "require" | "loadstring" | "load" | "error" | "pcall" | "xpcall" | "setmetatable" | "rawset" | "print" | "warn"))
        }
        Some(n) => matches!(
            super::canonical(&n.name),
            "identifyexecutor" | "getexecutorname" | "checkcaller" | "iscclosure" | "islclosure" | "isexecutorclosure" | "getthreadidentity" | "getnamecallmethod"
        ),
        None => false,
    }
}

fn tag_pc(tag: &str) -> u32 {
    tag.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32))
}

/// A rough size of what an event's values keep.
fn value_bytes(v: &Value) -> usize {
    match v {
        Value::Str { s, .. } => 32 + s.len(),
        Value::Table { array, hash, .. } => 48 + array.iter().map(value_bytes).sum::<usize>() + hash.iter().map(|(k, v)| value_bytes(k) + value_bytes(v)).sum::<usize>(),
        _ => 32,
    }
}

fn event_bytes(ev: &Event) -> usize {
    match &ev.kind {
        EventKind::Call { self_, args, ret, .. } => {
            self_.iter().map(value_bytes).sum::<usize>() + args.iter().map(value_bytes).sum::<usize>() + ret.iter().flatten().map(value_bytes).sum::<usize>()
        }
        EventKind::NewIndex { target, value, .. } => value_bytes(target) + value_bytes(value),
        EventKind::Index { target, value, .. } => value_bytes(target) + value_bytes(value),
        _ => 64,
    }
}

/// Volume control (§3.3.5), then the builder.
fn submit(run: &mut Run, ev: Event) {
    submit_inner(run, ev, false, false);
}

/// Returns the event's site key and whether it was folded into a Repeat.
/// `keep`: kept on its own whatever the budget (a call still running when
/// the log ended).
fn submit_inner(run: &mut Run, ev: Event, light: bool, keep: bool) -> (Site, bool) {
    // Kept one by one: what changes things outside the script (files,
    // requests, clipboard, hooks, teleports, purchases), code loads,
    // errors and thread changes. Remote calls, input and settings are
    // budgeted like the rest: a spam loop turns into one Repeat.
    let api_exempt = matches!(
        &ev.kind,
        EventKind::Call { api: Some(ApiDetail::Http { .. } | ApiDetail::File { .. } | ApiDetail::Clipboard { .. } | ApiDetail::Hook { .. } | ApiDetail::Teleport { .. } | ApiDetail::Purchase { .. }), .. }
    );
    let exempt = keep
        || ev.flags.iter().any(|f| *f <= Flag::Clipboard)
        || api_exempt
        || matches!(&ev.kind, EventKind::Error { .. } | EventKind::Load { .. } | EventKind::ThreadEnd { .. } | EventKind::Spawn { .. })
        || ev.caller.line < 0;
    let site = Site { chunk: ev.caller.chunk, line: ev.caller.line, pc: 0 };
    let budget = run.builder.caps().site_budget as u64;
    let site_key = Site { pc: site_pc(&ev), ..site };
    let mut over = false;
    // Past the budget a pcall whose function did something logged, and a
    // call that raised, are still kept (up to KEPT_FOR_BODY per site): the
    // .lua shows what ran inside, and each error once, in place; a loop of
    // them folds there.
    run.flush.kept_for_body = false;
    let exempt = exempt || {
        let bodied = std::mem::take(&mut run.flush.next_bodied);
        let raised = matches!(&ev.kind, EventKind::Call { .. }) && ev.errored.is_some();
        (bodied || raised) && !light && run.flush.site_counts.get(&site_key).is_some_and(|n| *n >= budget) && {
            let k = run.flush.kept_extra.entry(site_key).or_default();
            *k += 1;
            run.flush.kept_for_body = *k <= KEPT_FOR_BODY;
            run.flush.kept_for_body
        }
    };
    if !exempt {
        over = site_count_add(&mut run.flush.site_counts, site_key, 1) > budget;
        if let EventKind::NewIndex { target, key, value, .. } = &ev.kind {
            let id = match target {
                Value::Instance { iref, .. } => iref.clone(),
                Value::Userdata { vid, .. } => vid.to_string(),
                _ => String::new(),
            };
            // A write that steps on from the last one at the same site
            // (part.Name = "P" .. i) is a counted loop, kept until the site's
            // own budget: only the other writes count toward the cap.
            let slot = (id, key.clone());
            let stepping = match run.flush.prop_last.get_mut(&slot) {
                Some((at, last, step)) if *at == site_key => {
                    let d = step_value(last, value).filter(|d| *d != 0.0);
                    let ok = d.is_some() && (step.is_none() || *step == d);
                    *step = if ok { d } else { None };
                    ok
                }
                _ => false,
            };
            // Only numbers and strings can step; anything else is kept as nil.
            let kept = if matches!(value, Value::Num { .. } | Value::Str { .. }) { value.clone() } else { Value::Nil };
            match run.flush.prop_last.get_mut(&slot) {
                Some((at, last, step)) => {
                    if *at != site_key {
                        *step = None;
                    }
                    *at = site_key;
                    *last = kept;
                }
                None => {
                    run.flush.prop_last.insert(slot.clone(), (site_key, kept, None));
                }
            }
            if !stepping {
                let w = run.flush.prop_writes.entry(slot).or_default();
                *w += 1;
                if *w > 8 {
                    over = true;
                }
            }
        }
    }
    note_input_enums(run, &ev.kind);
    if over {
        if is_remote_call(&ev.kind) && run.flagged.insert(Flag::RemoteSpam) {
            super::push(json!({"type":"flag","run":run.opts.run,"flag":Flag::RemoteSpam,"seq":0,"label":classify::flag_label(Flag::RemoteSpam)}));
        }
        let (last_seq, order) = (run.flush.last_seq, run.flush.agg_order);
        let agg = run.flush.repeats.entry(site_key).or_default();
        if agg.n == 0 {
            agg.started = order;
            agg.first_seq = last_seq;
        }
        agg.n += 1;
        agg.single = (agg.n == 1 && !light).then(|| ev.clone());
        if agg.n == 1 {
            agg.counted = !light;
            agg.varied = false;
            agg.first = (!light).then(|| ev.kind.clone());
        } else if !light && !agg.varied && !agg.light && agg.of.as_ref().is_some_and(|prev| receiver_or_args_differ(prev, &ev.kind)) {
            agg.varied = true;
        }
        if agg.n > 1 && agg.counted {
            agg.counted = !light && agg.of.as_ref().is_some_and(|prev| counted_step(prev, &ev.kind, &mut agg.step));
            if !agg.counted {
                agg.first = None;
            }
        }
        // One converted sample stands for the repeat (a light one has no
        // values: the site's earlier sample does, if it has one).
        if !light {
            agg.of = Some(ev.kind);
            agg.light = false;
        } else if agg.of.is_none() {
            match run.flush.samples.get(&site_key) {
                Some(k) => agg.of = Some(k.clone()),
                None => {
                    agg.of = Some(ev.kind);
                    agg.light = true;
                }
            }
        }
        agg.tid = ev.tid;
        agg.caller = ev.caller;
        agg.t_us = ev.t_us;
        run.flush.agg_order += 1;
        return (site_key, true);
    }
    // What was folded before this event happened before it: it lands here.
    // A site that keeps landing them (the one kept call of a hot loop, a
    // callback thread's end every frame) stops doing so after a few times,
    // so a steady loop does not turn into a Repeat per iteration: its
    // aggregates land at the next other event, or at the end.
    if !run.flush.repeats.is_empty() {
        let t = run.flush.land_triggers.entry(site_key).or_default();
        if *t < LAND_TRIGGERS {
            *t += 1;
            land_repeats(run);
        }
    }
    if !run.flush.lingering {
        run.flush.lingering = match &ev.kind {
            EventKind::Connect { .. } => true,
            EventKind::Call { api: Some(ApiDetail::Hook { .. }), .. } => true,
            EventKind::Call { callee: Callee::Executor { name, .. }, .. } => {
                matches!(super::canonical(name), "hookfunction" | "hookmetamethod" | "WebSocket.connect" | "setfflag" | "queue_on_teleport" | "Drawing.new")
                    || name.contains("hook")
            }
            EventKind::NewIndex { value: Value::Func { .. }, .. } | EventKind::EnvWrite { value: Value::Func { .. }, .. } | EventKind::GlobalWrite { value: Value::Func { .. }, .. } => true,
            _ => false,
        };
    }
    run.flush.events += 1;
    if run.flush.kept_bytes < usize::MAX / 2 {
        run.flush.kept_bytes += event_bytes(&ev);
    }
    run.last_event = Instant::now();
    let flags = ev.flags.clone();
    let seq = run.builder.push(ev);
    run.flush.last_seq = seq;
    let log = run.builder.snapshot();
    let all_flags: Vec<Flag> = log.events.last().map(|e| e.flags.clone()).unwrap_or(flags);
    for flag in all_flags {
        if run.flagged.insert(flag) {
            super::push(json!({"type":"flag","run":log.run,"flag":flag,"seq":seq,"label":classify::flag_label(flag)}));
        }
    }
    (site_key, false)
}

/// `n` calls of VM fold slot `slot` were only counted: they join the
/// slot's Repeat, here (in their place among the events).
fn fold_count(run: &mut Run, slot: u32, n: u64) {
    if n == 0 {
        return;
    }
    let Some(meta) = run.flush.fold_meta.get(&slot) else {
        *run.flush.fold_stash.entry(slot).or_default() += n;
        return;
    };
    let site_key = meta.site_key;
    site_count_add(&mut run.flush.site_counts, site_key, n);
    let (last_seq, order) = (run.flush.last_seq, run.flush.agg_order);
    let sample = run.flush.samples.get(&site_key);
    let agg = run.flush.repeats.entry(site_key).or_default();
    if agg.n == 0 {
        agg.started = order;
        agg.first_seq = last_seq;
    }
    agg.n += n;
    agg.single = None;
    agg.counted = false;
    agg.first = None;
    agg.vm_counted = true;
    if agg.of.is_none() {
        agg.of = Some(sample.cloned().unwrap_or_else(|| meta.of.clone()));
        agg.light = false;
    }
    agg.tid = meta.tid;
    agg.caller = meta.caller.clone();
    agg.t_us = meta.t_us;
    run.flush.agg_order += 1;
}

/// Whether two calls (or writes) of one site differ in what a replay of
/// the last one would get wrong: the object, the arguments, the value.
fn receiver_or_args_differ(a: &EventKind, b: &EventKind) -> bool {
    match (a, b) {
        (EventKind::Call { self_: sa, args: aa, .. }, EventKind::Call { self_: sb, args: ab, .. }) => sa != sb || aa != ab,
        (EventKind::NewIndex { target: ta, value: va, .. }, EventKind::NewIndex { target: tb, value: vb, .. }) => ta != tb || va != vb,
        _ => false,
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn callee_label(c: &Callee) -> String {
    match c {
        Callee::Executor { name, .. } | Callee::Builtin { name } => name.clone(),
        Callee::Method { class, method, .. } => format!("{class}:{method}"),
        Callee::GameFunc { name, .. } => name.clone().unwrap_or_else(|| "game function".into()),
        Callee::ScriptFunc { name, .. } => name.clone().unwrap_or_else(|| "script function".into()),
        Callee::Unknown { .. } => "function".into(),
    }
}

/// How many times one site's kept events may land the open aggregates.
const LAND_TRIGGERS: u32 = 16;

/// The open aggregates become `Repeat` events at this point of the log, in
/// the order their first events came. `first_seq..last_seq` are the events
/// around them: they happened after `first_seq` and before `last_seq + 1`.
/// Bodied pcalls / raising calls kept per site past its budget.
const KEPT_FOR_BODY: u32 = 4096;

/// envbig: distinct sites a per-site count table follows. With no event cap a script that keeps
/// loading new code makes new sites for as long as it runs (each entry about 50 bytes, in two
/// tables): past this a new site isn't counted, so its calls never fold (every one shows; the
/// log only gets longer) and the tables stay near 25 MB.
pub(crate) const SITE_TABLE_MAX: usize = 1 << 18;

/// Adds `n` to a site's count and returns it; a new site past `SITE_TABLE_MAX` counts as seen
/// once (not followed).
fn site_count_add(map: &mut HashMap<Site, u64>, key: Site, n: u64) -> u64 {
    if map.len() >= SITE_TABLE_MAX && !map.contains_key(&key) {
        return n.min(1);
    }
    let c = map.entry(key).or_default();
    *c += n;
    *c
}

fn land_repeats(run: &mut Run) {
    let budget = run.builder.caps().site_budget as u64;
    let mut repeats: Vec<(Site, RepeatAgg)> = run.flush.repeats.drain().filter(|(_, a)| a.n > 0 && a.of.is_some()).collect();
    repeats.sort_by_key(|(s, a)| (a.started, *s));
    for (site, agg) in repeats {
        let Some(of) = agg.of else { continue };
        if run.flush.line_totals.len() < 100_000 || run.flush.line_totals.contains_key(&(site.chunk, site.line)) {
            *run.flush.line_totals.entry((site.chunk, site.line)).or_default() += agg.n;
        }
        if !agg.light && run.flush.samples.len() < 10_000 {
            run.flush.samples.insert(site, of.clone());
        }
        if let (1, Some(ev)) = (agg.n, agg.single) {
            // One event past the budget (a property written once more per
            // frame): it is shown as itself, with its own values.
            run.flush.events += 1;
            let seq = run.builder.push(ev);
            run.flush.last_seq = seq;
            let log = run.builder.snapshot();
            let flags: Vec<Flag> = log.events.last().filter(|e| e.seq == seq).map(|e| e.flags.clone()).unwrap_or_default();
            for flag in flags {
                if run.flagged.insert(flag) {
                    super::push(json!({"type":"flag","run":log.run,"flag":flag,"seq":seq,"label":classify::flag_label(flag)}));
                }
            }
            continue;
        }
        // A remote fired past its site budget is spam by definition (§7.5:
        // more than 50 identical calls or 20 a second).
        let flags = if is_remote_call(&of) && agg.n + budget > 50 { vec![Flag::RemoteSpam] } else { vec![] };
        let first = agg.first.filter(|_| agg.counted && agg.n >= 2).map(Box::new);
        let varied = agg.varied && first.is_none();
        let kind = EventKind::Repeat { site, of: Box::new(of), n: agg.n, first_seq: agg.first_seq, last_seq: run.flush.last_seq, first, varied };
        run.flush.events += 1;
        let seq = run.builder.push(Event { seq: 0, t_us: agg.t_us, tid: agg.tid, cat: Category::Other, caller: agg.caller, kind, flags, note: agg.note, waited_us: None, errored: None });
        run.flush.last_seq = seq;
    }
}

fn site_pc(ev: &Event) -> u32 {
    // Distinguish sites on one line by the event's kind tag and, for calls,
    // by what is called: obfuscated scripts (Luraph and the like) run all of
    // their code on one line through one interpreter loop, and a shared
    // budget folded their few real calls (a print) into the noise.
    let tag = tag_pc(ev.kind.tag());
    match &ev.kind {
        EventKind::Call { callee, .. } => {
            let key = match callee {
                Callee::Executor { name, .. } | Callee::Builtin { name } => format!("f:{name}"),
                Callee::Method { class, method, .. } => format!("m:{class}:{method}"),
                Callee::GameFunc { name, script, line } => format!("g:{name:?}:{script:?}:{line}"),
                Callee::ScriptFunc { vid, line, .. } => format!("s:{vid:?}:{line}"),
                Callee::Unknown { vid } => format!("u:{vid:?}"),
            };
            tag ^ tag_pc(&key).rotate_left(11)
        }
        _ => tag,
    }
}

/// Whether `cur` is `prev` with its numbers (and the digits of its strings)
/// moved on by one fixed step, everything else equal: one more turn of a
/// counted loop. `step` is the loop's: its step and which values move, set
/// by the first pair and the same for every later one.
fn counted_step(prev: &EventKind, cur: &EventKind, step: &mut Option<(f64, Vec<usize>)>) -> bool {
    let diffs: Vec<Option<f64>> = match (prev, cur) {
        (EventKind::Call { callee: c1, self_: s1, args: a1, .. }, EventKind::Call { callee: c2, self_: s2, args: a2, .. })
            if c1 == c2 && s1 == s2 && a1.len() == a2.len() =>
        {
            a1.iter().zip(a2).map(|(x, y)| step_value(x, y)).collect()
        }
        (EventKind::NewIndex { target: t1, key: k1, value: v1, .. }, EventKind::NewIndex { target: t2, key: k2, value: v2, .. }) if t1 == t2 && k1 == k2 => {
            vec![step_value(v1, v2)]
        }
        _ => return false,
    };
    let mut d = None;
    let mut moving = Vec::new();
    for (i, x) in diffs.into_iter().enumerate() {
        match x {
            None => return false,
            Some(0.0) => {}
            Some(x) if d.is_none() || d == Some(x) => {
                d = Some(x);
                moving.push(i);
            }
            Some(_) => return false,
        }
    }
    let now = (d.unwrap_or(0.0), moving);
    match step {
        Some(s) => *s == now,
        None => {
            *step = Some(now);
            true
        }
    }
}

/// How far `b` is from `a`: 0 when equal, the difference of two whole
/// numbers, or of the digits of two strings that differ only there.
fn step_value(a: &Value, b: &Value) -> Option<f64> {
    match (a, b) {
        (Value::Num { v: x }, Value::Num { v: y }) if x.fract() == 0.0 && y.fract() == 0.0 && x.abs() < 1e14 && y.abs() < 1e14 => Some(y - x),
        (Value::Str { s: x, cut: false, taint: None, redacted: None, bin: false, .. }, Value::Str { s: y, cut: false, taint: None, redacted: None, bin: false, .. }) if x != y => {
            match (crate::envlog::lua_out::digit_run(x), crate::envlog::lua_out::digit_run(y)) {
                (Some((xa, xv, xb)), Some((ya, yv, yb))) if xa == ya && xb == yb => Some((yv - xv) as f64),
                _ => None,
            }
        }
        _ => (a == b).then_some(0.0),
    }
}

fn is_remote_call(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Call { callee: Callee::Method { class, method, .. }, .. }
        if matches!(class.as_str(), "RemoteEvent" | "UnreliableRemoteEvent" | "RemoteFunction") && matches!(method.as_str(), "FireServer" | "InvokeServer"))
}

/// Run end: what is still pending closes `still running`, repeats land. A
/// run cut short (time limit, stop) says which loop was still going.
pub(crate) fn finish(lua: &Lua, run: &mut Run, reason: &str) {
    // Counts of slots that never landed a folded event (their every call
    // was still running): counted, with no site to show them at.
    let _ = lua;
    for (_, n) in std::mem::take(&mut run.flush.fold_stash) {
        run.builder.bump_n("calls past a line's budget (not shown)", n);
    }
    run.builder.bumps_done();
    let cut_short = !matches!(reason, "finished" | "idle" | "error");
    let pending: Vec<(u32, PendingEv)> = run.flush.pending.drain().collect();
    let mut events: Vec<(u64, Event)> = Vec::new();
    for (_, p) in pending {
        if let PendKind::Call { callee, self_, args, .. } = p.kind {
            let what = if cut_short { format!("still running when the log ended ({reason})") } else { "still waiting when the log ended".to_owned() };
            let note = Some(if p.notes.is_empty() { what } else { format!("{}; {what}", p.notes.join("; ")) });
            events.push((p.order, Event { seq: 0, t_us: p.t_us, tid: p.tid, cat: Category::Other, caller: p.caller, kind: EventKind::Call { callee, self_, args, ret: None, api: p.api }, flags: p.flags, note, waited_us: None, errored: None }));
        }
    }
    events.sort_by_key(|(o, _)| *o);
    // The loops still going: their Repeats say so, with the count so far.
    let mut running: Vec<(u64, String)> = Vec::new();
    if cut_short {
        let alive = run.flush.alive.clone();
        for (site, agg) in run.flush.repeats.iter_mut() {
            if agg.n == 0 || agg.of.is_none() || !alive.contains(&agg.tid) {
                continue;
            }
            agg.note = Some(format!("still running when the log ended ({reason}), count so far"));
            let what = match agg.of.as_ref() {
                Some(EventKind::Call { callee, .. }) => callee_label(callee),
                Some(k) => k.tag().to_owned(),
                None => String::new(),
            };
            running.push((agg.n, format!("L{} {what} x{}", site.line, thousands(agg.n))));
        }
        // The calls that never returned (outermost first).
        for (_, e) in &events {
            if let EventKind::Call { callee, .. } = &e.kind {
                if running.len() < 64 {
                    running.push((0, format!("L{} {} (never returned)", e.caller.line, callee_label(callee))));
                }
            }
        }
    }
    running.sort_by(|a, b| b.0.cmp(&a.0));
    if !running.is_empty() {
        let list: Vec<String> = running.into_iter().take(6).map(|(_, s)| s).collect();
        run.builder.running_at_end(Some(format!("{} ({reason})", list.join(", "))));
    }
    for (_, e) in events {
        submit_inner(run, e, false, true);
    }
    land_repeats(run);
    let mut lines: Vec<(Site, u64)> = run.flush.line_totals.iter().map(|((chunk, line), n)| (Site { chunk: *chunk, line: *line, pc: 0 }, *n)).collect();
    lines.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    lines.truncate(10);
    run.builder.busiest(lines);
    for tid in run.flush.alive.drain().collect::<Vec<_>>() {
        run.builder.thread_end(tid, ThreadResult::StillRunning);
    }
}

/// Remembers the input enum items an event holds (`input.KeyCode == Enum.KeyCode.F`
/// reads `Enum.KeyCode.F`): the keys the simulated input presses.
fn note_input_enums(run: &mut Run, kind: &EventKind) {
    fn add(run: &mut Run, path: &str) {
        let wanted = path.strip_prefix("Enum.KeyCode.").or_else(|| path.strip_prefix("Enum.UserInputType.")).is_some_and(|n| !n.is_empty() && !n.contains('.'));
        if wanted && run.flush.input_enums.len() < 32 && !run.flush.input_enums.contains(path) {
            run.flush.input_enums.insert(path.to_string());
        }
    }
    fn walk(run: &mut Run, v: &Value, depth: usize) {
        match v {
            Value::Enum { path } => add(run, path),
            Value::Table { array, hash, .. } if depth < 3 => {
                for x in array.iter().take(64) {
                    walk(run, x, depth + 1);
                }
                for (k, x) in hash.iter().take(64) {
                    walk(run, k, depth + 1);
                    walk(run, x, depth + 1);
                }
            }
            _ => {}
        }
    }
    match kind {
        EventKind::ImportRead { path, value } => {
            if path.len() == 3 && path[0] == "Enum" {
                add(run, &path.join("."));
            }
            walk(run, value, 0);
        }
        EventKind::Index { value, .. } | EventKind::GlobalRead { value, .. } => walk(run, value, 0),
        EventKind::NewIndex { value, .. } => walk(run, value, 0),
        EventKind::Call { self_, args, ret, .. } => {
            for a in self_.iter().chain(args.iter()).chain(ret.iter().flatten()) {
                walk(run, a, 0);
            }
        }
        EventKind::Repeat { of, .. } => note_input_enums(run, of),
        _ => {}
    }
}

#[cfg(test)]
mod site_table_tests {
    use super::*;

    #[test]
    fn a_site_table_stops_following_new_sites_at_its_cap() {
        let mut map = HashMap::new();
        for i in 0..SITE_TABLE_MAX as i32 {
            assert_eq!(site_count_add(&mut map, Site { chunk: 1, line: i, pc: 0 }, 1), 1);
        }
        let old = Site { chunk: 1, line: 7, pc: 0 };
        assert_eq!(site_count_add(&mut map, old, 2), 3, "a followed site still counts");
        let new = Site { chunk: 2, line: 1, pc: 0 };
        for _ in 0..10 {
            assert_eq!(site_count_add(&mut map, new, 1), 1, "a new site past the cap never goes over a budget");
        }
        assert_eq!(map.len(), SITE_TABLE_MAX);
    }
}
