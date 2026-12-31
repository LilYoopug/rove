//! One recorded invocation of a script function lifted to straight-line
//! statements over its parameters: copies, the VM's register tables and
//! inlined calls resolve to the values they carried; what does not depend on
//! the parameters folds to the constant it was (except arithmetic feeding the
//! data, kept as structure: round counters, key schedule indexes, sums);
//! tables indexed by data stay ordered reads and writes (memory).
use std::collections::{HashMap, HashSet};

use super::graph::{arith, Graph, NodeId, Val, K, NONE, T_FN, T_STR, T_TABLE};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ex {
    Lit(Val),
    /// Parameter i of the function (varargs after the fixed ones).
    Param(u32),
    /// Result `.1` of statement `.0`.
    Ref(u32, u8),
    /// A table (by trace id): its origin is in `Lifted::tables`.
    Table(u32),
    /// A state variable (an upvalue the function writes): by location.
    State(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SK {
    Arith(u8),
    Unm,
    Not,
    Len,
    Concat,
    And,
    Or,
    /// A library function (`name` id).
    Builtin,
    /// A call of a helper (`name`: its index in the reconstruction).
    Helper,
    /// A C function the reconstruction cannot run (`name` id).
    Opaque,
    TRead,
    TWrite,
    TNew,
    StateW,
    /// A conditional jump on data (`op`: the jump op; `aux`: taken 1 / not 0 / 2 unknown; `neg`: JUMPXEQK* NOT bit).
    Guard,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub k: SK,
    pub op: u8,
    pub name: u32,
    pub args: Vec<Ex>,
    pub table: u32,
    pub nres: u8,
    pub node: NodeId,
    pub proto: u32,
    pub pc: u32,
    pub frame: u32,
    pub aux: u32,
    pub neg: u32,
    /// The local the script kept it in (debug info), if any.
    pub vname: Option<String>,
    /// The recorded values of its results.
    pub vals: Vec<Val>,
    /// A guard inside a loop closed by a backward jump (it can be a while
    /// loop's condition; a branch in a numeric for cannot).
    pub wloop: bool,
}

impl Stmt {
    /// What must match for two statements to be the same op of a loop body.
    pub fn shape(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.k.hash(&mut h);
        self.op.hash(&mut h);
        self.name.hash(&mut h);
        self.args.len().hash(&mut h);
        self.proto.hash(&mut h);
        self.pc.hash(&mut h);
        self.nres.hash(&mut h);
        if self.k == SK::Guard {
            self.aux.hash(&mut h);
        }
        for a in &self.args {
            if let Ex::Table(t) = a {
                t.hash(&mut h);
            }
        }
        // (a table read out of another, aux 7: its operand says which)
        if matches!(self.k, SK::TRead | SK::TWrite) && self.aux != 7 {
            self.table.hash(&mut h);
        }
        h.finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabOrigin {
    /// Made inside the function (statement index).
    Local(u32),
    /// Parameter i.
    Param(u32),
    /// From outside, not written inside: its contents when the call began.
    Captured,
    /// From outside and written inside (state kept across calls).
    State,
}

#[derive(Clone, Debug)]
pub struct Lifted {
    pub frame: u32,
    pub closure: u32,
    pub nparams: u32,
    pub params: Vec<Val>,
    pub stmts: Vec<Stmt>,
    pub outputs: Vec<Ex>,
    pub tables: HashMap<u32, TabOrigin>,
    /// Upvalues the function writes: their location -> the value at entry.
    pub states: Vec<(u32, Val)>,
    /// Tainted crypto-ish operations in the body (the selection score).
    pub score: u32,
    /// Nodes looked at.
    pub ops: u32,
    /// C functions called on the data that the reconstruction cannot run.
    pub opaque: Vec<String>,
    /// Captured tables: name hints (the upvalue that held them).
    pub table_names: HashMap<u32, String>,
    /// Param tables written inside (results by side effect).
    pub inplace: Vec<u32>,
    /// Loop variable names of folded loop indexes: (stmt << 8 | operand) -> name.
    pub hints: HashMap<u32, String>,
    /// Parameter names (debug info).
    pub pnames: Vec<Option<String>>,
}

/// Library functions the verifier can run (pure, deterministic).
pub fn replayable(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("bit32.") {
        return !rest.is_empty();
    }
    if let Some(rest) = name.strip_prefix("buffer.") {
        return !rest.is_empty();
    }
    if let Some(rest) = name.strip_prefix("math.") {
        return rest != "random" && rest != "randomseed" && rest != "noise";
    }
    matches!(
        name,
        "string.byte" | "string.char" | "string.sub" | "string.len" | "string.rep" | "string.format" | "string.lower" | "string.upper" | "string.reverse"
            | "string.pack" | "string.unpack" | "string.find" | "string.match" | "string.split" | "table.concat" | "table.insert" | "table.remove"
            | "table.unpack" | "table.pack" | "table.create" | "table.find" | "table.clear" | "unpack" | "tostring" | "tonumber" | "type" | "typeof"
            | "select" | "utf8.char" | "utf8.codepoint" | "utf8.len" | "rawlen" | "rawequal"
    )
}

/// Ops that make a value from data: what the selection counts.
fn crypto_op(g: &Graph, n: NodeId) -> bool {
    let nd = g.node(n);
    match nd.kind {
        K::Arith => matches!(nd.op, arith::MUL | arith::MOD | arith::IDIV | arith::DIV | arith::POW | arith::ADD | arith::SUB),
        K::Call if nd.x == 1 => {
            let nm = g.name(nd.s);
            nm.starts_with("bit32.") || nm.starts_with("buffer.") || matches!(nm, "string.byte" | "string.char" | "string.sub" | "math.floor" | "string.format")
        }
        K::TRead => true,
        K::Concat => true,
        _ => false,
    }
}

/// Kept as structure when untainted but used by the data: arithmetic.
fn structural(g: &Graph, n: NodeId) -> bool {
    let nd = g.node(n);
    match nd.kind {
        K::Arith | K::Unm => true,
        K::Call if nd.x == 1 => {
            let nm = g.name(nd.s);
            nm.starts_with("bit32.") || matches!(nm, "math.floor" | "math.ceil" | "math.abs" | "math.fmod" | "math.max" | "math.min")
        }
        _ => false,
    }
}

pub struct Index {
    /// Table id -> its writes (all frames), in order.
    pub writes: HashMap<u32, Vec<NodeId>>,
    /// Call node -> the frame it made.
    pub call_frame: HashMap<NodeId, u32>,
    /// Frame -> children frames.
    pub children: Vec<Vec<u32>>,
    /// Tables made while traced (empty when made).
    pub created: HashSet<u32>,
}

impl Index {
    pub fn new(g: &Graph) -> Index {
        let mut writes: HashMap<u32, Vec<NodeId>> = HashMap::new();
        let mut created = HashSet::new();
        for (i, n) in g.nodes.iter().enumerate() {
            if n.kind == K::TWrite {
                writes.entry(n.x).or_default().push(i as NodeId);
            } else if n.kind == K::TNew && n.val.tt == T_TABLE {
                created.insert(n.val.bits as u32);
            }
        }
        let mut call_frame = HashMap::new();
        let mut children = vec![Vec::new(); g.frames.len()];
        for (i, f) in g.frames.iter().enumerate() {
            if f.call != NONE {
                call_frame.insert(f.call, i as u32);
            }
            if f.parent != NONE {
                children[f.parent as usize].push(i as u32);
            }
        }
        Index { writes, call_frame, children, created }
    }

    /// A table's contents just before node `at`: its first snapshot and the
    /// script's writes since (None: not snapshotted).
    pub fn contents_at(&self, g: &Graph, tid: u32, at: NodeId) -> Option<Vec<(Val, Val)>> {
        let mut v: Vec<(Val, Val)> = match g.snaps.get(&tid) {
            Some(Some(snap)) => snap.clone(),
            Some(None) => return None,
            None if self.created.contains(&tid) => Vec::new(),
            None => return None,
        };
        if let Some(ws) = self.writes.get(&tid) {
            for &w in ws {
                if w >= at {
                    break;
                }
                let key = g.node(g.arg(w, 0)).val;
                let val = g.node(w).val;
                match v.iter_mut().find(|(k, _)| *k == key) {
                    Some(e) => e.1 = val,
                    None => v.push((key, val)),
                }
            }
        }
        v.retain(|(_, x)| x.tt != 0);
        Some(v)
    }
}

/// The frames of an invocation's extent: 1 inlined, 2 a helper call (its frame), 0 outside.
fn extent(g: &Graph, ix: &Index, root: u32, helpers: &HashMap<u32, u32>) -> HashMap<u32, u8> {
    let mut st = HashMap::new();
    st.insert(root, 1u8);
    let mut stack = vec![root];
    while let Some(f) = stack.pop() {
        for &c in &ix.children[f as usize] {
            let fr = &g.frames[c as usize];
            if helpers.contains_key(&fr.closure) && fr.call != NONE && fr.closure != g.frames[root as usize].closure {
                st.insert(c, 2);
            } else {
                st.insert(c, 1);
                stack.push(c);
            }
        }
    }
    st
}

/// Lifts frame `root` (helpers: closure -> helper index; their calls stay calls).
pub fn lift(g: &Graph, ix: &Index, root: u32, helpers: &HashMap<u32, u32>, budget: usize) -> Option<Lifted> {
    let rf = &g.frames[root as usize];
    if rf.first == NONE {
        return None;
    }
    let (first, last) = (rf.first, rf.last.max(rf.first));
    if super::over() {
        return None;
    }
    if (last - first) as usize > budget {
        return None;
    }
    let st = extent(g, ix, root, helpers);
    let in_ext = |n: NodeId| -> bool { n != NONE && n >= first && n <= last && st.get(&g.node(n).frame).copied() == Some(1) };
    let np = rf.params.len() as u32;
    let range = (first as usize)..=(last as usize);
    let len = last as usize - first as usize + 1;
    let idx = |n: NodeId| (n - first) as usize;

    // States: upvalue locations written inside.
    let mut state_locs: HashSet<u32> = HashSet::new();
    for n in range.clone() {
        let nd = &g.nodes[n];
        if nd.kind == K::UpvalWrite && st.get(&nd.frame).copied() == Some(1) {
            state_locs.insert(nd.x);
        }
    }
    let param_tables: HashMap<u32, u32> = rf
        .params
        .iter()
        .chain(rf.varargs.iter())
        .enumerate()
        .filter_map(|(i, p)| {
            let v = g.node(*p).val;
            (v.tt == T_TABLE).then_some((v.bits as u32, i as u32))
        })
        .collect();

    let mut memory: HashSet<u32> = HashSet::new();
    let mut canon = vec![NONE; len];
    let mut taint = vec![false; len];
    // Tables read out of data tables (rk[r]): tid -> the read that gave it.
    let mut derived: HashMap<u32, NodeId> = HashMap::new();
    for _pass in 0..4 {
        if super::over() {
            return None;
        }
        derived.clear();
        let mut new_memory: HashSet<u32> = HashSet::new();
        let mut tainted_tables: HashSet<u32> = param_tables.keys().copied().collect();
        for n in range.clone() {
            let n = n as NodeId;
            let nd = g.node(n);
            if st.get(&nd.frame).copied() != Some(1) {
                continue;
            }
            let i = idx(n);
            let c_of = |m: NodeId, canon: &Vec<NodeId>| -> NodeId { if in_ext(m) { canon[idx(m)] } else { NONE } };
            let t_of = |m: NodeId, canon: &Vec<NodeId>, taint: &Vec<bool>| -> bool {
                let c = c_of(m, canon);
                c != NONE && taint[idx(c)]
            };
            let (c, t) = match nd.kind {
                K::Param | K::Vararg => {
                    if nd.frame == root {
                        (n, true)
                    } else {
                        let s = g.arg(n, 0);
                        let cs = c_of(s, &canon);
                        if cs != NONE { (cs, taint[idx(cs)]) } else { (n, false) }
                    }
                }
                K::Res => {
                    let cnode = g.arg(n, 0);
                    let s = g.arg(n, 1);
                    let cs = c_of(s, &canon);
                    if cs != NONE {
                        (cs, taint[idx(cs)])
                    } else if cnode != NONE && cnode >= first && cnode <= last {
                        // The call's own result: tainted when its arguments are.
                        let ct = in_ext(cnode) && taint[idx(cnode)];
                        if ct && nd.val.tt == T_TABLE && !derived.contains_key(&(nd.val.bits as u32)) {
                            // A table a call returned (round_keys(key)): read through its result.
                            tainted_tables.insert(nd.val.bits as u32);
                            derived.insert(nd.val.bits as u32, n);
                        }
                        (n, ct)
                    } else {
                        (n, false)
                    }
                }
                K::Upval => {
                    let s = g.arg(n, 0);
                    let cs = c_of(s, &canon);
                    if cs != NONE { (cs, taint[idx(cs)]) } else { (n, state_locs.contains(&nd.x)) }
                }
                K::TRead => {
                    let fwd = g.arg(n, 1);
                    let cf = c_of(fwd, &canon);
                    if cf != NONE && !memory.contains(&nd.x) {
                        (cf, taint[idx(cf)])
                    } else {
                        let kt = t_of(g.arg(n, 0), &canon, &taint);
                        if kt {
                            new_memory.insert(nd.x);
                        }
                        let t = kt || tainted_tables.contains(&nd.x) || memory.contains(&nd.x);
                        // (out of a parameter table, or one read out of one: not the VM's own register tables)
                        if t && nd.val.tt == T_TABLE && nd.val.bits as u32 != nd.x && (param_tables.contains_key(&nd.x) || derived.contains_key(&nd.x)) && !derived.contains_key(&(nd.val.bits as u32)) {
                            tainted_tables.insert(nd.val.bits as u32);
                            derived.insert(nd.val.bits as u32, n);
                        }
                        (n, t)
                    }
                }
                K::TWrite => {
                    let kt = t_of(g.arg(n, 0), &canon, &taint);
                    let vt = t_of(g.arg(n, 1), &canon, &taint);
                    if kt {
                        new_memory.insert(nd.x);
                    }
                    if kt || vt {
                        tainted_tables.insert(nd.x);
                    }
                    (n, kt || vt)
                }
                K::Call => {
                    let args = g.args_of(n);
                    let mut t = false;
                    for (j, a) in args.iter().enumerate() {
                        if j == 0 || *a == NONE {
                            continue;
                        }
                        if t_of(*a, &canon, &taint) {
                            t = true;
                        }
                        // A table holding data (table.concat(out)).
                        let v = g.node(*a).val;
                        if v.tt == T_TABLE && (tainted_tables.contains(&(v.bits as u32)) || memory.contains(&(v.bits as u32))) {
                            t = true;
                        }
                    }
                    if t {
                        for (j, a) in args.iter().enumerate() {
                            if j > 0 && *a != NONE {
                                let v = g.node(*a).val;
                                if v.tt == T_TABLE {
                                    tainted_tables.insert(v.bits as u32);
                                }
                            }
                        }
                    }
                    (n, t)
                }
                K::Unknown | K::Lit | K::Global | K::LoopIdx | K::Closure | K::TNew => (n, false),
                _ => {
                    let t = g.args_of(n).iter().any(|a| *a != NONE && t_of(*a, &canon, &taint));
                    (n, t)
                }
            };
            canon[i] = c;
            taint[i] = t;
        }
        let stable = new_memory.is_subset(&memory);
        memory.extend(new_memory);
        if stable {
            break;
        }
    }

    // Outputs and what they need.
    let rets: Vec<NodeId> = rf.rets.clone().unwrap_or_default();
    let mut needed = vec![false; len];
    let mut kept = vec![false; len];
    let mut work: Vec<NodeId> = Vec::new();
    let c_of = |m: NodeId| -> NodeId { if in_ext(m) { canon[idx(m)] } else { NONE } };
    for r in &rets {
        let c = c_of(*r);
        if c != NONE {
            work.push(c);
        }
    }
    let mut table_needed: HashSet<u32> = HashSet::new();
    for r in &rets {
        let v = g.node(*r).val;
        if v.tt == T_TABLE {
            table_needed.insert(v.bits as u32);
        }
    }
    for n in range.clone() {
        let nd = &g.nodes[n];
        if st.get(&nd.frame).copied() != Some(1) {
            continue;
        }
        match nd.kind {
            K::UpvalWrite => work.push(n as NodeId),
            K::TWrite if param_tables.contains_key(&nd.x) => work.push(n as NodeId),
            K::Guard if taint[idx(n as NodeId)] => work.push(n as NodeId),
            K::Call if taint[idx(n as NodeId)] => {
                // A helper call / builtin with an effect on its table arguments (in place).
                let helper = ix.call_frame.get(&(n as NodeId)).is_some_and(|f| st.get(f).copied() == Some(2));
                let effect = helper || matches!(g.name(nd.s), "table.insert" | "table.remove" | "table.clear" | "table.sort") || g.name(nd.s).starts_with("buffer.write");
                if effect {
                    work.push(n as NodeId);
                }
            }
            _ => {}
        }
    }
    // Sites reading a captured table at a computed index (k[bit32.band(sum, 3) + 1]): a key
    // schedule, kept as code. (A VM's constant reads, K[-(-8)], are one op deep: folded.)
    let mut key_sites: HashSet<(u32, u32)> = HashSet::new();
    for n in range.clone() {
        let nd = &g.nodes[n];
        if nd.kind != K::TRead || st.get(&nd.frame).copied() != Some(1) || taint[idx(n as NodeId)] || memory.contains(&nd.x) {
            continue;
        }
        let site = (g.frames[nd.frame as usize].proto, nd.pc);
        if key_sites.contains(&site) {
            continue;
        }
        let kc = c_of(g.arg(n as NodeId, 0));
        if kc == NONE || !structural(g, kc) {
            continue;
        }
        // Two structural ops deep, one of them bit32 or %.
        let mut stack = vec![(kc, 0u32)];
        let mut count = 0;
        let mut strong = false;
        while let Some((m, d)) = stack.pop() {
            if d > 6 || count > 16 {
                break;
            }
            let mut mm = m;
            if g.node(mm).kind == K::Res {
                mm = g.arg(mm, 0);
                if mm == NONE || !in_ext(mm) {
                    continue;
                }
            }
            if !structural(g, mm) {
                continue;
            }
            count += 1;
            let md = g.node(mm);
            if (md.kind == K::Call && g.name(md.s).starts_with("bit32.")) || (md.kind == K::Arith && md.op == arith::MOD) {
                strong = true;
            }
            for (j, a) in g.args_of(mm).iter().enumerate() {
                if md.kind == K::Call && j == 0 {
                    continue;
                }
                let ca = c_of(*a);
                if ca != NONE {
                    stack.push((ca, d + 1));
                }
            }
        }
        if count >= 2 && strong {
            key_sites.insert(site);
        }
    }
    // The writes and makings of each table inside (one pass).
    let mut by_table: HashMap<u32, Vec<NodeId>> = HashMap::new();
    for n in range.clone() {
        let nd = &g.nodes[n];
        if (nd.kind == K::TWrite || nd.kind == K::TNew) && st.get(&nd.frame).copied() == Some(1) {
            by_table.entry(nd.x).or_default().push(n as NodeId);
        }
    }
    let mut seen_tables_done: HashSet<u32> = HashSet::new();
    let mut stored: HashSet<u32> = HashSet::new();
    loop {
        while let Some(n) = work.pop() {
            let i = idx(n);
            if needed[i] {
                continue;
            }
            needed[i] = true;
            let nd = g.node(n);
            if matches!(nd.kind, K::TRead) && (memory.contains(&nd.x) || canon[i] == n) {
                table_needed.insert(nd.x);
            }
            if matches!(nd.kind, K::TWrite) {
                table_needed.insert(nd.x);
                // A table stored in a needed one (rk[r] = {}) is data too.
                let v = g.node(n).val;
                if v.tt == T_TABLE {
                    stored.insert(v.bits as u32);
                }
            }
            if matches!(nd.kind, K::TRead | K::TWrite) {
                if let Some(&p) = derived.get(&nd.x) {
                    work.push(p);
                }
            }
            let tn = taint[i] || kept[i];
            for (j, a) in g.args_of(n).iter().enumerate() {
                if *a == NONE {
                    continue;
                }
                if nd.kind == K::Call && j == 0 {
                    continue;
                }
                if nd.kind == K::TRead && j == 1 {
                    continue;
                }
                if nd.kind == K::Res && j != 0 {
                    continue;
                }
                let c = c_of(*a);
                if c == NONE {
                    continue;
                }
                let ci = idx(c);
                let v = g.node(c).val;
                if v.tt == T_TABLE {
                    table_needed.insert(v.bits as u32);
                }
                if taint[ci] {
                    work.push(c);
                } else if tn && (structural(g, c) || (g.node(c).kind == K::TRead && {
                    // A captured table read at a computed index (k[bit32.band(sum, 3) + 1]): the key schedule.
                    let cn = g.node(c);
                    key_sites.contains(&(g.frames[cn.frame as usize].proto, cn.pc))
                })) {
                    kept[ci] = true;
                    work.push(c);
                } else if g.node(c).kind == K::Res && !taint[ci] && tn && {
                    // bit32.band(sum, 3) of a kept value: kept (an untainted math.random result is a constant).
                    let cn = g.arg(c, 0);
                    in_ext(cn) && structural(g, cn) && g.args_of(cn).iter().skip(1).any(|a| {
                        let ca = c_of(*a);
                        ca != NONE && (kept[idx(ca)] || structural(g, ca) || g.node(ca).kind == K::LoopIdx || (g.node(ca).kind == K::Res && in_ext(g.arg(ca, 0)) && structural(g, g.arg(ca, 0))))
                    })
                } {
                    kept[ci] = true;
                    let cn = g.arg(c, 0);
                    kept[idx(cn)] = true;
                    work.push(c);
                    work.push(cn);
                } else if g.node(c).kind == K::Res && !taint[ci] && tn {
                    // an untainted builtin result (math.random): a constant.
                }
            }
            // A tainted result of a call: the call is needed.
            if nd.kind == K::Res {
                let cn = g.arg(n, 0);
                if in_ext(cn) {
                    work.push(cn);
                }
            }
        }
        // Tables needed: all their writes (and their making) inside.
        let mut more = false;
        let pending: Vec<u32> = table_needed.iter().copied().filter(|t| !seen_tables_done.contains(t)).collect();
        if !pending.is_empty() {
            let whole = tables_used_whole(g, &canon, &needed, first, &st);
            // (in id order; a table whose writes are not data yet is looked at again next round:
            // what becomes needed meanwhile may make them data)
            let mut pending = pending;
            pending.sort_unstable();
            for t in pending {
                let Some(ns) = by_table.get(&t) else {
                    seen_tables_done.insert(t);
                    continue;
                };
                let data = memory.contains(&t) || param_tables.contains_key(&t) || table_escapes(g, t, &rets) || whole.contains(&t) || stored.contains(&t);
                if data {
                    seen_tables_done.insert(t);
                }
                for &n in ns {
                    let nd = g.node(n);
                    // A write of a forwarded-away table (a VM register) is not data.
                    if nd.kind == K::TWrite && !data {
                        continue;
                    }
                    if !needed[idx(n)] {
                        work.push(n);
                        more = true;
                    }
                }
            }
        }
        if !more && work.is_empty() {
            break;
        }
    }

    // The results of each call inside (one pass).
    let mut res_of: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for n in range.clone() {
        let nd = &g.nodes[n];
        if nd.kind == K::Res {
            let c = g.arg(n as NodeId, 0);
            if c != NONE && c >= first && c <= last {
                res_of.entry(c).or_default().push(n as NodeId);
            }
        }
    }
    // Statements.
    let mut stmts: Vec<Stmt> = Vec::new();
    let mut stmt_of: HashMap<NodeId, u32> = HashMap::new();
    let mut tables: HashMap<u32, TabOrigin> = HashMap::new();
    let mut table_names: HashMap<u32, String> = HashMap::new();
    let mut opaque: Vec<String> = Vec::new();
    let mut states: Vec<(u32, Val)> = Vec::new();
    let mut score = 0u32;
    let mut inplace: Vec<u32> = Vec::new();
    for n in range.clone() {
        let n = n as NodeId;
        let i = idx(n);
        let nd = g.node(n);
        if st.get(&nd.frame).copied() == Some(1) && taint[i] && crypto_op(g, n) {
            score += 1;
        }
    }
    let src_ex = |p: NodeId, stmt_of: &HashMap<NodeId, u32>| -> Option<Ex> {
        let pd = g.node(p);
        if pd.kind == K::Res {
            stmt_of.get(&g.arg(p, 0)).map(|s| Ex::Ref(*s, pd.x as u8))
        } else {
            stmt_of.get(&p).map(|s| Ex::Ref(*s, 0))
        }
    };
    let ex_of = |m: NodeId, stmt_of: &HashMap<NodeId, u32>, tables: &mut HashMap<u32, TabOrigin>, table_names: &mut HashMap<u32, String>, states: &mut Vec<(u32, Val)>| -> Ex {
        let c = c_of(m);
        let node = if c != NONE { c } else { m };
        let nd = g.node(node);
        if nd.val.tt == T_TABLE {
            let tid = nd.val.bits as u32;
            // Made here ({}), or given by a read / a call here: that statement.
            if let Some(TabOrigin::Local(ts)) = tables.get(&tid) {
                return Ex::Ref(*ts, 0);
            }
            if let Some(&p) = derived.get(&tid) {
                if let Some(e) = src_ex(p, stmt_of) {
                    return e;
                }
            }
            if !tables.contains_key(&tid) {
                let o = if let Some(&p) = param_tables.get(&tid) { TabOrigin::Param(p) } else { TabOrigin::Captured };
                tables.insert(tid, o);
            }
            if nd.kind == K::Upval {
                if let Some(nm) = g.loc_names.get(&nd.x) {
                    table_names.entry(tid).or_insert_with(|| nm.clone());
                }
            }
            return Ex::Table(tid);
        }
        if c != NONE {
            if let Some(&s) = stmt_of.get(&c) {
                let r = if nd.kind == K::Res { 0 } else { 0 };
                return Ex::Ref(s, r);
            }
            if nd.kind == K::Res {
                let cn = g.arg(c, 0);
                if let Some(&s) = stmt_of.get(&cn) {
                    return Ex::Ref(s, nd.x as u8);
                }
            }
            if (nd.kind == K::Param || nd.kind == K::Vararg) && nd.frame == root {
                return Ex::Param(if nd.kind == K::Vararg { np + nd.x } else { nd.x });
            }
            if nd.kind == K::Upval && state_locs.contains(&nd.x) {
                if !states.iter().any(|(l, _)| *l == nd.x) {
                    states.push((nd.x, nd.val));
                }
                return Ex::State(nd.x);
            }
        }
        Ex::Lit(nd.val)
    };
    for n in range.clone() {
        let n = n as NodeId;
        let i = idx(n);
        if !needed[i] || canon[i] != n {
            continue;
        }
        let nd = *g.node(n);
        let frame = nd.frame;
        let proto = g.frames[frame as usize].proto;
        let vname = if nd.r != 0xff { g.protos.get(&proto).and_then(|p| p.local_at(nd.r as u32, nd.pc + 1)).map(str::to_string) } else { None };
        let args_raw: Vec<NodeId> = g.args_of(n).to_vec();
        let mut mk = |k: SK, op: u8, name: u32, args: Vec<Ex>, table: u32, nres: u8, vals: Vec<Val>, stmts: &mut Vec<Stmt>, stmt_of: &mut HashMap<NodeId, u32>| {
            stmt_of.insert(n, stmts.len() as u32);
            stmts.push(Stmt { k, op, name, args, table, nres, node: n, proto, pc: nd.pc, frame, aux: 0, neg: 0, vname: vname.clone(), vals, wloop: false });
        };
        let table_src = |tid: u32, tables: &HashMap<u32, TabOrigin>, stmt_of: &HashMap<NodeId, u32>| -> Option<Ex> {
            if let Some(TabOrigin::Local(ts)) = tables.get(&tid) {
                return Some(Ex::Ref(*ts, 0));
            }
            derived.get(&tid).and_then(|p| src_ex(*p, stmt_of))
        };
        let arg_ex = |j: usize, stmt_of: &HashMap<NodeId, u32>, tables: &mut HashMap<u32, TabOrigin>, table_names: &mut HashMap<u32, String>, states: &mut Vec<(u32, Val)>| -> Ex {
            let a = args_raw.get(j).copied().unwrap_or(NONE);
            if a == NONE {
                return Ex::Lit(Val::NIL);
            }
            let c = c_of(a);
            if c != NONE && !taint[idx(c)] && !kept[idx(c)] && !(g.node(c).val.tt == T_TABLE) && !(g.node(c).kind == K::Upval && state_locs.contains(&g.node(c).x)) {
                // Folded: the constant it was.
                return Ex::Lit(g.node(c).val);
            }
            ex_of(a, stmt_of, tables, table_names, states)
        };
        match nd.kind {
            K::Arith | K::Unm | K::Not | K::Len | K::Concat | K::And | K::Or => {
                let k = match nd.kind {
                    K::Arith => SK::Arith(nd.op),
                    K::Unm => SK::Unm,
                    K::Not => SK::Not,
                    K::Len => SK::Len,
                    K::Concat => SK::Concat,
                    K::And => SK::And,
                    _ => SK::Or,
                };
                let args: Vec<Ex> = (0..args_raw.len()).map(|j| arg_ex(j, &stmt_of, &mut tables, &mut table_names, &mut states)).collect();
                mk(k, nd.op, 0, args, 0, 1, vec![nd.val], &mut stmts, &mut stmt_of);
            }
            K::Call => {
                let helper = ix.call_frame.get(&n).copied().filter(|f| st.get(f).copied() == Some(2));
                let args: Vec<Ex> = (1..args_raw.len()).map(|j| arg_ex(j, &stmt_of, &mut tables, &mut table_names, &mut states)).collect();
                // Results: the Res nodes that follow in this frame.
                let mut vals = Vec::new();
                let rs: &[NodeId] = res_of.get(&n).map(|v| v.as_slice()).unwrap_or(&[]);
                for &m in rs {
                    let md = g.node(m);
                    if vals.len() <= md.x as usize {
                        vals.resize(md.x as usize + 1, Val::NIL);
                    }
                    vals[md.x as usize] = md.val;
                }
                let nres = vals.len().clamp(1, 255) as u8;
                // Named by the local its first result went to.
                let vname = rs
                    .iter()
                    .copied()
                    .find(|m| g.node(*m).x == 0)
                    .and_then(|m| {
                        let md = g.node(m);
                        // A fast call's result lands after its CALL: the local starts a few ops on.
                        (md.r != 0xff).then(|| g.protos.get(&proto).and_then(|p| (1..=5).find_map(|d| p.local_at(md.r as u32, md.pc + d))).map(str::to_string)).flatten()
                    });
                let mut mk = |k: SK, op: u8, name: u32, args: Vec<Ex>, table: u32, nres: u8, vals: Vec<Val>, stmts: &mut Vec<Stmt>, stmt_of: &mut HashMap<NodeId, u32>| {
                    stmt_of.insert(n, stmts.len() as u32);
                    stmts.push(Stmt { k, op, name, args, table, nres, node: n, proto, pc: nd.pc, frame, aux: 0, neg: 0, vname: vname.clone(), vals, wloop: false });
                };
                if let Some(hf) = helper {
                    let hidx = helpers.get(&g.frames[hf as usize].closure).copied().unwrap_or(0);
                    mk(SK::Helper, 0, hidx, args, 0, nres, vals, &mut stmts, &mut stmt_of);
                } else if nd.x == 1 && replayable(g.name(nd.s)) {
                    mk(SK::Builtin, 0, nd.s, args, 0, nres, vals, &mut stmts, &mut stmt_of);
                } else {
                    let nm = if nd.x == 1 { g.name(nd.s).to_string() } else { "a function the log cannot see into".to_string() };
                    if !opaque.contains(&nm) {
                        opaque.push(nm);
                    }
                    mk(SK::Opaque, 0, nd.s, args, 0, nres, vals, &mut stmts, &mut stmt_of);
                }
            }
            K::TRead => {
                let key = arg_ex(0, &stmt_of, &mut tables, &mut table_names, &mut states);
                if !tables.contains_key(&nd.x) {
                    let o = if let Some(&p) = param_tables.get(&nd.x) { TabOrigin::Param(p) } else { TabOrigin::Captured };
                    tables.insert(nd.x, o);
                }
                let mut args = vec![key];
                let src = table_src(nd.x, &tables, &stmt_of);
                if let Some(e) = src.clone() {
                    args.push(e);
                }
                mk(SK::TRead, 0, 0, args, nd.x, 1, vec![nd.val], &mut stmts, &mut stmt_of);
                if src.is_some() {
                    stmts.last_mut().unwrap().aux = 7;
                }
            }
            K::TWrite => {
                let key = arg_ex(0, &stmt_of, &mut tables, &mut table_names, &mut states);
                let val = arg_ex(1, &stmt_of, &mut tables, &mut table_names, &mut states);
                match tables.get(&nd.x) {
                    None => {
                        let o = if let Some(&p) = param_tables.get(&nd.x) { TabOrigin::Param(p) } else { TabOrigin::State };
                        tables.insert(nd.x, o);
                    }
                    Some(TabOrigin::Captured) => {
                        tables.insert(nd.x, TabOrigin::State);
                    }
                    _ => {}
                }
                if param_tables.contains_key(&nd.x) && !inplace.contains(&nd.x) {
                    inplace.push(nd.x);
                }
                let src = table_src(nd.x, &tables, &stmt_of);
                let mut args = vec![key, val];
                if let Some(e) = src.clone() {
                    args.push(e);
                }
                mk(SK::TWrite, 0, 0, args, nd.x, 0, vec![], &mut stmts, &mut stmt_of);
                if src.is_some() {
                    stmts.last_mut().unwrap().aux = 7;
                }
            }
            K::TNew => {
                let args: Vec<Ex> = (0..args_raw.len()).map(|j| arg_ex(j, &stmt_of, &mut tables, &mut table_names, &mut states)).collect();
                tables.insert(nd.x, TabOrigin::Local(stmts.len() as u32));
                mk(SK::TNew, nd.op, 0, args, nd.x, 1, vec![nd.val], &mut stmts, &mut stmt_of);
            }
            K::UpvalWrite => {
                let val = arg_ex(0, &stmt_of, &mut tables, &mut table_names, &mut states);
                if !states.iter().any(|(l, _)| *l == nd.x) {
                    // Written before read: its value at entry is the previous write's (unknown here: nil).
                    states.push((nd.x, Val::NIL));
                }
                mk(SK::StateW, 0, nd.x, vec![val], 0, 0, vec![], &mut stmts, &mut stmt_of);
            }
            K::Guard => {
                let args: Vec<Ex> = (0..args_raw.len()).map(|j| arg_ex(j, &stmt_of, &mut tables, &mut table_names, &mut states)).collect();
                stmt_of.insert(n, stmts.len() as u32);
                stmts.push(Stmt { k: SK::Guard, op: nd.op, name: 0, args, table: 0, nres: 0, node: n, proto, pc: nd.pc, frame, aux: nd.x, neg: nd.s, vname: None, vals: vec![], wloop: g.in_back_loop(frame, nd.pc) });
            }
            K::Res => {
                // A call result kept as such (its call made it a statement): nothing.
            }
            _ => {}
        }
    }
    let outputs: Vec<Ex> = rets
        .iter()
        .map(|r| {
            let c = c_of(*r);
            if c == NONE {
                return Ex::Lit(g.node(*r).val);
            }
            if !taint[idx(c)] && !kept[idx(c)] && g.node(c).val.tt != T_TABLE && !stmt_of.contains_key(&c) {
                return Ex::Lit(g.node(c).val);
            }
            ex_of(*r, &stmt_of, &mut tables, &mut table_names, &mut states)
        })
        .collect();
    // Names of captured tables (the upvalue they came through).
    for n in range.clone() {
        let nd = &g.nodes[n];
        if nd.kind == K::Upval && nd.val.tt == T_TABLE {
            if let Some(nm) = g.loc_names.get(&nd.x) {
                table_names.entry(nd.val.bits as u32).or_insert_with(|| nm.clone());
            }
        }
    }
    // Loop variable names for operands that were a loop's index.
    let mut hints: HashMap<u32, String> = HashMap::new();
    for (t, s) in stmts.iter().enumerate() {
        let raw = g.args_of(s.node);
        let off = if g.node(s.node).kind == K::Call { 1 } else { 0 };
        for (o, _) in s.args.iter().enumerate() {
            let Some(&a) = raw.get(o + off) else { continue };
            if a == NONE {
                continue;
            }
            let c = c_of(a);
            let c = if c == NONE { a } else { c };
            let cd = g.node(c);
            if cd.kind == K::LoopIdx && cd.r != 0xff {
                let proto = g.frames[cd.frame as usize].proto;
                if let Some(nm) = g.protos.get(&proto).and_then(|p| [cd.pc + 1, cd.pc, cd.pc.saturating_sub(1), cd.pc.saturating_sub(2)].iter().find_map(|q| p.local_at(cd.r as u32, *q))) {
                    hints.insert((t as u32) << 8 | o as u32, nm.to_string());
                }
            }
        }
    }
    let proto = g.protos.get(&rf.proto);
    let pnames: Vec<Option<String>> = (0..(rf.params.len() + rf.varargs.len()) as u32)
        .map(|i| if i < np { proto.and_then(|p| p.local_at(i, 0).or_else(|| p.local_at(i, 1))).map(str::to_string) } else { None })
        .collect();
    let params: Vec<Val> = rf.params.iter().chain(rf.varargs.iter()).map(|p| g.node(*p).val).collect();
    let _ = T_FN;
    let _ = T_STR;
    Some(Lifted {
        frame: root,
        closure: rf.closure,
        nparams: np,
        params,
        stmts,
        outputs,
        tables,
        states,
        score,
        ops: len as u32,
        opaque,
        table_names,
        inplace,
        hints,
        pnames,
    })
}

fn table_escapes(g: &Graph, t: u32, rets: &[NodeId]) -> bool {
    rets.iter().any(|r| g.node(*r).val == Val { tt: T_TABLE, bits: t as u64 })
}

/// A table made inside whose contents something needed reads as a whole
/// (table.concat, unpack, #t): its writes are data.
fn tables_used_whole(g: &Graph, canon: &[NodeId], needed: &[bool], first: NodeId, st: &HashMap<u32, u8>) -> HashSet<u32> {
    let mut out = HashSet::new();
    for (i, &c) in canon.iter().enumerate() {
        if c == NONE || !needed[i] {
            continue;
        }
        let n = first + i as u32;
        if c != n {
            continue;
        }
        let nd = g.node(n);
        if st.get(&nd.frame).copied() != Some(1) {
            continue;
        }
        if matches!(nd.kind, K::Call | K::Len | K::TNew) {
            for a in g.args_of(n) {
                if *a != NONE && g.node(*a).val.tt == T_TABLE {
                    out.insert(g.node(*a).val.bits as u32);
                }
            }
        }
    }
    out
}

#[allow(dead_code)]
fn local_table_used(g: &Graph, canon: &[NodeId], needed: &[bool], first: NodeId, t: u32, st: &HashMap<u32, u8>) -> bool {
    let tv = Val { tt: T_TABLE, bits: t as u64 };
    for (i, &c) in canon.iter().enumerate() {
        if c == NONE || !needed[i] {
            continue;
        }
        let n = first + i as u32;
        if c != n {
            continue;
        }
        let nd = g.node(n);
        if st.get(&nd.frame).copied() != Some(1) {
            continue;
        }
        if matches!(nd.kind, K::Call | K::Len | K::TNew) {
            for a in g.args_of(n) {
                if *a != NONE && g.node(*a).val == tv {
                    return true;
                }
            }
        }
    }
    false
}
