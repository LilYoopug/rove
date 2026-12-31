//! envrecon: rebuilds the algorithms a script ran from the VM's dataflow
//! (rust-runtime-sys `vm_envlog_recon.h`), as runnable Lua, and checks each
//! by replaying the recorded calls in a VM of its own.
//!
//! - `graph`: the stream replayed into nodes linked by the op that made each value.
//! - `lift`: one invocation as straight-line statements over its parameters.
//! - `roll`: loops from repetition, operands generalised across iterations.
//! - `emit`: the Lua text.
//! - `structure`: names (Feistel, RC4, TEA, LCG, ...).
//! - `verify`: the replay in a fresh VM.
//!
//! Option `recon` of the run: "on" (default for sandbox runs of scripts up
//! to 1 MB), "off", "deep" (8x the budgets).
pub(crate) mod emit;
pub(crate) mod graph;
pub(crate) mod lift;
pub(crate) mod roll;
pub(crate) mod structure;
pub(crate) mod verify;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use mlua::Lua;

use self::emit::{table_literal, val_text, Names};
use self::graph::{Graph, Val, NONE, T_TABLE};
use self::lift::{lift, Index, Lifted, TabOrigin};
use crate::envlog::crypto::ReconAlg;

#[repr(C)]
struct ReconOut {
    w: *const u64,
    n: usize,
    ops: u64,
    cut: u8,
}

unsafe extern "C-unwind" {
    fn rove_envlog_recon_config(state: *mut mlua::ffi::lua_State, max_ops: u64, max_words: u64, max_snap: u64, max_str: u64);
    fn rove_envlog_recon_take(state: *mut mlua::ffi::lua_State, out: *mut ReconOut);
    fn rove_envlog_recon_free(state: *mut mlua::ffi::lua_State);
}

/// Budgets (normal; deep is 8x).
const OPS: u64 = 1_500_000;
const WORDS: u64 = 12_000_000;
const SNAP: u64 = 1_000_000;
const STR: u64 = 8 << 20;
const MAX_ALGS: usize = 6;

pub(crate) fn wanted(mode: &str, recon: &str, source_len: usize) -> Option<u64> {
    match recon {
        "off" | "none" | "false" => None,
        "deep" => Some(8),
        _ if mode == "client" => None,
        _ if source_len > 1 << 20 => None,
        _ => Some(1),
    }
}

/// Starts the trace (after rove_envlog_begin).
pub(crate) fn start(lua: &Lua, mult: u64) {
    MULT.with(|m| m.set(mult));
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_recon_config(state, OPS * mult, WORDS * mult, SNAP * mult, STR * mult));
    }
}

/// The run ends: rebuilds what it can. `names`: closure address -> name.
pub(crate) fn finish(lua: &Lua, names: &HashMap<usize, String>, secret: &dyn Fn(&[u8]) -> bool) -> (Vec<ReconAlg>, Option<String>) {
    let mut out = ReconOut { w: std::ptr::null(), n: 0, ops: 0, cut: 0 };
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_recon_take(state, &mut out));
    }
    if out.w.is_null() || out.n == 0 {
        unsafe {
            let _ = lua.exec_raw::<()>((), |state| rove_envlog_recon_free(state));
        }
        return (Vec::new(), None);
    }
    let words: Vec<u64> = unsafe { std::slice::from_raw_parts(out.w, out.n) }.to_vec();
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_recon_free(state));
    }
    let cnames: HashMap<u64, String> = names.iter().map(|(k, v)| (*k as u64, v.clone())).collect();
    let t0 = Instant::now();
    set_deadline(MULT.with(|m| m.get()).max(1));
    let mut g = Graph::new(cnames);
    g.build(&words);
    drop(words);
    DROPPED.with(|d| d.set(0));
    let mut algs = reconstruct(&g, secret);
    let dropped = DROPPED.with(|d| d.get());
    let late = over();
    DEADLINE.with(|d| d.set(None));
    let note = if late {
        Some(format!(
            "reconstruction: its time ran out ({} ms{}; the run's other logging is complete); what is shown was rebuilt in time",
            t0.elapsed().as_millis(),
            if out.cut != 0 { format!(", and the trace stopped after {} ops", out.ops) } else { String::new() }
        ))
    } else if out.cut != 0 {
        Some(format!(
            "reconstruction trace: its budget ran out after {} ops (rerun with trace \"deep\" for 8x); what ran later was not rebuilt ({} ms)",
            out.ops,
            t0.elapsed().as_millis()
        ))
    } else {
        None
    };
    algs.truncate(MAX_ALGS);
    let note = match (note, dropped) {
        (n, 0) => n,
        (n, d) => {
            let more = format!("{d} more function(s) computed on their inputs but are not shown: no known algorithm, and branches the trace saw only one way (or no recorded call reproduced)");
            Some(match n {
                Some(n) => format!("{n}; {more}"),
                None => format!("reconstruction: {more}"),
            })
        }
    };
    (algs, note)
}

/// Lifted statements past which a function is not rebuilt (see rebuild).
const MAX_STMTS: usize = 12_000;

thread_local! {
    static DROPPED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static MULT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    static DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The reconstruction's time is up (ROVE_RECON_MS, default 2500 ms of wall time for all of it; deep 8x).
pub(crate) fn over() -> bool {
    DEADLINE.with(|d| d.get().is_some_and(|t| Instant::now() > t))
}

/// Time left for the reconstruction (a check gets at least 100 ms, at most 1.5 s).
fn remaining() -> Duration {
    DEADLINE.with(|d| d.get().map(|t| t.saturating_duration_since(Instant::now())).unwrap_or(Duration::from_millis(1500)))
        .clamp(Duration::from_millis(100), Duration::from_millis(1500))
}

fn set_deadline(mult: u64) {
    let ms: u64 = std::env::var("ROVE_RECON_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2500 * mult);
    DEADLINE.with(|d| d.set(Some(Instant::now() + Duration::from_millis(ms))));
}

struct Cand {
    frame: u32,
    score: u32,
    size: u32,
}

/// Every algorithm root in the graph, rebuilt and checked.
pub(crate) fn reconstruct(g: &Graph, secret: &dyn Fn(&[u8]) -> bool) -> Vec<ReconAlg> {
    let ix = Index::new(g);
    let none: HashMap<u32, u32> = HashMap::new();
    // Candidates: frames with parameters whose data feeds crypto-ish ops.
    let mut per_closure: HashMap<u32, u32> = HashMap::new();
    let mut cands: Vec<Cand> = Vec::new();
    let mut work: u64 = 0;
    for (fi, f) in g.frames.iter().enumerate() {
        if over() {
            break;
        }
        if f.params.is_empty() && f.varargs.is_empty() {
            continue;
        }
        if f.first == NONE || f.last == NONE || f.last - f.first < 8 || f.rets.is_none() {
            if std::env::var("ROVE_RECON_DEBUG").is_ok() {
                eprintln!("recon: frame {fi} {:?} skipped: first {} last {} rets {}", fn_name(g, fi as u32), f.first, f.last, f.rets.is_some());
            }
            continue;
        }
        let k = per_closure.entry(f.closure).or_insert(0);
        if *k >= 8 {
            continue;
        }
        *k += 1;
        let size = f.last - f.first;
        work += size as u64;
        if work > 40_000_000 {
            break;
        }
        let dbg = std::env::var("ROVE_RECON_DEBUG").is_ok();
        let tl = Instant::now();
        let lfo = lift(g, &ix, fi as u32, &none, 4_000_000);
        if dbg {
            eprintln!("recon: lift frame {fi} took {} ms", tl.elapsed().as_millis());
        }
        let Some(lf) = lfo else {
            if dbg {
                eprintln!("recon: frame {fi} {:?} size {size}: no lift", fn_name(g, fi as u32));
            }
            continue;
        };
        let useful = lf.outputs.iter().any(|o| !matches!(o, lift::Ex::Lit(_))) || !lf.inplace.is_empty() || !lf.states.is_empty();
        if dbg {
            eprintln!("recon: frame {fi} {:?} size {size}: score {} useful {useful} stmts {} outputs {:?} opaque {:?}", fn_name(g, fi as u32), lf.score, lf.stmts.len(), lf.outputs, lf.opaque);
        }
        if lf.score >= 8 && useful {
            cands.push(Cand { frame: fi as u32, score: lf.score, size });
        }
    }
    // Roots: the outermost candidates.
    cands.sort_by(|a, b| b.size.cmp(&a.size).then(a.frame.cmp(&b.frame)));
    let mut roots: Vec<&Cand> = Vec::new();
    let mut covered: HashSet<u32> = HashSet::new();
    for c in &cands {
        if covered.contains(&c.frame) {
            continue;
        }
        // Inside an accepted root?
        let mut p = g.frames[c.frame as usize].parent;
        let mut inside = false;
        while p != NONE {
            if covered.contains(&p) && roots.iter().any(|r| r.frame == p) {
                inside = true;
                break;
            }
            p = g.frames[p as usize].parent;
        }
        if inside {
            continue;
        }
        roots.push(c);
        // Mark its subtree.
        let mut stack = vec![c.frame];
        while let Some(f) = stack.pop() {
            covered.insert(f);
            stack.extend(ix.children[f as usize].iter().copied());
        }
    }
    // One algorithm per closure: its invocations in order.
    let mut by_closure: Vec<(u32, Vec<u32>, u32)> = Vec::new();
    for r in &roots {
        let cl = g.frames[r.frame as usize].closure;
        match by_closure.iter_mut().find(|x| x.0 == cl) {
            Some(e) => {
                e.1.push(r.frame);
                e.2 = e.2.max(r.score);
            }
            None => by_closure.push((cl, vec![r.frame], r.score)),
        }
    }
    for e in by_closure.iter_mut() {
        e.1.sort();
    }
    by_closure.sort_by(|a, b| b.2.cmp(&a.2));
    let mut algs = Vec::new();
    let mut done: HashSet<u32> = HashSet::new();
    let mut queue: std::collections::VecDeque<(u32, Vec<u32>)> = by_closure.iter().take(MAX_ALGS).map(|(c, f, _)| (*c, f.clone())).collect();
    while let Some((cl, frames)) = queue.pop_front() {
        if algs.len() >= MAX_ALGS || over() {
            break;
        }
        if !done.insert(cl) {
            continue;
        }
        if let Some((a, helpers)) = rebuild(g, &ix, cl, &frames, secret) {
            // Partial: its helpers, verified on their own, come next (TEA inside a padding wrapper).
            if a.status != "verified" {
                for (hc, hf, score) in helpers {
                    if score >= 8 && !done.contains(&hc) {
                        queue.push_front((hc, hf));
                    }
                }
            }
            // Partial, named nothing, and nothing reproduced or several branches unseen: an
            // obfuscator's own machinery more likely than an algorithm; counted, not shown.
            // "state:" (a table changed in place, state kept between calls) names no algorithm: a
            // Prometheus VM's interpreter has it too, and came out as a 34,000-line unchecked block.
            let named = a.structure.iter().any(|x| !x.starts_with("no known algorithm") && !x.starts_with("loop:") && !x.starts_with("state:"));
            let branches = a.notes.iter().filter(|n| n.contains("a branch on the data")).count();
            if a.status != "verified" && !named && (a.matched == 0 || branches >= 2) {
                DROPPED.with(|d| d.set(d.get() + 1));
                continue;
            }
            algs.push(a);
        }
    }
    algs
}

/// A function's name: its debug name, else what it is.
fn fn_name(g: &Graph, frame: u32) -> Option<String> {
    g.proto_of_frame(frame).and_then(|p| p.name.clone())
}

struct Helper {
    closure: u32,
    lf: Lifted,
    name: String,
    frames: Vec<u32>,
}

fn subtree(ix: &Index, f: u32) -> Vec<u32> {
    let mut v = Vec::new();
    let mut stack = vec![f];
    while let Some(x) = stack.pop() {
        v.push(x);
        stack.extend(ix.children[x as usize].iter().copied());
    }
    v
}

fn param_names(lf: &Lifted, nm: &mut Names, used: &mut HashSet<String>) -> Vec<String> {
    let n = lf.params.len();
    (0..n)
        .map(|i| {
            let base = lf.pnames.get(i).cloned().flatten().unwrap_or_else(|| format!("a{}", i + 1));
            let mut b = emit::sanitize(&base);
            while used.contains(&b) {
                b.push('_');
            }
            used.insert(b.clone());
            // Locals made later do not shadow it.
            nm.used.insert(b.clone());
            b
        })
        .collect()
}

/// Lifts, rolls and writes one function; the text and what it used.
fn write_fn(g: &Graph, lf: &Lifted, nm: &mut Names, name: &str) -> (emit::FnText, roll::Rolled, Lifted) {
    let t0 = Instant::now();
    let mut lf = lf.clone();
    let mut rl = roll::roll(&lf);
    // A last iteration written out after its loop (what fed only the next one is missing
    // there): run it in the loop, if that still rolls.
    for _ in 0..3 {
        let Some((lf2, s0, c)) = extend_peeled(g, &lf, &rl) else { break };
        let rl2 = roll::roll(&lf2);
        if rl2.loops.iter().any(|l| l.s0 == s0 && l.c == c + 1) {
            lf = lf2;
            rl = rl2;
        } else {
            break;
        }
    }
    let lf = &lf;
    if std::env::var("ROVE_RECON_DEBUG").is_ok() {
        eprintln!("recon: roll {name} ({} stmts) took {} ms", lf.stmts.len(), t0.elapsed().as_millis());
    }
    let mut used = HashSet::new();
    // (its parameter names are reserved while it is written: no local shadows them)
    let before: HashSet<String> = nm.used.clone();
    let params = param_names(lf, nm, &mut used);
    let txt = emit::emit_fn(g, lf, &rl, nm, name, params.clone(), lf.hints.clone());
    for p in &params {
        if !before.contains(p) {
            nm.used.remove(p);
        }
    }
    (txt, rl, lf.clone())
}

/// The statements with the missing end of a loop's last iteration put back (a copy of the
/// iteration before's, one iteration on), or None: (statements, loop start, its count).
fn extend_peeled(g: &Graph, lf: &Lifted, rl: &roll::Rolled) -> Option<(Lifted, u32, u32)> {
    use lift::{Ex, SK};
    for it in &rl.items {
        let roll::Item::L(lid, _) = it else { continue };
        let li = &rl.loops[*lid as usize];
        if li.while_guard || li.exit.is_some() || li.c < 2 {
            continue;
        }
        let (s0, p, c) = (li.s0, li.p, li.c);
        let j = structure::peeled_after(lf, li) as u32;
        if j == 0 || j >= p {
            continue;
        }
        let pure = (j..p).all(|k| match lf.stmts[(s0 + k) as usize].k {
            SK::Arith(_) | SK::Unm | SK::Not | SK::Len | SK::Concat | SK::TRead => true,
            // (a builtin that writes nothing: buffer.write*, table.insert are not)
            SK::Builtin => {
                let n = g.name(lf.stmts[(s0 + k) as usize].name);
                !(n.starts_with("buffer.write") || n.starts_with("table."))
            }
            _ => false,
        });
        if !pure {
            continue;
        }
        let end = s0 + p * c;
        let ins = end + j;
        let d = p - j;
        let shift = |x: u32| if x >= ins { x + d } else { x };
        let map_ex = |e: &Ex, f: &dyn Fn(u32) -> u32| -> Ex {
            match e {
                Ex::Ref(x, r) => Ex::Ref(f(*x), *r),
                o => o.clone(),
            }
        };
        let mut out = lf.clone();
        out.stmts.clear();
        for (i, st) in lf.stmts.iter().enumerate() {
            if i as u32 == ins {
                for k in j..p {
                    let q = s0 + p * (c - 1) + k;
                    let mut cl = lf.stmts[q as usize].clone();
                    cl.args = cl.args.iter().map(|a| map_ex(a, &|x| if x >= s0 && x < end { x + p } else { x })).collect();
                    out.stmts.push(cl);
                }
            }
            let mut st2 = st.clone();
            st2.args = st2.args.iter().map(|a| map_ex(a, &shift)).collect();
            out.stmts.push(st2);
        }
        if ins as usize >= lf.stmts.len() {
            for k in j..p {
                let q = s0 + p * (c - 1) + k;
                let mut cl = lf.stmts[q as usize].clone();
                cl.args = cl.args.iter().map(|a| map_ex(a, &|x| if x >= s0 && x < end { x + p } else { x })).collect();
                out.stmts.push(cl);
            }
        }
        out.outputs = lf.outputs.iter().map(|a| map_ex(a, &shift)).collect();
        for o in out.tables.values_mut() {
            if let lift::TabOrigin::Local(t) = o {
                *t = shift(*t);
            }
        }
        out.hints = HashMap::new();
        for (k, v) in &lf.hints {
            let (t, o) = (k >> 8, k & 0xff);
            out.hints.insert(shift(t) << 8 | o, v.clone());
            let q0 = s0 + p * (c - 1);
            if t >= q0 + j && t < q0 + p {
                out.hints.insert((ins + (t - q0 - j)) << 8 | o, v.clone());
            }
        }
        return Some((out, s0, c));
    }
    None
}

fn rebuild(g: &Graph, ix: &Index, closure: u32, frames: &[u32], secret: &dyn Fn(&[u8]) -> bool) -> Option<(ReconAlg, Vec<(u32, Vec<u32>, u32)>)> {
    let root = frames[0];
    // Helpers: script functions called inside whose every call lifts to the same code.
    let mut inner: Vec<u32> = Vec::new();
    for f in frames.iter().take(8) {
        for x in subtree(ix, *f) {
            if x != *f {
                inner.push(x);
            }
        }
    }
    let mut closures: Vec<(u32, u32)> = Vec::new(); // (closure, depth)
    for x in &inner {
        let fr = &g.frames[*x as usize];
        if fr.closure == closure || fr.call == NONE {
            continue;
        }
        let mut d = 0;
        let mut p = fr.parent;
        while p != NONE && d < 64 {
            d += 1;
            p = g.frames[p as usize].parent;
        }
        match closures.iter_mut().find(|c| c.0 == fr.closure) {
            Some(c) => c.1 = c.1.max(d),
            None => closures.push((fr.closure, d)),
        }
    }
    closures.sort_by(|a, b| b.1.cmp(&a.1));
    let mut helpers: HashMap<u32, u32> = HashMap::new();
    let mut hlist: Vec<Helper> = Vec::new();
    for (hc, _) in closures.iter().take(24) {
        let hframes: Vec<u32> = inner.iter().copied().filter(|x| g.frames[*x as usize].closure == *hc && g.frames[*x as usize].rets.is_some()).take(12).collect();
        if hframes.is_empty() {
            continue;
        }
        let mut texts: Vec<Vec<String>> = Vec::new();
        let mut first: Option<Lifted> = None;
        let mut ok = true;
        for hf in &hframes {
            let Some(lf) = lift(g, ix, *hf, &helpers, 2_000_000) else {
                ok = false;
                break;
            };
            if lf.stmts.len() > MAX_STMTS {
                ok = false;
                break;
            }
            if lf.score < 3 || lf.outputs.is_empty() || !lf.opaque.is_empty() || lf.outputs.iter().all(|o| matches!(o, lift::Ex::Lit(_))) {
                ok = false;
                break;
            }
            let mut nm = Names::new();
            nm.helpers = hlist.iter().map(|h| h.name.clone()).collect();
            let (t, _, _) = write_fn(g, &lf, &mut nm, "f");
            if !t.branches.is_empty() {
                ok = false;
                break;
            }
            texts.push(t.lines);
            if first.is_none() {
                first = Some(lf);
            }
        }
        if !ok || texts.iter().any(|t| *t != texts[0]) {
            continue;
        }
        let lf = first.unwrap();
        let idx = hlist.len() as u32;
        helpers.insert(*hc, idx);
        let name = fn_name(g, hframes[0]).unwrap_or_else(|| format!("helper{}", idx + 1));
        hlist.push(Helper { closure: *hc, lf, name, frames: hframes });
    }
    // The root's invocations.
    let mut lifted: Vec<Lifted> = Vec::new();
    for f in frames.iter().take(12) {
        if let Some(lf) = lift(g, ix, *f, &helpers, 4_000_000) {
            lifted.push(lf);
        }
    }
    // A captured table without a name whose values came from math.random: "keys".
    let entry0 = g.frames[root as usize].first;
    let mut lifted = lifted;
    {
        let mut name_for: HashMap<u32, String> = HashMap::new();
        for lf in lifted.iter().chain(hlist.iter().map(|h| &h.lf)) {
            for (tid, o) in &lf.tables {
                if *o == TabOrigin::Captured && !lf.table_names.contains_key(tid) && !name_for.contains_key(tid) {
                    if let Some(c) = ix.contents_at(g, *tid, entry0) {
                        if !random_source(g, &c, entry0).is_empty() {
                            name_for.insert(*tid, "keys".into());
                        }
                    }
                }
            }
        }
        for lf in lifted.iter_mut().chain(hlist.iter_mut().map(|h| &mut h.lf)) {
            for (tid, n) in &name_for {
                lf.table_names.entry(*tid).or_insert_with(|| n.clone());
            }
        }
    }
    let lf0 = lifted.first()?.clone();
    // A body this long is a recursion or an interpreter written out, not a cipher (the largest
    // in the recon corpus is about 4,000): writing it out ignored the time limit (qa1's fib(20),
    // 54,726 statements, took 20 s past it).
    if lf0.stmts.len() > MAX_STMTS {
        if std::env::var("ROVE_RECON_DEBUG").is_ok() {
            eprintln!("recon: {} statements, over {MAX_STMTS}: not rebuilt", lf0.stmts.len());
        }
        return None;
    }
    let root_name = emit::sanitize(&fn_name(g, root).unwrap_or_else(|| match g.proto_of_frame(root) {
        Some(p) if p.line > 0 => format!("fn_L{}", p.line),
        _ => "encrypt".into(),
    }));
    // Names: helpers first (unique), then the root.
    let mut nm = Names::new();
    for h in hlist.iter_mut() {
        h.name = nm.fresh(&h.name);
    }
    nm.helpers = hlist.iter().map(|h| h.name.clone()).collect();
    nm.helper_pure = hlist.iter().map(|h| h.lf.states.is_empty() && h.lf.inplace.is_empty() && !h.lf.tables.values().any(|o| *o == TabOrigin::State)).collect();
    let root_fn = nm.fresh(&root_name);
    let mut fns: Vec<emit::FnText> = Vec::new();
    let mut rolled_loops: Vec<(String, Vec<(u32, String)>)> = Vec::new();
    let mut texts_lf: Vec<(String, Lifted, roll::Rolled)> = Vec::new();
    for h in &hlist {
        let (t, rl, lfx) = write_fn(g, &h.lf, &mut nm, &h.name.clone());
        rolled_loops.push((h.name.clone(), t.loops.clone()));
        fns.push(t);
        texts_lf.push((h.name.clone(), lfx, rl));
    }
    let (rt, rrl, lfx) = write_fn(g, &lf0, &mut nm, &root_fn);
    rolled_loops.push((root_fn.clone(), rt.loops.clone()));
    texts_lf.push((root_fn.clone(), lfx, rrl));
    fns.push(rt);

    // Declarations: captured tables, state, constant tables.
    let mut decl: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut hidden = false;
    let entry = g.frames[root as usize].first;
    let mut table_ids: Vec<u32> = Vec::new();
    for f in &fns {
        for t in &f.tables {
            if !table_ids.contains(t) {
                table_ids.push(*t);
            }
        }
    }
    let mut captured_desc: Vec<String> = Vec::new();
    let mut captured_vals: Vec<(String, Vec<f64>)> = Vec::new();
    for t in &table_ids {
        let name = nm.tables.get(t).cloned().unwrap_or_else(|| "tbl".into());
        match ix.contents_at(g, *t, entry) {
            Some(c) => {
                if c.iter().any(|(k, v)| is_secret(g, *k, secret) || is_secret(g, *v, secret)) {
                    hidden = true;
                }
                match deep_literal(g, ix, *t, entry, 0) {
                    Some(lit) => {
                        let from = random_source(g, &c, entry);
                        decl.push(format!("local {name} = {lit} -- {}the script's table as the first recorded call found it ({} entries)", from, c.len()));
                        captured_desc.push(format!("{name} ({} entries)", c.len()));
                        let mut kv: Vec<(f64, f64)> = c.iter().filter_map(|(k, v)| Some((k.as_num()?, v.as_num()?))).collect();
                        kv.sort_by(|a, b| a.0.total_cmp(&b.0));
                        captured_vals.push((name.clone(), kv.into_iter().map(|x| x.1).collect()));
                    }
                    None => {
                        decl.push(format!("local {name} = {{}} -- holds values that are not constants (functions, tables): not rebuilt"));
                        notes.push(format!("partial: table {name} holds values that are not constants"));
                    }
                }
            }
            None => {
                decl.push(format!("local {name} = {{}} -- its contents were not recorded (too big)"));
                notes.push(format!("partial: the contents of table {name} were not recorded"));
            }
        }
    }
    let mut state_ids: Vec<u32> = Vec::new();
    for f in &fns {
        for s in &f.states {
            if !state_ids.contains(s) {
                state_ids.push(*s);
            }
        }
    }
    for s in &state_ids {
        let name = nm.states.get(s).cloned().unwrap_or_else(|| "state".into());
        // Its value when the first call read it.
        let v = lifted.iter().chain(hlist.iter().map(|h| &h.lf)).flat_map(|l| l.states.iter()).find(|(l, _)| l == s).map(|(_, v)| *v).unwrap_or(Val::NIL);
        decl.push(format!("local {name} = {} -- state kept between calls (an upvalue the function writes)", val_text(g, v).unwrap_or_else(|| "nil".into())));
    }
    for (n, vals) in nm.consts.clone() {
        let parts: Vec<String> = vals.iter().map(|v| val_text(g, *v).unwrap_or_else(|| "nil".into())).collect();
        decl.push(format!("local {n} = {{{}}} -- a constant per iteration (what each iteration used)", parts.join(", ")));
    }

    // The replays: every recorded call of the root, in order.
    let mut calls: Vec<(String, String, Vec<String>, Vec<(String, String)>)> = Vec::new(); // (setup, call, expected, in place)
    let mut call_texts: Vec<String> = Vec::new();
    let mut ok_inputs = true;
    for lf in &lifted {
        let fr = &g.frames[lf.frame as usize];
        let mut setup = Vec::new();
        let mut args = Vec::new();
        for (i, v) in lf.params.iter().enumerate() {
            if is_secret(g, *v, secret) {
                hidden = true;
            }
            if v.tt == T_TABLE {
                let lit = deep_literal(g, ix, v.bits as u32, fr.first, 0).unwrap_or_else(|| {
                    ok_inputs = false;
                    "{}".into()
                });
                setup.push(format!("local __a{} = {lit}", i + 1));
                args.push(format!("__a{}", i + 1));
            } else {
                match val_text(g, *v) {
                    Some(t) => args.push(t),
                    None => {
                        ok_inputs = false;
                        args.push("nil".into());
                    }
                }
            }
        }
        let rets: Vec<Val> = fr.rets.clone().unwrap_or_default().iter().map(|r| g.node(*r).val).collect();
        let mut exp = Vec::new();
        for v in &rets {
            if is_secret(g, *v, secret) {
                hidden = true;
            }
            if v.tt == T_TABLE {
                exp.push(deep_literal(g, ix, v.bits as u32, fr.last + 1, 0).unwrap_or_else(|| {
                    ok_inputs = false;
                    "{}".into()
                }));
            } else {
                exp.push(val_text(g, *v).unwrap_or_else(|| {
                    ok_inputs = false;
                    "nil".into()
                }));
            }
        }
        // In place: the parameter tables after the call.
        let mut inplace_checks = Vec::new();
        for t in &lf.inplace {
            if let Some(i) = lf.params.iter().position(|p| p.tt == T_TABLE && p.bits as u32 == *t) {
                let lit = deep_literal(g, ix, *t, fr.last + 1, 0).unwrap_or_else(|| {
                    ok_inputs = false;
                    "{}".into()
                });
                inplace_checks.push((format!("__a{}", i + 1), lit));
            }
        }
        let call = format!("{root_fn}({})", args.join(", "));
        call_texts.push(call.clone());
        calls.push((setup.join(" "), call, exp, inplace_checks));
    }
    if hidden {
        return Some((
            ReconAlg {
                name: root_fn,
                status: "partial".into(),
                detail: "its values hold a secret (a cookie or a token): the reconstruction is not shown".into(),
                ..Default::default()
            },
            Vec::new(),
        ));
    }
    // The program: declarations, functions, then the replays.
    let mut body: Vec<String> = Vec::new();
    body.extend(decl.iter().cloned());
    for f in fns.iter_mut() {
        many_locals(&mut f.lines);
        body.push(String::new());
        body.extend(f.lines.iter().cloned());
    }
    let check_lines = |verify: bool, results: &[(bool, String)], log_asserts: bool| -> Vec<String> {
        let mut v = Vec::new();
        for (i, (setup, call, exp, inplace)) in calls.iter().enumerate() {
            let expected = format!("{{n = {}, {}}}", exp.len(), exp.join(", "));
            let mut extra = String::new();
            for (a, e) in inplace {
                extra.push_str(&format!(" and __same({a}, {e})"));
            }
            if verify {
                v.push(format!(
                    "do local ok, r = pcall(function() {setup} local r = table.pack({call}) return {{__same(r, {expected}){extra}, __show(r[1])}} end) __R[{}] = ok and r or {{false, \"error: \" .. tostring(r)}} end",
                    i + 1
                ));
            } else {
                // The log: a verified one asserts its replays (silent); a partial one says what the check found.
                match results.get(i) {
                    Some((true, _)) if log_asserts => {
                        v.push(format!("do {setup} assert(__same(table.pack({call}), {expected}){extra}, \"replay {} differs\") end", i + 1));
                    }
                    Some((ok, got)) => {
                        v.push(format!("-- replay {}: {call} --> {} (recorded); the reconstruction gave {got}: {}", i + 1, exp.join(", "), if *ok { "the same" } else { "DIFFERENT" }));
                    }
                    None => v.push(format!("-- replay {}: {call} --> {} (recorded); not checked", i + 1, exp.join(", "))),
                }
            }
        }
        v
    };
    // A Feistel network runs backwards: its inverse, checked on the same calls.
    let inverse = fns.last().and_then(|f| feistel_inverse(&f.lines));
    let mut inv_checks: Vec<String> = Vec::new();
    if let Some((inv_lines, inv_name, chars)) = &inverse {
        body.push(String::new());
        body.extend(inv_lines.iter().cloned());
        for (setup, call, exp, _) in &calls {
            let ins = call.split_once('(').map(|x| x.1.trim_end_matches(')').to_string()).unwrap_or_default();
            if !setup.is_empty() || exp.is_empty() {
                continue;
            }
            let arg = if *chars { format!("string.byte({}, 1, -1)", exp[0]) } else { exp.join(", ") };
            inv_checks.push(format!("__same(table.pack({inv_name}({arg})), {{n = 2, {ins}}})"));
        }
    }
    let prelude: Vec<String> = verify::PRELUDE.lines().map(str::to_string).collect();
    let mut prog = prelude.clone();
    prog.extend(body.iter().cloned());
    prog.push("local __R = {}".into());
    prog.extend(check_lines(true, &[], false));
    for (i, c) in inv_checks.iter().enumerate() {
        prog.push(format!("do local ok, r = pcall(function() return {c} end) __R[{}] = {{ok and r == true, \"inverse\"}} end", calls.len() + i + 1));
    }
    prog.push("return __R".into());
    let program = prog.join("\n");
    let mut matched = 0u32;
    let mut detail_fail: Option<String> = None;
    let mut results: Vec<(bool, String)> = Vec::new();
    let mut inv_ok = false;
    let checked = if over() { Err("not checked: the reconstruction's time ran out".to_string()) } else { verify::run(&program, remaining()) };
    match checked {
        Ok(res) => {
            let inv_res: Vec<bool> = res.iter().skip(calls.len()).map(|r| r.ok).collect();
            results = res.iter().take(calls.len()).map(|r| (r.ok, r.got.clone())).collect();
            if let Some((_, inv_name, _)) = &inverse {
                if !inv_res.is_empty() && inv_res.iter().all(|x| *x) {
                    inv_ok = true;
                    notes.push(format!("inverse: {inv_name} (the rounds run backwards) recovers the inputs of every recorded call (checked)"));
                } else {
                    notes.push(format!("inverse: {inv_name} (the rounds run backwards) did not recover the recorded inputs: kept as a sketch"));
                }
            }
            for (i, r) in res.iter().take(calls.len()).enumerate() {
                if r.ok {
                    matched += 1;
                } else if detail_fail.is_none() {
                    detail_fail = Some(format!("replay of {} gave {}", call_texts.get(i).cloned().unwrap_or_default(), r.got));
                }
            }
        }
        Err(e) if e.starts_with("not checked") => detail_fail = Some(e),
        Err(e) => detail_fail = Some(format!("the reconstruction failed to run: {e}")),
    }
    let ncalls = calls.len() as u32;
    let mut status_ok = matched == ncalls && ncalls > 0 && ok_inputs;
    let branches: Vec<(u32, String)> = fns.iter().flat_map(|f| f.branches.iter().cloned()).collect();
    let opaque: Vec<String> = fns.iter().flat_map(|f| f.opaque.iter().cloned()).collect();
    if !branches.is_empty() {
        status_ok = false;
        for (l, c) in branches.iter().take(4) {
            notes.push(format!("partial: a branch on the data at L{l} ({c}) went only one way in every recorded call; the other path never ran, so it is not in the reconstruction"));
        }
    }
    let mut guesses: Vec<String> = Vec::new();
    for g in fns.iter().flat_map(|f| f.guesses.iter()) {
        if !guesses.contains(g) {
            guesses.push(g.clone());
        }
    }
    for g in guesses.iter().take(3) {
        notes.push(format!("note: {g}"));
    }
    if !opaque.is_empty() {
        status_ok = false;
        notes.push(format!("partial: calls {} on the data, which the log cannot see into (their recorded results are used)", opaque.join(", ")));
    }
    if notes.iter().any(|n| n.starts_with("partial:")) {
        status_ok = false;
    }
    let first_call = call_texts.first().cloned().unwrap_or_default();
    let first_out = calls.first().map(|c| c.2.join(", ")).unwrap_or_default();
    let detail = if status_ok {
        if ncalls == 1 {
            format!("reproduces {first_out} from {first_call}, the recorded call")
        } else {
            format!("reproduces all {ncalls} recorded calls, the first {first_call} --> {first_out}")
        }
    } else if let Some(f) = &detail_fail {
        format!("{matched} of {ncalls} recorded calls reproduced; {f}")
    } else {
        format!("{matched} of {ncalls} recorded calls reproduced, but see below")
    };
    let const_vals: Vec<Vec<f64>> = nm.consts.iter().map(|(_, v)| v.iter().filter_map(|x| x.as_num()).collect()).collect();
    let structure = structure::describe(g, &texts_lf, &rolled_loops, &fns, &captured_desc, &captured_vals, &const_vals);
    // The block as it goes in the log: a verified one asserts its replays (no output, nothing
    // else touched); a partial one lists what the check found.
    let mut code = vec!["do".to_string()];
    let log_prelude: Vec<String> = if status_ok { verify::SAME.lines().map(str::to_string).collect() } else { Vec::new() };
    for l in log_prelude.iter().chain(body.iter()) {
        code.push(if l.is_empty() { String::new() } else { format!("\t{l}") });
    }
    code.push(String::new());
    code.push(if status_ok { "\t-- the recorded calls, replayed (each must give what the script got)".into() } else { "\t-- the recorded calls, as the check replayed them".into() });
    for l in check_lines(false, &results, status_ok) {
        code.push(format!("\t{l}"));
    }
    for (i, c) in inv_checks.iter().enumerate() {
        if status_ok && inv_ok {
            code.push(format!("\tassert({c}, \"inverse {} differs\")", i + 1));
        } else {
            code.push(format!("\t-- inverse {}: {c}", i + 1));
        }
    }
    code.push("end".into());
    // It must compile (the log is checked as a whole): else it is shown as comments.
    if let Err(e) = mlua::chunk::Compiler::new().compile(code.join("\n").as_bytes()) {
        let msg = e.to_string();
        code = code.iter().map(|l| format!("-- {l}")).collect();
        notes.push(format!("partial: the reconstruction does not compile ({}), so it is shown as comments", msg.lines().next().unwrap_or("")));
        status_ok = false;
    }
    let ops: u64 = lifted.iter().map(|l| l.ops as u64).sum::<u64>() + hlist.iter().map(|h| h.lf.ops as u64).sum::<u64>();
    let hout: Vec<(u32, Vec<u32>, u32)> = hlist.iter().rev().map(|h| (h.closure, h.frames.clone(), h.lf.score)).collect();
    Some((ReconAlg { name: root_fn, status: if status_ok { "verified".into() } else { "partial".into() }, detail, structure, notes, code, ops, calls: ncalls, matched }, hout))
}

fn is_secret(g: &Graph, v: Val, secret: &dyn Fn(&[u8]) -> bool) -> bool {
    v.tt == graph::T_STR && g.str_bytes(v.bits as u32).is_some_and(|b| b.len() >= 8 && secret(b))
}

/// "from math.random at L2-L4; " when the table's values came from random calls before `before`.
fn random_source(g: &Graph, c: &[(Val, Val)], before: graph::NodeId) -> String {
    let mut lines: Vec<u32> = Vec::new();
    let mut hit = 0;
    let vals: Vec<Val> = c.iter().map(|(_, v)| *v).filter(|v| v.tt == graph::T_NUM).collect();
    if vals.is_empty() {
        return String::new();
    }
    let mut seen: HashSet<u64> = HashSet::new();
    for i in 0..(before as usize).min(g.nodes.len()) {
        let nd = &g.nodes[i];
        if nd.kind != graph::K::Res || nd.x != 0 {
            continue;
        }
        let cn = g.arg(i as u32, 0);
        if cn == NONE {
            continue;
        }
        let cd = g.node(cn);
        let nm = g.name(cd.s);
        if !(nm == "math.random" || nm.ends_with(":NextInteger") || nm.ends_with(":NextNumber")) {
            continue;
        }
        if vals.contains(&nd.val) && seen.insert(nd.val.bits) {
            hit += 1;
            if let Some(p) = g.proto_of_frame(cd.frame) {
                lines.push(p.line_at(cd.pc));
            }
        }
    }
    if hit == 0 {
        return String::new();
    }
    lines.sort();
    lines.dedup();
    let at = match (lines.first(), lines.last()) {
        (Some(a), Some(b)) if a == b => format!(" at L{a}"),
        (Some(a), Some(b)) => format!(" at L{a}-L{b}"),
        _ => String::new(),
    };
    format!("from math.random{at} ({hit} of {} values); ", vals.len())
}

/// A table's contents at `at` as a literal, nested tables included (up to 4 deep, no cycles).
fn deep_literal(g: &Graph, ix: &Index, tid: u32, at: graph::NodeId, depth: u32) -> Option<String> {
    if depth > 4 {
        return None;
    }
    let c = ix.contents_at(g, tid, at)?;
    if c.len() > 4096 {
        return None;
    }
    emit::table_literal_with(g, &c, &|v| if v.tt == T_TABLE && v.bits as u32 != tid { deep_literal(g, ix, v.bits as u32, at, depth + 1) } else { val_text(g, v) })
}

/// `for r = A, B do L, R = R, bit32.bxor(L, F(R)) end return string.char(L, R)` (or `return L, R`)
/// run backwards: (lines, name, output is a string).
fn feistel_inverse(lines: &[String]) -> Option<(Vec<String>, String, bool)> {
    let t: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if t.len() == 8 {
        return feistel_inverse_counted(&t);
    }
    if t.len() != 6 || t[3] != "end" || t[5] != "end" {
        return None;
    }
    let head = t[0].strip_prefix("local function ")?;
    let (name, ps) = head.split_once('(')?;
    let ps: Vec<&str> = ps.trim_end_matches(')').split(", ").collect();
    if ps.len() != 2 {
        return None;
    }
    let (l, r) = (ps[0], ps[1]);
    let fh = t[1].strip_prefix("for ")?.strip_suffix(" do")?;
    let (var, range) = fh.split_once(" = ")?;
    let rs: Vec<&str> = range.split(", ").collect();
    if rs.len() != 2 {
        return None;
    }
    let body = t[2].strip_prefix(&format!("{l}, {r} = {r}, bit32.bxor({l}, "))?.strip_suffix(')')?;
    let chars = match t[4] {
        x if x == format!("return string.char({l}, {r})") => true,
        x if x == format!("return {l}, {r}") => false,
        _ => return None,
    };
    // F(R) with R renamed to L (whole words).
    let mut f = String::new();
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        if body[i..].starts_with(r) && (i == 0 || !word(b[i - 1])) && (i + r.len() >= b.len() || !word(b[i + r.len()])) {
            f.push_str(l);
            i += r.len();
        } else {
            f.push(b[i] as char);
            i += 1;
        }
    }
    let inv = format!("{name}_inverse");
    Some((
        vec![
            format!("-- the inverse (decryption): the same rounds backwards, recovers ({l}, {r}) from the output"),
            format!("local function {inv}({l}, {r})"),
            format!("\tfor {var} = {}, {}, -1 do", rs[1], rs[0]),
            format!("\t\t{l}, {r} = bit32.bxor({r}, {f}), {l}"),
            "\tend".into(),
            format!("\treturn {l}, {r}"),
            "end".into(),
        ],
        inv,
        chars,
    ))
}

/// Luau allows 200 locals per function: past 150, a function's own locals go in one table.
fn many_locals(lines: &mut [String]) {
    let mut names: Vec<String> = Vec::new();
    for l in lines.iter().skip(1) {
        let t = l.trim_start();
        if let Some(rest) = t.strip_prefix("local ") {
            if rest.starts_with("function ") {
                continue;
            }
            let lhs = rest.split(" = ").next().unwrap_or("");
            for n in lhs.split(", ") {
                if !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    names.push(n.to_string());
                }
            }
        }
    }
    if names.len() <= 150 {
        return;
    }
    let set: HashSet<String> = names.into_iter().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for (i, l) in lines.iter_mut().enumerate() {
        if i == 0 {
            continue;
        }
        let indent: String = l.chars().take_while(|c| *c == '\t').collect();
        let mut body = l[indent.len()..].to_string();
        if let Some(rest) = body.strip_prefix("local ") {
            if !rest.starts_with("function ") {
                let lhs = rest.split(" = ").next().unwrap_or("");
                if lhs.split(", ").all(|n| set.contains(n)) {
                    body = rest.to_string();
                }
            }
        }
        // Whole words outside string literals.
        let mut out = String::new();
        let cs: Vec<char> = body.chars().collect();
        let mut j = 0;
        let mut q: Option<char> = None;
        while j < cs.len() {
            let c = cs[j];
            if let Some(qc) = q {
                out.push(c);
                if c == '\\' && j + 1 < cs.len() {
                    out.push(cs[j + 1]);
                    j += 2;
                    continue;
                }
                if c == qc {
                    q = None;
                }
                j += 1;
                continue;
            }
            if c == '"' || c == '\'' {
                q = Some(c);
                out.push(c);
                j += 1;
                continue;
            }
            if c == '-' && j + 1 < cs.len() && cs[j + 1] == '-' {
                out.extend(&cs[j..]);
                break;
            }
            if word(c) && (j == 0 || (!word(cs[j - 1]) && cs[j - 1] != '.')) {
                let mut k = j;
                while k < cs.len() && word(cs[k]) {
                    k += 1;
                }
                let w: String = cs[j..k].iter().collect();
                if set.contains(&w) {
                    out.push_str("L_.");
                }
                out.push_str(&w);
                j = k;
                continue;
            }
            out.push(c);
            j += 1;
        }
        *l = format!("{indent}{out}");
    }
    // The table, first thing in the function.
    if lines.len() > 1 {
        let indent: String = lines[1].chars().take_while(|c| *c == '\t').collect();
        lines[1] = format!("{indent}local L_ = {{}} -- (more locals than Luau allows in one function)\n{}", lines[1]);
    }
}

/// Whole-word rename of `from` to `to`.
fn rename_word(text: &str, from: &str, to: &str) -> String {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut f = String::new();
    let mut i = 0;
    while i < b.len() {
        if text[i..].starts_with(from) && (i == 0 || !word(b[i - 1])) && (i + from.len() >= b.len() || !word(b[i + from.len()])) {
            f.push_str(to);
            i += from.len();
        } else {
            f.push(b[i] as char);
            i += 1;
        }
    }
    f
}

/// The same with a round counter kept beside the halves (no debug names):
/// `local v = A; for _ = 1, N do local X = bit32.bxor(L, F(R, v)); L, R, v = R, X, v + S end`.
fn feistel_inverse_counted(t: &[&str]) -> Option<(Vec<String>, String, bool)> {
    let head = t[0].strip_prefix("local function ")?;
    let (name, ps) = head.split_once('(')?;
    let ps: Vec<&str> = ps.trim_end_matches(')').split(", ").collect();
    if ps.len() != 2 || t[5] != "end" || t[7] != "end" {
        return None;
    }
    let (l, r) = (ps[0], ps[1]);
    let (cv, a) = t[1].strip_prefix("local ")?.split_once(" = ")?;
    let a: f64 = a.parse().ok()?;
    let fh = t[2].strip_prefix("for ")?.strip_suffix(" do")?;
    let (var, range) = fh.split_once(" = ")?;
    let n: f64 = range.strip_prefix("1, ")?.parse().ok()?;
    let (x, rhs) = t[3].strip_prefix("local ")?.split_once(" = ")?;
    let body = rhs.strip_prefix(&format!("bit32.bxor({l}, "))?.strip_suffix(')')?;
    let step: f64 = t[4].strip_prefix(&format!("{l}, {r}, {cv} = {r}, {x}, {cv} + "))?.parse().ok()?;
    let chars = match t[6] {
        z if z == format!("return string.char({l}, {r})") => true,
        z if z == format!("return {l}, {r}") => false,
        _ => return None,
    };
    let f = rename_word(body, r, l);
    let last = a + step * (n - 1.0);
    let inv = format!("{name}_inverse");
    Some((
        vec![
            format!("-- the inverse (decryption): the same rounds backwards, recovers ({l}, {r}) from the output"),
            format!("local function {inv}({l}, {r})"),
            format!("\tlocal {cv} = {}", emit::num_text(last)),
            format!("\tfor {var} = 1, {} do", emit::num_text(n)),
            format!("\t\t{l}, {r}, {cv} = bit32.bxor({r}, {f}), {l}, {cv} - {}", emit::num_text(step)),
            "\tend".into(),
            format!("\treturn {l}, {r}"),
            "end".into(),
        ],
        inv,
        chars,
    ))
}
