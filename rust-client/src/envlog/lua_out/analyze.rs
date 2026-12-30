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
    /// Instance path keys (`instance::prefix_hashes`) that two or more
    /// distinct instances had (two unnamed BindableEvents, a clone next to
    /// its original, three TextButtons in one ScreenGui): such a path names
    /// no single object, so it is never used as an identity key.
    pub ambiguous_paths: HashSet<u128>,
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
    }
    for (i, e) in events.iter().enumerate() {
        a.thread_events.entry(e.tid).or_default().push(i);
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
    for tid in &tids {
        let list = a.thread_events[tid].clone();
        let mut offered: HashSet<Vid> = HashSet::new();
        let mut moved: HashMap<Vid, Vec<usize>> = HashMap::new();
        let mut keep: Vec<usize> = Vec::with_capacity(list.len());
        for &i in &list {
            let e = &events[i];
            let home = e.caller.closure.filter(|c| offered.contains(c)).or_else(|| e.caller.within.filter(|c| offered.contains(c)));
            if let Some(c) = home {
                moved.entry(c).or_default().push(i);
            } else {
                keep.push(i);
            }
            if let EventKind::Call { args, .. } = &e.kind {
                for v in args {
                    if let Value::Func { vid, kind: crate::envlog::model::FuncKind::Script | crate::envlog::model::FuncKind::LoadedChunk { .. }, .. } = v {
                        offered.insert(*vid);
                        synth_func.entry(*vid).or_insert_with(|| v.clone());
                    }
                }
            }
        }
        if moved.is_empty() {
            continue;
        }
        a.thread_events.insert(*tid, keep);
        let mut by_vid: Vec<(Vid, Vec<usize>)> = moved.into_iter().collect();
        by_vid.sort_by_key(|(_, l)| l[0]);
        for (vid, l) in by_vid {
            synthetic.insert(next_synth, vid);
            a.thread_events.insert(next_synth, l);
            next_synth += 1;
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
        if a.absorbed.contains(&i) {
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
        if a.absorbed.contains(&i) {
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
    let multi_run: Vec<u32> = a.groups.iter().filter(|g| g.tids.len() > 1).flat_map(|g| g.tids.iter().copied()).collect();
    for tid in multi_run {
        let Some(list) = a.thread_events.get(&tid) else { continue };
        let mut h = super::blocks::FxHasher::default();
        for &i in list {
            let e = &events[i];
            e.kind.tag().hash(&mut h);
            e.caller.line.hash(&mut h);
            if let EventKind::Call { callee, .. } = &e.kind {
                callee_name(callee).hash(&mut h);
            }
        }
        a.sig.insert(tid, h.finish());
    }
    a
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
