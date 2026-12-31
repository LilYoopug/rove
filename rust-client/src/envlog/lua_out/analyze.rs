//! Structure before text: which thread bodies go inside which statement
//! (task.spawn / coroutine / Connect / callback blocks), which events are
//! folded into a neighbour (the Call that a Spawn, Connect or Load event
//! describes), the order of the top level, and the names that are reserved.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use crate::envlog::model::{Callee, EnvLog, Event, EventKind, SpawnHow, Value, Vid};

/// Functions whose Call is the same act as the Spawn event next to it.
pub const SPAWN_FUNCS: &[&str] = &[
    "task.spawn", "task.defer", "task.delay", "spawn", "delay", "coroutine.create", "coroutine.wrap", "run_on_actor",
];
pub const CONNECT_METHODS: &[&str] = &["Connect", "Once", "ConnectParallel", "connect", "once"];
pub const LOAD_FUNCS: &[&str] = &["loadstring", "load", "loadfile", "dofile", "require", "GetObjects"];

/// One function body: the events of one or more threads (several threads =
/// several runs of the same callback).
#[derive(Debug, Clone)]
pub struct Group {
    pub tids: Vec<u32>,
    pub how: SpawnHow,
    pub func: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopItem {
    Event(usize),
    Group(usize),
}

#[derive(Debug, Default)]
pub struct Analysis {
    /// Head event indices per tid, in seq order.
    pub thread_events: HashMap<u32, Vec<usize>>,
    pub groups: Vec<Group>,
    /// Event index -> the body groups it opens (a Spawn's child; the
    /// callback runs of each function it hands over).
    pub owner: HashMap<usize, Vec<usize>>,
    /// Func vid -> the group whose body is that function's runs.
    pub func_group: HashMap<Vid, usize>,
    /// Events not rendered on their own.
    pub absorbed: HashSet<usize>,
    /// Spawn / Connect event -> the Call it absorbed; Call -> the Load it absorbed.
    pub partner: HashMap<usize, usize>,
    pub top: Vec<TopItem>,
    /// Funcs that appear in two or more places (bound to a local).
    pub func_multi: HashSet<Vid>,
    pub reserved: Vec<String>,
    pub root_tid: u32,
    /// Per-thread call signature, for "ran N more times with the same calls".
    pub sig: HashMap<u32, u64>,
    pub how: HashMap<u32, SpawnHow>,
    /// A value first seen as an element of a call's result table
    /// (getconnections(...)[i]): vid -> (table vid, 1-based index).
    pub elem_of: HashMap<Vid, (Vid, usize)>,
    /// A function first seen as a named field of a call's result table
    /// (getrawmetatable(game).__namecall): vid -> (table vid, field).
    pub field_of: HashMap<Vid, (Vid, String)>,
    /// A C function first read off an instance (`lp.Kick`, `game.GetService`):
    /// vid -> (seq of the read, the instance, the member). Handed on as a
    /// value (hookfunction(lp.Kick, ...)) it is written as that member.
    pub c_member_of: HashMap<Vid, (u64, Value, String)>,
    /// Instance path keys (`instance::prefix_hashes`) that two or more
    /// distinct instances had (two unnamed BindableEvents, a clone next to
    /// its original, three TextButtons in one ScreenGui): such a path names
    /// no single object, so it is never used as an identity key.
    pub ambiguous_paths: HashSet<u128>,
    /// Func vid -> how many threads ran it (handler runs, logged calls or not).
    pub func_runs: HashMap<Vid, u32>,
    /// Threads the sandbox's simulated input started: tid -> what was fired.
    pub simulated: HashMap<u32, String>,
    /// Hook replacement vid -> whether it ran: Some(true) when the log shows it
    /// (HookRun counts, a later call of the hooked function, a namecall through
    /// the hook), Some(false) when the hooked function was never called after,
    /// None when the log cannot tell (an __index hook).
    pub hook_ran: HashMap<Vid, Option<bool>>,
    /// Synthetic run (tid) -> the values its function was called with
    /// (self, key for an __index; the arguments after the function for a
    /// pcall): in its body they are written as its parameters.
    pub run_args: HashMap<u32, Vec<Value>>,
    /// Synthetic run -> what it returned, when the log has it (the value an
    /// __index read gave).
    pub run_ret: HashMap<u32, Value>,
    /// Synthetic run -> a note for its end (why its return is not shown).
    pub run_note: HashMap<u32, String>,
    /// Call event -> (the metamethod read whose value it was handed, the
    /// argument): `print(proxy.Key)` instead of a read then print("v").
    pub read_arg: HashMap<usize, (usize, usize)>,
    /// pcall event -> the message an `error(msg, 0)` right after it raised
    /// again: the caught error with a chunk:line prefix (an obfuscator's
    /// wrapper passing it on). That error() is absorbed: one error, once.
    pub rethrown: HashMap<usize, String>,
    /// Table vid -> the metamethods of its metatable that are script
    /// functions (setmetatable(t, {__index = function ... end})): a read or
    /// write on it that the log has runs that body, so it is a statement
    /// (`local _ = proxy.Key`), never a read comment.
    pub mm_tables: HashMap<Vid, Vec<String>>,
    /// Func vid made by a wrapping call (newcclosure(f), clonefunction(f),
    /// setfenv(f, env)) -> the function it runs: a call of the wrapper
    /// gives f's run its arguments.
    pub wraps: HashMap<Vid, Vid>,
    /// The script's own env tables (EnvTable::Fenv), by vid.
    pub fenv_vids: HashSet<Vid>,
    /// Events left out as an obfuscator's own bookkeeping (`plumbing`), and
    /// what they were, for the summary: (what, how many).
    pub plumbing: HashSet<usize>,
    /// Functions loadstring / load returned (a loaded chunk's own function).
    pub chunk_roots: HashSet<Vid>,
    pub plumbing_counts: Vec<(&'static str, u64)>,
    /// Func vid -> the seq of the last event that holds it.
    pub func_last_use: HashMap<Vid, u64>,
}

pub fn callee_name(c: &Callee) -> Option<&str> {
    match c {
        Callee::Executor { name, alias } => Some(alias.as_deref().unwrap_or(name)),
        Callee::Builtin { name } => Some(name),
        Callee::Method { method, .. } => Some(method),
        Callee::GameFunc { name, .. } => name.as_deref(),
        Callee::ScriptFunc { name, .. } => name.as_deref(),
        Callee::Unknown { .. } => None,
    }
}

fn canonical_name(c: &Callee) -> Option<&str> {
    match c {
        Callee::Executor { name, .. } => Some(name),
        other => callee_name(other),
    }
}

fn func_vid(v: &Value) -> Option<Vid> {
    match v {
        Value::Func { vid, .. } | Value::Ref { vid } => Some(*vid),
        _ => None,
    }
}

/// Every value an event holds, for pre-scans.
pub fn event_values<'a>(k: &'a EventKind, out: &mut Vec<&'a Value>) {
    match k {
        EventKind::GlobalRead { value, .. } | EventKind::ImportRead { value, .. } | EventKind::GlobalWrite { value, .. } => {
            out.push(value)
        }
        EventKind::EnvRead { key, value, .. } | EventKind::EnvWrite { key, value, .. } => {
            out.push(key);
            out.push(value);
        }
        EventKind::Iterate { .. } => {}
        EventKind::Index { target, value, .. } => {
            out.push(target);
            out.push(value);
        }
        EventKind::NewIndex { target, value, old, .. } => {
            out.push(target);
            out.push(value);
            if let Some(o) = old {
                out.push(o);
            }
        }
        EventKind::Call { self_, args, ret, .. } => {
            if let Some(s) = self_ {
                out.push(s);
            }
            out.extend(args.iter());
            if let Some(r) = ret {
                out.extend(r.iter());
            }
        }
        EventKind::Spawn { func, args, .. } => {
            out.push(func);
            out.extend(args.iter());
        }
        EventKind::Connect { signal, func, conn, .. } => {
            out.push(signal);
            out.push(func);
            out.push(conn);
        }
        EventKind::Resume { args, .. } => out.extend(args.iter()),
        EventKind::Yield { values } => out.extend(values.iter()),
        EventKind::Repeat { of, .. } => event_values(of, out),
        EventKind::Load { .. } | EventKind::Error { .. } | EventKind::ThreadEnd { .. } | EventKind::HookRun { .. } => {}
    }
}

fn walk_value<'a>(v: &'a Value, f: &mut impl FnMut(&'a Value)) {
    f(v);
    match v {
        Value::Table { array, hash, mt, .. } => {
            for x in array {
                walk_value(x, f);
            }
            for (k, x) in hash {
                walk_value(k, f);
                walk_value(x, f);
            }
            if let Some(m) = mt {
                walk_value(m, f);
            }
        }
        Value::Signal { owner, .. } => walk_value(owner, f),
        Value::Dt { parts, .. } => {
            for x in parts {
                walk_value(x, f);
            }
        }
        _ => {}
    }
}

/// The function values an event offers as handlers (bodies may go there).
fn handler_slots(k: &EventKind, f: &mut impl FnMut(Vid)) {
    match k {
        EventKind::Connect { func: v, .. } | EventKind::NewIndex { value: v, .. } | EventKind::GlobalWrite { value: v, .. } | EventKind::EnvWrite { value: v, .. } => {
            if let Some(x) = func_vid(v) {
                f(x)
            }
        }
        EventKind::Call { args, .. } => {
            for x in args.iter().filter_map(func_vid) {
                f(x)
            }
            // setmetatable({}, {__index = function ... end}): functions in a
            // table handed over (a metatable's metamethods).
            for a in args {
                nested_funcs(a, 0, &mut |v| f(v));
            }
        }
        // A Spawn owns its child explicitly; a repeated one offers its function.
        EventKind::Spawn { .. } => {}
        EventKind::Repeat { of, .. } => match &**of {
            EventKind::Spawn { func, .. } => {
                if let Some(x) = func_vid(func) {
                    f(x)
                }
            }
            other => handler_slots(other, f),
        },
        _ => {}
    }
}

/// Script functions inside a table value (its fields and its metatable's),
/// two levels deep.
fn nested_funcs(v: &Value, depth: usize, f: &mut impl FnMut(Vid)) {
    let Value::Table { array, hash, mt, .. } = v else { return };
    if depth >= 2 {
        return;
    }
    for x in array.iter().chain(hash.iter().map(|(_, x)| x)) {
        match x {
            Value::Func { vid, kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. } => f(*vid),
            t @ Value::Table { .. } => nested_funcs(t, depth + 1, f),
            _ => {}
        }
    }
    if let Some(m) = mt {
        nested_funcs(m, depth + 1, f);
    }
}

fn nested_func_values<'a>(v: &'a Value, depth: usize, out: &mut Vec<&'a Value>) {
    let Value::Table { array, hash, mt, .. } = v else { return };
    if depth >= 2 {
        return;
    }
    for x in array.iter().chain(hash.iter().map(|(_, x)| x)) {
        match x {
            Value::Func { kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. } => out.push(x),
            t @ Value::Table { .. } => nested_func_values(t, depth + 1, out),
            _ => {}
        }
    }
    if let Some(m) = mt {
        nested_func_values(m, depth + 1, out);
    }
}

/// `chunk:12: ` (what error() puts before a message).
fn is_line_prefix(p: &str) -> bool {
    let Some(body) = p.strip_suffix(": ") else { return false };
    let Some((chunk, line)) = body.rsplit_once(':') else { return false };
    !chunk.is_empty() && chunk.len() <= 200 && !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit())
}

fn line_of(e: &Event) -> i32 {
    e.caller.line
}

/// Thread ids from here up are the analysis' own (a function's body run on
/// its caller's thread), never a real thread.
pub const SYNTH_TID: u32 = 0x4000_0000;

pub fn analyze(log: &EnvLog, executor_names: &[String]) -> Analysis {
    let mut a = Analysis { root_tid: 1, ..Default::default() };
    let events = &log.events;

    for t in &log.threads {
        a.how.insert(t.tid, t.how);
        if t.how == SpawnHow::Root {
            a.root_tid = t.tid;
        }
        if let Some(v) = func_vid(&t.func) {
            *a.func_runs.entry(v).or_default() += 1;
        }
        if let Some(label) = &t.simulated {
            a.simulated.insert(t.tid, label.clone());
        }
    }
    hook_runs_seen(log, &mut a.hook_ran);
    for (i, e) in events.iter().enumerate() {
        a.thread_events.entry(e.tid).or_default().push(i);
        if let EventKind::Index { target: t @ Value::Instance { .. }, key, value: Value::Func { vid, kind: crate::envlog::model::FuncKind::C, .. } } = &e.kind {
            if super::literal::is_ident(key) {
                a.c_member_of.entry(*vid).or_insert((e.seq, t.clone(), key.clone()));
            }
        }
        if let EventKind::Call { ret: Some(r), .. } = &e.kind {
            if let Some(Value::Table { vid: tv, array, hash, .. }) = r.first() {
                for (k, el) in array.iter().enumerate().take(64) {
                    if let Value::Conn { vid } | Value::Userdata { vid, .. } | Value::Table { vid, .. } = el {
                        a.elem_of.entry(*vid).or_insert((*tv, k + 1));
                    }
                }
                for (k, el) in hash.iter().take(64) {
                    if let (Value::Str { s, cut: false, bin: false, taint: None, .. }, Value::Func { vid, .. }) = (k, el) {
                        if super::literal::is_ident(s) {
                            a.field_of.entry(*vid).or_insert((*tv, s.clone()));
                        }
                    }
                }
            }
        }
    }
    // An obfuscator's runtime bookkeeping is left out of every body (it is
    // counted in the summary instead).
    plumbing(log, &mut a);
    self_checks(log, &mut a);
    if !a.plumbing.is_empty() {
        let p = &a.plumbing;
        for list in a.thread_events.values_mut() {
            list.retain(|i| !p.contains(i));
        }
    }
    // A loaded chunk's call (`loadstring(body)()`) whose result came back
    // only after the chunk yielded (an HttpGet inside it) was logged then,
    // after what ran inside it: it goes back before the chunk's first event.
    // The same for pcall(f) / xpcall(f) of a function that yielded.
    for list in a.thread_events.values_mut() {
        let mut pos = 0;
        while pos < list.len() {
            let c = &events[list[pos]];
            match &c.kind {
                EventKind::Call { callee: Callee::ScriptFunc { vid, .. }, .. } => {
                    let vid = *vid;
                    let inside = |x: &Event| {
                        x.caller.closure == Some(vid) || x.caller.within == Some(vid) || (x.caller.chunk != c.caller.chunk && x.caller.chunk != 0)
                    };
                    let mut start = pos;
                    while start > 0 && inside(&events[list[start - 1]]) && events[list[start - 1]].tid == c.tid {
                        start -= 1;
                    }
                    let first = &events[list[start]];
                    if start < pos && (first.caller.closure == Some(vid) || first.caller.within == Some(vid)) {
                        let x = list.remove(pos);
                        list.insert(start, x);
                    }
                }
                // A pcall that took long (it yielded, or the machine was
                // busy) is logged when it returned, after its function's
                // events: back before them. Its function's events are the
                // stretch right before it run by other closures than the
                // pcall's own, all inside the function (or in functions it
                // pcall'd in turn).
                EventKind::Call { callee, args, .. } if c.waited_us.is_some() && c.caller.closure.is_some() && canonical_name(callee).is_some_and(|n| matches!(n, "pcall" | "xpcall" | "ypcall")) => {
                    if let Some(vid) = args.first().and_then(func_vid) {
                        let mut start = pos;
                        while start > 0 && events[list[start - 1]].tid == c.tid && events[list[start - 1]].caller.closure != c.caller.closure {
                            start -= 1;
                        }
                        // The function's first event, then nothing that is not inside it.
                        let mut inside: HashSet<Vid> = HashSet::from([vid]);
                        let is_in = |x: &Event, inside: &HashSet<Vid>| x.caller.closure.is_some_and(|v| inside.contains(&v)) || x.caller.within.is_some_and(|v| inside.contains(&v));
                        let first = (start..pos).find(|&k| is_in(&events[list[k]], &inside));
                        if let Some(first) = first {
                            let mut ok = true;
                            for k in first..pos {
                                let x = &events[list[k]];
                                if !is_in(x, &inside) {
                                    ok = false;
                                    break;
                                }
                                if let EventKind::Call { callee, args, .. } = &x.kind {
                                    if canonical_name(callee).is_some_and(|n| matches!(n, "pcall" | "xpcall" | "ypcall")) {
                                        inside.extend(args.iter().filter_map(func_vid));
                                    }
                                }
                            }
                            if ok && first < pos {
                                let x = list.remove(pos);
                                list.insert(first, x);
                            }
                        }
                    }
                }
                _ => {}
            }
            pos += 1;
        }
    }
    // A Repeat (landed at the end of the run) reads where its site last ran.
    // Without that seq (the site ran out of budget before its Repeat began
    // counting), where the last shown event of the same site and kind ran.
    let same_site = |r: &Event, e: &Event| -> bool {
        let EventKind::Repeat { of, .. } = &r.kind else { return false };
        e.caller.chunk == r.caller.chunk
            && e.caller.line == r.caller.line
            && e.kind.tag() == of.tag()
            && match (&e.kind, &**of) {
                (EventKind::Call { callee: a, .. }, EventKind::Call { callee: b, .. }) => callee_name(a) == callee_name(b),
                (EventKind::NewIndex { key: a, .. }, EventKind::NewIndex { key: b, .. }) => a == b,
                _ => true,
            }
    };
    for list in a.thread_events.values_mut() {
        let repeats: Vec<usize> = list.iter().copied().filter(|&i| matches!(events[i].kind, EventKind::Repeat { .. })).collect();
        for r in repeats {
            let EventKind::Repeat { last_seq, .. } = events[r].kind else { continue };
            let last_seq = if last_seq > 0 {
                last_seq
            } else {
                match list.iter().rev().find(|&&i| i != r && same_site(&events[r], &events[i])) {
                    Some(&i) => events[i].seq,
                    None => continue,
                }
            };
            list.retain(|&i| i != r);
            // After the last event at or before that seq, and after the
            // Repeats already placed there (they keep their order).
            let is_repeat = |i: usize| matches!(events[i].kind, EventKind::Repeat { .. });
            let mut at = list.iter().rposition(|&i| !is_repeat(i) && events[i].seq <= last_seq).map_or(0, |p| p + 1);
            while at < list.len() && is_repeat(list[at]) && events[list[at]].seq < events[r].seq {
                at += 1;
            }
            list.insert(at, r);
        }
    }

    // Absorb the Call next to each Spawn / Connect, and each Load next to its Call.
    let tids: Vec<u32> = {
        let mut v: Vec<u32> = a.thread_events.keys().copied().collect();
        v.sort_unstable();
        v
    };
    for tid in &tids {
        let list = a.thread_events[tid].clone();
        for (pos, &i) in list.iter().enumerate() {
            let e = &events[i];
            let neighbours = [pos.checked_sub(1), Some(pos + 1)];
            match &e.kind {
                EventKind::Spawn { .. } => {
                    for n in neighbours.into_iter().flatten() {
                        let Some(&j) = list.get(n) else { continue };
                        if a.absorbed.contains(&j) || a.partner.contains_key(&j) {
                            continue;
                        }
                        let ej = &events[j];
                        if let EventKind::Call { callee, .. } = &ej.kind {
                            if line_of(ej) == line_of(e) && canonical_name(callee).is_some_and(|n| SPAWN_FUNCS.contains(&n)) {
                                a.absorbed.insert(j);
                                a.partner.insert(i, j);
                                break;
                            }
                        }
                    }
                }
                EventKind::Connect { how, .. } => {
                    for n in neighbours.into_iter().flatten() {
                        let Some(&j) = list.get(n) else { continue };
                        if a.absorbed.contains(&j) || a.partner.contains_key(&j) {
                            continue;
                        }
                        let ej = &events[j];
                        let hit = match (&ej.kind, how) {
                            (EventKind::Call { callee: Callee::Method { method, .. }, .. }, _) => {
                                CONNECT_METHODS.contains(&method.as_str())
                            }
                            (EventKind::NewIndex { key, .. }, crate::envlog::model::ConnectHow::Callback { member }) => key == member,
                            _ => false,
                        };
                        if hit && line_of(ej) == line_of(e) {
                            a.absorbed.insert(j);
                            a.partner.insert(i, j);
                            break;
                        }
                    }
                }
                // coroutine.resume(co, …): the call shows (with what it
                // returned); its Resume event is absorbed.
                EventKind::Resume { .. } => {
                    for n in neighbours.into_iter().flatten() {
                        let Some(&j) = list.get(n) else { continue };
                        if a.absorbed.contains(&j) || a.partner.contains_key(&j) {
                            continue;
                        }
                        let ej = &events[j];
                        if let EventKind::Call { callee, .. } = &ej.kind {
                            if line_of(ej) == line_of(e) && canonical_name(callee) == Some("coroutine.resume") {
                                a.absorbed.insert(i);
                                break;
                            }
                        }
                    }
                }
                EventKind::Load { .. } => {
                    for n in neighbours.into_iter().flatten() {
                        let Some(&j) = list.get(n) else { continue };
                        if a.absorbed.contains(&j) || a.partner.contains_key(&j) {
                            continue;
                        }
                        let ej = &events[j];
                        if let EventKind::Call { callee, .. } = &ej.kind {
                            if line_of(ej) == line_of(e) && canonical_name(callee).is_some_and(|n| LOAD_FUNCS.contains(&n)) {
                                a.absorbed.insert(i);
                                a.partner.insert(j, i);
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // A script function handed to a call (pcall, xpcall, hookfunction,
    // newcclosure, ...) that ran on the same thread: its events are its body,
    // shown inside the function literal, not after the call. They move to a
    // synthetic thread grouped by the function. For a pcall / xpcall that
    // is also what ran in the functions it called (`within`): an error
    // there stays inside the pcall, so replaying the log goes on past it.
    let mut synthetic: HashMap<u32, Vid> = HashMap::new();
    let mut synth_func: HashMap<Vid, Value> = HashMap::new();
    let mut next_synth = SYNTH_TID;
    // A hook replacement (hookfunction / hookmetamethod) runs wherever the
    // hooked function is called, on any thread: its body is its own from the
    // hook call on. Each stretch of it on a thread is one run.
    let mut hook_at: HashMap<Vid, u64> = HashMap::new();
    for e in events.iter() {
        if let EventKind::Call { callee, args, .. } = &e.kind {
            if canonical_name(callee).is_some_and(|n| matches!(n, "hookfunction" | "hookmetamethod" | "replaceclosure")) {
                // Not the target (argument 1): the replacement.
                for v in args.iter().skip(1) {
                    if let Value::Func { vid, kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. } = v {
                        hook_at.entry(*vid).or_insert(e.seq);
                        synth_func.entry(*vid).or_insert_with(|| v.clone());
                    }
                }
            }
        }
    }
    // setmetatable(t, mt): t's metamethods that are script functions.
    let mut mm_by_table: HashMap<Vid, Vec<(String, Vid)>> = HashMap::new();
    for e in events.iter() {
        if let EventKind::Call { callee, args, .. } = &e.kind {
            if canonical_name(callee) != Some("setmetatable") {
                continue;
            }
            let (Some(Value::Table { vid: tv, .. } | Value::Ref { vid: tv }), Some(Value::Table { hash, .. })) = (args.first(), args.get(1)) else { continue };
            let l = mm_by_table.entry(*tv).or_default();
            for (k, v) in hash.iter().take(32) {
                if let (Value::Str { s, .. }, Value::Func { vid, .. }) = (k, v) {
                    l.push((s.clone(), *vid));
                }
            }
        }
    }
    for e in events.iter() {
        if let EventKind::EnvRead { table: crate::envlog::model::EnvTable::Fenv { vid }, .. } | EventKind::EnvWrite { table: crate::envlog::model::EnvTable::Fenv { vid }, .. } = &e.kind {
            a.fenv_vids.insert(*vid);
        }
    }
    for (t, l) in &mm_by_table {
        a.mm_tables.insert(*t, l.iter().map(|(n, _)| n.clone()).collect());
    }
    // newcclosure(f) / clonefunction(f) / setfenv(f, env) -> f.
    for e in events.iter() {
        if let EventKind::Call { callee, args, ret: Some(ret), .. } = &e.kind {
            if canonical_name(callee).is_some_and(|n| matches!(n, "newcclosure" | "clonefunction" | "setfenv" | "newlclosure" | "protect_function")) {
                if let (Some(inner), Some(outer)) = (args.first().and_then(func_vid), ret.first().and_then(func_vid)) {
                    if inner != outer {
                        a.wraps.insert(outer, inner);
                    }
                }
            }
        }
    }
    // A VM's per-closure wrapper (`vm_wrappers`): its pcall of the closure
    // that runs the script's code, and its raising the caught error again,
    // are left out; what ran inside goes where the wrapper's own call was.
    let wrappers = vm_wrappers(log, &a);
    let mut n_wrapped = 0u64;
    // A loaded chunk's own function (what loadstring returned) is shown by
    // name and its code at the top level after the call that ran it
    // (`pcall(chunk)` as `chunk()`), never as a function literal's body.
    a.chunk_roots = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Call { callee, ret: Some(r), .. } if canonical_name(callee).is_some_and(|n| matches!(n, "loadstring" | "load" | "loadfile")) => r.first().and_then(func_vid),
            _ => None,
        })
        .collect();
    for tid in &tids {
        let list = a.thread_events[tid].clone();
        // Func -> when it was last handed to a call (the order of handovers).
        let mut offered: HashMap<Vid, usize> = HashMap::new();
        // Wrapper target -> the wrapper closure that ran it; wrapper -> the
        // pcall'd function it was running inside (its own call's extent).
        let mut parent: HashMap<Vid, Vid> = HashMap::new();
        let mut dropped = false;
        let up = |parent: &HashMap<Vid, Vid>, start: Option<Vid>, f: &dyn Fn(Vid) -> bool| -> Option<Vid> {
            let mut v = start?;
            for _ in 0..32 {
                if f(v) {
                    return Some(v);
                }
                v = *parent.get(&v)?;
            }
            None
        };
        // Runs of functions a call ran on this thread (pcall(mid)): one per
        // stretch, so three pcall(mid) are three runs of mid, not one body
        // with three errors in a row.
        let mut moved: Vec<(Vid, Vec<usize>)> = Vec::new();
        let mut open_moved: HashMap<Vid, usize> = HashMap::new();
        // The kept event just before each moved run opened (what ran it).
        let mut run_from: Vec<Option<usize>> = Vec::new();
        // Hook runs: (vid, events), one entry per contiguous stretch.
        let mut hook_runs: Vec<(Vid, Vec<usize>)> = Vec::new();
        let mut open_run: Option<usize> = None;
        let mut keep: Vec<usize> = Vec::with_capacity(list.len());
        let mut prev: Option<usize> = None;
        for &i in &list {
            let e = &events[i];
            if !wrappers.is_empty() && wrappers.contains(&(e.caller.chunk, e.caller.linedefined)) {
                if let (Some(w), Some(t)) = (e.caller.closure, wrapper_target(&e.kind)) {
                    n_wrapped += match &e.kind {
                        EventKind::Repeat { n, .. } => *n,
                        _ => 1,
                    };
                    if t != w {
                        parent.insert(t, w);
                    }
                    match e.caller.within.filter(|x| *x != t && *x != w) {
                        Some(x) => {
                            parent.insert(w, x);
                        }
                        None => {
                            parent.remove(&w);
                        }
                    }
                }
                dropped = true;
                continue;
            }
            let prev_here = prev.replace(i);
            // In a hook's run: its own closure, or (an obfuscator's VM runs
            // the hook's code in closures of its own) inside a call of the
            // hooked function the worker saw running.
            let is_hook = |c: Vid| hook_at.get(&c).is_some_and(|&at| at < e.seq);
            let in_hook = up(&parent, e.caller.closure, &is_hook).or_else(|| up(&parent, e.caller.hook, &is_hook));
            if let Some(c) = in_hook {
                match open_run {
                    Some(r) if hook_runs[r].0 == c => hook_runs[r].1.push(i),
                    _ => {
                        open_run = Some(hook_runs.len());
                        hook_runs.push((c, vec![i]));
                    }
                }
                continue;
            }
            open_run = None;
            // Its own function's run, or the run of the pcall'd function it
            // is inside: the one handed over last (a library method called
            // inside the script's pcall(function() lib:Tab(nil) end) is in
            // that pcall, not in the method's earlier handover).
            let is_offered = |c: Vid| offered.contains_key(&c);
            let home = match (up(&parent, e.caller.closure, &is_offered), up(&parent, e.caller.within, &is_offered)) {
                (Some(c), Some(w)) if offered[&w] > offered[&c] => Some(w),
                (Some(c), _) => Some(c),
                (None, w) => w,
            };
            if let Some(c) = home {
                match open_moved.get(&c) {
                    Some(&r) => moved[r].1.push(i),
                    None => {
                        open_moved.insert(c, moved.len());
                        run_from.push(prev_here);
                        moved.push((c, vec![i]));
                    }
                }
            } else {
                // Back on the thread's own code: the runs so far are over.
                open_moved.clear();
                keep.push(i);
            }
            let offer_args = match &e.kind {
                EventKind::Call { args, .. } => Some(args),
                // pcall(f) past its site's budget: the one shown stands for them.
                EventKind::Repeat { of, .. } => match &**of {
                    EventKind::Call { args, .. } => Some(args),
                    _ => None,
                },
                _ => None,
            };
            if let Some(args) = offer_args {
                let mut fs: Vec<&Value> = Vec::new();
                for v in args {
                    match v {
                        Value::Func { kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. } => fs.push(v),
                        t @ Value::Table { .. } => nested_func_values(t, 0, &mut fs),
                        _ => {}
                    }
                }
                for v in fs {
                    if let Value::Func { vid, .. } = v {
                        if a.chunk_roots.contains(vid) {
                            continue;
                        }
                        offered.insert(*vid, i);
                        synth_func.entry(*vid).or_insert_with(|| v.clone());
                    }
                }
            }
        }
        if moved.is_empty() && hook_runs.is_empty() && !dropped {
            continue;
        }
        a.thread_events.insert(*tid, keep);
        let mut by_vid: Vec<(Vid, Vec<usize>, Option<usize>)> = moved.into_iter().zip(run_from).map(|((v, l), f)| (v, l, f)).collect();
        by_vid.extend(hook_runs.into_iter().map(|(v, l)| (v, l, None)));
        by_vid.sort_by_key(|(_, l, _)| l[0]);
        for (vid, l, from) in by_vid {
            // What the run was called with, from the event that ran it.
            if let Some(fe) = from.map(|f| &events[f]) {
                let mm = |t: &Value, name: &str| -> bool {
                    let tv = match t {
                        Value::Table { vid, .. } | Value::Ref { vid } => *vid,
                        _ => return false,
                    };
                    mm_by_table.get(&tv).is_some_and(|l| l.iter().any(|(n, f)| n == name && *f == vid))
                };
                let (args, ret): (Vec<Value>, Option<Value>) = match &fe.kind {
                    EventKind::Index { target, key, value } if mm(target, "__index") => {
                        (vec![target.clone(), Value::Str { s: key.clone(), len: key.len() as u64, cut: false, sha256: None, taint: None, redacted: None, bin: false }], Some(value.clone()))
                    }
                    EventKind::NewIndex { target, key, value, .. } if mm(target, "__newindex") => {
                        (vec![target.clone(), Value::Str { s: key.clone(), len: key.len() as u64, cut: false, sha256: None, taint: None, redacted: None, bin: false }, value.clone()], None)
                    }
                    // proxy(...): __call gets the table first.
                    EventKind::Call { callee: Callee::Unknown { vid: t }, args, ret, .. } if mm(&Value::Ref { vid: *t }, "__call") => {
                        let mut v = vec![Value::Ref { vid: *t }];
                        v.extend(args.iter().cloned());
                        match ret.as_deref() {
                            Some([r, ..]) => (v, Some(r.clone())),
                            _ => {
                                a.run_note.insert(next_synth, "what it returned is not in the log: the call did not use its results".into());
                                (v, None)
                            }
                        }
                    }
                    EventKind::Call { callee, args, .. } if canonical_name(callee).is_some_and(|n| matches!(n, "pcall" | "ypcall")) && func_vid(args.first().unwrap_or(&Value::Nil)) == Some(vid) => {
                        (args[1..].to_vec(), None)
                    }
                    // wrapped(1) where wrapped = newcclosure(f): f's arguments.
                    EventKind::Call { callee: Callee::Unknown { vid: w } | Callee::ScriptFunc { vid: w, .. }, args, ret, .. } if a.wraps.get(w) == Some(&vid) && !args.is_empty() => {
                        (args.clone(), ret.as_deref().and_then(|r| r.first().cloned()))
                    }
                    _ => (Vec::new(), None),
                };
                if !args.is_empty() {
                    a.run_args.insert(next_synth, args);
                }
                if let Some(r) = ret {
                    a.run_ret.insert(next_synth, r);
                }
            }
            synthetic.insert(next_synth, vid);
            a.thread_events.insert(next_synth, l);
            next_synth += 1;
        }
    }


    if n_wrapped > 0 {
        a.plumbing_counts.push(("the VM's pcall around every function call (and its raising the error again)", n_wrapped));
    }

    // error("LPH:3: " .. msg, 0) right after a pcall that caught msg: the
    // same error raised again by the obfuscator's wrapper.
    for list in a.thread_events.values() {
        let mut caught: Option<(usize, &str)> = None;
        for &i in list {
            let k = match &events[i].kind {
                EventKind::Repeat { of, .. } => &**of,
                k => k,
            };
            if let EventKind::Call { callee, args, ret, .. } = k {
                let name = canonical_name(callee);
                if name.is_some_and(|n| matches!(n, "pcall" | "xpcall" | "ypcall")) {
                    caught = match ret.as_deref() {
                        Some([Value::Bool { v: false }, Value::Str { s, cut: false, .. }, ..]) => Some((i, s.as_str())),
                        _ => None,
                    };
                    continue;
                }
                if name == Some("error") && events[i].errored.is_some() {
                    if let (Some((p, m)), Some(Value::Str { s, cut: false, .. })) = (caught, args.first()) {
                        if s.len() > m.len() && s.ends_with(m) && is_line_prefix(&s[..s.len() - m.len()]) {
                            a.absorbed.insert(i);
                            a.rethrown.insert(p, s.clone());
                            caught = None;
                            continue;
                        }
                    }
                }
            }
            // Reads in between (error, tostring off the env) change nothing.
            let read = matches!(events[i].kind, EventKind::GlobalRead { .. } | EventKind::EnvRead { .. } | EventKind::ImportRead { .. } | EventKind::Index { .. });
            if !a.absorbed.contains(&i) && !read {
                caught = None;
            }
        }
    }

    // print(proxy.Key): a metamethod read (a table's own __index ran) handed
    // straight to the next call on its line is written inside that call.
    for list in a.thread_events.values() {
        for w in list.windows(2) {
            let (i, j) = (w[0], w[1]);
            let (EventKind::Index { target: Value::Table { .. } | Value::Ref { .. }, value, .. }, EventKind::Call { args, .. }) = (&events[i].kind, &events[j].kind) else { continue };
            if events[i].caller.line != events[j].caller.line || a.absorbed.contains(&i) {
                continue;
            }
            if let Some(p) = args.iter().position(|x| x == value) {
                a.absorbed.insert(i);
                a.read_arg.insert(j, (i, p));
            }
        }
    }

    // Groups: a Spawn owns its child; every other thread groups by its function.
    let mut child_owner: HashMap<u32, usize> = HashMap::new();
    for (i, e) in events.iter().enumerate() {
        if let EventKind::Spawn { child, .. } = &e.kind {
            if *child != a.root_tid && *child != e.tid {
                child_owner.entry(*child).or_insert(i);
            }
        }
    }
    let info: HashMap<u32, &crate::envlog::model::ThreadInfo> = log.threads.iter().map(|t| (t.tid, t)).collect();
    let mut all_tids: Vec<u32> = tids.clone();
    all_tids.extend(synthetic.keys().copied());
    for t in &log.threads {
        if !a.thread_events.contains_key(&t.tid) {
            all_tids.push(t.tid);
        }
    }
    all_tids.sort_unstable();
    all_tids.dedup();

    // key -> group: Spawn-owned threads by tid, the rest by func vid.
    #[derive(PartialEq, Eq, Hash, PartialOrd, Ord, Clone, Copy)]
    enum Key {
        Spawned(u32),
        Func(Vid),
        Lone(u32),
    }
    let mut by_key: BTreeMap<Key, Vec<u32>> = BTreeMap::new();
    for &tid in &all_tids {
        if tid == a.root_tid {
            continue;
        }
        let key = if child_owner.contains_key(&tid) {
            Key::Spawned(tid)
        } else if let Some(v) = synthetic.get(&tid) {
            Key::Func(*v)
        } else if let Some(v) = info.get(&tid).and_then(|t| func_vid(&t.func)) {
            Key::Func(v)
        } else {
            Key::Lone(tid)
        };
        by_key.entry(key).or_default().push(tid);
    }
    // Only threads that did something (or were spawned by a shown event) matter.
    let mut first_seq_of_group: Vec<(u64, usize)> = Vec::new();
    for (key, tids_in) in by_key {
        let has_events = tids_in.iter().any(|t| a.thread_events.contains_key(t));
        if !has_events && !matches!(key, Key::Spawned(_)) {
            continue;
        }
        let first = tids_in[0];
        let how = info.get(&first).map(|t| t.how).unwrap_or(SpawnHow::Callback);
        let func = match synthetic.get(&first) {
            Some(v) => synth_func.get(v).cloned(),
            None => info.get(&first).map(|t| t.func.clone()),
        };
        let gid = a.groups.len();
        a.groups.push(Group { tids: tids_in.clone(), how, func });
        match key {
            Key::Spawned(t) => {
                a.owner.entry(child_owner[&t]).or_default().push(gid);
            }
            Key::Func(v) => {
                a.func_group.insert(v, gid);
            }
            Key::Lone(_) => {}
        }
        if !matches!(key, Key::Spawned(_)) {
            let seq = tids_in
                .iter()
                .filter_map(|t| a.thread_events.get(t).and_then(|l| l.first()))
                .map(|&i| events[i].seq)
                .min()
                .unwrap_or(u64::MAX);
            first_seq_of_group.push((seq, gid));
        }
    }

    // Func groups: owned by the first shown event that offers the function as a handler.
    let mut owned_func_groups: HashSet<usize> = HashSet::new();
    for (i, e) in events.iter().enumerate() {
        // Plumbing is never shown, so it cannot hold a body.
        if a.absorbed.contains(&i) || a.plumbing.contains(&i) {
            continue;
        }
        if a.func_group.is_empty() {
            break;
        }
        let (func_group, groups, owner) = (&a.func_group, &a.groups, &mut a.owner);
        handler_slots(&e.kind, &mut |v| {
            if let Some(&g) = func_group.get(&v) {
                // A thread's body cannot open inside itself.
                if !groups[g].tids.contains(&e.tid) && owned_func_groups.insert(g) {
                    owner.entry(i).or_default().push(g);
                }
            }
        });
    }
    // Func groups nobody offers as a handler go to the top level, by first event.
    let owned_values: HashSet<usize> = a.owner.values().flatten().copied().collect();
    let mut orphans: Vec<(u64, usize)> = first_seq_of_group.into_iter().filter(|(_, g)| !owned_values.contains(g)).collect();
    orphans.sort_unstable();

    // Top level: the root thread's events, with orphan groups merged in by seq.
    let root_list = a.thread_events.get(&a.root_tid).cloned().unwrap_or_default();
    let mut oi = 0;
    for &i in &root_list {
        while oi < orphans.len() && orphans[oi].0 < events[i].seq {
            a.top.push(TopItem::Group(orphans[oi].1));
            oi += 1;
        }
        a.top.push(TopItem::Event(i));
    }
    while oi < orphans.len() {
        a.top.push(TopItem::Group(orphans[oi].1));
        oi += 1;
    }

    // Funcs seen in two or more places are bound once and named.
    let mut seen: super::blocks::FxMap<Vid, u32> = Default::default();
    let mut vals = Vec::new();
    for (i, e) in events.iter().enumerate() {
        // A folded Call repeats its Spawn / Connect's function: count it once.
        // Plumbing is not shown: a use there does not count.
        if a.absorbed.contains(&i) || a.plumbing.contains(&i) {
            continue;
        }
        vals.clear();
        event_values(&e.kind, &mut vals);
        for v in &vals {
            walk_value(v, &mut |x| {
                if let Value::Func { vid, .. } = x {
                    *seen.entry(*vid).or_default() += 1;
                }
            });
        }
    }
    a.func_multi = seen.into_iter().filter(|(_, n)| *n >= 2).map(|(v, _)| v).collect();

    // Paths shared by distinct instances (the iref is the identity; a path
    // only stands for an instance when no other one had it).
    let mut path_iref: HashMap<u128, &str> = HashMap::new();
    for e in events.iter().chain(log.flagged_after_cut.iter()) {
        vals.clear();
        event_values(&e.kind, &mut vals);
        for v in &vals {
            walk_value(v, &mut |x| {
                if let Value::Instance { iref, path, .. } = x {
                    if path.is_empty() {
                        return;
                    }
                    let h = super::instance::path_hash(path);
                    match path_iref.get(&h) {
                        Some(r) if *r != iref.as_str() => {
                            a.ambiguous_paths.insert(h);
                        }
                        Some(_) => {}
                        None => {
                            path_iref.insert(h, iref.as_str());
                        }
                    }
                }
            });
        }
    }

    // Reserved names: every global and executor name the script touched.
    let mut reserved: HashSet<String, super::blocks::FxBuild> = executor_names.iter().cloned().collect();
    for e in events.iter().chain(log.flagged_after_cut.iter()) {
        reserve_kind(&e.kind, &mut reserved);
    }
    for t in &log.threads {
        if let Value::Func { params, .. } = &t.func {
            reserved.extend(params.iter().cloned());
        }
    }
    let mut r: Vec<String> = reserved.into_iter().collect();
    r.sort();
    a.reserved = r;

    // Signatures of each callback run's calls (only groups with several runs need them).
    // E2 #20: runs are told apart by what they called with what (strings, booleans, whole
    // numbers), not only by callee and line: a one-line function whose runs print different
    // things is not "the same calls". A function with very many runs keeps the coarse key
    // (each distinct run is rendered once; fractional numbers like a frame's dt never split).
    let multi_run: Vec<(u32, bool)> = a.groups.iter().filter(|g| g.tids.len() > 1).flat_map(|g| {
        let fine = g.tids.len() <= 256;
        g.tids.iter().map(move |t| (*t, fine))
    }).collect();
    // A value the run was called with (a metamethod's key, a __call's argument) is written as
    // its parameter: the same statement in every run, so it counts by position, not by value.
    fn arg_hash(v: &Value, params: &[Value], h: &mut super::blocks::FxHasher, budget: &mut u32) {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        if let Some(p) = params.iter().position(|x| x == v) {
            (0xA5u8, p).hash(h);
            return;
        }
        match v {
            Value::Str { s, .. } => s.hash(h),
            Value::Bool { v } => v.hash(h),
            Value::Num { v } if v.fract() == 0.0 => (*v as i64).hash(h),
            Value::Table { array, hash, .. } => {
                for x in array {
                    arg_hash(x, params, h, budget);
                }
                for (k, x) in hash {
                    arg_hash(k, params, h, budget);
                    arg_hash(x, params, h, budget);
                }
            }
            _ => 0u8.hash(h),
        }
    }
    for (tid, fine) in multi_run {
        let Some(list) = a.thread_events.get(&tid) else { continue };
        let params: &[Value] = a.run_args.get(&tid).map_or(&[], |v| v.as_slice());
        let mut h = super::blocks::FxHasher::default();
        for &i in list {
            let e = &events[i];
            e.kind.tag().hash(&mut h);
            e.caller.line.hash(&mut h);
            if let EventKind::Call { callee, args, .. } = &e.kind {
                callee_name(callee).hash(&mut h);
                if fine {
                    let mut budget = 64;
                    for x in args {
                        arg_hash(x, params, &mut h, &mut budget);
                    }
                }
            }
        }
        a.sig.insert(tid, h.finish());
    }
    a
}

/// Obfuscator plumbing: calls a protector's runtime makes for its own
/// bookkeeping, which change nothing the script does and that no later event
/// uses. Prometheus-style VMs set every closure's env to the script's own env
/// (`setfenv(f, getfenv())`), make a `newproxy(true)` and read its metatable
/// per closure (a GC hook), and bytecode VMs (IronBrew-style) give each
/// closure a fresh upvalue proxy `setmetatable({}, {__index = f, __newindex = g})`.
/// Shown, they bury what the script did (thousands of lines), and the
/// setfenv one made the function's body look handed over there. Only exact
/// shapes are taken, never a flagged or failed call:
/// - `setfenv(script function, the script's own env)` (a no-op for a function
///   the script made);
/// - `newproxy(true)` whose userdata is used again only by `getmetatable(u)`
///   calls whose tables are used nowhere else (those go too);
/// - `setmetatable({}, mt)` on a fresh empty table that no other event holds,
///   whose metatable holds only script functions that no other event holds and
///   in which no logged event ran.
fn plumbing(log: &EnvLog, a: &mut Analysis) {
    let events = &log.events;
    let quiet = |e: &Event| e.flags.is_empty() && e.errored.is_none();
    // vid -> the events that hold it (anywhere in their values).
    let mut uses: HashMap<Vid, Vec<usize>> = HashMap::new();
    let mut closures: HashSet<Vid> = HashSet::new();
    let mut fenv: HashSet<Vid> = HashSet::new();
    let mut vals: Vec<&Value> = Vec::new();
    for (i, e) in events.iter().enumerate() {
        if let Some(c) = e.caller.closure {
            closures.insert(c);
        }
        if let Some(c) = e.caller.within {
            closures.insert(c);
        }
        if let Some(c) = e.caller.hook {
            closures.insert(c);
        }
        match &e.kind {
            EventKind::EnvRead { table: crate::envlog::model::EnvTable::Fenv { vid }, .. }
            | EventKind::EnvWrite { table: crate::envlog::model::EnvTable::Fenv { vid }, .. } => {
                fenv.insert(*vid);
            }
            EventKind::Call { callee, ret: Some(r), .. } if canonical_name(callee) == Some("getfenv") => {
                if let Some(Value::Table { vid, .. } | Value::Ref { vid }) = r.first() {
                    fenv.insert(*vid);
                }
            }
            _ => {}
        }
        vals.clear();
        event_values(&e.kind, &mut vals);
        for v in &vals {
            walk_value(v, &mut |x| {
                let vid = match x {
                    Value::Table { vid, .. } | Value::Func { vid, .. } | Value::Userdata { vid, .. } | Value::Ref { vid } | Value::Conn { vid } => *vid,
                    _ => return,
                };
                if let Value::Func { .. } = x {
                    a.func_last_use.insert(vid, e.seq);
                }
                let l = uses.entry(vid).or_default();
                if l.last() != Some(&i) {
                    l.push(i);
                }
            });
        }
    }
    for t in &log.threads {
        if let Some(v) = func_vid(&t.func) {
            closures.insert(v);
        }
    }
    let only_here = |vid: Vid, i: usize| uses.get(&vid).is_none_or(|l| l.iter().all(|&j| j == i));
    let (mut n_setfenv, mut n_proxy, mut n_mt) = (0u64, 0u64, 0u64);
    for (i, e) in events.iter().enumerate() {
        let EventKind::Call { callee, args, ret, .. } = &e.kind else { continue };
        if !quiet(e) {
            continue;
        }
        match canonical_name(callee) {
            Some("setfenv") => {
                if let (Some(Value::Func { kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. }), Some(Value::Table { vid, .. } | Value::Ref { vid })) = (args.first(), args.get(1)) {
                    if fenv.contains(vid) && args.len() == 2 {
                        a.plumbing.insert(i);
                        n_setfenv += 1;
                    }
                }
            }
            Some("newproxy") => {
                let Some(Value::Userdata { vid: u, .. }) = ret.as_ref().and_then(|r| r.first()) else { continue };
                let others: Vec<usize> = uses.get(u).map(|l| l.iter().copied().filter(|&j| j != i).collect()).unwrap_or_default();
                let all_mt = others.iter().all(|&j| {
                    let ej = &events[j];
                    match &ej.kind {
                        EventKind::Call { callee, args, ret, .. } if quiet(ej) && canonical_name(callee) == Some("getmetatable") && args.len() == 1 => {
                            match ret.as_ref().and_then(|r| r.first()) {
                                Some(Value::Table { vid, .. } | Value::Ref { vid }) => only_here(*vid, j),
                                Some(Value::Nil) | None => true,
                                _ => false,
                            }
                        }
                        _ => false,
                    }
                });
                if all_mt {
                    a.plumbing.insert(i);
                    a.plumbing.extend(others.iter().copied());
                    n_proxy += 1;
                }
            }
            Some("setmetatable") => {
                let (Some(Value::Table { vid: t, array, hash, more: 0, .. }), Some(Value::Table { vid: m, array: ma, hash: mh, more: 0, .. })) = (args.first(), args.get(1)) else { continue };
                if !array.is_empty() || !hash.is_empty() || !ma.is_empty() || mh.is_empty() || args.len() != 2 {
                    continue;
                }
                if !only_here(*t, i) || !only_here(*m, i) {
                    continue;
                }
                let funcs_quiet = mh.iter().all(|(k, v)| {
                    matches!(k, Value::Str { .. })
                        && match v {
                            Value::Func { vid, kind: crate::envlog::model::FuncKind::Script, .. } => only_here(*vid, i) && !closures.contains(vid),
                            _ => false,
                        }
                });
                if funcs_quiet {
                    a.plumbing.insert(i);
                    n_mt += 1;
                }
            }
            _ => {}
        }
    }
    // Their Repeats (a site past its budget): where every shown call of the
    // same function at that line was plumbing.
    let site_of = |e: &Event, name: &str| (e.caller.chunk, e.caller.line, name.to_owned());
    let mut plumbed: HashSet<(u32, i32, String)> = HashSet::new();
    let mut kept: HashSet<(u32, i32, String)> = HashSet::new();
    for (i, e) in events.iter().enumerate() {
        if let EventKind::Call { callee, .. } = &e.kind {
            if let Some(n @ ("setfenv" | "newproxy" | "getmetatable" | "setmetatable")) = canonical_name(callee) {
                if a.plumbing.contains(&i) { plumbed.insert(site_of(e, n)) } else { kept.insert(site_of(e, n)) };
            }
        }
    }
    for (i, e) in events.iter().enumerate() {
        if let EventKind::Repeat { of, n, .. } = &e.kind {
            if let EventKind::Call { callee, .. } = &**of {
                if let Some(name) = canonical_name(callee) {
                    let k = site_of(e, name);
                    if e.flags.is_empty() && plumbed.contains(&k) && !kept.contains(&k) {
                        a.plumbing.insert(i);
                        match name {
                            "setfenv" => n_setfenv += n,
                            "newproxy" => n_proxy += n,
                            "setmetatable" => n_mt += n,
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    for (what, n) in [
        ("setfenv of a function to the script's own env", n_setfenv),
        ("newproxy userdata (with getmetatable) never used again", n_proxy),
        ("setmetatable on fresh empty tables never used again (their metamethods made no logged call)", n_mt),
    ] {
        if n > 0 {
            a.plumbing_counts.push((what, n));
        }
    }
}

/// The script function a wrapper's pcall runs (`pcall(Run, ...)`).
fn wrapper_target(k: &EventKind) -> Option<Vid> {
    let k = match k {
        EventKind::Repeat { of, .. } => &**of,
        k => k,
    };
    match k {
        EventKind::Call { callee, args, .. } if canonical_name(callee).is_some_and(|n| matches!(n, "pcall" | "ypcall")) => match args.first() {
            Some(Value::Func { vid, kind: crate::envlog::model::FuncKind::Script, .. }) => Some(*vid),
            _ => None,
        },
        _ => None,
    }
}

/// Functions (chunk, line defined) that are a VM's per-closure wrapper, the
/// MoonSec-style shape: every script function is a closure of one wrapper
/// whose whole logged doing is `pcall(run, ...)` of the closure that runs the
/// script's code and, when that failed, raising the error again (with its own
/// prefix). Shown, every body opens with a pcall of its own and every error
/// shows twice. Taken only when the log proves the shape: at least 3
/// closures, at least 3 such pcalls, nothing else made from it but reads of
/// globals, some of its pcalls run outside any pcall (the script's top level
/// or a callback: not a script's own pcall helper used inside pcalls, like
/// Luraph's error-prefix wrapper, which stays shown), and every failed pcall
/// of it is followed by its error() (it never swallows an error, so leaving
/// it out changes nothing a replay does).
fn vm_wrappers(log: &EnvLog, a: &Analysis) -> HashSet<(u32, i32)> {
    let events = &log.events;
    #[derive(Default)]
    struct P {
        closures: HashSet<Vid>,
        bad: bool,
        outside: bool,
        pcalls: u32,
        // A wrapper raises again only what its own pcall caught: every
        // closure that raises made a pcall too. (The script's own
        // `for … do pcall(function() error(i) end) end` on one line shares
        // (chunk, line) with its caller, but the raisers never pcall.)
        pcallers: HashSet<Vid>,
        raisers: HashSet<Vid>,
    }
    let mut ps: HashMap<(u32, i32), P> = HashMap::new();
    for e in events.iter() {
        let Some(c) = e.caller.closure else { continue };
        if e.caller.linedefined <= 0 {
            continue;
        }
        let p = ps.entry((e.caller.chunk, e.caller.linedefined)).or_default();
        p.closures.insert(c);
        let k = match &e.kind {
            EventKind::Repeat { of, .. } => &**of,
            k => k,
        };
        if wrapper_target(k).is_some() {
            p.pcalls += 1;
            p.pcallers.insert(c);
            if e.caller.within.is_none() {
                p.outside = true;
            }
            continue;
        }
        match k {
            EventKind::Call { callee, .. } if canonical_name(callee) == Some("error") && e.errored.is_some() => {
                p.raisers.insert(c);
            }
            EventKind::GlobalRead { .. } | EventKind::ImportRead { .. } | EventKind::EnvRead { .. } => {}
            _ => p.bad = true,
        }
    }
    let mut out: HashSet<(u32, i32)> = ps.into_iter().filter(|(_, p)| !p.bad && p.outside && p.closures.len() >= 3 && p.pcalls >= 3 && p.raisers.is_subset(&p.pcallers)).map(|(k, _)| k).collect();
    if out.is_empty() {
        return out;
    }
    let mut swallows: HashSet<(u32, i32)> = HashSet::new();
    for list in a.thread_events.values() {
        for (pos, &i) in list.iter().enumerate() {
            let e = &events[i];
            let key = (e.caller.chunk, e.caller.linedefined);
            if !out.contains(&key) {
                continue;
            }
            let EventKind::Call { ret: Some(r), .. } = &e.kind else { continue };
            if wrapper_target(&e.kind).is_none() || !matches!(r.first(), Some(Value::Bool { v: false })) {
                continue;
            }
            // (It may read `type` / `error` off the env first.)
            let next = list[pos + 1..].iter().find(|&&j| {
                events[j].caller.closure == e.caller.closure && !matches!(events[j].kind, EventKind::GlobalRead { .. } | EventKind::ImportRead { .. } | EventKind::EnvRead { .. })
            });
            let raises = next.is_some_and(|&j| matches!(&events[j].kind, EventKind::Call { callee, .. } if canonical_name(callee) == Some("error")));
            if !raises {
                swallows.insert(key);
            }
        }
    }
    out.retain(|k| !swallows.contains(k));
    out
}

/// A protector's self-checks (Prometheus' anti-tamper): a run of pcalls, one
/// after another at one line, of functions that make no logged call but
/// pcall, error and unnamed C functions, whose errors are all Luau runtime
/// errors raised again (`LocalScript:466: attempt to perform arithmetic ...`).
/// They check that errors carry line numbers; shown, they are the first 200
/// lines of every such log. Taken only for 8 or more in a row with at least
/// one such error and no flag, so a script's own `pcall(function() error(x)
/// end)`s (its own messages) always show.
/// getfenv() / getfenv(n) with a number: reading an env, no function handed over.
fn fenv_level(args: &[Value]) -> bool {
    match args {
        [] => true,
        [Value::Num { .. }] => true,
        _ => false,
    }
}

fn self_checks(log: &EnvLog, a: &mut Analysis) {
    let events = &log.events;
    let runtime_error = |m: &str| {
        let m = m.trim_start();
        match m.find(": attempt to ") {
            Some(at) => {
                let head = &m[..at];
                head.rsplit_once(':').is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            }
            None => false,
        }
    };
    let is_read = |e: &Event| matches!(e.kind, EventKind::GlobalRead { .. } | EventKind::ImportRead { .. } | EventKind::EnvRead { .. });
    let mut total = 0u64;
    let mut marked: Vec<usize> = Vec::new();
    for list in a.thread_events.values() {
        let list: Vec<usize> = list.iter().copied().filter(|i| !a.plumbing.contains(i)).collect();
        // (start, end, has a runtime error, line) of each qualifying pcall.
        let mut checks: Vec<(usize, usize, bool, (u32, i32))> = Vec::new();
        let mut pos = 0;
        while pos < list.len() {
            let e = &events[list[pos]];
            let Some(f) = wrapper_target(&e.kind).filter(|_| e.flags.is_empty() && matches!(e.kind, EventKind::Call { .. })) else {
                pos += 1;
                continue;
            };
            let mut inside: HashSet<Vid> = HashSet::from([f]);
            let mut end = pos + 1;
            let mut ok = true;
            let mut rt = false;
            while end < list.len() {
                let x = &events[list[end]];
                let within = x.caller.within.is_some_and(|w| inside.contains(&w)) || x.caller.closure.is_some_and(|c| inside.contains(&c));
                if !within {
                    break;
                }
                if !x.flags.is_empty() {
                    ok = false;
                }
                match &x.kind {
                    EventKind::Call { callee, args, .. } => match canonical_name(callee) {
                        Some("pcall" | "ypcall") => {
                            if let Some(g) = wrapper_target(&x.kind) {
                                inside.insert(g);
                            }
                        }
                        Some("error") => match args.first() {
                            Some(Value::Str { s, .. }) if runtime_error(s) => rt = true,
                            _ => ok = false,
                        },
                        Some("getfenv") if fenv_level(args) => {}
                        None if matches!(callee, Callee::Unknown { .. }) => {}
                        _ => ok = false,
                    },
                    _ if is_read(x) => {}
                    _ => ok = false,
                }
                end += 1;
            }
            if let EventKind::Call { ret: Some(r), .. } = &e.kind {
                if let (Some(Value::Bool { v: false }), Some(Value::Str { s, .. })) = (r.first(), r.get(1)) {
                    if runtime_error(s) {
                        rt = true;
                    } else {
                        ok = false;
                    }
                }
            }
            if ok {
                checks.push((pos, end, rt, (e.caller.chunk, e.caller.line)));
            }
            pos = end.max(pos + 1);
        }
        // Runs of them back to back (reads in between) at one line.
        let mut k = 0;
        while k < checks.len() {
            let mut j = k + 1;
            while j < checks.len()
                && checks[j].3 == checks[k].3
                && list[checks[j - 1].1..checks[j].0].iter().all(|&i| {
                    let x = &events[i];
                    is_read(x)
                        || (x.flags.is_empty()
                            && match &x.kind {
                                EventKind::Call { callee: Callee::Unknown { .. }, .. } => true,
                                EventKind::Call { callee, args, .. } => fenv_level(args) && canonical_name(callee) == Some("getfenv"),
                                _ => false,
                            })
                })
            {
                j += 1;
            }
            if j - k >= 8 && checks[k..j].iter().any(|c| c.2) {
                for c in &checks[k..j] {
                    marked.extend(list[c.0..c.1].iter().copied());
                }
                for w in checks[k..j].windows(2) {
                    marked.extend(list[w[0].1..w[1].0].iter().copied());
                }
                total += (j - k) as u64;
            }
            k = j;
        }
    }
    a.plumbing.extend(marked);
    if total > 0 {
        a.plumbing_counts.push(("pcall self-checks (functions that only raise and catch Luau runtime errors)", total));
    }
}

fn reserve_kind(k: &EventKind, reserved: &mut HashSet<String, super::blocks::FxBuild>) {
    fn add(reserved: &mut HashSet<String, super::blocks::FxBuild>, s: &str) {
        let s = s.split('.').next().unwrap_or(s);
        if !reserved.contains(s) {
            reserved.insert(s.to_string());
        }
    }
    match k {
        EventKind::GlobalRead { name, .. } | EventKind::GlobalWrite { name, .. } => add(reserved, name),
        EventKind::ImportRead { path, .. } => {
            if let Some(p) = path.first() {
                add(reserved, p);
            }
        }
        EventKind::Call { callee, args, .. } => {
            match callee {
                Callee::Executor { name, alias } => {
                    add(reserved, name);
                    if let Some(a) = alias {
                        add(reserved, a);
                    }
                }
                Callee::Builtin { name } => add(reserved, name),
                _ => {}
            }
            for v in args {
                if let Value::Func { params, .. } = v {
                    for p in params {
                        add(reserved, p);
                    }
                }
            }
        }
        EventKind::Connect { func: Value::Func { params, .. }, .. } | EventKind::Spawn { func: Value::Func { params, .. }, .. } => {
            for p in params {
                add(reserved, p);
            }
        }
        EventKind::Repeat { of, .. } => reserve_kind(of, reserved),
        _ => {}
    }
}

/// Whether each hook replacement ran (see `Analysis::hook_ran`).
fn hook_runs_seen(log: &EnvLog, out: &mut HashMap<Vid, Option<bool>>) {
    let events = &log.events;
    let mut counted: HashSet<Vid> = log.counters.hook_runs.iter().map(|h| h.hook).collect();
    for e in events {
        if let EventKind::HookRun { hook, .. } = &e.kind {
            counted.insert(*hook);
        }
    }
    // Each looks ahead once: only the first hooks (a script that installs
    // thousands gets "cannot tell" for the rest).
    let mut budget = 64;
    for (i, e) in events.iter().enumerate() {
        let EventKind::Call { callee, args, .. } = &e.kind else { continue };
        let Some(which) = canonical_name(callee).filter(|n| matches!(*n, "hookfunction" | "hookmetamethod" | "replaceclosure")) else { continue };
        let Some(vid) = args.iter().skip(1).find_map(|v| match v {
            Value::Func { vid, kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. } => Some(*vid),
            _ => None,
        }) else {
            continue;
        };
        if counted.contains(&vid) {
            out.insert(vid, Some(true));
            continue;
        }
        if budget == 0 {
            continue;
        }
        budget -= 1;
        let later = &events[i + 1..];
        let ran = if which == "hookmetamethod" {
            match args.get(1) {
                Some(Value::Str { s, .. }) if s == "__namecall" => {
                    Some(later.iter().any(|x| matches!(&x.kind, EventKind::Call { callee: Callee::Method { through_hook: true, .. }, .. })))
                }
                _ => None,
            }
        } else {
            match args.first() {
                Some(Value::Func { name: Some(target), .. }) => {
                    let short = target.rsplit(['.', ':']).next().unwrap_or(target);
                    Some(later.iter().any(|x| match &x.kind {
                        EventKind::Call { callee, .. } => callee_name(callee).is_some_and(|n| n == target || n == short),
                        _ => false,
                    }))
                }
                _ => None,
            }
        };
        out.entry(vid).or_insert(ran);
    }
}
