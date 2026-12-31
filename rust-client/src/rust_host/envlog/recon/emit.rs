//! Lua text for a lifted, rolled function: locals named by the script's own
//! debug info where it has some, single-use temporaries inlined, loops with
//! their index, loop-carried variables updated together at the end of the
//! body (`left, right = right, bit32.bxor(left, mix(right, round))`).
use std::collections::{HashMap, HashSet};

use super::graph::{arith, lop, Graph, NodeId, Val, K, NONE, T_BOOL, T_NIL, T_NUM, T_STR};
use super::lift::{Ex, Lifted, TabOrigin, SK};
use super::roll::{Gx, Item, Rolled};

pub struct Names {
    pub tables: HashMap<u32, String>,
    pub states: HashMap<u32, String>,
    pub helpers: Vec<String>,
    pub helper_pure: Vec<bool>,
    pub used: HashSet<String>,
    /// Constant tables made for per-iteration constants (name, values).
    pub consts: Vec<(String, Vec<Val>)>,
}

impl Names {
    pub fn new() -> Names {
        let mut used = HashSet::new();
        for k in [
            "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then",
            "true", "until", "while", "continue", "bit32", "string", "table", "math", "buffer", "utf8", "print", "assert", "error", "select", "type",
            "tostring", "tonumber", "pairs", "ipairs", "next", "unpack", "rawget", "rawset", "setmetatable", "getmetatable", "pcall", "game", "_G",
        ] {
            used.insert(k.to_string());
        }
        Names { tables: HashMap::new(), states: HashMap::new(), helpers: Vec::new(), helper_pure: Vec::new(), used, consts: Vec::new() }
    }
    pub fn fresh(&mut self, base: &str) -> String {
        let base = sanitize(base);
        if self.used.insert(base.clone()) {
            return base;
        }
        for i in 2.. {
            let n = format!("{base}{i}");
            if self.used.insert(n.clone()) {
                return n;
            }
        }
        unreachable!()
    }
}

pub fn sanitize(s: &str) -> String {
    let mut o: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if o.is_empty() || o.chars().next().unwrap().is_ascii_digit() {
        o.insert(0, '_');
    }
    if o.len() > 32 {
        o.truncate(32);
    }
    o
}

pub fn num_text(d: f64) -> String {
    if d.is_nan() {
        return "(0 / 0)".into();
    }
    if d.is_infinite() {
        return if d > 0.0 { "math.huge".into() } else { "-math.huge".into() };
    }
    if d == d.trunc() && d.abs() < 9.007e15 {
        if d == 0.0 && d.is_sign_negative() {
            return "-0".into();
        }
        return format!("{}", d as i64);
    }
    let s = format!("{d:?}");
    s
}

pub fn str_lit(b: &[u8]) -> String {
    let mut o = String::with_capacity(b.len() + 2);
    o.push('"');
    for &c in b {
        match c {
            b'"' => o.push_str("\\\""),
            b'\\' => o.push_str("\\\\"),
            b'\n' => o.push_str("\\n"),
            b'\r' => o.push_str("\\r"),
            b'\t' => o.push_str("\\t"),
            0x20..=0x7e => o.push(c as char),
            _ => o.push_str(&format!("\\x{c:02X}")),
        }
    }
    o.push('"');
    o
}

pub fn val_text(g: &Graph, v: Val) -> Option<String> {
    Some(match v.tt {
        T_NIL => "nil".into(),
        T_BOOL => if v.bits != 0 { "true".into() } else { "false".into() },
        T_NUM => num_text(f64::from_bits(v.bits)),
        T_STR => str_lit(g.str_bytes(v.bits as u32)?),
        _ => return None,
    })
}

/// A rendered expression and its precedence (atoms 100).
#[derive(Clone)]
struct E {
    s: String,
    p: u8,
}

fn atom(s: String) -> E {
    E { s, p: 100 }
}

fn bin(a: E, op: &str, b: E, p: u8, right_assoc: bool) -> E {
    let wrap = |e: E, need: bool| if need { format!("({})", e.s) } else { e.s };
    let la = if right_assoc { a.p <= p } else { a.p < p };
    let rb = if right_assoc { b.p < p } else { b.p <= p };
    E { s: format!("{} {op} {}", wrap(a, la), wrap(b, rb)), p }
}

fn arith_prec(op: u8) -> (u8, bool) {
    match op {
        arith::ADD | arith::SUB => (60, false),
        arith::POW => (90, true),
        _ => (70, false),
    }
}

/// A function's text.
pub struct FnText {
    pub lines: Vec<String>,
    pub params: Vec<String>,
    /// Unexplained data branches: (line, condition text).
    pub branches: Vec<(u32, String)>,
    /// Opaque calls kept as their recorded results.
    pub opaque: Vec<String>,
    /// Captured / state tables it uses.
    pub tables: Vec<u32>,
    pub states: Vec<u32>,
    /// Statements written / loops.
    pub nstmts: usize,
    pub loops: Vec<(u32, String)>,
    /// Loop ends guessed from a length (no VM loop to read the limit from).
    pub guesses: Vec<String>,
}

struct Em<'a> {
    g: &'a Graph,
    lf: &'a Lifted,
    rl: &'a Rolled,
    nm: &'a mut Names,
    params: Vec<String>,
    /// Variable of each statement's results.
    var: HashMap<(u32, u8), String>,
    /// Statements inlined into their single use.
    inl: HashSet<u32>,
    uses: HashMap<u32, u32>,
    /// Carry variables: (template stmt, depth) -> name.
    cvar: HashMap<(u32, u32), String>,
    /// Loop index: loop -> (var, a, b) with index value a + b * k.
    lidx: HashMap<u32, (String, f64, f64)>,
    /// Statements whose new value is held in a temp until the loop's shift.
    tmp: HashMap<u32, String>,
    lines: Vec<String>,
    branches: Vec<(u32, String)>,
    opaque: Vec<String>,
    tables: Vec<u32>,
    states: Vec<u32>,
    loops: Vec<(u32, String)>,
    guesses: Vec<String>,
    depth: usize,
    nstmts: usize,
    /// Params used (anywhere) other than as a carry init.
    hints: HashMap<u32, String>,
}

pub fn emit_fn(g: &Graph, lf: &Lifted, rl: &Rolled, nm: &mut Names, name: &str, param_names: Vec<String>, hints: HashMap<u32, String>) -> FnText {
    let mut em = Em {
        g,
        lf,
        rl,
        nm,
        params: param_names,
        var: HashMap::new(),
        inl: HashSet::new(),
        uses: HashMap::new(),
        cvar: HashMap::new(),
        lidx: HashMap::new(),
        tmp: HashMap::new(),
        lines: Vec::new(),
        branches: Vec::new(),
        opaque: Vec::new(),
        tables: Vec::new(),
        states: Vec::new(),
        loops: Vec::new(),
        guesses: Vec::new(),
        depth: 1,
        nstmts: 0,
        hints,
    };
    em.count_uses();
    em.plan_inline();
    let header = format!("local function {name}({})", em.params.join(", "));
    let items = rl.items.clone();
    em.block(&items);
    let outs: Vec<String> = rl.outs.iter().map(|o| em.gx(o).s).collect();
    if !outs.is_empty() {
        let l = format!("return {}", outs.join(", "));
        em.line(l);
    }
    let mut lines = vec![header];
    lines.append(&mut em.lines);
    lines.push("end".into());
    FnText {
        lines,
        params: em.params.clone(),
        branches: em.branches,
        opaque: em.opaque,
        tables: em.tables,
        states: em.states,
        nstmts: em.nstmts,
        loops: em.loops,
        guesses: em.guesses,
    }
}

impl<'a> Em<'a> {
    fn line(&mut self, s: String) {
        self.lines.push(format!("{}{}", "\t".repeat(self.depth), s));
    }

    fn live(&self, t: u32) -> bool {
        !self.rl.dead[t as usize]
    }

    fn count_uses(&mut self) {
        let mut uses: HashMap<u32, u32> = HashMap::new();
        let mut add = |g: &Gx| {
            if let Gx::Ref(t, _) = g {
                *uses.entry(*t).or_insert(0) += 1;
            }
        };
        for (t, ops) in self.rl.gen.iter().enumerate() {
            if self.rl.dead[t] {
                continue;
            }
            for g in ops {
                add(g);
            }
        }
        for g in &self.rl.outs {
            add(g);
        }
        for l in &self.rl.loops {
            for c in l.carried.values() {
                for g in c.init.iter().flatten() {
                    add(g);
                }
            }
        }
        self.uses = uses;
    }

    fn effect(&self, t: u32) -> bool {
        let s = &self.lf.stmts[t as usize];
        match s.k {
            SK::TWrite | SK::StateW | SK::Opaque | SK::Guard => true,
            SK::Helper => !self.nm.helper_pure.get(s.name as usize).copied().unwrap_or(false),
            SK::Builtin => {
                let n = self.g.name(s.name);
                n.starts_with("buffer.write") || matches!(n, "table.insert" | "table.remove" | "table.clear")
            }
            _ => false,
        }
    }

    fn reads_memory(&self, t: u32) -> bool {
        let s = &self.lf.stmts[t as usize];
        matches!(s.k, SK::TRead | SK::Helper | SK::Opaque) || (s.k == SK::Builtin && {
            let n = self.g.name(s.name);
            n.starts_with("buffer.read") || matches!(n, "table.concat" | "table.unpack" | "unpack" | "buffer.tostring")
        }) || s.args.iter().any(|a| matches!(a, Ex::State(_)))
    }

    /// Reads a loop-carried variable (itself or through what is inlined into it).
    fn reads_carry(&self, t: u32) -> bool {
        self.rl.gen[t as usize].iter().any(|g| match g {
            Gx::Carry(..) | Gx::After(..) => true,
            Gx::Ref(x, 0) => *x < t && self.inl.contains(x) && self.reads_carry(*x),
            _ => false,
        })
    }

    fn carried(&self, t: u32) -> bool {
        self.rl.owner[t as usize].is_some_and(|l| self.rl.loops[l as usize].carried.contains_key(&t))
    }

    /// Single-use, unnamed, pure values used later in the same body, with no
    /// effect between that could change what they read.
    fn plan_inline(&mut self) {
        // The user of each statement (the first one found) and where.
        let mut user: HashMap<u32, u32> = HashMap::new();
        for (t, ops) in self.rl.gen.iter().enumerate() {
            if self.rl.dead[t] {
                continue;
            }
            for g in ops {
                if let Gx::Ref(x, 0) = g {
                    user.entry(*x).or_insert(t as u32);
                }
            }
        }
        let n = self.lf.stmts.len() as u32;
        // The return statement is the last user of all.
        for g in &self.rl.outs {
            if let Gx::Ref(x, 0) = g {
                user.entry(*x).or_insert(n);
            }
        }
        for t in 0..n {
            if !self.live(t) || self.uses.get(&t).copied().unwrap_or(0) != 1 {
                continue;
            }
            let s = &self.lf.stmts[t as usize];
            if s.nres != 1 || matches!(s.k, SK::TWrite | SK::StateW | SK::Guard | SK::Opaque | SK::TNew) || self.carried(t) {
                continue;
            }
            if s.k == SK::Helper && !self.nm.helper_pure.get(s.name as usize).copied().unwrap_or(false) {
                continue;
            }
            if s.vname.is_some() && !matches!(s.k, SK::Helper | SK::Builtin) && s.k != SK::TRead {
                // A local the script named stays a local.
                continue;
            }
            if s.vname.is_some() {
                continue;
            }
            let Some(&u) = user.get(&t) else { continue };
            let uowner = if u == n { None } else { self.rl.owner[u as usize] };
            if u <= t || uowner != self.rl.owner[t as usize] {
                continue;
            }
            let mem = self.reads_memory(t);
            let rc = self.reads_carry(t);
            let mut ok = true;
            for m in (t + 1)..u.min(n) {
                if !self.live(m) {
                    continue;
                }
                // A loop variable it reads is written between: moving it would read the new value.
                if rc && self.carried(m) {
                    ok = false;
                    break;
                }
                if self.rl.owner[m as usize] != self.rl.owner[t as usize] {
                    // A nested loop between: it may write anything.
                    if mem {
                        ok = false;
                        break;
                    }
                    continue;
                }
                if (mem && (self.effect(m) || self.lf.stmts[m as usize].k == SK::Helper)) || (self.effect(t) && self.effect(m)) {
                    ok = false;
                    break;
                }
            }
            if ok {
                self.inl.insert(t);
            }
        }
    }

    fn tname(&mut self, tid: u32) -> String {
        // A parameter table is the parameter's name in this function (not shared).
        if let Some(TabOrigin::Param(i)) = self.lf.tables.get(&tid) {
            return self.params.get(*i as usize).cloned().unwrap_or_else(|| "t".into());
        }
        if let Some(n) = self.nm.tables.get(&tid) {
            if !self.tables.contains(&tid) && !matches!(self.lf.tables.get(&tid), Some(TabOrigin::Local(_))) {
                self.tables.push(tid);
            }
            return n.clone();
        }
        let base = match self.lf.tables.get(&tid) {
            Some(TabOrigin::Param(i)) => self.params.get(*i as usize).cloned().unwrap_or_else(|| "t".into()),
            Some(TabOrigin::Local(t)) => self.lf.stmts.get(*t as usize).and_then(|s| s.vname.clone()).unwrap_or_else(|| "t".into()),
            _ => self.lf.table_names.get(&tid).cloned().unwrap_or_else(|| "tbl".into()),
        };
        let name = match self.lf.tables.get(&tid) {
            Some(TabOrigin::Param(_)) => base,
            _ => self.nm.fresh(&base),
        };
        self.nm.tables.insert(tid, name.clone());
        if matches!(self.lf.tables.get(&tid), Some(TabOrigin::Captured | TabOrigin::State) | None) && !self.tables.contains(&tid) {
            self.tables.push(tid);
        }
        name
    }

    fn sname(&mut self, loc: u32) -> String {
        if let Some(n) = self.nm.states.get(&loc) {
            return n.clone();
        }
        let base = self.g.loc_names.get(&loc).cloned().unwrap_or_else(|| "state".into());
        let n = self.nm.fresh(&base);
        self.nm.states.insert(loc, n.clone());
        if !self.states.contains(&loc) {
            self.states.push(loc);
        }
        n
    }

    fn ex_atom(&mut self, e: &Ex) -> E {
        match e {
            Ex::Param(i) => atom(self.params.get(*i as usize).cloned().unwrap_or_else(|| format!("a{}", i + 1))),
            Ex::Table(t) => {
                let n = self.tname(*t);
                atom(n)
            }
            Ex::State(l) => {
                let n = self.sname(*l);
                atom(n)
            }
            Ex::Lit(v) => atom(val_text(self.g, *v).unwrap_or_else(|| "nil".into())),
            Ex::Ref(t, r) => self.refx(*t, *r),
        }
    }

    fn refx(&mut self, t: u32, r: u8) -> E {
        if r == 0 {
            if let Some(tv) = self.tmp.get(&t) {
                return atom(tv.clone());
            }
        }
        if let Some(v) = self.var.get(&(t, r)) {
            return atom(v.clone());
        }
        if r == 0 && self.inl.contains(&t) {
            return self.expr(t);
        }
        // Not written yet (should not happen): its recorded value.
        let v = self.lf.stmts[t as usize].vals.get(r as usize).copied().unwrap_or(Val::NIL);
        atom(val_text(self.g, v).unwrap_or_else(|| "nil".into()))
    }

    /// The index value k (from 0) of loop l, as an expression of its variable.
    fn kx(&mut self, l: u32) -> (String, f64, f64) {
        if let Some(x) = self.lidx.get(&l) {
            return x.clone();
        }
        ("_k".into(), 0.0, 1.0)
    }

    fn gx(&mut self, g: &Gx) -> E {
        match g {
            Gx::Lin { c0, terms } => {
                if terms.is_empty() {
                    return atom(num_text(*c0));
                }
                // c0 + sum coef * (i - a) / b
                let mut konst = *c0;
                let mut parts: Vec<E> = Vec::new();
                for (l, coef) in terms {
                    let (v, a, b) = self.kx(*l);
                    let m = coef / b;
                    konst -= m * a;
                    parts.push(if m == 1.0 { atom(v) } else if m == -1.0 { E { s: format!("-{v}"), p: 80 } } else { bin(atom(num_text(m)), "*", atom(v), 70, false) });
                }
                let mut e = parts.remove(0);
                for p in parts {
                    e = bin(e, "+", p, 60, false);
                }
                if konst != 0.0 {
                    if konst < 0.0 {
                        e = bin(e, "-", atom(num_text(-konst)), 60, false);
                    } else {
                        e = bin(e, "+", atom(num_text(konst)), 60, false);
                    }
                }
                e
            }
            Gx::Val(v) => atom(val_text(self.g, *v).unwrap_or_else(|| "nil".into())),
            Gx::Seq { vals, q, l } => {
                let name = self.const_table(vals);
                let (v, a, b) = self.kx(*l);
                // k = (v - a) / b
                let k = if a == 0.0 && b == 1.0 { atom(v.clone()) } else if b == 1.0 { bin(atom(v.clone()), "-", atom(num_text(a)), 60, false) } else { atom(format!("(({v} - {}) / {})", num_text(a), num_text(b))) };
                let idx = if (*q as usize) < self.loop_count(*l) as usize { bin(bin(k, "%", atom(q.to_string()), 70, false), "+", atom("1".into()), 60, false) } else { bin(k, "+", atom("1".into()), 60, false) };
                let idx = simplify_plus1(idx);
                atom(format!("{name}[{}]", idx.s))
            }
            Gx::Ref(t, r) => self.refx(*t, *r),
            Gx::Atom(e) => self.ex_atom(e),
            Gx::Carry(t, d, _) => atom(self.cvar.get(&(*t, *d)).cloned().unwrap_or_else(|| "nil".into())),
            Gx::After(t, m, _) => atom(self.cvar.get(&(*t, m + 1)).cloned().unwrap_or_else(|| "nil".into())),
        }
    }

    fn loop_count(&self, l: u32) -> u32 {
        self.rl.loops[l as usize].c
    }

    fn const_table(&mut self, vals: &[Val]) -> String {
        if let Some((n, _)) = self.nm.consts.iter().find(|(_, v)| v == vals) {
            return n.clone();
        }
        let n = self.nm.fresh("K");
        self.nm.consts.push((n.clone(), vals.to_vec()));
        n
    }

    fn op(&mut self, t: u32, o: usize) -> E {
        let g = self.rl.gen[t as usize][o].clone();
        self.gx(&g)
    }

    fn args_text(&mut self, t: u32, from: usize) -> String {
        let n = self.rl.gen[t as usize].len();
        (from..n).map(|o| self.op(t, o).s).collect::<Vec<_>>().join(", ")
    }

    /// The expression a statement computes (result 0).
    fn expr(&mut self, t: u32) -> E {
        let s = self.lf.stmts[t as usize].clone();
        match s.k {
            SK::Arith(op) => {
                let (p, ra) = arith_prec(op);
                let a = self.op(t, 0);
                let b = self.op(t, 1);
                bin(a, arith::sym(op), b, p, ra)
            }
            SK::Unm => {
                let a = self.op(t, 0);
                E { s: if a.p < 80 || a.s.starts_with('-') { format!("-({})", a.s) } else { format!("-{}", a.s) }, p: 80 }
            }
            SK::Not => {
                let a = self.op(t, 0);
                E { s: if a.p < 80 { format!("not ({})", a.s) } else { format!("not {}", a.s) }, p: 80 }
            }
            SK::Len => {
                let a = self.op(t, 0);
                E { s: if a.p < 100 { format!("#({})", a.s) } else { format!("#{}", a.s) }, p: 80 }
            }
            SK::Concat => {
                let n = self.rl.gen[t as usize].len();
                let mut e = self.op(t, n - 1);
                for o in (0..n - 1).rev() {
                    let a = self.op(t, o);
                    e = bin(a, "..", e, 50, true);
                }
                e
            }
            SK::And | SK::Or => {
                let a = self.op(t, 0);
                let b = self.op(t, 1);
                if s.k == SK::And { bin(a, "and", b, 30, false) } else { bin(a, "or", b, 20, false) }
            }
            SK::Builtin => {
                let name = self.g.name(s.name).to_string();
                let name = if name == "unpack" { "table.unpack".to_string() } else { name };
                let a = self.args_text(t, 0);
                atom(format!("{name}({a})"))
            }
            SK::Helper => {
                let name = self.nm.helpers.get(s.name as usize).cloned().unwrap_or_else(|| "f".into());
                let a = self.args_text(t, 0);
                atom(format!("{name}({a})"))
            }
            SK::TRead => {
                let tn = if s.aux == 7 { self.op(t, 1).s } else { self.tname(s.table) };
                let k = self.op(t, 0);
                atom(index_text(&tn, &k.s))
            }
            SK::TNew => {
                if s.op == 1 {
                    let a = self.args_text(t, 0);
                    atom(format!("table.pack({a})"))
                } else {
                    atom("{}".into())
                }
            }
            SK::Opaque => {
                let v = s.vals.first().copied().unwrap_or(Val::NIL);
                atom(val_text(self.g, v).unwrap_or_else(|| "nil".into()))
            }
            _ => atom("nil".into()),
        }
    }

    /// The condition that holds when the guard's jump went the way `taken`.
    fn guard_cond(&mut self, t: u32, taken: bool) -> String {
        let s = self.lf.stmts[t as usize].clone();
        let a = self.op(t, 0);
        let b = if self.rl.gen[t as usize].len() > 1 { Some(self.op(t, 1)) } else { None };
        let cmp = |a: E, op: &str, b: E| bin(a, op, b, 40, false).s;
        let (pos, neg) = match s.op {
            lop::JUMPIF => (a.s.clone(), format!("not {}", wrap80(&a))),
            lop::JUMPIFNOT => (format!("not {}", wrap80(&a)), a.s.clone()),
            lop::JUMPIFEQ => (cmp(a.clone(), "==", b.clone().unwrap()), cmp(a, "~=", b.unwrap())),
            lop::JUMPIFNOTEQ => (cmp(a.clone(), "~=", b.clone().unwrap()), cmp(a, "==", b.unwrap())),
            lop::JUMPIFLE => (cmp(a.clone(), "<=", b.clone().unwrap()), cmp(a, ">", b.unwrap())),
            lop::JUMPIFNOTLE => (cmp(a.clone(), ">", b.clone().unwrap()), cmp(a, "<=", b.unwrap())),
            lop::JUMPIFLT => (cmp(a.clone(), "<", b.clone().unwrap()), cmp(a, ">=", b.unwrap())),
            lop::JUMPIFNOTLT => (cmp(a.clone(), ">=", b.clone().unwrap()), cmp(a, "<", b.unwrap())),
            _ => {
                // JUMPXEQK*: jump when a == k (NOT bit: when a ~= k).
                let b = b.unwrap_or_else(|| atom("nil".into()));
                let eq = cmp(a.clone(), "==", b.clone());
                let ne = cmp(a, "~=", b);
                if s.neg != 0 { (ne, eq) } else { (eq, ne) }
            }
        };
        if taken { pos } else { neg }
    }

    fn line_of(&self, t: u32) -> u32 {
        let s = &self.lf.stmts[t as usize];
        self.g.protos.get(&s.proto).map(|p| p.line_at(s.pc)).unwrap_or(0)
    }

    fn block(&mut self, items: &[Item]) {
        for it in items {
            match it {
                Item::S(t) => self.stmt(*t),
                Item::L(l, body) => self.emit_loop(*l, body),
            }
        }
    }

    fn vname_for(&mut self, t: u32) -> String {
        let s = &self.lf.stmts[t as usize];
        let base = s.vname.clone().unwrap_or_else(|| match s.k {
            SK::TRead => "v".into(),
            SK::Builtin => {
                let n = self.g.name(s.name);
                match n {
                    "string.byte" => "b".into(),
                    "string.char" => "c".into(),
                    _ => "x".into(),
                }
            }
            _ => "x".into(),
        });
        self.nm.fresh(&base)
    }

    fn stmt(&mut self, t: u32) {
        if !self.live(t) || self.inl.contains(&t) {
            return;
        }
        self.nstmts += 1;
        let s = self.lf.stmts[t as usize].clone();
        let owner = self.rl.owner[t as usize];
        let carry = owner.and_then(|l| self.rl.loops[l as usize].carried.get(&t).cloned().map(|c| (l, c)));
        match s.k {
            SK::TWrite => {
                let tn = if s.aux == 7 { self.op(t, 2).s } else { self.tname(s.table) };
                let k = self.op(t, 0);
                let v = self.op(t, 1);
                self.line(format!("{} = {}", index_text(&tn, &k.s), v.s));
                return;
            }
            SK::StateW => {
                let n = self.sname(s.name);
                let v = self.op(t, 0);
                self.line(format!("{n} = {}", v.s));
                return;
            }
            SK::Guard => {
                if s.aux == 2 {
                    return;
                }
                let line = self.line_of(t);
                let cond = self.guard_cond(t, s.aux == 1);
                self.line(format!("-- branch (L{line}): only this way in the recorded calls; the other path never ran"));
                self.line(format!("assert({cond}, \"a path the trace never saw (L{line})\")"));
                self.branches.push((line, cond));
                return;
            }
            SK::TNew if s.op != 1 && carry.is_none() => {
                let tn = self.tname(s.table);
                self.var.insert((t, 0), tn.clone());
                self.line(format!("local {tn} = {{}}"));
                return;
            }
            _ => {}
        }
        if s.k == SK::Opaque {
            let nm = if s.name != 0 { self.g.name(s.name).to_string() } else { "an unseen function".to_string() };
            self.line(format!("-- {nm}(...) ran here: the log cannot see into it; its recorded result is used"));
            if !self.opaque.contains(&nm) {
                self.opaque.push(nm);
            }
        }
        let used = self.uses.get(&t).copied().unwrap_or(0) > 0 || carry.is_some();
        if s.nres > 1 {
            let mut names = Vec::new();
            for r in 0..s.nres {
                let n = self.nm.fresh(&format!("{}{}", s.vname.clone().unwrap_or_else(|| "r".into()), r + 1));
                self.var.insert((t, r), n.clone());
                names.push(n);
            }
            let e = self.expr(t);
            self.line(format!("local {} = {}", names.join(", "), e.s));
            return;
        }
        let e = if s.k == SK::TNew { self.expr(t) } else { self.expr(t) };
        if !used {
            // A call as a statement (an opaque one is only the comment above).
            if matches!(s.k, SK::Helper | SK::Builtin) && e.s.ends_with(')') {
                self.line(e.s);
            }
            return;
        }
        if let Some((_l, c)) = carry {
            // Written straight to its variable when nothing later in the body
            // needs the old value and it carries one iteration only.
            if c.depth == 1 && !self.old_value_used_after(t) {
                let v = self.cvar.get(&(t, 1)).cloned().unwrap();
                self.line(format!("{v} = {}", e.s));
                self.var.insert((t, 0), v);
            } else {
                let base = format!("{}_new", self.cvar.get(&(t, 1)).cloned().unwrap_or_else(|| "x".into()));
                let n = self.nm.fresh(&base);
                self.line(format!("local {n} = {}", e.s));
                self.tmp.insert(t, n);
            }
            return;
        }
        let n = self.vname_for(t);
        self.line(format!("local {n} = {}", e.s));
        self.var.insert((t, 0), n);
    }

    fn old_value_used_after(&self, t: u32) -> bool {
        let Some(l) = self.rl.owner[t as usize] else { return false };
        let li = &self.rl.loops[l as usize];
        for m in t..li.s0 + li.p {
            if !self.live(m) {
                continue;
            }
            for g in &self.rl.gen[m as usize] {
                if let Gx::Carry(x, _, _) = g {
                    if *x == t && m >= t {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn emit_loop(&mut self, l: u32, body: &[Item]) {
        let li = self.rl.loops[l as usize].clone();
        // Carry variables, declared and initialised before the loop.
        let mut keys: Vec<u32> = li.carried.keys().copied().collect();
        keys.sort();
        let mut decl_names = Vec::new();
        let mut decl_vals = Vec::new();
        for t in &keys {
            let c = &li.carried[t];
            for d in 1..=c.depth {
                let init = c.init.get(d as usize - 1).cloned().flatten();
                // Named after the parameter it starts as (left, right), else the local.
                let pname = match &init {
                    Some(Gx::Atom(Ex::Param(i))) => self.params.get(*i as usize).cloned(),
                    _ => None,
                };
                let base = pname.clone().or_else(|| self.lf.stmts[*t as usize].vname.clone()).unwrap_or_else(|| if d == 1 { "v".into() } else { format!("v_{d}") });
                let reuse = pname.as_ref().is_some_and(|p| !self.param_used_elsewhere(p, *t, d));
                let name = if reuse { base.clone() } else { self.nm.fresh(&base) };
                self.cvar.insert((*t, d), name.clone());
                if reuse {
                    continue;
                }
                let iv = match init {
                    Some(g) => self.gx(&g).s,
                    None => "nil".into(),
                };
                decl_names.push(name);
                decl_vals.push(iv);
            }
        }
        if !decl_names.is_empty() {
            self.line(format!("local {} = {}", decl_names.join(", "), decl_vals.join(", ")));
        }
        // The header.
        let header;
        if li.while_guard {
            // The condition that kept it going (the iterations' outcome).
            let taken = self.lf.stmts[li.s0 as usize].aux == 1;
            let cond = self.guard_cond(li.s0, taken);
            header = format!("while {cond} do");
            if self.uses_index(l) {
                let k = self.nm.fresh("k");
                self.line(format!("local {k} = 0"));
                self.lidx.insert(l, (k, 0.0, 1.0));
            }
        } else {
            let (a, b, hint) = self.index_of(l);
            let used = self.uses_index(l);
            let var = if used { self.nm.fresh(hint.as_deref().unwrap_or("i")) } else { "_".to_string() };
            self.lidx.insert(l, (var.clone(), a, b));
            let last = a + b * (li.c as f64 - 1.0);
            let end = self.trip_bound(a, b, li.c, li.s0).unwrap_or_else(|| num_text(last));
            header = if b == 1.0 { format!("for {var} = {}, {end} do", num_text(a)) } else { format!("for {var} = {}, {end}, {} do", num_text(a), num_text(b)) };
        }
        self.loops.push((li.c, header.clone()));
        self.line(header);
        self.depth += 1;
        let skip_first = li.while_guard;
        let body: Vec<Item> = if skip_first { body.iter().filter(|i| !matches!(i, Item::S(t) if *t == li.s0)).cloned().collect() } else { body.to_vec() };
        self.block(&body);
        // The shift: every carry variable at once.
        let mut lhs = Vec::new();
        let mut rhs = Vec::new();
        for t in &keys {
            let c = &li.carried[t];
            for d in (1..=c.depth).rev() {
                let v = self.cvar[&(*t, d)].clone();
                if d > 1 {
                    lhs.push(v);
                    rhs.push(self.cvar[&(*t, d - 1)].clone());
                } else if let Some(tv) = self.tmp.get(t).cloned() {
                    lhs.push(v);
                    rhs.push(tv);
                }
            }
        }
        if !lhs.is_empty() {
            // A temp used only by the shift, made by the body's last statement: inline it.
            let last_line = self.lines.last().cloned().unwrap_or_default();
            let ind = "\t".repeat(self.depth);
            let mut merged = false;
            if let Some(rest) = last_line.strip_prefix(&format!("{ind}local ")) {
                if let Some((n, e)) = rest.split_once(" = ") {
                    if let Some(pos) = rhs.iter().position(|r| r == n) {
                        let tv_uses = rhs.iter().filter(|r| *r == n).count();
                        let t_of = self.tmp.iter().find(|(_, v)| v.as_str() == n).map(|(k, _)| *k);
                        if tv_uses == 1 && t_of.is_some_and(|t| self.uses.get(&t).copied().unwrap_or(0) == 0) {
                            rhs[pos] = e.to_string();
                            self.lines.pop();
                            merged = true;
                        }
                    }
                }
            }
            let _ = merged;
            self.line(format!("{} = {}", lhs.join(", "), rhs.join(", ")));
        }
        if li.while_guard {
            if let Some((k, _, _)) = self.lidx.get(&l).cloned() {
                self.line(format!("{k} = {k} + 1"));
            }
        }
        self.depth -= 1;
        self.line("end".into());
        for t in &keys {
            self.tmp.remove(t);
        }
    }

    fn param_used_elsewhere(&self, p: &str, t: u32, d: u32) -> bool {
        let Some(i) = self.params.iter().position(|x| x == p) else { return true };
        let target = Gx::Atom(Ex::Param(i as u32));
        let mut n = 0;
        for (s, ops) in self.rl.gen.iter().enumerate() {
            if self.rl.dead[s] {
                continue;
            }
            n += ops.iter().filter(|g| **g == target).count();
        }
        n += self.rl.outs.iter().filter(|g| **g == target).count();
        for (li, l) in self.rl.loops.iter().enumerate() {
            for (tt, c) in &l.carried {
                for (m, g) in c.init.iter().enumerate() {
                    if g.as_ref() == Some(&target) && !(*tt == t && m as u32 + 1 == d && li as u32 == self.rl.owner[t as usize].unwrap_or(u32::MAX)) {
                        n += 1;
                    }
                }
            }
        }
        n > 0
    }

    fn uses_index(&self, l: u32) -> bool {
        let has = |g: &Gx| match g {
            Gx::Lin { terms, .. } => terms.iter().any(|(x, _)| *x == l),
            Gx::Seq { l: x, .. } => *x == l,
            _ => false,
        };
        self.rl.gen.iter().enumerate().any(|(t, ops)| !self.rl.dead[t] && ops.iter().any(has))
    }

    /// The loop's index (a, b, name hint): from an operand linear in it with
    /// step 1 or -1 (the script's own index), else 1, 2, ...
    fn index_of(&self, l: u32) -> (f64, f64, Option<String>) {
        let mut best: Option<(f64, f64, Option<String>)> = None;
        for (t, ops) in self.rl.gen.iter().enumerate() {
            if self.rl.dead[t] {
                continue;
            }
            for (o, g) in ops.iter().enumerate() {
                if let Gx::Lin { c0, terms } = g {
                    if terms.len() == 1 && terms[0].0 == l && terms[0].1.abs() >= 1.0 && terms[0].1 == terms[0].1.trunc() && *c0 == c0.trunc() {
                        let hint = self.hints.get(&((t as u32) << 8 | o as u32)).cloned();
                        let cand = (*c0, terms[0].1, hint.clone());
                        let better = match &best {
                            None => true,
                            Some((_, bb, bh)) => (bh.is_none() && hint.is_some()) || (bb.abs() != 1.0 && terms[0].1.abs() == 1.0 && !(bh.is_some() && hint.is_none())),
                        };
                        if better {
                            best = Some(cand);
                        }
                    }
                }
            }
        }
        best.unwrap_or((1.0, 1.0, None))
    }

    /// The loop's end as the length of a string the function has (`#data`),
    /// when that length bounds the recorded trip count exactly.
    fn trip_bound(&mut self, a: f64, b: f64, c: u32, s0: u32) -> Option<String> {
        if b <= 0.0 {
            return None;
        }
        let last = a + b * (c as f64 - 1.0);
        let next = a + b * c as f64;
        // The VM's own loop, when this one is a numeric for of the function:
        // its limit says what the end is (a constant stays a constant, even
        // when a string happened to be that long).
        match self.vm_limit(c, s0) {
            Some(Ok(None)) => return None,
            Some(Ok(Some(t))) => return Some(t),
            _ => {}
        }
        let mut cands: Vec<(String, f64)> = Vec::new();
        for (i, v) in self.lf.params.iter().enumerate() {
            if v.tt == T_STR {
                let n = self.params.get(i).cloned().unwrap_or_default();
                cands.push((n, self.g.str_len(v.bits as u32) as f64));
            }
        }
        for (cand, len) in cands {
            let end = if last <= len && len < next {
                format!("#{cand}")
            } else if last <= len - 1.0 && len - 1.0 < next {
                format!("#{cand} - 1")
            } else {
                continue;
            };
            let g = format!("a loop's end ({end}) is inferred from the trip count ({c}) matching {cand}'s length; no VM loop held the limit, so a constant end would reproduce the recorded calls too");
            if !self.guesses.contains(&g) {
                self.guesses.push(g);
            }
            return Some(end);
        }
        None
    }
}

impl Em<'_> {
    /// The limit of the innermost numeric for loop of the VM around statement
    /// `s0` that ran `c` times: Ok(None) a constant, Ok(Some("#p")) the length
    /// of parameter p, Err: something else (the caller guesses as before).
    fn vm_limit(&self, c: u32, s0: u32) -> Option<Result<Option<String>, ()>> {
        let st = self.lf.stmts.get(s0 as usize)?;
        let loops = self.g.forn.get(&st.frame)?;
        let (_, _, runs) = loops.iter().filter(|(p0, end, runs)| *p0 < st.pc && st.pc < *end && runs.iter().any(|r| r.1 == c)).max_by_key(|e| e.0)?;
        let mut kind: Option<Result<Option<String>, ()>> = None;
        for (n, trips) in runs.iter().filter(|r| r.1 == c) {
            let _ = trips;
            let nd = self.g.node(*n);
            let len_of = |m: NodeId| -> Option<String> {
                if m == NONE || self.g.node(m).kind != K::Len {
                    return None;
                }
                let x = self.g.arg(m, 0);
                (x != NONE && self.g.node(x).kind == K::Param && self.g.node(x).frame == self.lf.frame).then(|| self.params.get(self.g.node(x).x as usize).map(|pn| format!("#{pn}"))).flatten()
            };
            let k = match nd.kind {
                K::Lit => Ok(None),
                K::Len => len_of(*n).map(Some).ok_or(()),
                // #data - 1, #s + 2
                K::Arith if nd.op == arith::SUB || nd.op == arith::ADD => {
                    let (x, y) = (self.g.arg(*n, 0), self.g.arg(*n, 1));
                    match (len_of(x), (y != NONE && self.g.node(y).kind == K::Lit).then(|| self.g.node(y).val.as_num()).flatten()) {
                        (Some(l), Some(d)) if d > 0.0 && d == d.trunc() && d < 1e6 => Ok(Some(format!("{l} {} {}", if nd.op == arith::SUB { "-" } else { "+" }, d as i64))),
                        _ => Err(()),
                    }
                }
                _ => Err(()),
            };
            match &kind {
                None => kind = Some(k),
                Some(prev) if *prev == k => {}
                _ => return Some(Err(())),
            }
        }
        kind
    }
}

fn wrap80(e: &E) -> String {
    if e.p < 80 { format!("({})", e.s) } else { e.s.clone() }
}

fn simplify_plus1(e: E) -> E {
    // "(x - 1) + 1" -> "x"
    if let Some(inner) = e.s.strip_suffix(" - 1 + 1") {
        return atom(inner.to_string());
    }
    e
}

pub fn index_text(t: &str, k: &str) -> String {
    // t.name for identifier string keys.
    if let Some(inner) = k.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !inner.chars().next().unwrap().is_ascii_digit() {
            return format!("{t}.{inner}");
        }
    }
    format!("{t}[{k}]")
}

pub fn table_literal(g: &Graph, entries: &[(Val, Val)]) -> Option<String> {
    table_literal_with(g, entries, &|v| val_text(g, v))
}

/// The same, with values written by `vt` (nested tables).
pub fn table_literal_with(g: &Graph, entries: &[(Val, Val)], vt_of: &dyn Fn(Val) -> Option<String>) -> Option<String> {
    let mut arr: Vec<(i64, Val)> = Vec::new();
    let mut rest: Vec<(Val, Val)> = Vec::new();
    for (k, v) in entries {
        if let Some(d) = k.as_num() {
            if d == d.trunc() && d >= 1.0 && d < 1e9 {
                arr.push((d as i64, *v));
                continue;
            }
        }
        rest.push((*k, *v));
    }
    arr.sort_by_key(|x| x.0);
    let mut parts = Vec::new();
    let mut next = 1i64;
    for (i, v) in &arr {
        let vt = vt_of(*v)?;
        if *i == next {
            parts.push(vt);
            next += 1;
        } else {
            parts.push(format!("[{i}] = {vt}"));
        }
    }
    rest.sort_by(|a, b| a.0.bits.cmp(&b.0.bits));
    for (k, v) in rest {
        let vt = vt_of(v)?;
        let kt = val_text(g, k)?;
        if let Some(inner) = kt.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
            if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !inner.chars().next().unwrap().is_ascii_digit() {
                parts.push(format!("{inner} = {vt}"));
                continue;
            }
        }
        parts.push(format!("[{kt}] = {vt}"));
    }
    Some(format!("{{{}}}", parts.join(", ")))
}
