//! The walker: events to statements, thread bodies to blocks, values to
//! expressions, with locals bound for repeated values.
//!
//! It runs twice over the same structure. The plan pass records every
//! binding candidate (a value a later statement uses) and every use, with
//! its function and block. `allocate` then decides, per candidate, a local,
//! a field of the `R` table (out of scope, or over the 150-local / 180-upvalue
//! budgets) or nothing. The print pass replays the candidates in the same
//! order and writes the text. The two passes call `def_or_ref` in exactly
//! the same sequence: nothing before a `def_or_ref` call ever depends on a
//! decision.

use std::collections::{HashMap, HashSet};

use super::analyze::{callee_name, Analysis, TopItem};
use super::collapse::{self, Fold};
use super::instance;
use super::literal::{self, is_dotted, is_ident, long_comment, lua_bytes, lua_string, member, mm_member, num, num32};
use super::names::{call_hint, lower_first, sanitize, Namer};
use super::{LuaOptions, ReadsMode};
use crate::envlog::model::*;

pub const MAX_LOCALS: u32 = 150;
pub const MAX_UPVALUES: usize = 180;
pub const MAX_DEPTH: usize = 100;
pub const MAX_ARGS: usize = 32;
pub const MAX_RUNS_SHOWN: usize = 20;

/// Calls whose changes to the table they are handed the log shows (or that
/// change nothing): a table bound earlier is named in them even when its
/// contents moved on.
const CONTAINER_OPS: &[&str] = &[
    "rawset", "rawget", "rawequal", "rawlen", "table.insert", "table.remove", "table.clear", "table.sort", "table.freeze", "table.isfrozen",
    "setmetatable", "getmetatable", "setreadonly", "isreadonly", "make_writeable", "make_readonly", "next", "pairs", "ipairs", "unpack", "table.unpack",
];

const BODY_OPEN: char = '\u{1}';
const BODY_CLOSE: char = '\u{2}';

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Plan,
    Print,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VKey {
    Iref(u128),
    Path(u128),
    Vid(Vid),
    Tid(u32),
    Hash(u128),
}

/// A small fast hasher for the renderer's maps (keys are already hashes).
#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);
impl std::hash::Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut c = bytes.chunks_exact(8);
        for w in &mut c {
            self.write_u64(u64::from_le_bytes(w.try_into().unwrap()));
        }
        for &b in c.remainder() {
            self.write_u64(b as u64);
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64);
    }
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64);
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_u128(&mut self, i: u128) {
        self.write_u64(i as u64);
        self.write_u64((i >> 64) as u64);
    }
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
    fn write_isize(&mut self, i: isize) {
        self.write_u64(i as u64);
    }
}
pub type FxBuild = std::hash::BuildHasherDefault<FxHasher>;
pub type FxMap<K, V> = HashMap<K, V, FxBuild>;

#[derive(Debug)]
pub struct DefRec {
    pub fn_id: u32,
    pub block: u32,
    pub derivable: bool,
    pub always: bool,
    pub hint: String,
}

#[derive(Debug, Clone, Copy)]
pub struct RefRec {
    pub fn_id: u32,
    pub block: u32,
    pub out_of_scope: bool,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub defs: Vec<DefRec>,
    pub refs: Vec<Vec<RefRec>>,
    /// One entry per `def_or_ref` call: the new candidate, or None for a use.
    pub def_calls: Vec<Option<u32>>,
    pub fn_parent: Vec<Option<u32>>,
    pub block_parent: Vec<Option<u32>>,
    pub fn_params: Vec<u32>,
    pub leftover: Vec<usize>,
    /// Bindings used inside the bodies of the statement that makes them
    /// (`conn = sig:Connect(function() conn:Disconnect() end)`): printed as
    /// `local conn; conn = …`, since a `local` is not in scope in its own
    /// initialiser.
    pub self_ref: HashSet<u32>,
    /// Per `fn_callee` call: the plan found the function's table bound (it
    /// is then written `t.field`, with no stub).
    pub field_hits: Vec<bool>,
    /// Keys a function body used before anything bound them (a callback
    /// shown where it was handed over uses a connection made later).
    pub forward_want: HashSet<VKey, FxBuild>,
    /// Their later bindings (always R fields): key -> def id.
    pub forward_defs: FxMap<VKey, u32>,
    /// Per nil-parented instance value: a binding of it was known (it is
    /// then written by that binding, never bound again).
    pub nil_hits: Vec<bool>,
    /// Per counted Repeat (`first` known): whether the plan pass joined it to
    /// the fold as a loop. The print pass follows (the fold reads the code,
    /// which differs between the passes: names are only known in print).
    pub run_hits: Vec<bool>,
    /// Per instance path: whether the plan saw a bound prefix (a candidate
    /// is visible there; in print it may have no local). The service
    /// binding below follows the plan.
    pub prefix_hits: Vec<bool>,
    #[cfg(test)]
    pub def_dbg: Vec<(String, u64)>,
    #[cfg(test)]
    pub nil_dbg: Vec<(String, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    None,
    Local(String),
    R(String),
}

#[derive(Debug, Default)]
pub struct Decisions {
    pub dec: Vec<Decision>,
    pub allowed: HashSet<(u32, u32)>,
}

/// Decide every candidate: local, R field or nothing.
pub fn allocate(plan: &Plan, namer: &mut Namer, force_r: bool) -> Decisions {
    let nfn = plan.fn_parent.len();
    let mut locals: Vec<u32> = plan.fn_params.clone();
    locals.resize(nfn.max(1), 0);
    // `R` is a local of the main function.
    locals[0] += 1;
    let mut caps: Vec<HashSet<u32>> = vec![HashSet::new(); nfn.max(1)];
    let mut d = Decisions { dec: Vec::with_capacity(plan.defs.len()), allowed: HashSet::new() };
    let is_desc = |mut b: u32, anc: u32| -> bool {
        loop {
            if b == anc {
                return true;
            }
            match plan.block_parent.get(b as usize).copied().flatten() {
                Some(p) => b = p,
                None => return false,
            }
        }
    };
    // A function with more candidates than locals gives them to the values
    // used most (a service or folder used 10 times), not the first ones
    // seen (stubs used once): the rest go through R.
    let mut wanted = vec![0u32; nfn.max(1)];
    for (id, def) in plan.defs.iter().enumerate() {
        if !plan.refs[id].is_empty() || def.always {
            if let Some(w) = wanted.get_mut(def.fn_id as usize) {
                *w += 1;
            }
        }
    }
    let over = |f: u32| locals.get(f as usize).copied().unwrap_or(0) + wanted.get(f as usize).copied().unwrap_or(0) > MAX_LOCALS;
    let over: Vec<bool> = (0..nfn.max(1) as u32).map(over).collect();
    let mut order: Vec<usize> = (0..plan.defs.len()).collect();
    #[cfg(test)]
    let no_priority = std::env::var_os("ENVLOG_NO_PRIORITY").is_some();
    #[cfg(not(test))]
    let no_priority = false;
    if over.iter().any(|o| *o) && !no_priority {
        order.sort_by_key(|&id| {
            let f = plan.defs[id].fn_id as usize;
            (if over.get(f).copied().unwrap_or(false) { std::cmp::Reverse(plan.refs[id].len()) } else { std::cmp::Reverse(usize::MAX) }, id)
        });
    }
    // 0: nothing, 1: local, 2: R (names are given in id order after).
    let mut kind = vec![0u8; plan.defs.len()];
    for id in order {
        let def = &plan.defs[id];
        let refs = &plan.refs[id];
        if refs.is_empty() && !def.always {
            continue;
        }
        if force_r || locals[def.fn_id as usize] >= MAX_LOCALS {
            kind[id] = 2;
            continue;
        }
        let mut need_r = false;
        let mut commit: Vec<(u32, u32)> = Vec::new();
        for r in refs {
            if r.out_of_scope || !is_desc(r.block, def.block) {
                if !def.derivable {
                    need_r = true;
                }
                continue;
            }
            if r.fn_id == def.fn_id {
                continue;
            }
            let mut chain = Vec::new();
            let mut f = r.fn_id;
            let mut ok = true;
            while f != def.fn_id {
                let c = &caps[f as usize];
                if !c.contains(&(id as u32)) && c.len() >= MAX_UPVALUES {
                    ok = false;
                    break;
                }
                chain.push(f);
                match plan.fn_parent[f as usize] {
                    Some(p) => f = p,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                for f in chain {
                    commit.push((id as u32, f));
                }
            } else if !def.derivable {
                need_r = true;
            }
        }
        if need_r {
            kind[id] = 2;
            continue;
        }
        locals[def.fn_id as usize] += 1;
        for (b, f) in commit {
            caps[f as usize].insert(b);
            d.allowed.insert((b, f));
        }
        kind[id] = 1;
    }
    for (id, def) in plan.defs.iter().enumerate() {
        d.dec.push(match kind[id] {
            1 => Decision::Local(namer.alloc(&def.hint)),
            2 => Decision::R(namer.alloc(&def.hint)),
            _ => Decision::None,
        });
    }
    d
}

/// An expression and whether it can be called / indexed as is.
#[derive(Clone, Debug)]
pub struct Expr {
    pub s: String,
    pub prefix: bool,
}

impl Expr {
    fn p(s: String) -> Self {
        Self { s, prefix: true }
    }
    fn v(s: String) -> Self {
        Self { s, prefix: false }
    }
    fn as_prefix(&self) -> String {
        if self.prefix { self.s.clone() } else { format!("({})", self.s) }
    }
}

/// A body to splice into a statement at a marker.
#[derive(Clone, Debug)]
pub(super) enum Body {
    /// A function body: these groups' runs.
    Func { groups: Vec<usize>, depth_note: Option<String> },
    /// A `do … end` block.
    Do { groups: Vec<usize> },
    /// Past the depth limit: the body's statements go in the current block.
    Flat { groups: Vec<usize> },
    /// No logged body (the function was handed over, nothing ran in it).
    Empty(String),
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub seq: u64,
    pub code: String,
    pub comment: String,
    pub simple: bool,
    pub(super) bodies: Vec<Body>,
}

impl Stmt {
    fn comment_only(seq: u64, comment: String) -> Self {
        Self { seq, code: String::new(), comment, simple: false, bodies: Vec::new() }
    }
}

/// The note the worker puts on a sink event that had no logged call.
pub const ORPHAN_NOTE: &str = "outside a logged call";

pub struct Out {
    pub lines: Vec<String>,
    pub line_map: Vec<(u32, u64)>,
    pub stmts: usize,
    pub bytes: usize,
    pub cut_at: Option<u64>,
    /// (first line, last line, seq) of each top-level statement, 0-based.
    pub top_ranges: Vec<(usize, usize, u64)>,
    pending: Vec<Fold>,
}

/// A position in the output (`Renderer::mark`).
#[derive(Clone, Copy)]
struct Mark {
    lines: usize,
    map: usize,
    ranges: usize,
    bytes: usize,
    stmts: usize,
}

/// Output taken off the end: lines, their (line, seq) map and top ranges,
/// relative to its first line.
#[derive(Default)]
struct Captured {
    lines: Vec<String>,
    map: Vec<(u32, u64)>,
    ranges: Vec<(usize, usize, u64)>,
    stmts: usize,
}

pub struct Renderer<'a> {
    pub mode: Mode,
    log: &'a EnvLog,
    an: &'a Analysis,
    opts: &'a LuaOptions,
    plan: Plan,
    dec: Option<&'a Decisions>,
    call_ix: usize,
    // scopes
    fn_stack: Vec<u32>,
    block_stack: Vec<u32>,
    next_fn: u32,
    next_block: u32,
    /// key -> visible candidates (plan) or bindings (print): (def id, block).
    visible: FxMap<VKey, Vec<u32>>,
    block_keys: Vec<Vec<VKey>>,
    /// Non-derivable keys' latest candidate, visible or not (plan only).
    any_scope: FxMap<VKey, u32>,
    /// R fields, visible everywhere after their assignment (print only).
    rmap: FxMap<VKey, String>,
    /// R fields a previous print left unset where they were used (never
    /// assigned, or used at the top level before their assignment): their
    /// uses are written as the value instead (`render_here`).
    pub banned_r: HashSet<String>,
    pub r_used: bool,
    // statement building
    pre: Vec<Stmt>,
    pub(super) bodies: Vec<Body>,
    owned: Vec<usize>,
    rendered_groups: HashSet<usize>,
    depth: usize,
    pub out: Out,
    reads_seen: HashSet<String>,
    flat: bool,
    pub fallback_bad: HashSet<u64>,
    /// The candidate the last `def_or_ref` made (both passes).
    last_def: Option<u32>,
    /// Candidates of the statement being built that its bodies may use.
    stmt_defs: Vec<u32>,
    field_ix: usize,
    /// Inside a run's body: the values it was called with -> its parameter
    /// names (`print("__index:", key)`).
    subst: Vec<(Value, String)>,
    /// The argument written as another expression (`print(proxy.Key)`).
    arg_override: Option<(usize, String)>,
    /// Tables being written (a Ref to one of them is a real cycle).
    open_tables: Vec<Vid>,
    /// Inside the literal of a table already bound (it is written by name).
    no_table_defs: u32,
    /// Tables the event being written returns.
    cur_ret: Vec<Vid>,
    /// Bindings written so far (print pass): a run that made one is never
    /// merged into another that reads the same.
    defs_made: u64,
    /// The callee of the call being written.
    cur_callee: Option<String>,
    /// Tables bound at their first use as an argument -> the literal then.
    arg_tables: HashMap<Vid, Value>,
    nil_ix: usize,
    run_ix: usize,
    prefix_ix: usize,
    #[cfg(test)]
    pub dbg_seq: u64,
    /// getfenv calls left out (the env already named), print pass.
    pub getfenv_again: u64,
}

impl<'a> Renderer<'a> {
    pub fn new(mode: Mode, log: &'a EnvLog, an: &'a Analysis, opts: &'a LuaOptions, plan: Option<Plan>, dec: Option<&'a Decisions>) -> Self {
        let mut r = Self {
            mode,
            log,
            an,
            opts,
            plan: plan.unwrap_or_default(),
            dec,
            call_ix: 0,
            fn_stack: Vec::new(),
            block_stack: Vec::new(),
            next_fn: 0,
            next_block: 0,
            visible: FxMap::default(),
            block_keys: Vec::new(),
            any_scope: FxMap::default(),
            rmap: FxMap::default(),
            banned_r: HashSet::new(),
            r_used: false,
            pre: Vec::new(),
            bodies: Vec::new(),
            owned: Vec::new(),
            rendered_groups: HashSet::new(),
            depth: 0,
            out: Out { lines: Vec::new(), line_map: Vec::new(), stmts: 0, bytes: 0, cut_at: None, top_ranges: Vec::new(), pending: vec![Fold::default()] },
            reads_seen: HashSet::new(),
            flat: false,
            fallback_bad: HashSet::new(),
            last_def: None,
            stmt_defs: Vec::new(),
            field_ix: 0,
            subst: Vec::new(),
            arg_override: None,
            open_tables: Vec::new(),
            no_table_defs: 0,
            cur_ret: Vec::new(),
            cur_callee: None,
            defs_made: 0,
            arg_tables: HashMap::new(),
            nil_ix: 0,
            run_ix: 0,
            prefix_ix: 0,
            #[cfg(test)]
            dbg_seq: 0,
            getfenv_again: 0,
        };
        if mode == Mode::Plan {
            r.plan.fn_parent.clear();
            r.plan.block_parent.clear();
            r.plan.fn_params.clear();
        }
        r.open_fn(0);
        r
    }

    pub fn into_plan(self) -> Plan {
        self.plan
    }

    /// Print pass only: whether it used exactly the plan's decisions, in
    /// order (every binding call, nil-parent hit, field hit and counted
    /// Repeat the plan recorded). A mismatch shifts every later binding.
    pub fn in_step_with_plan(&self) -> Result<(), String> {
        let p = &self.plan;
        let checks = [
            ("binding calls", self.call_ix, p.def_calls.len()),
            ("nil-parent hits", self.nil_ix, p.nil_hits.len()),
            ("field hits", self.field_ix, p.field_hits.len()),
            ("counted repeats", self.run_ix, p.run_hits.len()),
            ("instance prefixes", self.prefix_ix, p.prefix_hits.len()),
        ];
        for (what, used, planned) in checks {
            if used != planned {
                return Err(format!("{what}: print used {used}, plan made {planned}"));
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- scopes

    fn open_fn(&mut self, params: u32) {
        let id = self.next_fn;
        self.next_fn += 1;
        if self.mode == Mode::Plan {
            self.plan.fn_parent.push(self.fn_stack.last().copied());
            self.plan.fn_params.push(params);
        }
        self.fn_stack.push(id);
        self.open_block();
    }

    fn close_fn(&mut self) {
        self.close_block();
        self.fn_stack.pop();
    }

    fn open_block(&mut self) {
        let id = self.next_block;
        self.next_block += 1;
        if self.mode == Mode::Plan {
            self.plan.block_parent.push(self.block_stack.last().copied());
        }
        self.block_stack.push(id);
        self.block_keys.push(Vec::new());
        self.out.pending.push(Fold::default());
    }

    fn close_block(&mut self) {
        self.flush_pending();
        self.out.pending.pop();
        self.block_stack.pop();
        if let Some(keys) = self.block_keys.pop() {
            for k in keys {
                if let Some(v) = self.visible.get_mut(&k) {
                    v.pop();
                    if v.is_empty() {
                        self.visible.remove(&k);
                    }
                }
            }
        }
    }

    fn cur_fn(&self) -> u32 {
        *self.fn_stack.last().unwrap_or(&0)
    }

    fn cur_block(&self) -> u32 {
        *self.block_stack.last().unwrap_or(&0)
    }

    fn make_visible(&mut self, keys: &[VKey], id: u32) {
        for k in keys {
            self.visible.entry(*k).or_default().push(id);
            if let Some(b) = self.block_keys.last_mut() {
                b.push(*k);
            }
        }
    }

    // -------------------------------------------------------------- bindings

    /// Register a binding candidate for a value with these keys, unless one
    /// is already visible (then this is a use of it). Returns the decision
    /// for a new candidate, or None for a use.
    fn def_or_ref(&mut self, keys: &[VKey], derivable: bool, hint: &str, always: bool) -> Option<Decision> {
        match self.mode {
            Mode::Plan => {
                #[cfg(test)]
                self.plan.def_dbg.push((hint.to_string(), self.dbg_seq));
                for k in keys {
                    if let Some(&id) = self.visible.get(k).and_then(|v| v.last()) {
                        self.record_ref(id, false);
                        self.plan.def_calls.push(None);
                        return None;
                    }
                }
                let id = self.plan.defs.len() as u32;
                self.plan.defs.push(DefRec { fn_id: self.cur_fn(), block: self.cur_block(), derivable, always, hint: hint.to_string() });
                self.plan.refs.push(Vec::new());
                self.plan.def_calls.push(Some(id));
                self.last_def = Some(id);
                self.stmt_defs.push(id);
                self.make_visible(keys, id);
                if !derivable {
                    for k in keys {
                        self.any_scope.insert(*k, id);
                    }
                    // Used earlier in a body (that ran later): an R field,
                    // named there too.
                    if !self.plan.forward_want.is_empty() && keys.iter().any(|k| self.plan.forward_want.contains(k)) {
                        for k in keys {
                            self.plan.forward_defs.insert(*k, id);
                        }
                        self.record_ref(id, true);
                    }
                }
                Some(Decision::None)
            }
            Mode::Print => {
                let ix = self.call_ix;
                self.call_ix += 1;
                #[cfg(test)]
                if std::env::var_os("ENVLOG_SYNC_DEBUG").is_some() {
                    if let Some((ph, ps)) = self.plan.def_dbg.get(ix) {
                        if ph != hint || *ps != self.dbg_seq {
                            eprintln!("SYNC call {ix}: plan {ph:?} at seq {ps}, print {hint:?} at seq {}", self.dbg_seq);
                        }
                    }
                }
                let Some(Some(id)) = self.plan.def_calls.get(ix).copied() else { return None };
                #[cfg(test)]
                if std::env::var_os("ENVLOG_SYNC_DEBUG").is_some() && self.plan.defs[id as usize].hint != hint {
                    eprintln!("SYNC def call {ix}: plan hint {:?} print hint {hint:?} (id {id})", self.plan.defs[id as usize].hint);
                    if std::env::var_os("ENVLOG_SYNC_BT").is_some() {
                        eprintln!("{}", std::backtrace::Backtrace::force_capture());
                        std::env::remove_var("ENVLOG_SYNC_BT");
                    }
                }
                self.last_def = Some(id);
                let dec = self.dec.map(|d| d.dec[id as usize].clone()).unwrap_or(Decision::None);
                if !matches!(dec, Decision::None) {
                    self.defs_made += 1;
                }
                match &dec {
                    Decision::Local(_) => self.make_visible(keys, id),
                    Decision::R(name) => {
                        self.r_used = true;
                        for k in keys {
                            self.rmap.insert(*k, name.clone());
                        }
                    }
                    Decision::None => {}
                }
                Some(dec)
            }
        }
    }

    /// `local n = code`, or `local n; n = code` when the statement's own
    /// bodies use `n` (the plan pass notes which: see `Plan::self_ref`).
    fn local_def(&mut self, n: &str, code: &str) -> String {
        match self.last_def {
            Some(id) if self.mode == Mode::Print && self.plan.self_ref.contains(&id) => format!("local {n}; {n} = {code}"),
            _ => format!("local {n} = {code}"),
        }
    }

    fn record_ref(&mut self, id: u32, out_of_scope: bool) {
        if self.no_table_defs > 0 {
            return;
        }
        let rec = RefRec { fn_id: self.cur_fn(), block: self.cur_block(), out_of_scope };
        self.plan.refs[id as usize].push(rec);
    }

    /// The name bound to one of these keys and usable here, if any.
    fn lookup(&mut self, keys: &[VKey]) -> Option<String> {
        match self.mode {
            Mode::Plan => {
                for k in keys {
                    if let Some(&id) = self.visible.get(k).and_then(|v| v.last()) {
                        self.record_ref(id, false);
                        return Some(String::new());
                    }
                }
                for k in keys {
                    if let Some(&id) = self.any_scope.get(k) {
                        self.record_ref(id, true);
                        return None;
                    }
                }
                None
            }
            Mode::Print => {
                let f = self.cur_fn();
                for k in keys {
                    if let Some(&id) = self.visible.get(k).and_then(|v| v.last()) {
                        let def_fn = self.plan.defs[id as usize].fn_id;
                        let ok = def_fn == f || self.dec.is_some_and(|d| d.allowed.contains(&(id, f)));
                        if ok {
                            if let Some(Decision::Local(n)) = self.dec.map(|d| &d.dec[id as usize]) {
                                return Some(n.clone());
                            }
                        }
                    }
                }
                for k in keys {
                    if let Some(n) = self.rmap.get(k).filter(|n| !self.banned_r.contains(*n)) {
                        self.r_used = true;
                        return Some(format!("R.{n}"));
                    }
                }
                None
            }
        }
    }

    /// Emit `local name = expr` / `R.name = expr` before the current statement.
    fn prebind(&mut self, dec: &Decision, expr: String, seq: u64, comment: String) -> Option<String> {
        self.prebind_with(dec, expr, seq, comment, Vec::new())
    }

    fn prebind_with(&mut self, dec: &Decision, expr: String, seq: u64, comment: String, bodies: Vec<Body>) -> Option<String> {
        let (code, name) = match dec {
            Decision::Local(n) => (format!("local {n} = {expr}"), n.clone()),
            Decision::R(n) => (format!("R.{n} = {expr}"), format!("R.{n}")),
            Decision::None => return None,
        };
        self.pre.push(Stmt { seq, code, comment, simple: false, bodies });
        Some(name)
    }

    // ---------------------------------------------------------------- values

    /// A path that names exactly one instance of the log (see
    /// `Analysis::ambiguous_paths`).
    fn unique_path(&self, h: u128) -> bool {
        !self.an.ambiguous_paths.contains(&h)
    }

    fn keys_of(&self, v: &Value) -> (Vec<VKey>, bool) {
        match v {
            Value::Instance { iref, path, class, .. } => {
                let mut k = vec![VKey::Iref(instance::hash_str(b'r', iref))];
                // The iref is the identity. The path is a second key only
                // when no other instance had it: two unnamed BindableEvents
                // or a clone next to its original are different objects.
                let unique = !path.is_empty() && self.unique_path(instance::path_hash(path));
                if unique {
                    k.push(VKey::Path(instance::path_hash(path)));
                }
                // A nil-parented object cannot be found again by its path:
                // only its binding names it, in any scope (R).
                let rooted = !(path.len() == 1 && matches!(path[0].via, SegVia::NilParent));
                (k, (unique && rooted) || class == "DataModel")
            }
            // An executor or builtin function is written by its global name,
            // never bound to a local.
            Value::Func { kind: FuncKind::Executor | FuncKind::Builtin, name: Some(n), .. } if global_path(n) => (vec![], false),
            Value::Table { vid, .. } | Value::Func { vid, .. } => (vec![VKey::Vid(*vid)], true),
            Value::Ref { vid } => (vec![VKey::Vid(*vid)], true),
            Value::Conn { vid } | Value::Userdata { vid, .. } => (vec![VKey::Vid(*vid)], false),
            Value::Thread { tid, vid } => {
                let mut k = vec![VKey::Vid(*vid)];
                if let Some(t) = tid {
                    k.insert(0, VKey::Tid(*t));
                }
                (k, false)
            }
            Value::Body { sha256, .. } | Value::Code { sha256, .. } | Value::Buffer { sha256, .. } if !sha256.is_empty() => {
                (vec![VKey::Hash(instance::hash_str(b'h', sha256))], true)
            }
            _ => (Vec::new(), true),
        }
    }

    fn value_hint(v: &Value) -> Option<String> {
        match v {
            Value::Instance { name, class, path, .. } => {
                let n = sanitize(name);
                if let Some(PathSeg { via: SegVia::Service, class: c, .. }) = path.last().filter(|_| path.len() == 1) {
                    // A service: its class (VirtualUser), not its Name.
                    Some(super::names::same_as_global(c))
                } else if path.last().is_some_and(|s| s.name == "LocalPlayer" && s.class == "Player") {
                    Some("LocalPlayer".into())
                } else if !n.is_empty() && n.len() <= 24 {
                    Some(n)
                } else {
                    Some(lower_first(class))
                }
            }
            Value::Conn { .. } => Some("conn".into()),
            Value::Thread { .. } => Some("thread".into()),
            Value::Func { name: Some(n), .. } => Some(n.clone()),
            Value::Body { .. } => Some("body".into()),
            Value::Code { .. } => Some("source".into()),
            Value::Userdata { ty, .. } => Some(lower_first(ty)),
            _ => None,
        }
    }

    fn instance_path(&mut self, path: &[PathSeg], hs: &[u128], class: &str, name: &str) -> Expr {
        self.instance_path_from(path, hs, class, name).0
    }

    /// The chain and whether it starts at a bound prefix.
    fn instance_path_from(&mut self, path: &[PathSeg], hs: &[u128], class: &str, name: &str) -> (Expr, bool) {
        // The longest bound prefix, then the rest of the chain.
        let n = path.len();
        let mut start = None;
        for k in (1..=n).rev() {
            // A prefix two instances share stands for neither.
            if !self.unique_path(hs[k - 1]) {
                continue;
            }
            let key = VKey::Path(hs[k - 1]);
            if let Some(nm) = self.lookup(std::slice::from_ref(&key)) {
                start = Some((nm, k));
                break;
            }
        }
        let bound = start.is_some();
        let (mut s, from) = match start {
            Some((nm, k)) => (nm, k),
            None => instance::root(path, class, name),
        };
        for seg in &path[from..] {
            s.push_str(&instance::seg_suffix(seg));
        }
        (Expr::p(s), bound)
    }

    /// A name the .lua can write bare: a Luau/Roblox global, an executor
    /// function, or a dotted path from one.
    fn known_global(&self, n: &str) -> bool {
        let root = n.split('.').next().unwrap_or("");
        global_path(n) && root != "R" && (super::names::STD_GLOBALS.contains(&root) || self.opts.executor_names.iter().any(|e| e == root))
    }

    /// The expression for a value. Same calls in both passes.
    pub fn val(&mut self, v: &Value, seq: u64) -> Expr {
        if !self.subst.is_empty() {
            if let Some(n) = self.param_for(v) {
                return Expr::p(n);
            }
        }
        match v {
            Value::Nil => Expr::v("nil".into()),
            Value::Bool { v } => Expr::v(if *v { "true".into() } else { "false".into() }),
            Value::Num { v } => Expr::v(num(*v)),
            Value::Str { s, len, cut, sha256, taint, bin, .. } => {
                let mut out = if *bin {
                    match literal::decode_bin(s) {
                        Some(b) => lua_bytes(&b),
                        None => lua_string(s),
                    }
                } else {
                    lua_string(s)
                };
                if *cut {
                    let sha = sha256.as_deref().map(|h| format!(", sha256:{}", literal::short_sha(h))).unwrap_or_default();
                    out.push(' ');
                    out.push_str(&long_comment(&format!("cut: {} in all{sha}", literal::human_bytes(*len))));
                }
                if let Some(t) = taint {
                    out.push(' ');
                    out.push_str(&long_comment(&taint_text(t)));
                }
                Expr::v(out)
            }
            Value::Table { vid, array, hash, more, depth_cut, mt } => {
                // Children first in both passes (they may bind), then the name if bound.
                // Whether it has a name here (without counting a use yet).
                self.no_table_defs += 1;
                let visible = self.lookup(&[VKey::Vid(*vid)]).is_some();
                self.no_table_defs -= 1;
                // A table the .lua bound at an earlier use is named again
                // when it still holds what it held then, or when the call
                // is one whose changes to it the log shows (rawset(t, ...)
                // in a loop); changed by writes the log does not have, it is
                // written as it was at this call. (Decided on the values,
                // the same in both passes.)
                let use_name = visible
                    && match self.arg_tables.get(vid) {
                        None => true,
                        Some(first) => first == v || self.cur_callee.as_deref().is_some_and(|n| CONTAINER_OPS.contains(&n)),
                    };
                // A table written by its name: what its literal would hold
                // neither binds nor uses anything.
                if use_name {
                    self.no_table_defs += 1;
                }
                self.open_tables.push(*vid);
                let mut s = String::from("{");
                let mut first = true;
                for x in array {
                    if !first {
                        s.push_str(", ");
                    }
                    first = false;
                    s.push_str(&self.val(x, seq).s);
                }
                // A request table reads Url, Method, Headers, Body first (hash order otherwise;
                // the same order in both passes).
                let rank = |k: &Value| match k {
                    Value::Str { s, .. } => match s.to_ascii_lowercase().as_str() {
                        "url" => 0,
                        "method" => 1,
                        "headers" => 2,
                        "body" => 3,
                        _ => 4,
                    },
                    _ => 4,
                };
                let mut order: Vec<&(Value, Value)> = hash.iter().collect();
                if order.iter().any(|(k, _)| rank(k) == 0) {
                    order.sort_by_key(|(k, _)| rank(k));
                }
                // A table that holds itself, bound at its first use: written
                // without those fields, then `t.me = t` (a replay gets the
                // same shape, not nil).
                let top_def = !visible && !self.arg_tables.contains_key(vid) && self.open_tables.len() == 1 && self.no_table_defs == 0 && !self.cur_ret.contains(vid);
                let mut self_keys: Vec<&Value> = Vec::new();
                for (k, x) in order {
                    if top_def && matches!(x, Value::Ref { vid: r } if r == vid) && matches!(k, Value::Str { cut: false, bin: false, taint: None, .. } | Value::Num { .. }) {
                        self_keys.push(k);
                        continue;
                    }
                    if !first {
                        s.push_str(", ");
                    }
                    first = false;
                    match k {
                        Value::Str { s: ks, cut: false, bin: false, taint: None, .. } if is_ident(ks) => {
                            s.push_str(ks);
                        }
                        _ => {
                            s.push('[');
                            s.push_str(&self.val(k, seq).s);
                            s.push(']');
                        }
                    }
                    s.push_str(" = ");
                    s.push_str(&self.val(x, seq).s);
                }
                if *more > 0 {
                    if !first {
                        s.push(' ');
                    }
                    s.push_str(&long_comment(&format!("+{more} more")));
                } else if *depth_cut {
                    s.push_str(&long_comment("deeper levels not logged"));
                }
                s.push('}');
                let e = match mt {
                    Some(m) => {
                        let m = self.val(m, seq);
                        Expr::p(format!("setmetatable({s}, {})", m.s))
                    }
                    None => Expr::v(s),
                };
                self.open_tables.pop();
                if use_name {
                    self.no_table_defs -= 1;
                }
                let bound = if use_name { self.lookup(&[VKey::Vid(*vid)]) } else { None };
                match (self.mode, bound) {
                    (Mode::Print, Some(n)) => Expr::p(n),
                    (_, Some(_)) => e,
                    // The script's own table, used again later (rawset(t, ...)
                    // in a loop, the same table handed twice): bound where it
                    // is first used, with what it held then; later uses
                    // name it, never its end-of-run contents.
                    (_, None) => {
                        // (Only at its first use: a table bound then whose
                        // later uses all showed it changed has no name in the
                        // print pass, and must not be bound again there.)
                        let d = if !visible && !self.arg_tables.contains_key(vid) && self.open_tables.is_empty() && self.no_table_defs == 0 && !self.cur_ret.contains(vid) {
                            self.arg_tables.insert(*vid, v.clone());
                            self.def_or_ref(&[VKey::Vid(*vid)], true, "tbl", !self_keys.is_empty())
                        } else {
                            None
                        };
                        match (self.mode, d) {
                            (Mode::Print, Some(dec)) => match self.prebind(&dec, e.s.clone(), seq, String::new()) {
                                Some(n) => {
                                    for k in &self_keys {
                                        let key = match k {
                                            Value::Str { s: ks, .. } if is_ident(ks) => format!(".{ks}"),
                                            other => format!("[{}]", self.val(other, seq).s),
                                        };
                                        self.pre.push(Stmt { seq, code: format!("{n}{key} = {n}"), comment: "it holds itself".into(), simple: false, bodies: vec![] });
                                    }
                                    Expr::p(n)
                                }
                                None => e,
                            },
                            _ => e,
                        }
                    }
                }
            }
            Value::Instance { path, class, name, iref, .. } => {
                let derivable = !path.is_empty() || class == "DataModel";
                if !derivable {
                    let keys = [VKey::Iref(instance::hash_str(b'r', iref))];
                    // No path: only a binding (Instance.new result) can name it.
                    if let Some(n) = self.lookup(&keys) {
                        if self.mode == Mode::Print {
                            return Expr::p(n);
                        }
                    } else if let Some(n) = self.forward_name(&keys) {
                        return Expr::p(n);
                    }
                    return Expr::p(format!("(nil {})", long_comment(&format!("{class} {name:?}, not in the game"))));
                }
                if path.is_empty() {
                    return Expr::p("game".into());
                }
                // A nil-parented object its path cannot find again: the
                // binding that made it, from any scope (an R field), when
                // there is one.
                if path.len() == 1 && matches!(path[0].via, SegVia::NilParent) {
                    let keys = [VKey::Iref(instance::hash_str(b'r', iref))];
                    // The plan decides (both passes take the same branch).
                    let hit = match self.mode {
                        Mode::Plan => {
                            let h = self.known_anywhere(&keys);
                            self.plan.nil_hits.push(h);
                            #[cfg(test)]
                            self.plan.nil_dbg.push((iref.clone(), seq));
                            h
                        }
                        Mode::Print => {
                            let h = self.plan.nil_hits.get(self.nil_ix).copied().unwrap_or(false);
                            #[cfg(test)]
                            if std::env::var_os("ENVLOG_SYNC_DEBUG").is_some() {
                                if let Some((pi, ps)) = self.plan.nil_dbg.get(self.nil_ix) {
                                    if pi != iref || *ps != seq {
                                        eprintln!("SYNC nil {}: plan {pi} seq {ps} print {iref} seq {seq}", self.nil_ix);
                                    }
                                }
                            }
                            self.nil_ix += 1;
                            h
                        }
                    };
                    if hit {
                        let n = self.lookup(&keys);
                        if let (Mode::Print, Some(n)) = (self.mode, n) {
                            return Expr::p(n);
                        }
                        let hs = instance::prefix_hashes(path);
                        return self.instance_path(path, &hs, class, name);
                    }
                }
                let hint = Self::value_hint(v).unwrap_or_else(|| "inst".into());
                let hs = instance::prefix_hashes(path);
                let unique = self.unique_path(hs[hs.len() - 1]);
                let mut keys = vec![VKey::Iref(instance::hash_str(b'r', iref))];
                if unique {
                    keys.push(VKey::Path(hs[hs.len() - 1]));
                }
                // The chain first: it must not see this value's own new binding.
                let (mut e, bound_prefix) = self.instance_path_from(path, &hs, class, name);
                // Both passes decide the same (the plan's lookup sees every
                // candidate, the print's only real locals).
                let bound_prefix = match self.mode {
                    Mode::Plan => {
                        self.plan.prefix_hits.push(bound_prefix);
                        bound_prefix
                    }
                    Mode::Print => {
                        let h = self.plan.prefix_hits.get(self.prefix_ix).copied().unwrap_or(bound_prefix);
                        self.prefix_ix += 1;
                        h
                    }
                };
                // A service used under two or more paths gets its own local
                // (not when the chain already starts at a bound name: the
                // service's binding would never be written).
                if !bound_prefix && path.len() > 1 && matches!(path[0].via, SegVia::Service) {
                    let key = VKey::Path(hs[0]);
                    let svc = &path[0].name;
                    let hint = if path[0].class == *svc { super::names::same_as_global(svc) } else { svc.clone() };
                    let d = self.def_or_ref(std::slice::from_ref(&key), true, &hint, false);
                    if let (Mode::Print, Some(dec)) = (self.mode, d) {
                        let root = format!("game:GetService({})", lua_string(svc));
                        if let Some(rest) = e.s.strip_prefix(&root).map(str::to_string) {
                            if let Some(n) = self.prebind(&dec, root, seq, String::new()) {
                                e = Expr::p(format!("{n}{rest}"));
                            }
                        }
                    }
                }
                // An instance its path does not single out keeps its own
                // binding everywhere (an R field out of scope), never the path.
                let d = self.def_or_ref(&keys, unique, &hint, false);
                let found = if d.is_none() { self.lookup(&keys) } else { None };
                if let (Mode::Print, Some(n)) = (self.mode, found) {
                    return Expr::p(n);
                }
                match (self.mode, d) {
                    (Mode::Print, Some(dec)) => match self.prebind(&dec, e.s.clone(), seq, if class == name { String::new() } else { class.clone() }) {
                        Some(n) => Expr::p(n),
                        None => e,
                    },
                    _ => e,
                }
            }
            Value::Func { kind: FuncKind::Executor | FuncKind::Builtin, name: Some(n), .. } if self.known_global(n) => Expr::p(n.clone()),
            // A C function the script got from an object (game.GetService):
            // no bare name for it.
            Value::Func { vid, kind: FuncKind::Executor | FuncKind::Builtin | FuncKind::C, name: Some(n), .. } if global_path(n) => {
                // Read off an instance before this: written as that member
                // (`LocalPlayer.Kick`), so the log replays.
                if let Some((_, target, key)) = self.an.c_member_of.get(vid).filter(|(at, _, _)| *at < seq).cloned() {
                    let t = self.val(&target, seq);
                    return Expr::p(format!("{}{}", t.as_prefix(), member(&key)));
                }
                Expr::p(format!("(nil {})", long_comment(&format!("C function {n}"))))
            }
            Value::Func { vid, kind, name, line, params, vararg } => {
                let (keys, _) = self.keys_of(v);
                let multi = self.an.func_multi.contains(vid);
                let group = self.an.func_group.get(vid).copied().filter(|g| !self.rendered_groups.contains(g));
                if multi {
                    let hint = name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "handler".into());
                    let d = self.def_or_ref(&keys, true, &hint, true);
                    match d {
                        None => {
                            let n = self.lookup(&keys);
                            match (self.mode, n) {
                                (Mode::Print, Some(n)) => Expr::p(n),
                                _ => Expr::v(self.func_stub(kind, name, *line, params, *vararg)),
                            }
                        }
                        Some(dec) => {
                            // The binding carries the body, if the function has runs.
                            let saved = std::mem::take(&mut self.bodies);
                            let f = self.func_expr(group, kind, name, *line, params, *vararg);
                            let stub = self.func_stub(kind, name, *line, params, *vararg);
                            let out = match self.mode {
                                Mode::Plan => {
                                    // Same structure as the print pass: the body goes with the prebind.
                                    let b = std::mem::take(&mut self.bodies);
                                    self.pre.push(Stmt { seq, code: f, comment: String::new(), simple: false, bodies: b });
                                    Expr::v(stub)
                                }
                                Mode::Print => match {
                                    let b = std::mem::take(&mut self.bodies);
                                    self.prebind_with(&dec, f, seq, func_comment(kind, name, *line), b)
                                } {
                                    Some(n) => Expr::p(n),
                                    None => Expr::v(stub),
                                },
                            };
                            self.bodies = saved;
                            out
                        }
                    }
                } else {
                    let owned = group.filter(|g| self.owned.contains(g));
                    if let Some(n) = self.lookup(&keys) {
                        if self.mode == Mode::Print && owned.is_none() {
                            return Expr::p(n);
                        }
                    }
                    Expr::v(self.func_expr(owned, kind, name, *line, params, *vararg))
                }
            }
            Value::Dt { ty, nums, text, parts } => self.datatype(ty, nums, text.as_deref(), parts, seq),
            Value::Enum { path } => {
                let p = path.strip_prefix("Enum.").unwrap_or(path);
                let segs: Vec<&str> = p.split('.').collect();
                let mut s = String::from("Enum");
                for seg in segs {
                    s.push_str(&member(seg));
                }
                Expr::p(s)
            }
            Value::Signal { owner, event } => {
                let o = self.val(owner, seq);
                Expr::p(format!("{}{}", o.as_prefix(), member(event)))
            }
            Value::Conn { vid } => self.named_or(&[VKey::Vid(*vid)], format!("connection #{vid}")),
            Value::Thread { tid, vid } => {
                let mut k = vec![VKey::Vid(*vid)];
                if let Some(t) = tid {
                    k.insert(0, VKey::Tid(*t));
                }
                let what = match tid {
                    Some(t) => format!("thread {t}"),
                    None => format!("thread #{vid} (not logged)"),
                };
                self.named_or(&k, what)
            }
            Value::Userdata { vid, ty } => self.named_or(&[VKey::Vid(*vid)], format!("{ty} userdata #{vid}")),
            // A table already shown in this value: a cycle when it holds
            // itself, else the same table again (its name, once bound).
            Value::Ref { vid } => {
                let what = if self.open_tables.contains(vid) { format!("same table #{vid} (cycle)") } else { format!("table #{vid}, shown before") };
                self.named_or(&[VKey::Vid(*vid)], what)
            }
            Value::Buffer { len, sha256, .. } => {
                if let Some(n) = self.lookup(&[VKey::Hash(instance::hash_str(b'h', sha256))]) {
                    if self.mode == Mode::Print {
                        return Expr::p(n);
                    }
                }
                Expr::p(format!("buffer.create({len}) {}", long_comment(&format!("sha256:{}", literal::short_sha(sha256)))))
            }
            Value::Code { size, sha256, origin } => {
                let keys = vec![VKey::Hash(instance::hash_str(b'h', sha256))];
                let d = self.def_or_ref(&keys, true, "source", true);
                let found = if d.is_none() { self.lookup(&keys) } else { None };
                if let (Mode::Print, Some(n)) = (self.mode, found) {
                    return Expr::p(n);
                }
                let s = lua_string(&code_sentinel(*size, sha256, origin));
                match (self.mode, d) {
                    (Mode::Print, Some(dec)) => {
                        match self.prebind(&dec, s.clone(), seq, "not dumped: remote or protected code is shown as size + sha256".into()) {
                            Some(n) => Expr::p(n),
                            None => Expr::v(s),
                        }
                    }
                    _ => Expr::v(s),
                }
            }
            Value::Body { size, sha256, url, text } => {
                // A kick reason is always the string itself, never a name.
                let kick = self.cur_callee.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("kick"));
                if !(kick && text.is_some()) {
                    if let Some(n) = self.lookup(&[VKey::Hash(instance::hash_str(b'h', sha256))]) {
                        if self.mode == Mode::Print {
                            return Expr::p(n);
                        }
                    }
                }
                // A short body the script handed on: what it said.
                if let Some(t) = text {
                    let mut s = lua_string(t);
                    if let Some(u) = url {
                        s.push(' ');
                        s.push_str(&long_comment(&format!("from the body of {u}")));
                    }
                    return Expr::v(s);
                }
                let mut s = lua_string(&format!("<rove:body {} sha256:{}>", literal::human_bytes(*size), literal::short_sha(sha256)));
                if let Some(u) = url {
                    s.push(' ');
                    s.push_str(&long_comment(&format!("from {u}")));
                }
                Expr::v(s)
            }
            Value::Unpinned { ty } => Expr::v(lua_string(&format!("<rove:{ty}>"))),
            Value::Budget => Expr::v(lua_string("<rove:more>")),
        }
    }

    /// Whether `t` is a table whose metatable's `which` is a script function.
    fn mm_runs(&self, t: &Value, which: &str) -> bool {
        match t {
            Value::Table { vid, .. } | Value::Ref { vid } => self.an.mm_tables.get(vid).is_some_and(|l| l.iter().any(|n| n == which)),
            _ => false,
        }
    }

    /// The parameter a value of the running body's call stands for.
    fn param_for(&self, v: &Value) -> Option<String> {
        let id = |x: &Value| match x {
            Value::Table { vid, .. } | Value::Ref { vid } => Some(*vid),
            _ => None,
        };
        for (a, n) in &self.subst {
            let hit = match (a, v) {
                (Value::Str { s: x, .. }, Value::Str { s: y, .. }) => x == y && !x.is_empty(),
                (Value::Num { v: x }, Value::Num { v: y }) => x == y,
                _ => id(a).is_some() && id(a) == id(v),
            };
            if hit {
                return Some(n.clone());
            }
        }
        None
    }

    /// Whether a binding for one of these keys was made, in scope or not.
    fn known_anywhere(&self, keys: &[VKey]) -> bool {
        keys.iter().any(|k| self.visible.contains_key(k) || self.any_scope.contains_key(k) || self.rmap.contains_key(k))
    }

    /// A name for keys nothing bound yet: in a body, the R field a later
    /// statement binds them to (the plan notes the wish).
    fn forward_name(&mut self, keys: &[VKey]) -> Option<String> {
        match self.mode {
            Mode::Plan => {
                if self.cur_fn() != 0 && self.plan.forward_want.len() < 4096 {
                    self.plan.forward_want.extend(keys.iter().copied());
                }
                None
            }
            Mode::Print => {
                let id = keys.iter().find_map(|k| self.plan.forward_defs.get(k).copied())?;
                match self.dec.map(|d| &d.dec[id as usize]) {
                    Some(Decision::R(n)) if !self.banned_r.contains(n) => {
                        self.r_used = true;
                        Some(format!("R.{n}"))
                    }
                    _ => None,
                }
            }
        }
    }

    fn named_or(&mut self, keys: &[VKey], what: String) -> Expr {
        if let Some(n) = self.lookup(keys) {
            if self.mode == Mode::Print {
                return Expr::p(n);
            }
        } else if let Some(n) = self.forward_name(keys) {
            return Expr::p(n);
        }
        // An element of a bound result table: `conns[2]`.
        for k in keys {
            if let VKey::Vid(v) = k {
                if let Some(&(tv, i)) = self.an.elem_of.get(v) {
                    if let Some(n) = self.lookup(&[VKey::Vid(tv)]) {
                        if self.mode == Mode::Print {
                            return Expr::p(format!("{n}[{i}]"));
                        }
                        return Expr::p(String::new());
                    }
                }
            }
        }
        Expr::p(format!("(nil {})", long_comment(&what)))
    }

    fn func_stub(&self, kind: &FuncKind, name: &Option<String>, line: i32, params: &[String], vararg: bool) -> String {
        match kind {
            FuncKind::Executor | FuncKind::Builtin | FuncKind::C => {
                if let Some(n) = name.as_deref().filter(|n| script_name_ok(n)) {
                    return n.to_string();
                }
            }
            _ => {}
        }
        format!("function({}) {} end", param_list(params, vararg), long_comment(&func_comment(kind, name, line)))
    }

    /// `function(params) <body> end` with a body marker when the function's
    /// runs are shown here; a stub otherwise.
    fn func_expr(&mut self, group: Option<usize>, kind: &FuncKind, name: &Option<String>, line: i32, params: &[String], vararg: bool) -> String {
        match group {
            Some(g) if !self.flat && self.depth < MAX_DEPTH => {
                self.rendered_groups.insert(g);
                let ix = self.bodies.len();
                self.bodies.push(Body::Func { groups: vec![g], depth_note: None });
                format!("function({}){BODY_OPEN}{ix}{BODY_CLOSE}end", param_list(params, vararg))
            }
            _ => self.func_stub(kind, name, line, params, vararg),
        }
    }

    fn datatype(&mut self, ty: &str, n: &[f64], text: Option<&str>, parts: &[Value], seq: u64) -> Expr {
        let j = |xs: &[f64]| xs.iter().map(|x| num32(*x)).collect::<Vec<_>>().join(", ");
        let ok = |k: usize| n.len() == k;
        let s = match ty {
            "Vector3" | "Vector2" | "Vector3int16" | "Vector2int16" => format!("{ty}.new({})", j(n)),
            "vector" => format!("vector.create({})", j(n)),
            "CFrame" if ok(12) || ok(3) => format!("CFrame.new({})", j(n)),
            "Color3" if ok(3) => format!("Color3.new({})", j(n)),
            "BrickColor" => match text {
                Some(t) => format!("BrickColor.new({})", lua_string(t)),
                None => format!("BrickColor.new({})", j(n)),
            },
            "UDim" if ok(2) => format!("UDim.new({})", j(n)),
            "UDim2" if ok(4) => format!("UDim2.new({})", j(n)),
            "Rect" if ok(4) => format!("Rect.new({})", j(n)),
            "Ray" if ok(6) => format!("Ray.new(Vector3.new({}), Vector3.new({}))", j(&n[..3]), j(&n[3..])),
            "NumberRange" if ok(2) || ok(1) => format!("NumberRange.new({})", j(n)),
            "NumberSequence" if !n.is_empty() && n.len() % 3 == 0 => {
                let kps: Vec<String> = n.chunks(3).map(|c| format!("NumberSequenceKeypoint.new({})", j(c))).collect();
                format!("NumberSequence.new({{{}}})", kps.join(", "))
            }
            "ColorSequence" if !n.is_empty() && n.len() % 4 == 0 => {
                let kps: Vec<String> = n
                    .chunks(4)
                    .map(|c| format!("ColorSequenceKeypoint.new({}, Color3.new({}))", num32(c[0]), j(&c[1..])))
                    .collect();
                format!("ColorSequence.new({{{}}})", kps.join(", "))
            }
            "TweenInfo" if ok(4) => {
                let (style, dir) = text.and_then(|t| t.split_once('.')).unwrap_or(("Linear", "Out"));
                format!(
                    "TweenInfo.new({}, Enum.EasingStyle{}, Enum.EasingDirection{}, {}, {}, {})",
                    num32(n[0]),
                    member(style),
                    member(dir),
                    num(n[1]),
                    if n[2] != 0.0 { "true" } else { "false" },
                    num32(n[3])
                )
            }
            "Faces" | "Axes" => {
                let items: Vec<String> = text
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        let e = if ty == "Axes" && matches!(s, "X" | "Y" | "Z") { "Axis" } else { "NormalId" };
                        format!("Enum.{e}{}", member(s))
                    })
                    .collect();
                format!("{ty}.new({})", items.join(", "))
            }
            "PhysicalProperties" if ok(5) || ok(3) => format!("PhysicalProperties.new({})", j(n)),
            "DateTime" if ok(1) => format!("DateTime.fromUnixTimestampMillis({})", num(n[0])),
            "Region3" | "Region3int16" if ok(6) => {
                let v = if ty == "Region3" { "Vector3" } else { "Vector3int16" };
                format!("{ty}.new({v}.new({}), {v}.new({}))", j(&n[..3]), j(&n[3..]))
            }
            "Font" => {
                let fam = lua_string(text.unwrap_or(""));
                if ok(2) {
                    format!("Font.new({fam}, Enum.FontWeight{}, Enum.FontStyle{})", member(font_weight(n[0])), member(if n[1] != 0.0 { "Italic" } else { "Normal" }))
                } else {
                    format!("Font.new({fam})")
                }
            }
            "Content" => format!("Content.fromUri({})", lua_string(text.unwrap_or(""))),
            "RaycastParams" | "OverlapParams" => {
                let mut s = format!("(function() local p = {ty}.new()");
                for pair in parts.chunks(2) {
                    if let [Value::Str { s: k, .. }, v] = pair {
                        if is_ident(k) {
                            let e = self.val(v, seq);
                            s.push_str(&format!(" p.{k} = {}", e.s));
                        }
                    }
                }
                s.push_str(" return p end)()");
                return Expr::p(s);
            }
            _ => {
                let what = match text {
                    Some(t) => format!("{ty}: {t}"),
                    None => format!("{ty} {}", n.iter().map(|x| num(*x)).collect::<Vec<_>>().join(" ")),
                };
                return Expr::p(format!("(nil {})", long_comment(&what)));
            }
        };
        Expr::p(s)
    }

    // ------------------------------------------------------------ statements

    fn line_comment(&self, e: &Event) -> String {
        let mut parts: Vec<String> = Vec::new();
        if e.caller.line > 0 {
            if e.caller.chunk != 0 {
                parts.push(format!("chunk {} L{}", e.caller.chunk, e.caller.line));
            } else {
                parts.push(format!("L{}", e.caller.line));
            }
        }
        if self.flat {
            parts.push(format!("thread {}", e.tid));
        }
        let flags = flag_text(&e.flags);
        if !flags.is_empty() {
            parts.push(flags);
        }
        parts.join(" ")
    }

    fn finish_comment(&self, e: &Event, mut extra: Vec<String>) -> String {
        let mut c = self.line_comment(e);
        let mut sep = if e.flags.is_empty() && !self.flat { " " } else { "; " };
        if let Some(w) = e.waited_us.filter(|w| *w >= 1000 && e.errored.is_none()) {
            extra.push(format!("waited {}", literal::human_us(w)));
        }
        if let Some(err) = &e.errored {
            extra.push(format!("!! errored: {err}"));
        }
        if let Some(n) = &e.note {
            extra.push(n.clone());
        }
        for x in extra {
            if x.is_empty() {
                continue;
            }
            if !c.is_empty() {
                c.push_str(sep);
            }
            sep = "; ";
            c.push_str(&x);
        }
        c
    }

    fn read_once(&mut self, key: String) -> bool {
        match self.opts.reads {
            ReadsMode::None => false,
            ReadsMode::All => true,
            ReadsMode::First => self.reads_seen.insert(key),
        }
    }

    fn env_table(&mut self, t: &EnvTable, seq: u64) -> Expr {
        match t {
            EnvTable::Genv => Expr::p("getgenv()".into()),
            EnvTable::Renv => Expr::p("getrenv()".into()),
            EnvTable::G => Expr::p("_G".into()),
            EnvTable::Shared => Expr::p("shared".into()),
            EnvTable::Metatable { of } => {
                let o = self.val(of, seq);
                Expr::p(format!("getrawmetatable({})", o.s))
            }
            // The script's own env: the getfenv() result it came from when
            // that is bound (`local env = getfenv()`), else the call itself.
            EnvTable::Fenv { vid } => match self.lookup(&[VKey::Vid(*vid)]) {
                Some(n) if self.mode == Mode::Print && !n.is_empty() => Expr::p(n),
                _ => Expr::p("getfenv()".into()),
            },
        }
    }

    fn key_access(&mut self, key: &Value, seq: u64) -> String {
        match key {
            Value::Str { s, cut: false, bin: false, taint: None, .. } => member(s),
            other => format!("[{}]", self.val(other, seq).s),
        }
    }

    fn args(&mut self, args: &[Value], seq: u64) -> String {
        let mut v: Vec<String> = Vec::with_capacity(args.len().min(MAX_ARGS) + 1);
        let over = self.arg_override.take();
        // Functions handed over together are bound last-first: binding one
        // runs nothing, and the first's body may call a later one
        // (pcall(f, g) with f calling g), which must be declared before it.
        let funcs = args.iter().take(MAX_ARGS).filter(|a| matches!(a, Value::Func { kind: FuncKind::Script, .. })).count();
        if funcs >= 2 {
            let mut out: Vec<Option<String>> = vec![None; args.len().min(MAX_ARGS)];
            for (k, a) in args.iter().take(MAX_ARGS).enumerate().rev() {
                if matches!(a, Value::Func { kind: FuncKind::Script, .. }) && !matches!(&over, Some((p, _)) if *p == k) {
                    out[k] = Some(self.val(a, seq).s);
                }
            }
            for (k, a) in args.iter().take(MAX_ARGS).enumerate() {
                let x = match (&over, out[k].take()) {
                    (Some((p, x)), _) if *p == k => x.clone(),
                    (_, Some(x)) => x,
                    _ => self.val(a, seq).s,
                };
                v.push(x);
            }
        } else {
            for (k, a) in args.iter().take(MAX_ARGS).enumerate() {
                match &over {
                    Some((p, x)) if *p == k => v.push(x.clone()),
                    _ => v.push(self.val(a, seq).s),
                }
            }
        }
        let mut s = v.join(", ");
        if args.len() > MAX_ARGS {
            s.push(' ');
            s.push_str(&long_comment(&format!("+{} more arguments", args.len() - MAX_ARGS)));
        }
        s
    }

    fn callee_expr(&mut self, callee: &Callee, self_: Option<&Value>, seq: u64) -> (String, bool) {
        // (callee text, is a method call that already includes self)
        match callee {
            Callee::Executor { name, alias } => {
                let used = alias.as_deref().unwrap_or(name);
                if script_name_ok(used) {
                    (used.to_string(), false)
                } else {
                    (format!("getgenv()[{}]", lua_string(used)), false)
                }
            }
            Callee::Builtin { name } => {
                if script_name_ok(name) && self.known_global(name) {
                    (name.clone(), false)
                } else if global_path(name) && !name.contains('.') {
                    (format!("(nil {})", long_comment(&format!("C function {name}"))), false)
                } else {
                    (format!("getfenv()[{}]", lua_string(name)), false)
                }
            }
            Callee::Method { method, .. } => {
                let s = match self_ {
                    Some(v) => self.val(v, seq),
                    None => Expr::p(format!("(nil {})", long_comment("self not logged"))),
                };
                if is_ident(method) {
                    (format!("{}:{method}", s.as_prefix()), true)
                } else {
                    // obj["weird"](obj, …): self is repeated as the first argument.
                    (format!("{}[{}]\u{3}{}", s.as_prefix(), lua_string(method), s.s), true)
                }
            }
            Callee::GameFunc { name, script, line } => {
                // No value to bind it from: a stub, defined where it is
                // first called, stands for it (never an unset name).
                let key = VKey::Hash(instance::hash_str(b'g', &format!("{name:?}\u{0}{script:?}\u{0}{line}")));
                let hint = name.as_deref().map(sanitize).filter(|s| !s.is_empty()).unwrap_or_else(|| "gameFunction".into());
                let what = format!("game function {}{}", name.as_deref().unwrap_or("?"), script.as_deref().map(|s| format!(" from {s}:{line}")).unwrap_or_default());
                (self.stub_callee(key, &hint, &what, seq), false)
            }
            Callee::ScriptFunc { vid, name, line } => (self.fn_callee(*vid, name.as_deref(), *line, seq), false),
            Callee::Unknown { vid } => (self.fn_callee(*vid, None, -1, seq), false),
        }
    }

    fn fn_callee(&mut self, vid: Vid, name: Option<&str>, line: i32, seq: u64) -> String {
        // A field of a table the script got (mt.__namecall), when that table
        // is bound and the function is not: the plan decides, the print follows.
        if let Some((tv, field)) = self.an.field_of.get(&vid).cloned() {
            let hit = match self.mode {
                Mode::Plan => {
                    let hit = self.lookup(&[VKey::Vid(vid)]).is_none() && self.lookup(&[VKey::Vid(tv)]).is_some();
                    self.plan.field_hits.push(hit);
                    hit
                }
                Mode::Print => {
                    let ix = self.field_ix;
                    self.field_ix += 1;
                    self.plan.field_hits.get(ix).copied().unwrap_or(false)
                }
            };
            if hit {
                return match (self.mode, self.lookup(&[VKey::Vid(tv)])) {
                    (Mode::Print, Some(n)) => format!("{n}{}", member(&field)),
                    _ => format!("(nil {})", long_comment(&format!("field {field} of table #{tv}"))),
                };
            }
        }
        let hint = name.map(sanitize).filter(|s| !s.is_empty()).unwrap_or_else(|| "fn".into());
        let what = match (name, line > 0) {
            (Some(n), true) => format!("function {n}, line {line}: not logged where it was made"),
            (Some(n), false) => format!("function {n}: not logged where it was made"),
            (None, true) => format!("function at line {line}: not logged where it was made"),
            (None, false) => "a function the log did not see being made".to_string(),
        };
        self.stub_callee(VKey::Vid(vid), &hint, &what, seq)
    }

    /// The name of a called value: its binding if one is in scope, else a
    /// stub `local fn = function(...) end` bound right before this
    /// statement (the same calls in both passes: `def_or_ref` decides).
    fn stub_callee(&mut self, key: VKey, hint: &str, what: &str, seq: u64) -> String {
        let keys = [key];
        match self.def_or_ref(&keys, false, hint, true) {
            None => match self.lookup(&keys) {
                Some(n) if self.mode == Mode::Print => n,
                // Its R field was never set where this runs: a stub here,
                // so the call still replays.
                _ if self.mode == Mode::Print && keys.iter().any(|k| self.rmap.get(k).is_some_and(|n| self.banned_r.contains(n))) => {
                    format!("(function(...) {} end)", long_comment(what))
                }
                _ => format!("(nil {})", long_comment(what)),
            },
            Some(dec) => {
                let stub = format!("function(...) {} end", long_comment(what));
                match self.prebind(&dec, stub.clone(), seq, String::new()) {
                    Some(n) => n,
                    None => format!("({stub})"),
                }
            }
        }
    }

    /// A method the script called through its function value
    /// (`local gs = game.GetService; gs(game, "Players")`, or an
    /// obfuscator's VM calling every method that way): its name, when the
    /// first argument is the object it belongs to, so it can be written
    /// `game:GetService("Players")`.
    fn method_by_value<'v>(&self, callee: &'v Callee, args: &[Value]) -> Option<&'v str> {
        let Callee::Builtin { name } = callee else { return None };
        (method_receiver(args.first(), name) && is_ident(name) && !self.known_global(name)).then_some(name.as_str())
    }

    /// `pcall(game.GetService, game, "X")`: a method's function value handed
    /// on with its object right after it is written `object.Method`.
    fn args_with_methods(&mut self, callee: &Callee, args: &[Value], seq: u64) -> Option<String> {
        // The object follows the function (pcall) or its handler (xpcall).
        let recv_at = match callee {
            Callee::Builtin { name } if matches!(name.as_str(), "pcall" | "ypcall") => 1,
            Callee::Builtin { name } if name == "xpcall" => 2,
            _ => return None,
        };
        let Some(Value::Func { kind: FuncKind::C | FuncKind::Builtin, name: Some(m), .. }) = args.first() else { return None };
        if !is_ident(m) || self.known_global(m) || !method_receiver(args.get(recv_at), m) {
            return None;
        }
        let m = m.clone();
        let recv = self.val(&args[recv_at], seq);
        let mut parts = vec![format!("{}.{m}", recv.as_prefix())];
        let rest = self.args(&args[1..], seq);
        if !rest.is_empty() {
            parts.push(rest);
        }
        Some(parts.join(", "))
    }

    fn call_text(&mut self, callee: &Callee, self_: Option<&Value>, args: &[Value], seq: u64) -> String {
        if let Some(m) = self.method_by_value(callee, args) {
            let m = m.to_owned();
            let recv = self.val(&args[0], seq);
            let a = self.args(&args[1..], seq);
            return format!("{}:{m}({a})", recv.as_prefix());
        }
        let (c, _method) = self.callee_expr(callee, self_, seq);
        let a = match self.args_with_methods(callee, args, seq) {
            Some(a) => a,
            None => self.args(args, seq),
        };
        if let Some((f, selfx)) = c.split_once('\u{3}') {
            if a.is_empty() { format!("{f}({selfx})") } else { format!("{f}({selfx}, {a})") }
        } else {
            format!("{c}({a})")
        }
    }

    /// The statement for one event (None: nothing to show).
    fn stmt_for(&mut self, e: &Event, idx: Option<usize>, kind: &EventKind, allow_def: bool) -> Option<Stmt> {
        // A table the call returns (setmetatable(t, mt) is t) is bound as
        // its result, not as an argument.
        let mut ret_vids: Vec<Vid> = Vec::new();
        if let EventKind::Call { ret: Some(r), callee, .. } = kind {
            let gives_arg = matches!(callee_name(callee), Some("setmetatable" | "setrawmetatable" | "table.freeze" | "setreadonly" | "make_readonly" | "make_writeable"));
            let r: &[Value] = if gives_arg { r } else { &[] };
            for v in r.iter() {
                if let Value::Table { vid, .. } | Value::Ref { vid } = v {
                    ret_vids.push(*vid);
                }
            }
        }
        let callee = match kind {
            EventKind::Call { callee, .. } => callee_name(callee).map(str::to_string),
            _ => None,
        };
        let saved = std::mem::replace(&mut self.cur_ret, ret_vids);
        let saved_callee = std::mem::replace(&mut self.cur_callee, callee);
        let st = self.stmt_for_inner(e, idx, kind, allow_def);
        self.cur_ret = saved;
        self.cur_callee = saved_callee;
        st
    }

    fn stmt_for_inner(&mut self, e: &Event, idx: Option<usize>, kind: &EventKind, allow_def: bool) -> Option<Stmt> {
        let seq = e.seq;
        let mk = |code: String, comment: String, simple: bool| Stmt { seq, code, comment, simple, bodies: Vec::new() };
        match kind {
            EventKind::GlobalRead { name, value } => {
                let probe = matches!(value, Value::Nil);
                let noisy = !probe && (super::names::STD_GLOBALS.contains(&name.as_str()) || self.opts.executor_names.iter().any(|n| n == name));
                if noisy && self.opts.reads != ReadsMode::All {
                    return None;
                }
                if !self.read_once(format!("g:{name}")) {
                    return None;
                }
                Some(Stmt::comment_only(seq, self.finish_comment(e, vec![format!("reads global {name} --> {}", summarize(value, 60))])))
            }
            EventKind::ImportRead { path, value } => {
                // A value a later statement uses (`workspace.ChildAdded`,
                // connected right after) is bound here, where it was read.
                if allow_def && !path.is_empty() && path.iter().all(|p| is_ident(p)) && matches!(value, Value::Userdata { .. }) {
                    let (keys, derivable) = self.keys_of(value);
                    if !keys.is_empty() {
                        let last = path.last().map(String::as_str).unwrap_or("");
                        let hint = if sanitize(last).is_empty() { Self::value_hint(value).unwrap_or_else(|| "value".into()) } else { lower_first(&sanitize(last)) };
                        let p = path.join(".");
                        match self.def_or_ref(&keys, derivable, &hint, false) {
                            Some(Decision::Local(n)) => return Some(mk(format!("local {n} = {p}"), self.finish_comment(e, vec![]), false)),
                            Some(Decision::R(n)) => return Some(mk(format!("R.{n} = {p}"), self.finish_comment(e, vec![]), false)),
                            _ => {}
                        }
                    }
                }
                let probe = matches!(value, Value::Nil);
                let root = path.first().map(String::as_str).unwrap_or("");
                let noisy = !probe && (super::names::STD_GLOBALS.contains(&root) || self.opts.executor_names.iter().any(|n| n == root));
                if noisy && self.opts.reads != ReadsMode::All {
                    return None;
                }
                let p = path.join(".");
                if !self.read_once(format!("i:{p}")) {
                    return None;
                }
                Some(Stmt::comment_only(seq, self.finish_comment(e, vec![format!("reads {p} --> {}", summarize(value, 60))])))
            }
            EventKind::GlobalWrite { name, value } => {
                let v = self.val(value, seq);
                // `R` is the log's own table: a script global of that name goes through getfenv().
                let code = if is_ident(name) && name != "R" { format!("{name} = {}", v.s) } else { format!("getfenv()[{}] = {}", lua_string(name), v.s) };
                Some(mk(code, self.finish_comment(e, vec![]), true))
            }
            EventKind::EnvRead { table, key, value } => {
                let t = self.env_table(table, seq);
                let k = self.key_access(key, seq);
                // A value a later statement uses (`mt.__namecall`, called
                // right after) is bound here, where it was read.
                let (keys, derivable) = self.keys_of(value);
                if allow_def && !keys.is_empty() && matches!(value, Value::Func { .. } | Value::Table { .. } | Value::Userdata { .. }) {
                    let hint = match key {
                        Value::Str { s, .. } if !sanitize(s.trim_start_matches('_')).is_empty() => sanitize(s.trim_start_matches('_')),
                        _ => Self::value_hint(value).unwrap_or_else(|| "value".into()),
                    };
                    match self.def_or_ref(&keys, derivable, &hint, false) {
                        Some(Decision::Local(n)) => return Some(mk(format!("local {n} = {}{}", t.as_prefix(), k), self.finish_comment(e, vec![]), false)),
                        Some(Decision::R(n)) => return Some(mk(format!("R.{n} = {}{}", t.as_prefix(), k), self.finish_comment(e, vec![]), false)),
                        _ => {}
                    }
                }
                if !self.read_once(format!("e:{}{}", t.s, k)) {
                    return None;
                }
                Some(Stmt::comment_only(seq, self.finish_comment(e, vec![format!("reads {}{} --> {}", t.s, k, summarize(value, 60))])))
            }
            EventKind::EnvWrite { table, key, value } => {
                let t = self.env_table(table, seq);
                let k = self.key_access(key, seq);
                let v = self.val(value, seq);
                Some(mk(format!("{}{} = {}", t.s, k, v.s), self.finish_comment(e, vec![]), true))
            }
            EventKind::Iterate { table, entries } => {
                let t = self.env_table(table, seq);
                Some(mk(format!("for _ in pairs({}) do end", t.s), self.finish_comment(e, vec![format!("iterates {entries} entries")]), true))
            }
            EventKind::Index { target, key, value } => {
                let t = self.val(target, seq);
                let mm_read = self.mm_runs(target, "__index");
                let access = format!("{}{}", t.as_prefix(), if mm_read { mm_member(key) } else { member(key) });
                let (keys, derivable) = self.keys_of(value);
                let bind = allow_def && !keys.is_empty() && !matches!(value, Value::Ref { .. });
                let d = if bind {
                    // Named after what was read: `Players.LocalPlayer` is
                    // LocalPlayer, `RunService.Heartbeat` is heartbeat.
                    let by_key = sanitize(key);
                    let hint = match value {
                        Value::Instance { class, .. } if !by_key.is_empty() && is_ident(key) => if *class == by_key { super::names::same_as_global(&by_key) } else { by_key },
                        v if ty_is_signal(v) && !by_key.is_empty() => lower_first(&by_key),
                        _ => Self::value_hint(value).unwrap_or(by_key),
                    };
                    self.def_or_ref(&keys, derivable, &hint, false)
                } else {
                    None
                };
                let comment = self.finish_comment(e, vec![]);
                match d {
                    Some(Decision::Local(n)) => Some(mk(format!("local {n} = {access}"), comment, false)),
                    Some(Decision::R(n)) => Some(mk(format!("R.{n} = {access}"), comment, false)),
                    // proxy.Key ran the script's __index: replaying it must
                    // read it again (the body is in the metamethod).
                    _ if mm_read => Some(mk(format!("local _ = {access}"), comment, true)),
                    _ => {
                        let what = instance_desc(target);
                        if !self.read_once(format!("x:{what}.{key}")) {
                            return None;
                        }
                        // By the name the .lua gave the object (a folder made
                        // with Instance.new, a signal or connection bound
                        // earlier), not "(nil)" or "#id".
                        let named = !t.s.is_empty() && !t.s.starts_with("(nil") && !t.s.contains("--[[") && t.s.len() <= 80
                            && match target {
                                Value::Instance { path, .. } => path.is_empty() || (path.len() == 1 && matches!(path[0].via, SegVia::NilParent)),
                                Value::Userdata { .. } | Value::Signal { .. } | Value::Conn { .. } | Value::Table { .. } | Value::Ref { .. } => true,
                                _ => false,
                            };
                        let shown = if named { t.s.clone() } else { what };
                        let mut c = self.line_comment(e);
                        if !c.is_empty() {
                            c.push(' ');
                        }
                        c.push_str(&format!("reads {}{} --> {}", shown, member(key), summarize(value, 60)));
                        Some(Stmt::comment_only(seq, c))
                    }
                }
            }
            EventKind::NewIndex { target, key, value, old } => {
                let t = self.val(target, seq);
                let v = self.val(value, seq);
                let mut extra = Vec::new();
                if let Some(o) = old {
                    extra.push(format!("was {}", summarize(o, 40)));
                }
                if let Value::Instance { class, .. } = target {
                    extra.insert(0, class.clone());
                }
                let k = if self.mm_runs(target, "__newindex") { mm_member(key) } else { member(key) };
                let mut st = mk(format!("{}{} = {}", t.as_prefix(), k, v.s), self.finish_comment(e, extra), true);
                st.bodies = std::mem::take(&mut self.bodies);
                if !st.bodies.is_empty() {
                    st.simple = false;
                }
                Some(st)
            }
            EventKind::Call { callee, self_, args, ret, api } => {
                // A sink the log saw without the call that made it (the
                // worker's "outside a logged call"): a comment, not a call.
                if let (Some(a), true) = (api, e.note.as_deref() == Some(ORPHAN_NOTE)) {
                    let what = match callee {
                        Callee::Builtin { name } => name.as_str(),
                        _ => "call",
                    };
                    return Some(Stmt::comment_only(seq, self.finish_comment(e, vec![format!("{what}: {}", api_text(a))])));
                }
                if let Some(&(ri, pos)) = idx.and_then(|i| self.an.read_arg.get(&i)) {
                    if let EventKind::Index { target, key, .. } = &self.log.events[ri].kind {
                        let t = self.val(target, seq);
                        self.arg_override = Some((pos, format!("{}{}", t.as_prefix(), member(key))));
                    }
                }
                let mut call = self.call_text(callee, self_.as_ref(), args, seq);
                self.arg_override = None;
                let load = idx.and_then(|i| self.an.partner.get(&i)).map(|&j| &self.log.events[j]);
                let mut extra: Vec<String> = Vec::new();
                // getfenv(2) inside a function is its caller's env: the .lua
                // runs it at another depth (getfenv(2) at its top level is an
                // error), so it asks for the script's env, which it gave.
                let gives_env = match ret.as_deref() {
                    Some([Value::Table { vid, .. } | Value::Ref { vid }, ..]) => self.an.fenv_vids.contains(vid),
                    _ => false,
                };
                if callee_name(callee) == Some("getfenv") && e.errored.is_none() && gives_env {
                    if let Some(Value::Num { v }) = args.first() {
                        if *v >= 2.0 && v.fract() == 0.0 {
                            call = "getfenv()".into();
                            extra.push(format!("getfenv({}) in the script: its caller's env, the script's own", *v as i64));
                        }
                    }
                }
                if let Callee::Method { class, through_hook, .. } = callee {
                    // A remote's class and path are in the code itself; only
                    // what Rove did with it is worth a comment.
                    if matches!(class.as_str(), "BindableEvent" | "BindableFunction") {
                        extra.push(class.clone());
                    }
                    if *through_hook {
                        extra.push("through your __namecall hook".into());
                    }
                }
                if let Some(m) = idx.and_then(|i| self.an.rethrown.get(&i)) {
                    extra.push(format!("raised again right after as {} by the obfuscator's wrapper: the same error, shown once", summarize(&Value::Str { s: m.clone(), len: m.len() as u64, cut: false, sha256: None, taint: None, redacted: None, bin: false }, 60)));
                }
                if let Callee::GameFunc { name, script, line } = callee {
                    extra.push(format!(
                        "game function {}{}",
                        name.as_deref().unwrap_or("?"),
                        script.as_deref().map(|s| format!(" from {s}:{line}")).unwrap_or_default()
                    ));
                }
                match api {
                    Some(ApiDetail::Remote { outcome, reply: None, .. }) if outcome == "called" => {}
                    Some(a) => extra.push(api_text(a)),
                    None => {}
                }
                // A hook whose replacement never ran: its body is empty because nothing called it.
                if callee_name(callee).is_some_and(|n| matches!(n, "hookfunction" | "hookmetamethod" | "replaceclosure")) {
                    let quiet = args.iter().skip(1).find_map(|v| match v {
                        Value::Func { vid, kind: FuncKind::Script | FuncKind::LoadedChunk { .. }, .. } if !self.an.func_group.contains_key(vid) => Some(*vid),
                        _ => None,
                    });
                    if let Some(vid) = quiet {
                        extra.push(
                            match self.an.hook_ran.get(&vid).copied().flatten() {
                                Some(true) => "the hook ran, with no logged calls inside",
                                Some(false) => "the hook never ran while logged",
                                None => "no logged calls inside the hook",
                            }
                            .into(),
                        );
                    }
                }
                // A function handed to pcall shown empty: it ran, and
                // nothing in it was logged.
                // (task.spawn / task.delay are Spawn events: their thread says.)
                if callee_name(callee).is_some_and(|n| matches!(n, "pcall" | "xpcall" | "ypcall")) {
                    let quiet = args.first().is_some_and(|v| matches!(v, Value::Func { vid, kind: FuncKind::Script | FuncKind::LoadedChunk { .. }, .. } if !self.an.func_group.contains_key(vid) && !self.an.chunk_roots.contains(vid)));
                    if quiet {
                        extra.push("the function ran, with no logged calls".into());
                    }
                }
                if let Some(EventKind::Load { chunk, origin, size, sha256, ok, error }) = load.map(|l| &l.kind) {
                    let mut s = format!("chunk {chunk}: {} sha256:{} from {}", literal::human_bytes(*size), literal::short_sha(sha256), origin_text(origin));
                    if !ok {
                        s.push_str(&format!(", failed: {}", error.as_deref().unwrap_or("?")));
                    }
                    extra.push(s);
                }
                // Bind the results a later statement uses.
                let mut binds: Vec<Option<Decision>> = Vec::new();
                let mut bind_ids: Vec<u32> = Vec::new();
                let mut was_ref = false;
                if let (true, Some(r)) = (allow_def, ret) {
                    let base = callee_name(callee).unwrap_or("");
                    for (pos, rv) in r.iter().enumerate().take(8) {
                        let (keys, derivable) = self.keys_of(rv);
                        if keys.is_empty() || matches!(rv, Value::Ref { .. }) {
                            binds.push(None);
                            continue;
                        }
                        let hint = match (rv, base) {
                            // Named for what it makes, not its later Name.
                            (_, "Instance.new") => match args.first() {
                                Some(Value::Str { s, .. }) => lower_first(s),
                                _ => "inst".into(),
                            },
                            (Value::Instance { .. }, "GetService") => Self::value_hint(rv).unwrap_or_default(),
                            // TweenService:Create makes a Tween (a host userdata here).
                            (Value::Instance { .. } | Value::Userdata { .. }, "Create")
                                if matches!(callee, Callee::Method { class, .. } if class == "TweenService") =>
                            {
                                "tween".into()
                            }
                            (Value::Instance { class, .. }, "Create") => lower_first(class),
                            // Named for the call that made it (a clone is not its original).
                            (Value::Instance { .. }, _) => call_hint(base).map(str::to_string).or_else(|| Self::value_hint(rv)).unwrap_or_default(),
                            (_, "Drawing.new") => match args.first() {
                                Some(Value::Str { s, .. }) => format!("{}Drawing", lower_first(s)),
                                _ => "drawing".into(),
                            },
                            (Value::Func { kind: FuncKind::LoadedChunk { chunk }, .. }, _) => format!("chunk{chunk}"),
                            // A table whose metatable runs functions is a proxy.
                            (_, "setmetatable") => match args.get(1) {
                                Some(Value::Table { hash, .. }) if hash.iter().any(|(_, v)| matches!(v, Value::Func { .. })) => "proxy".into(),
                                _ => "tbl".into(),
                            },
                            _ => call_hint(base).map(str::to_string).or_else(|| Self::value_hint(rv)).unwrap_or_else(|| {
                                let l = lower_first(base);
                                if l.is_empty() { "result".into() } else { l }
                            }),
                        };
                        let hint = if pos > 0 && hint == "result" { format!("result{}", pos + 1) } else { hint };
                        let d = self.def_or_ref(&keys, derivable, &hint, false);
                        if d.is_none() {
                            was_ref = true;
                        } else if let Some(id) = self.last_def {
                            bind_ids.push(id);
                        }
                        binds.push(d);
                    }
                }
                let names: Vec<Option<(bool, String)>> = binds
                    .iter()
                    .map(|d| match d {
                        Some(Decision::Local(n)) => Some((true, n.clone())),
                        Some(Decision::R(n)) => Some((false, n.clone())),
                        _ => None,
                    })
                    .collect();
                let last = names.iter().rposition(|n| n.is_some());
                let unbound_ret = ret.as_ref().filter(|r| !r.is_empty() && last.is_none());
                if let Some(r) = unbound_ret {
                    // A nil result is worth saying too (GetService of a
                    // service the place does not have).
                    extra.push(format!("--> {}", r.iter().take(4).map(|v| summarize(v, 40)).collect::<Vec<_>>().join(", ")));
                }
                let method = match callee {
                    Callee::Method { method, .. } => method.as_str(),
                    _ => "",
                };
                let mut bodies = std::mem::take(&mut self.bodies);
                // The folded Load's flags (remote code, obfuscated) show on the call.
                let merged;
                let shown = match load {
                    Some(l) if l.flags.iter().any(|f| !e.flags.contains(f)) => {
                        let mut m = e.clone();
                        m.flags.extend(l.flags.iter().copied().filter(|f| !e.flags.contains(f)));
                        merged = m;
                        &merged
                    }
                    _ => e,
                };
                // setfenv(f, env) never runs f: the script called it itself
                // (a call of its own function the log does not have). The
                // .lua calls it right there, so replaying it runs its body.
                let call_here = last.is_none()
                    && callee_name(callee) == Some("setfenv")
                    && match args.first() {
                        // Not when a later event hands the function on
                        // (pcall(f), a Connect): that one runs it in the replay.
                        Some(Value::Func { vid, .. }) if self.an.func_last_use.get(vid).is_some_and(|&s| s > seq) => false,
                        Some(Value::Func { vid, kind: FuncKind::Script, .. }) => self
                            .an
                            .func_group
                            .get(vid)
                            .is_some_and(|g| self.an.groups[*g].tids.iter().any(|t| self.an.thread_events.contains_key(t))),
                        _ => false,
                    };
                if call_here {
                    extra.push("called here for replay: the script called it itself later, a call the log does not have".into());
                }
                let comment = self.finish_comment(shown, extra);
                // Code the log only has as size + sha256 compiles to nothing: replaying gets a
                // function that does nothing, never a nil to call (E2 #11).
                let call = if last.is_some() && matches!(callee_name(callee), Some("loadstring" | "load")) && matches!(args.first(), Some(Value::Code { .. })) {
                    format!("{call} or function() end")
                } else {
                    call
                };
                let code = match last {
                    // getgenv() / getrenv() kept in no local: the env reads and
                    // writes that follow say `getgenv().X` themselves.
                    None if bodies.is_empty()
                        && e.flags.is_empty()
                        && matches!(callee, Callee::Executor { name, .. } if matches!(name.as_str(), "getgenv" | "getrenv"))
                        && args.is_empty() =>
                    {
                        return None;
                    }
                    None => {
                        // getfenv(n) whose result the log does not have (the
                        // VM threw it away): nothing to replay, same count.
                        if callee_name(callee) == Some("getfenv")
                            && bodies.is_empty()
                            && e.flags.is_empty()
                            && e.errored.is_none()
                            && ret.as_ref().is_none_or(|r| r.is_empty())
                            && args.iter().all(|a| matches!(a, Value::Num { .. }))
                        {
                            if self.mode == Mode::Print {
                                self.getfenv_again += 1;
                            }
                            return None;
                        }
                        // getfenv(1) again: the env the .lua already named.
                        let env_getter = matches!(callee_name(callee), Some("getfenv" | "getgenv" | "getrenv" | "getreg"));
                        if was_ref && env_getter && bodies.is_empty() && e.flags.is_empty() {
                            let named = ret.as_ref().and_then(|r| r.first()).map(|v| self.val(v, seq).s).filter(|n| is_ident(n));
                            // getfenv again for the env the .lua already named:
                            // an obfuscator's VM asks for it on every global
                            // (thousands of times); left out, counted in the
                            // summary.
                            if named.is_some() && callee_name(callee) == Some("getfenv") && e.errored.is_none() {
                                if self.mode == Mode::Print {
                                    self.getfenv_again += 1;
                                }
                                return None;
                            }
                            if let Some(n) = named {
                                let mut c = self.line_comment(e);
                                if !c.is_empty() {
                                    c.push(' ');
                                }
                                c.push_str(&format!("{} --> {n}, the same table", literal::comment_text(&call, 160)));
                                return Some(Stmt::comment_only(seq, c));
                            }
                        }
                        if was_ref && PURE_GETTERS.contains(&method) && bodies.is_empty() {
                            let mut c = self.line_comment(e);
                            if !c.is_empty() {
                                c.push(' ');
                            }
                            let _ = std::mem::take(&mut bodies);
                            c.push_str(&format!("again: {}", literal::comment_text(&call, 160)));
                            return Some(Stmt::comment_only(seq, c));
                        }
                        if call_here { format!("{call}()") } else { call }
                    }
                    Some(last) => {
                        let slots = &names[..=last];
                        // `local old; old = hookfunction(f, function(...) return old(...) end)`:
                        // the bodies use the names, so they are declared first.
                        let self_ref = self.mode == Mode::Print && bind_ids.iter().any(|id| self.plan.self_ref.contains(id));
                        if slots.iter().all(|n| matches!(n, Some((true, _)))) {
                            let l: Vec<&str> = slots.iter().map(|n| n.as_ref().unwrap().1.as_str()).collect();
                            if self_ref {
                                format!("local {0}; {0} = {call}", l.join(", "))
                            } else {
                                format!("local {} = {call}", l.join(", "))
                            }
                        } else {
                            let locals: Vec<&str> = slots.iter().filter_map(|n| n.as_ref().filter(|x| x.0).map(|x| x.1.as_str())).collect();
                            let targets: Vec<String> = slots
                                .iter()
                                .map(|n| match n {
                                    Some((true, n)) => n.clone(),
                                    Some((false, n)) => format!("R.{n}"),
                                    None => "_".into(),
                                })
                                .collect();
                            if locals.is_empty() {
                                format!("{} = {call}", targets.join(", "))
                            } else {
                                format!("local {}; {} = {call}", locals.join(", "), targets.join(", "))
                            }
                        }
                    }
                };
                let simple = last.is_none() && bodies.is_empty();
                Some(Stmt { seq, code, comment, simple, bodies })
            }
            EventKind::Spawn { how, child, func, delay_s, args } => {
                let partner = idx.and_then(|i| self.an.partner.get(&i)).map(|&j| &self.log.events[j]);
                let used_name = partner.and_then(|p| match &p.kind {
                    EventKind::Call { callee, .. } => callee_name(callee).map(str::to_string),
                    _ => None,
                });
                let group = idx
                    .and_then(|i| self.an.owner.get(&i))
                    .and_then(|gs| gs.iter().copied().find(|g| self.an.groups[*g].tids.contains(child) && !self.rendered_groups.contains(g)));
                let (params, vararg) = match func {
                    Value::Func { params, vararg, .. } => (params.clone(), *vararg),
                    _ => (Vec::new(), false),
                };
                let fname = match func {
                    Value::Func { name: Some(n), .. } => Some(n.clone()),
                    _ => None,
                };
                let args_s = self.args(args, seq);
                let mut extra = vec![format!("thread {child}")];
                if let Some(n) = &fname {
                    extra.push(format!("function {n}"));
                }
                let deep = self.depth >= MAX_DEPTH;
                let body_ix = self.bodies.len();
                let marker = |ix: usize| format!("{BODY_OPEN}{ix}{BODY_CLOSE}");
                let block_like = matches!(how, SpawnHow::Actor | SpawnHow::Callback | SpawnHow::Root);
                if let Some(g) = group.filter(|_| !self.flat) {
                    self.rendered_groups.insert(g);
                    if deep {
                        self.bodies.push(Body::Flat { groups: vec![g] });
                    } else if block_like {
                        self.bodies.push(Body::Do { groups: vec![g] });
                    } else {
                        self.bodies.push(Body::Func { groups: vec![g], depth_note: None });
                    }
                } else {
                    // A thread that never ran (a task.delay that never fired,
                    // a coroutine never resumed: no events, never ended) says
                    // so; not just empty.
                    let never = self.log.threads.iter().find(|t| t.tid == *child).is_some_and(|t| matches!(t.ended, None | Some(ThreadResult::StillRunning)))
                        && !self.an.thread_events.get(child).is_some_and(|l| !l.is_empty());
                    self.bodies.push(Body::Empty(if self.flat {
                        "body not shown after the cut".into()
                    } else if never {
                        "never ran".into()
                    } else {
                        "no logged calls".into()
                    }));
                }
                let fexpr = format!("function({}){}end", param_list(&params, vararg), marker(body_ix));
                let with_args = |f: &str| if args_s.is_empty() { f.to_string() } else { format!("{f}, {args_s}") };
                let d = delay_s.map(num).unwrap_or_else(|| "0".into());
                let mut code = match how {
                    SpawnHow::TaskSpawn => format!("{}({})", used_name.as_deref().filter(|n| is_dotted(n)).unwrap_or("task.spawn"), with_args(&fexpr)),
                    SpawnHow::TaskDefer => format!("task.defer({})", with_args(&fexpr)),
                    SpawnHow::TaskDelay => format!("task.delay({d}, {})", with_args(&fexpr)),
                    SpawnHow::Spawn => format!("spawn({fexpr})"),
                    SpawnHow::Delay => format!("delay({d}, {fexpr})"),
                    SpawnHow::CoroutineCreate => format!("coroutine.create({fexpr})"),
                    SpawnHow::CoroutineWrap => format!("coroutine.wrap({fexpr})"),
                    SpawnHow::Actor | SpawnHow::Callback | SpawnHow::Root => {
                        extra.push(match how {
                            SpawnHow::Actor => "runs in an actor".into(),
                            SpawnHow::Callback => "callback".into(),
                            _ => "root".into(),
                        });
                        format!("do{}end", marker(body_ix))
                    }
                };
                if deep {
                    extra.insert(0, format!("{} (nested deeper than {MAX_DEPTH}: shown flat)", how_text(*how)));
                    code = marker(body_ix);
                }
                // Bind the thread / wrapped function if a later statement uses it.
                let mut keys = vec![VKey::Tid(*child)];
                if let Some(EventKind::Call { ret: Some(r), .. }) = partner.map(|p| &p.kind) {
                    if let Some(rv) = r.first() {
                        for k in self.keys_of(rv).0 {
                            if !keys.contains(&k) {
                                keys.push(k);
                            }
                        }
                    }
                }
                let hint = match how {
                    SpawnHow::CoroutineCreate => "co",
                    SpawnHow::CoroutineWrap => "wrapped",
                    _ => "thread",
                };
                let dd = if allow_def && !block_like && !deep { self.def_or_ref(&keys, false, hint, false) } else { None };
                match dd {
                    Some(Decision::Local(n)) => code = self.local_def(&n, &code),
                    Some(Decision::R(n)) => code = format!("R.{n} = {code}"),
                    _ => {}
                }
                let bodies = std::mem::take(&mut self.bodies);
                Some(Stmt { seq, code, comment: self.finish_comment(e, extra), simple: false, bodies })
            }
            EventKind::Connect { signal, how, func, conn } => {
                let partner = idx.and_then(|i| self.an.partner.get(&i)).map(|&j| &self.log.events[j]);
                let (owner_e, event_name) = match signal {
                    Value::Signal { owner, event } => (Some(owner.as_ref()), event.clone()),
                    _ => (None, String::new()),
                };
                let target = match (how, owner_e) {
                    (ConnectHow::Callback { .. }, Some(o)) => self.val(o, seq),
                    _ => self.val(signal, seq),
                };
                let f = self.val(func, seq);
                let mut code = match how {
                    ConnectHow::Connect => format!("{}:Connect({})", target.as_prefix(), f.s),
                    ConnectHow::Once => format!("{}:Once({})", target.as_prefix(), f.s),
                    ConnectHow::ConnectParallel => format!("{}:ConnectParallel({})", target.as_prefix(), f.s),
                    ConnectHow::Callback { member: m } => format!("{}{} = {}", target.as_prefix(), member(m), f.s),
                };
                if !matches!(how, ConnectHow::Callback { .. }) && allow_def {
                    let mut keys = self.keys_of(conn).0;
                    if let Some(EventKind::Call { ret: Some(r), .. }) = partner.map(|p| &p.kind) {
                        if let Some(rv) = r.first() {
                            for k in self.keys_of(rv).0 {
                                if !keys.contains(&k) {
                                    keys.push(k);
                                }
                            }
                        }
                    }
                    if !keys.is_empty() {
                        let hint = if event_name.is_empty() { "conn".to_string() } else { format!("{}Conn", lower_first(&event_name)) };
                        match self.def_or_ref(&keys, false, &hint, false) {
                            Some(Decision::Local(n)) => code = self.local_def(&n, &code),
                            Some(Decision::R(n)) => code = format!("R.{n} = {code}"),
                            _ => {}
                        }
                    }
                }
                let bodies = std::mem::take(&mut self.bodies);
                let mut extra = Vec::new();
                let (has_body, mut runs) = match func {
                    Value::Func { vid, .. } | Value::Ref { vid } => {
                        (self.an.func_group.contains_key(vid), self.an.func_runs.get(vid).copied().unwrap_or(0))
                    }
                    _ => (false, 0),
                };
                // OnInvoke runs on the invoker's thread (no thread of its own
                // to count): it ran once per later :Invoke of its object.
                if let (ConnectHow::Callback { member }, Some(Value::Instance { iref, .. })) = (how, owner_e) {
                    if member == "OnInvoke" {
                        runs += self
                            .log
                            .events
                            .iter()
                            .filter(|x| x.seq > e.seq)
                            .filter(|x| matches!(&x.kind, EventKind::Call { callee: Callee::Method { method, .. }, self_: Some(Value::Instance { iref: r, .. }), .. } if method == "Invoke" && r == iref))
                            .count() as u32;
                    }
                }
                if !has_body {
                    extra.push(match runs {
                        0 => "handler never ran".to_string(),
                        1 => "the handler ran once, with no logged calls".to_string(),
                        n => format!("the handler ran {n} times, with no logged calls"),
                    });
                }
                Some(Stmt { seq, code, comment: self.finish_comment(e, extra), simple: false, bodies })
            }
            EventKind::Resume { child, args } => {
                let a = self.args(args, seq);
                let t = self.named_or(&[VKey::Tid(*child)], format!("thread {child}"));
                let wrap = self.an.how.get(child) == Some(&SpawnHow::CoroutineWrap);
                let code = if wrap {
                    format!("{}({a})", t.as_prefix())
                } else if a.is_empty() {
                    format!("coroutine.resume({})", t.s)
                } else {
                    format!("coroutine.resume({}, {a})", t.s)
                };
                Some(mk(code, self.finish_comment(e, vec![format!("resumes thread {child}")]), true))
            }
            EventKind::Yield { values } => {
                let a = self.args(values, seq);
                Some(mk(format!("coroutine.yield({a})"), self.finish_comment(e, vec![]), true))
            }
            EventKind::Load { chunk, origin, size, sha256, ok, error } => {
                let mut s = format!("loads chunk {chunk}: {} sha256:{} from {}", literal::human_bytes(*size), literal::short_sha(sha256), origin_text(origin));
                if !ok {
                    s.push_str(&format!(", failed: {}", error.as_deref().unwrap_or("?")));
                }
                Some(Stmt::comment_only(seq, self.finish_comment(e, vec![s])))
            }
            EventKind::Error { message, uncaught, traceback_line } => {
                // One line: where, what, and the message's first line (the
                // traceback is in the timeline).
                let first = message.lines().next().unwrap_or("").trim();
                let mut s = String::new();
                if e.caller.line > 0 {
                    s.push_str(&format!("L{} ", e.caller.line));
                }
                if *uncaught {
                    s.push_str(&format!("!! error (uncaught, thread {} ended): {first}", e.tid));
                } else {
                    s.push_str(&format!("!! error: {first}"));
                }
                if let Some(l) = traceback_line {
                    s.push_str(&format!(" (at line {l})"));
                }
                Some(Stmt::comment_only(seq, s))
            }
            EventKind::ThreadEnd { result } => {
                let s = match result {
                    ThreadResult::Returned { values } if values.is_empty() => return None,
                    ThreadResult::Returned { values } => {
                        format!("thread {} returned {}", e.tid, values.iter().take(4).map(|v| summarize(v, 40)).collect::<Vec<_>>().join(", "))
                    }
                    // Said by its Error line already.
                    ThreadResult::Errored { .. } => return None,
                    ThreadResult::Killed => format!("thread {} was cancelled", e.tid),
                    ThreadResult::StillRunning => format!("thread {} still running when the log ended", e.tid),
                };
                Some(Stmt::comment_only(seq, self.finish_comment(e, vec![s])))
            }
            EventKind::HookRun { hook, method, from_game, from_script, passed_through } => {
                let s = format!(
                    "your hook #{hook}{} ran {} times from game code, {} from this script, {} passed through",
                    method.as_deref().map(|m| format!(" ({m})")).unwrap_or_default(),
                    from_game,
                    from_script,
                    passed_through
                );
                Some(Stmt::comment_only(seq, self.finish_comment(e, vec![s])))
            }
            EventKind::Repeat { site, of, n, first_seq, varied, .. } => {
                let inner = self.stmt_for(e, None, of, false)?;
                Some(collapse::repeat_stmt(inner, *n, site.line, *first_seq, of, *varied))
            }
        }
    }

    // -------------------------------------------------------------- emission

    /// Past the statement cap (both passes, counted the same way, so the
    /// plan stops where the print stops) or the byte cap (print only; the
    /// plan then covers more, which is harmless).
    fn take_cut(&mut self, seq: u64) -> bool {
        // The flagged events after the cut are always shown (they are few:
        // `caps.flagged`), whatever the statement cap left.
        if self.flat {
            return false;
        }
        if self.out.cut_at.is_some() {
            return true;
        }
        let bytes = self.mode == Mode::Print && self.out.bytes >= self.opts.max_bytes;
        if self.out.stmts >= self.opts.max_statements || bytes {
            self.out.cut_at = Some(seq);
            return true;
        }
        false
    }

    pub fn render_event(&mut self, e: &Event, idx: Option<usize>) {
        if self.take_cut(e.seq) {
            return;
        }
        #[cfg(test)]
        {
            self.dbg_seq = e.seq;
        }
        if let EventKind::Repeat { of, n, first: Some(first), site, first_seq, varied, .. } = &e.kind {
            self.bodies.clear();
            let f = self.stmt_for(e, None, first, false);
            let l = self.stmt_for(e, None, of, false);
            let pre = std::mem::take(&mut self.pre);
            for p in pre {
                self.emit(p);
            }
            if let (Some(f), Some(l)) = (f, l) {
                if self.bodies.is_empty() {
                    // Both passes take the same branch: rendering the Repeat
                    // again below makes binding calls the other branch does
                    // not. The plan decides.
                    match self.mode {
                        Mode::Plan => {
                            let joined = self.emit_run(f, l, *n);
                            self.plan.run_hits.push(joined);
                            if joined {
                                return;
                            }
                        }
                        Mode::Print => {
                            let joined = self.plan.run_hits.get(self.run_ix).copied().unwrap_or(false);
                            self.run_ix += 1;
                            if joined {
                                let last = l.clone();
                                if !self.emit_run(f, l, *n) {
                                    // Not a loop with the print's names: the
                                    // last turn, with its count.
                                    let st = collapse::repeat_stmt(last, *n, site.line, *first_seq, of, *varied);
                                    self.emit(st);
                                }
                                return;
                            }
                        }
                    }
                }
            }
            self.bodies.clear();
        }
        let saved_owned = std::mem::take(&mut self.owned);
        if let Some(gs) = idx.and_then(|i| self.an.owner.get(&i)) {
            self.owned = gs.clone();
        }
        self.bodies.clear();
        self.stmt_defs.clear();
        let mut st = self.stmt_for(e, idx, &e.kind, true);
        self.owned = saved_owned;
        if !self.bodies.is_empty() {
            let b = std::mem::take(&mut self.bodies);
            if let Some(st) = st.as_mut() {
                if st.bodies.is_empty() {
                    st.bodies = b;
                    st.simple = false;
                }
            }
        }
        let pre = std::mem::take(&mut self.pre);
        for p in pre {
            self.emit(p);
        }
        let defs = std::mem::take(&mut self.stmt_defs);
        if let Some(st) = st {
            // A use recorded while this statement's bodies are written is a
            // use inside them.
            let before: Vec<(u32, usize)> = match self.mode {
                Mode::Plan if !st.bodies.is_empty() => defs.iter().map(|&id| (id, self.plan.refs[id as usize].len())).collect(),
                _ => Vec::new(),
            };
            self.emit(st);
            for (id, n) in before {
                if self.plan.refs[id as usize].len() > n {
                    self.plan.self_ref.insert(id);
                }
            }
        }
    }

    fn push_line(&mut self, text: String, seq: Option<u64>) {
        if self.mode == Mode::Plan {
            return;
        }
        let indent = "\t".repeat(self.depth.min(MAX_DEPTH + 1));
        let line = format!("{indent}{text}");
        self.out.bytes += line.len() + 1;
        if let Some(s) = seq {
            self.out.line_map.push((self.out.lines.len() as u32 + 1, s));
        }
        self.out.lines.push(line);
    }

    fn flush_pending(&mut self) {
        let mut out = Vec::new();
        if let Some(f) = self.out.pending.last_mut() {
            f.finish(&mut out);
        }
        self.write_emits(out);
    }

    /// Writes the statements the fold let go of (one statement each).
    fn write_emits(&mut self, emits: Vec<collapse::Emit>) {
        for em in emits {
            self.out.stmts += 1;
            let top = self.depth == 0;
            let start = self.out.lines.len();
            for (text, extra, seq) in em.lines {
                let text = if extra > 0 { format!("{}{text}", "\t".repeat(extra)) } else { text };
                self.push_line(text, seq);
            }
            if top && self.mode == Mode::Print {
                self.out.top_ranges.push((start, self.out.lines.len().saturating_sub(1), em.seq));
            }
        }
    }

    /// A Repeat known to be a counted loop (its first and last turns): it
    /// joins the fold, so it continues the loop of the turns before it.
    /// false: not shown that way (render it as usual).
    fn emit_run(&mut self, first: Stmt, last: Stmt, n: u64) -> bool {
        let ok = |s: &Stmt| s.simple && s.bodies.is_empty() && !s.code.is_empty();
        if !ok(&first) || !ok(&last) || self.take_cut(first.seq) {
            return false;
        }
        let wrap = |c: String| if c.starts_with('(') { format!("do {c} end") } else { c };
        let f = collapse::Item { code: wrap(first.code), comment: first.comment, seq: first.seq };
        let l = collapse::Item { code: wrap(last.code), comment: last.comment, seq: last.seq };
        let mut out = Vec::new();
        let done = self.out.pending.last_mut().is_some_and(|fold| fold.push_run(f, l, n, &mut out));
        self.write_emits(out);
        done
    }

    pub fn emit(&mut self, mut st: Stmt) {
        #[cfg(test)]
        {
            if super::tests::INJECT_BAD.with(|c| c.get()) == Some(st.seq) && self.mode == Mode::Print && !st.code.is_empty() {
                st.code.push_str(" = = (");
            }
        }
        if self.mode == Mode::Print && self.depth == 0 && self.fallback_bad.contains(&st.seq) {
            // Render it anyway (the bodies keep both passes in step), then
            // replace its lines with a marker.
            self.flush_pending();
            let lines = self.out.lines.len();
            let maps = self.out.line_map.len();
            let ranges = self.out.top_ranges.len();
            let seq = st.seq;
            let bytes = self.out.bytes;
            self.fallback_bad.remove(&seq);
            self.emit(st);
            self.flush_pending();
            self.fallback_bad.insert(seq);
            self.out.lines.truncate(lines);
            self.out.line_map.truncate(maps);
            self.out.top_ranges.truncate(ranges);
            self.out.bytes = bytes;
            self.push_line(format!("-- rove: could not render (seq {seq})"), Some(seq));
            self.out.top_ranges.push((lines, lines, seq));
            return;
        }
        if st.code.starts_with('(') {
            // `(x):f()` on a new line could continue the previous call.
            st.code = format!("do {} end", st.code);
        }
        // Repeated simple statements collapse into a loop (collapse::Fold).
        // Only the same statement with the same comment folds (a measured
        // wait aside): a flagged call never hides in an unflagged one.
        if st.simple && st.bodies.is_empty() {
            let mut out = Vec::new();
            if let Some(f) = self.out.pending.last_mut() {
                f.push(collapse::Item { code: st.code, comment: st.comment, seq: st.seq }, &mut out);
            }
            self.write_emits(out);
            return;
        }
        self.flush_pending();
        self.out.stmts += 1;
        let top = self.depth == 0;
        let start = self.out.lines.len();
        let comment = if st.comment.is_empty() { String::new() } else { format!(" -- {}", literal::comment_text(&st.comment, 400)) };
        if st.code.is_empty() {
            self.push_line(comment.trim_start().to_string(), Some(st.seq));
        } else if st.bodies.is_empty() {
            self.push_line(format!("{}{comment}", st.code), Some(st.seq));
        } else {
            let mut rest: &str;
            let mut first = true;
            let mut bodies: Vec<Option<Body>> = std::mem::take(&mut st.bodies).into_iter().map(Some).collect();
            let code = std::mem::take(&mut st.code);
            rest = code.as_str();
            while let Some(p) = rest.find(BODY_OPEN) {
                let head = &rest[..p];
                let q = rest[p..].find(BODY_CLOSE).map(|q| p + q).unwrap_or(rest.len());
                let ix: usize = rest[p + BODY_OPEN.len_utf8()..q].parse().unwrap_or(usize::MAX);
                let line = if first { format!("{head}{comment}") } else { head.to_string() };
                self.push_line(line, if first { Some(st.seq) } else { None });
                first = false;
                if let Some(b) = bodies.get_mut(ix).and_then(Option::take) {
                    self.emit_body(b);
                } else {
                    self.push_line("\t-- (body not shown)".into(), None);
                }
                rest = if q < rest.len() { &rest[q + BODY_CLOSE.len_utf8()..] } else { "" };
            }
            if !rest.is_empty() || !first {
                self.push_line(rest.to_string(), None);
            }
        }
        if top && self.mode == Mode::Print {
            self.out.top_ranges.push((start, self.out.lines.len().saturating_sub(1), st.seq));
        }
    }

    fn emit_body(&mut self, b: Body) {
        self.depth += 1;
        match b {
            Body::Func { groups, depth_note } => {
                let params = groups
                    .first()
                    .and_then(|g| match &self.an.groups[*g].func {
                        Some(Value::Func { params, vararg, .. }) => Some(params.len().min(20) as u32 + u32::from(*vararg)),
                        _ => None,
                    })
                    .unwrap_or(0);
                self.open_fn(params);
                if let Some(n) = depth_note {
                    self.push_line(format!("-- {n}"), None);
                }
                for g in groups {
                    self.render_group(g);
                }
                self.close_fn();
            }
            Body::Do { groups } => {
                self.open_block();
                for g in groups {
                    self.render_group(g);
                }
                self.close_block();
            }
            Body::Empty(note) => {
                self.push_line(format!("-- ({note})"), None);
            }
            Body::Flat { groups } => {
                self.depth -= 1;
                for g in groups {
                    self.render_group(g);
                }
                self.flush_pending();
                self.push_line("-- (end of the flattened body)".into(), None);
                self.depth += 1;
            }
        }
        self.depth -= 1;
    }

    pub fn render_group(&mut self, g: usize) {
        self.rendered_groups.insert(g);
        let group = &self.an.groups[g];
        let mut tids: Vec<u32> = group.tids.iter().copied().filter(|t| self.an.thread_events.contains_key(t)).collect();
        tids.sort_unstable();
        if tids.is_empty() {
            // Threads with no events that never ended never ran (a
            // task.delay that never fired, a coroutine never resumed).
            let never = !group.tids.is_empty()
                && group.tids.iter().all(|t| self.log.threads.iter().find(|x| x.tid == *t).is_some_and(|x| matches!(x.ended, None | Some(ThreadResult::StillRunning))));
            self.push_line(if never { "-- (never ran)".into() } else { "-- (no logged calls)".into() }, None);
            return;
        }
        // Each run is rendered on its own and captured (print pass): runs
        // that read the same are one, and a function whose runs differ gets
        // a run counter so replaying the .lua runs one per call, not all of
        // them every time.
        let print = self.mode == Mode::Print;
        self.flush_pending();
        let mut run_ids: Vec<Option<usize>> = Vec::with_capacity(tids.len());
        let mut texts: Vec<Captured> = Vec::new();
        let mut by_sig: HashMap<u64, usize> = HashMap::new();
        let mut real_thread: Vec<Option<u32>> = Vec::new();
        for (k, tid) in tids.iter().enumerate() {
            let mut sig = self.an.sig.get(tid).copied().unwrap_or(0);
            // What the run returned is part of what it did.
            if let Some(r) = self.an.run_ret.get(tid) {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{r:?}").hash(&mut h);
                sig ^= h.finish().rotate_left(17);
            }
            if k > 0 {
                if let Some(&id) = by_sig.get(&sig) {
                    run_ids.push(Some(id));
                    continue;
                }
                if by_sig.len() >= MAX_RUNS_SHOWN {
                    run_ids.push(None);
                    continue;
                }
            }
            let mark = self.mark();
            let (defs0, groups0) = (self.defs_made, self.rendered_groups.len());
            if let Some(label) = self.an.simulated.get(tid) {
                let t = literal::comment_text(&format!("simulated by the env logger, not the script: it fired {label}"), 300);
                self.push_line(format!("-- {t}"), None);
            }
            let list = self.an.thread_events[tid].clone();
            // The run's arguments are its parameters inside it.
            let saved = std::mem::take(&mut self.subst);
            if let (Some(args), Some(Value::Func { params, vararg, .. })) = (self.an.run_args.get(tid), &group.func) {
                for (k, a) in args.iter().enumerate() {
                    if let Some(p) = params.get(k).filter(|p| is_ident(p)) {
                        self.subst.push((a.clone(), p.clone()));
                    } else if *vararg && k == params.len() && args.len() == k + 1 {
                        // The one extra argument is the whole `...`.
                        self.subst.push((a.clone(), "...".into()));
                    }
                }
            }
            let mut last_seq = 0;
            for i in list {
                if self.an.absorbed.contains(&i) {
                    continue;
                }
                let e = &self.log.events[i];
                last_seq = e.seq;
                self.render_event(e, Some(i));
            }
            if let Some(r) = self.an.run_ret.get(tid) {
                let v = self.val(r, last_seq);
                self.emit(Stmt { seq: last_seq, code: format!("return {}", v.s), comment: String::new(), simple: true, bodies: vec![] });
            } else if let Some(n) = self.an.run_note.get(tid) {
                self.flush_pending();
                self.push_line(format!("-- ({n})"), None);
            }
            self.subst = saved;
            self.flush_pending();
            let cap = self.take_since(mark);
            // A run that bound a name or wrote another function's body is
            // kept even when it reads like another one (later code uses
            // what it made).
            let made = self.defs_made != defs0 || self.rendered_groups.len() != groups0;
            let id = match (print && !made, texts.iter().position(|c| c.lines == cap.lines)) {
                (true, Some(i)) => i,
                _ => {
                    texts.push(cap);
                    real_thread.push((*tid < super::analyze::SYNTH_TID).then_some(*tid));
                    texts.len() - 1
                }
            };
            by_sig.insert(sig, id);
            run_ids.push(Some(id));
        }
        if !print {
            return;
        }
        // Runs in a row that read the same: (text, first run, last run), 1-based.
        let mut segs: Vec<(Option<usize>, usize, usize)> = Vec::new();
        for (k, id) in run_ids.iter().enumerate() {
            match segs.last_mut() {
                Some((last, _, end)) if last == id => *end = k + 1,
                _ => segs.push((*id, k + 1, k + 1)),
            }
        }
        // Only a function the logged statements call (a metamethod, a
        // pcall'd or wrapped function) gets a run counter: a hook or a
        // handler also runs for calls and events the log never saw, so
        // counting its calls on replay picks the wrong run.
        let is_hook = matches!(&group.func, Some(Value::Func { vid, .. }) if self.an.hook_ran.contains_key(vid));
        let guardable = !is_hook && tids.iter().all(|t| *t >= super::analyze::SYNTH_TID);
        if texts.len() == 1 && segs.len() == 1 {
            let c = texts.pop().unwrap_or_default();
            self.put_captured(&c, 0, false);
            let same = run_ids.len() - 1;
            if same > 0 {
                self.push_line(format!("-- (ran {same} more time{} with the same calls)", if same == 1 { "" } else { "s" }), None);
            }
        } else if guardable && segs.len() <= 2 * MAX_RUNS_SHOWN && {
            // A local one run binds and another uses (each branch is its own
            // scope, each call its own locals): no guard, the runs in a row.
            let ind = "\t".repeat(self.depth.min(MAX_DEPTH + 1));
            let bound: Vec<Vec<String>> = texts
                .iter()
                .map(|c| {
                    c.lines
                        .iter()
                        .filter_map(|l| l.strip_prefix(ind.as_str()).filter(|b| !b.starts_with('\t')))
                        .filter_map(hoist_local)
                        .flat_map(|(n, _)| n)
                        .collect()
                })
                .collect();
            !bound.iter().enumerate().any(|(i, ns)| {
                ns.iter().any(|n| texts.iter().enumerate().any(|(j, c)| j != i && c.lines.iter().any(|l| has_token(l, n))))
            })
        } {
            self.r_used = true;
            let n = format!("R.runs_{g}");
            self.push_line(format!("{n} = ({n} or 0) + 1 -- the log's counter, for replay: which call of this function this is (each branch is one logged run)"), None);
            for (j, (id, a, b)) in segs.iter().enumerate() {
                let kw = if j == 0 { "if" } else { "elseif" };
                let test = if a == b { format!("{n} == {a}") } else { format!("{n} <= {b}") };
                match id {
                    Some(id) => {
                        let label = match real_thread.get(*id).copied().flatten() {
                            Some(t) if a == b => format!(" -- run {a} (thread {t})"),
                            _ if a == b => format!(" -- run {a}"),
                            _ => format!(" -- runs {a}-{b}"),
                        };
                        self.push_line(format!("{kw} {test} then{label}"), None);
                        let c = std::mem::take(&mut texts[*id]);
                        self.put_captured(&c, 1, false);
                        texts[*id] = c;
                    }
                    None => self.push_line(format!("{kw} {test} then -- (runs with other calls, not shown; see the timeline)"), None),
                }
            }
            self.push_line("end".into(), None);
        } else {
            // Too many changes to guard, or a local one run binds and
            // another uses: each distinct run once, in order.
            let mut put: HashSet<usize> = HashSet::new();
            let mut more = 0usize;
            for (k, id) in run_ids.iter().enumerate() {
                match id {
                    Some(id) if put.insert(*id) => {
                        if k > 0 {
                            match real_thread.get(*id).copied().flatten() {
                                Some(t) => self.push_line(format!("-- run {} (thread {t})", k + 1), None),
                                None => self.push_line(format!("-- run {}", k + 1), None),
                            }
                        }
                        let c = std::mem::take(&mut texts[*id]);
                        self.put_captured(&c, 0, true);
                        texts[*id] = c;
                    }
                    Some(_) => {}
                    None => more += 1,
                }
            }
            if guardable {
                self.push_line("-- (replaying this body runs every run listed above on each call: the log cannot split them per call here)".into(), None);
            }
            if more > 0 {
                self.push_line(format!("-- ({more} more runs with other calls not shown; see the timeline)"), None);
            }
        }
    }

    /// Where the output is now, to capture what comes after.
    fn mark(&self) -> Mark {
        Mark { lines: self.out.lines.len(), map: self.out.line_map.len(), ranges: self.out.top_ranges.len(), bytes: self.out.bytes, stmts: self.out.stmts }
    }

    /// Takes the output written since `m` off the end (print pass).
    fn take_since(&mut self, m: Mark) -> Captured {
        let lines = self.out.lines.split_off(m.lines.min(self.out.lines.len()));
        let map = self.out.line_map.split_off(m.map.min(self.out.line_map.len())).into_iter().map(|(l, s)| (l - m.lines as u32, s)).collect();
        let ranges = self.out.top_ranges.split_off(m.ranges.min(self.out.top_ranges.len())).into_iter().map(|(a, b, s)| (a - m.lines, b - m.lines, s)).collect();
        let stmts = self.out.stmts - m.stmts;
        self.out.bytes = m.bytes;
        self.out.stmts = m.stmts;
        Captured { lines, map, ranges, stmts }
    }

    /// Writes captured output back, `extra` tabs deeper; `no_return`: a
    /// `return` (only the last statement of a block may be one) becomes a
    /// comment.
    fn put_captured(&mut self, c: &Captured, extra: usize, no_return: bool) {
        let base = self.out.lines.len();
        let pad = "\t".repeat(extra);
        for l in &c.lines {
            let body = l.trim_start_matches('\t');
            let line = if no_return && body.starts_with("return ") {
                let ind = &l[..l.len() - body.len()];
                format!("{pad}{ind}-- (returned {})", literal::comment_text(&body["return ".len()..], 120))
            } else {
                format!("{pad}{l}")
            };
            self.out.bytes += line.len() + 1;
            self.out.lines.push(line);
        }
        for (l, s) in &c.map {
            self.out.line_map.push((l + base as u32, *s));
        }
        for (a, b, s) in &c.ranges {
            self.out.top_ranges.push((a + base, b + base, *s));
        }
        self.out.stmts += c.stmts;
    }

    /// The whole head: top-level items, then any group nobody rendered.
    pub fn render_head(&mut self) {
        let top = self.an.top.clone();
        for item in top {
            match item {
                TopItem::Event(i) => {
                    if self.an.absorbed.contains(&i) {
                        continue;
                    }
                    let e = &self.log.events[i];
                    self.render_event(e, Some(i));
                }
                TopItem::Group(g) => self.orphan_group(g),
            }
        }
        // Groups whose owner never rendered them (absorbed or unusual shapes).
        let leftovers: Vec<usize> = match self.mode {
            Mode::Plan => {
                let v: Vec<usize> = (0..self.an.groups.len()).filter(|g| !self.rendered_groups.contains(g)).collect();
                self.plan.leftover = v.clone();
                v
            }
            Mode::Print => self.plan.leftover.clone(),
        };
        for g in leftovers {
            if self.rendered_groups.contains(&g) {
                continue;
            }
            self.orphan_group(g);
        }
        self.flush_pending();
    }

    fn orphan_group(&mut self, g: usize) {
        if self.rendered_groups.contains(&g) {
            return;
        }
        let group = &self.an.groups[g];
        let first_seq = group
            .tids
            .iter()
            .filter_map(|t| self.an.thread_events.get(t).and_then(|l| l.first()))
            .map(|&i| self.log.events[i].seq)
            .min();
        let Some(seq) = first_seq else {
            self.rendered_groups.insert(g);
            return;
        };
        if self.take_cut(seq) {
            return;
        }
        let how = group.how;
        let tid_list = group.tids.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ");
        let what = match &group.func {
            Some(Value::Func { name: Some(n), line, .. }) => format!(" function {n} (line {line})"),
            Some(Value::Func { line, .. }) if *line > 0 => format!(" function at line {line}"),
            _ => String::new(),
        };
        let comment = format!("thread {tid_list} ({}){what}: started where the log could not see", how_text(how));
        self.rendered_groups.insert(g);
        let st = Stmt { seq, code: format!("do{BODY_OPEN}0{BODY_CLOSE}end"), comment, simple: false, bodies: vec![Body::Do { groups: vec![g] }] };
        self.emit(st);
    }

    /// A comment line that is not a statement (headers of sections).
    pub fn comment_line(&mut self, text: &str) {
        self.flush_pending();
        let t = literal::comment_text(text, 600);
        self.push_line(if t.is_empty() { "--".into() } else { format!("-- {t}") }, None);
    }

    pub fn blank_line(&mut self) {
        self.flush_pending();
        self.push_line(String::new(), None);
    }

    /// A line of code written as it is (a reconstruction's Lua).
    pub fn raw_line(&mut self, text: &str) {
        self.flush_pending();
        self.push_line(text.to_string(), None);
    }

    /// Flagged events after the cut, flat, at the top level.
    pub fn render_flat(&mut self, events: &[Event]) {
        self.flat = true;
        for e in events {
            self.render_event(e, None);
        }
        self.flush_pending();
        self.flat = false;
    }
}

pub const PURE_GETTERS: &[&str] = &[
    "GetService", "FindService", "FindFirstChild", "WaitForChild", "FindFirstChildOfClass", "FindFirstChildWhichIsA",
    "FindFirstAncestor", "FindFirstAncestorOfClass", "FindFirstAncestorWhichIsA", "GetChildren", "GetDescendants",
    "IsA", "GetAttribute", "GetAttributes", "GetPlayers", "GetMouse", "IsDescendantOf", "IsAncestorOf", "GetFullName",
];

/// A dotted name the script used that can be written as is (not through `R`).
fn script_name_ok(n: &str) -> bool {
    is_dotted(n) && n.split('.').next() != Some("R")
}

fn param_list(params: &[String], vararg: bool) -> String {
    let mut v: Vec<String> = Vec::new();
    for (i, p) in params.iter().take(20).enumerate() {
        if is_ident(p) && p != "R" {
            v.push(p.clone());
        } else {
            v.push(format!("p{}", i + 1));
        }
    }
    // Duplicate parameter names are an error in Luau: rename repeats.
    let mut seen = HashSet::new();
    for (i, p) in v.iter_mut().enumerate() {
        if !seen.insert(p.clone()) {
            *p = format!("p{}_{}", i + 1, seen.len());
            seen.insert(p.clone());
        }
    }
    if vararg {
        v.push("...".into());
    }
    v.join(", ")
}

fn func_comment(kind: &FuncKind, name: &Option<String>, line: i32) -> String {
    let n = name.as_deref().map(|n| format!(" {n}")).unwrap_or_default();
    let at = if line > 0 { format!(", line {line}") } else { String::new() };
    match kind {
        FuncKind::Script => format!("script function{n}{at}"),
        FuncKind::LoadedChunk { chunk } => format!("chunk {chunk}{n}{at}"),
        FuncKind::Game { script } => format!("game function{n}{}", script.as_deref().map(|s| format!(" from {s}")).unwrap_or_default()),
        FuncKind::Executor => format!("executor function{n}"),
        FuncKind::Builtin => format!("builtin{n}"),
        FuncKind::C => format!("C function{n}"),
    }
}

fn font_weight(w: f64) -> &'static str {
    match w as i64 {
        ..=150 => "Thin",
        151..=250 => "ExtraLight",
        251..=350 => "Light",
        351..=450 => "Regular",
        451..=550 => "Medium",
        551..=650 => "SemiBold",
        651..=750 => "Bold",
        751..=850 => "ExtraBold",
        _ => "Heavy",
    }
}

pub fn how_text(h: SpawnHow) -> &'static str {
    match h {
        SpawnHow::TaskSpawn => "task.spawn",
        SpawnHow::TaskDefer => "task.defer",
        SpawnHow::TaskDelay => "task.delay",
        SpawnHow::Spawn => "spawn",
        SpawnHow::Delay => "delay",
        SpawnHow::CoroutineCreate => "coroutine.create",
        SpawnHow::CoroutineWrap => "coroutine.wrap",
        SpawnHow::Actor => "actor",
        SpawnHow::Callback => "callback",
        SpawnHow::Root => "root",
    }
}

pub fn code_sentinel(size: u64, sha: &str, origin: &CodeOrigin) -> String {
    format!("<rove:code {} sha256:{} from {}>", literal::human_bytes(size), literal::short_sha(sha), origin_text(origin))
}

pub fn origin_text(o: &CodeOrigin) -> String {
    match o {
        CodeOrigin::Literal { .. } => "a string in the script".into(),
        CodeOrigin::Http { url } => url.clone(),
        CodeOrigin::File { path } => format!("file {path}"),
        CodeOrigin::Decoded { from } => format!("decoded data from {}", origin_text(from)),
        CodeOrigin::Ws { url } => format!("websocket {url}"),
        CodeOrigin::Built => "a string built at run time".into(),
        CodeOrigin::Asset { id } => format!("asset {id}"),
    }
}

fn taint_text(t: &Taint) -> String {
    match t {
        Taint::Body { url } => format!("from the body of {url}"),
        Taint::Code => "code".into(),
        Taint::Identity => "your identity".into(),
        Taint::Clipboard => "from your clipboard".into(),
        Taint::File { path } => format!("from file {path}"),
    }
}

pub fn flag_name(f: Flag) -> String {
    let s = serde_json::to_value(f).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    s.replace('_', " ")
}

/// Flags worth a `!!`: the app's red and amber flags (format.ts RED_FLAGS
/// and AMBER_FLAGS), so the .lua and the screen mark the same things.
pub fn is_loud(f: Flag) -> bool {
    use Flag::*;
    matches!(
        f,
        Cookie | Secret | Webhook | Exfil | RemoteCode | IpGrab | NetworkCap | FileWrite | FileDelete | Teleport | Kick | Hook | Tamper | Purchase
            | RemoteSpam | GuiInject | Persistence | Obfuscated | DisablesGameCode
    )
}

pub fn flag_text(flags: &[Flag]) -> String {
    let mut v: Vec<Flag> = flags.to_vec();
    v.sort();
    v.dedup();
    let mut parts = Vec::new();
    for f in v {
        if is_loud(f) {
            parts.push(format!("!! {}", flag_name(f)));
        } else {
            parts.push(flag_name(f));
        }
    }
    parts.join(", ")
}

pub fn api_text(a: &ApiDetail) -> String {
    match a {
        ApiDetail::Http { op, method, url, sent, fake, status, resp_len, resp_sha256, cookies, added_by_rove, body, .. } if matches!(op.as_str(), "send" | "close" | "connect") => {
            let what = match op.as_str() {
                "send" => format!("websocket send to {}{}", if url.is_empty() { "?" } else { url }, body.as_ref().map(|b| format!(" ({})", summarize(b, 30))).unwrap_or_default()),
                "close" => format!("websocket close {url}"),
                _ => format!("websocket connect {url}"),
            };
            let _ = (method, status, resp_len, resp_sha256, cookies, added_by_rove);
            if *fake {
                format!("{what}, sandbox: not sent")
            } else if *sent {
                format!("{what}, sent")
            } else {
                format!("{what}, not sent")
            }
        }
        ApiDetail::Http { method, url, sent, fake, status, resp_len, resp_sha256, cookies, added_by_rove, .. } => {
            let mut s = format!("{method} {url}");
            if *fake {
                s.push_str(&format!(", sandbox: not sent, answered {}", status.unwrap_or(200)));
            } else if *sent {
                match status {
                    Some(st) => s.push_str(&format!(", sent: {st}")),
                    None => s.push_str(", sent"),
                }
            } else {
                s.push_str(", not sent");
            }
            if let Some(n) = resp_len {
                s.push_str(&format!(", reply {}", literal::human_bytes(*n)));
                if let Some(h) = resp_sha256 {
                    s.push_str(&format!(" sha256:{}", literal::short_sha(h)));
                }
            }
            if !cookies.is_empty() {
                s.push_str(&format!(", cookies: {}", cookies.join(" ")));
            }
            if !added_by_rove.is_empty() {
                s.push_str(&format!(", Rove added: {}", added_by_rove.join(" ")));
            }
            s
        }
        ApiDetail::Remote { path, outcome, reply, .. } => {
            let mut s = format!("{path}: {outcome}");
            if let Some(r) = reply {
                s.push_str(&format!(", reply {}", r.iter().take(3).map(|v| summarize(v, 30)).collect::<Vec<_>>().join(", ")));
            }
            s
        }
        ApiDetail::File { op, path, size, sha256, .. } => {
            let mut s = format!("{op} {path}");
            if let Some(n) = size {
                s.push_str(&format!(", {}", literal::human_bytes(*n)));
            }
            if let Some(h) = sha256 {
                s.push_str(&format!(" sha256:{}", literal::short_sha(h)));
            }
            s
        }
        ApiDetail::Teleport { place_id, job_id, performed } => format!(
            "teleport to {}{}{}",
            place_id.map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
            job_id.as_deref().map(|j| format!(" job {j}")).unwrap_or_default(),
            if *performed { "" } else { ", not performed" }
        ),
        ApiDetail::Clipboard { forwarded, .. } => {
            if *forwarded { "clipboard set".into() } else { "clipboard: kept in the sandbox".into() }
        }
        ApiDetail::Hook { target, hook, line } => format!("installs hook #{hook} (line {line}) on {target}"),
        ApiDetail::Input { target, key } => format!(
            "input{}{}",
            key.as_deref().map(|k| format!(" {k}")).unwrap_or_default(),
            target.as_deref().map(|t| format!(" on {t}")).unwrap_or_default()
        ),
        ApiDetail::Purchase { product, price, outcome } => format!(
            "purchase {}{}: {outcome}",
            product.map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
            price.map(|p| format!(" for {p} R$")).unwrap_or_default()
        ),
        ApiDetail::Setting { name, old, new } => format!(
            "setting {name}: {} -> {}",
            old.as_ref().map(|o| summarize(o, 30)).unwrap_or_else(|| "?".into()),
            summarize(new, 30)
        ),
    }
}

fn instance_desc(v: &Value) -> String {
    match v {
        Value::Instance { path, class, name, .. } => instance::describe(path, class, name),
        other => summarize(other, 40),
    }
}

/// A short comment-only description of a value (never a binding name).
pub fn summarize(v: &Value, max: usize) -> String {
    let s = match v {
        Value::Nil => "nil".into(),
        Value::Bool { v } => v.to_string(),
        Value::Num { v } => num(*v),
        Value::Str { s, len, cut, bin, .. } => {
            if *bin {
                format!("<{} binary>", literal::human_bytes(*len))
            } else {
                let mut t = lua_string(s);
                if *cut || t.chars().count() > max {
                    t = t.chars().take(max).collect::<String>() + "…\"";
                    t.push_str(&format!(" ({})", literal::human_bytes(*len)));
                }
                t
            }
        }
        Value::Table { array, hash, more, .. } => {
            let k = array.len() + hash.len() + *more as usize;
            format!("table ({k} {})", if k == 1 { "entry" } else { "entries" })
        }
        Value::Instance { path, class, name, .. } => format!("{} ({class})", instance::describe(path, class, name)),
        Value::Func { kind, name, line, .. } => func_comment(kind, name, *line),
        Value::Dt { ty, nums, text, .. } => match text {
            Some(t) => format!("{ty}({t})"),
            None => format!("{ty}({})", nums.iter().map(|x| num32(*x)).collect::<Vec<_>>().join(", ")),
        },
        Value::Enum { path } => path.clone(),
        Value::Signal { owner, event } => format!("{}.{event}", summarize(owner, max)),
        Value::Conn { vid } => format!("connection #{vid}"),
        Value::Thread { tid, vid } => match tid {
            Some(t) => format!("thread {t}"),
            None => format!("thread #{vid}"),
        },
        Value::Buffer { len, .. } => format!("buffer ({})", literal::human_bytes(*len)),
        Value::Userdata { ty, vid } => format!("{ty} #{vid}"),
        Value::Ref { vid } => format!("table #{vid}"),
        Value::Code { size, sha256, origin } => code_sentinel(*size, sha256, origin),
        Value::Body { size, sha256, .. } => format!("<rove:body {} sha256:{}>", literal::human_bytes(*size), literal::short_sha(sha256)),
        Value::Unpinned { ty } => format!("<rove:{ty}>"),
        Value::Budget => "<rove:more>".into(),
    };
    literal::comment_text(&s, max + 40)
}

/// `writefile`, `crypt.base64encode`: a global's dotted path (each part a
/// plain identifier), safe to write as an expression.
fn ty_is_signal(v: &Value) -> bool {
    matches!(v, Value::Userdata { ty, .. } if ty == "RBXScriptSignal") || matches!(v, Value::Signal { .. })
}

pub fn global_path(n: &str) -> bool {
    !n.is_empty() && n.len() <= 80 && n.split('.').all(literal::is_ident)
}

/// Whether `v` can be the object of a method named `name`: an instance,
/// signal, connection or userdata; or a datatype value (CFrame:Lerp,
/// Vector3:Dot) when the name is a method's (PascalCase), not a
/// constructor's (`Path2DControlPoint.new(udim2)` is no method call).
fn method_receiver(v: Option<&Value>, name: &str) -> bool {
    match v {
        Some(Value::Instance { .. } | Value::Signal { .. } | Value::Userdata { .. } | Value::Conn { .. }) => true,
        Some(Value::Dt { .. }) => name.starts_with(|c: char| c.is_ascii_uppercase()) && name != "Angles",
        _ => false,
    }
}

/// `local a, b = x` -> (["a", "b"], "a, b = x"); `local a; a = x` -> (["a"],
/// "a = x"); `local function f(` -> (["f"], "f = function("). None for other
/// statements.
fn hoist_local(body: &str) -> Option<(Vec<String>, String)> {
    let rest = body.strip_prefix("local ")?;
    if let Some(f) = rest.strip_prefix("function ") {
        let p = f.find('(')?;
        let name = f[..p].trim();
        return is_ident(name).then(|| (vec![name.to_string()], format!("{name} = function{}", &f[p..])));
    }
    let eq = rest.find(" = ")?;
    let lhs = &rest[..eq];
    let (lhs, code) = match lhs.split_once("; ") {
        Some((decl, _)) => (decl, rest[decl.len() + 2..].to_string()),
        None => (lhs, rest.to_string()),
    };
    let names: Vec<String> = lhs.split(',').map(|n| n.trim().to_string()).collect();
    names.iter().all(|n| is_ident(n)).then_some((names, code))
}

/// Whether `name` is in `line` as a whole identifier (not after `.` / `:`).
fn has_token(line: &str, name: &str) -> bool {
    let b = line.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    line.match_indices(name).any(|(i, _)| {
        let before = i.checked_sub(1).map(|k| b[k]);
        let after = b.get(i + name.len()).copied();
        !before.is_some_and(|c| ident(c) || c == b'.' || c == b':') && !after.is_some_and(ident)
    })
}

#[cfg(test)]
mod run_guard_tests {
    use super::{has_token, hoist_local};

    #[test]
    fn locals_a_run_binds_are_found_and_uses_are_whole_names() {
        assert_eq!(hoist_local("local tbl_2 = {__index = __index}"), Some((vec!["tbl_2".into()], "tbl_2 = {__index = __index}".into())));
        assert_eq!(hoist_local("local a, b = f()"), Some((vec!["a".into(), "b".into()], "a, b = f()".into())));
        assert_eq!(hoist_local("local old; old = hookfunction(f, g)"), Some((vec!["old".into()], "old = hookfunction(f, g)".into())));
        assert_eq!(hoist_local("print(1)"), None);
        assert!(has_token("setmetatable({}, tbl_2) -- L3", "tbl_2"));
        assert!(!has_token("setmetatable({}, tbl_22)", "tbl_2"));
        assert!(!has_token("R.tbl_2 = 1", "tbl_2"));
        assert!(!has_token("x:tbl_2()", "tbl_2"));
    }
}
