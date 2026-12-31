//! Loops from repetition: a run of statements whose shapes (op, site, callee)
//! repeat with period p becomes one loop body, its operands generalised
//! across the iterations: the same value (a constant, a parameter), a value
//! of the same iteration, of an earlier one (loop-carried: Feistel's
//! left/right is depth 2), a number linear in the loop indexes, or a table
//! of the constants each iteration used. Outermost first (the longest
//! coverage), then inside each body. A loop whose operands do not fit stays
//! unrolled: the code is longer, never wrong.
use std::collections::HashMap;

use super::graph::{Val, T_NUM};
use super::lift::{Ex, Lifted, SK};

#[derive(Clone, PartialEq, Debug)]
pub enum Gx {
    /// A number: c0 + sum(coef * index of loop l), index counted from 0.
    Lin { c0: f64, terms: Vec<(u32, f64)> },
    /// Any other constant.
    Val(Val),
    /// One constant per iteration of loop `l` (period `q` <= vals.len()).
    Seq { vals: Vec<Val>, q: u32, l: u32 },
    /// Result `r` of statement `t` (a template statement when inside a loop).
    Ref(u32, u8),
    Atom(Ex),
    /// The value of template statement `t` `d` iterations of loop `l` ago.
    Carry(u32, u32, u32),
    /// The value template statement `t` had `m` iterations before loop `l` ended.
    After(u32, u32, u32),
}

impl Gx {
    pub fn of(e: &Ex) -> Gx {
        match e {
            Ex::Lit(v) if v.tt == T_NUM => Gx::Lin { c0: f64::from_bits(v.bits), terms: vec![] },
            Ex::Lit(v) => Gx::Val(*v),
            Ex::Ref(t, r) => Gx::Ref(*t, *r),
            other => Gx::Atom(*other),
        }
    }
    fn refs(&self) -> Option<u32> {
        match self {
            Gx::Ref(t, _) | Gx::Carry(t, _, _) | Gx::After(t, _, _) => Some(*t),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Carry {
    pub depth: u32,
    /// X_{-m} for m = 1..depth (None: never read).
    pub init: Vec<Option<Gx>>,
}

#[derive(Clone, Debug)]
pub struct LoopInfo {
    pub s0: u32,
    pub p: u32,
    pub c: u32,
    /// The body starts with the loop's condition (statement s0); `exit`: the
    /// failing check after the last iteration.
    pub while_guard: bool,
    pub exit: Option<u32>,
    pub carried: HashMap<u32, Carry>,
}

#[derive(Clone, Debug)]
pub enum Item {
    S(u32),
    L(u32, Vec<Item>),
}

pub struct Rolled {
    pub gen: Vec<Vec<Gx>>,
    pub outs: Vec<Gx>,
    pub loops: Vec<LoopInfo>,
    pub items: Vec<Item>,
    pub dead: Vec<bool>,
    /// The loop a template statement belongs to (innermost).
    pub owner: Vec<Option<u32>>,
}

struct Ctx<'a> {
    lf: &'a Lifted,
    shapes: Vec<u64>,
    gen: Vec<Vec<Gx>>,
    outs: Vec<Gx>,
    loops: Vec<LoopInfo>,
    dead: Vec<bool>,
    owner: Vec<Option<u32>>,
    work: u64,
}

pub fn roll(lf: &Lifted) -> Rolled {
    let n = lf.stmts.len();
    let mut cx = Ctx {
        lf,
        shapes: lf.stmts.iter().map(|s| s.shape()).collect(),
        gen: lf.stmts.iter().map(|s| s.args.iter().map(Gx::of).collect()).collect(),
        outs: lf.outputs.iter().map(Gx::of).collect(),
        loops: Vec::new(),
        dead: vec![false; n],
        owner: vec![None; n],
        work: 0,
    };
    let items = cx.level(0, n as u32, None);
    Rolled { gen: cx.gen, outs: cx.outs, loops: cx.loops, items, dead: cx.dead, owner: cx.owner }
}

const MAX_WORK: u64 = 60_000_000;

impl<'a> Ctx<'a> {
    fn level(&mut self, lo: u32, hi: u32, parent: Option<u32>) -> Vec<Item> {
        if hi <= lo {
            return Vec::new();
        }
        if let Some((s0, p, c, wg, exit)) = self.find(lo, hi) {
            let lid = self.loops.len() as u32;
            if let Some(carried) = self.try_roll(s0, p, c, lid, wg, exit) {
                self.loops.push(LoopInfo { s0, p, c, while_guard: wg, exit, carried });
                for t in s0..s0 + p {
                    self.owner[t as usize] = Some(lid);
                }
                for t in (s0 + p)..(s0 + p * c) {
                    self.dead[t as usize] = true;
                }
                if let Some(e) = exit {
                    self.dead[e as usize] = true;
                }
                let after = s0 + p * c + exit.is_some() as u32;
                let mut items = self.level(lo, s0, parent);
                let body = self.level(s0, s0 + p, Some(lid));
                items.push(Item::L(lid, body));
                items.extend(self.level(after, hi, parent));
                return items;
            }
        }
        (lo..hi).filter(|t| !self.dead[*t as usize]).map(Item::S).collect()
    }

    /// The best repeat in [lo, hi): (start, period, copies, while, exit guard).
    fn find(&mut self, lo: u32, hi: u32) -> Option<(u32, u32, u32, bool, Option<u32>)> {
        let n = hi - lo;
        if n < 2 || self.work > MAX_WORK || super::over() {
            return self.find_while1(lo, hi);
        }
        let pmax = if n > 4000 { 512 } else { n / 2 };
        let mut cands: Vec<(u64, u32, u32, u32)> = Vec::new(); // (coverage, start, p, run len)
        for p in 1..=pmax.max(1) {
            let mut t = lo;
            while t + p < hi {
                self.work += 1;
                if self.shapes[t as usize] == self.shapes[(t + p) as usize] {
                    let st = t;
                    while t + p < hi && self.shapes[t as usize] == self.shapes[(t + p) as usize] {
                        t += 1;
                        self.work += 1;
                    }
                    let run = t - st;
                    if run >= p {
                        let copies = run / p + 1;
                        cands.push(((p * copies) as u64, st, p, run));
                    }
                } else {
                    t += 1;
                }
            }
            if self.work > MAX_WORK || super::over() {
                break;
            }
        }
        cands.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.cmp(&b.2)));
        for &(_, st, p, run) in cands.iter().take(12) {
            let copies = run / p + 1;
            // Rotations: a body that starts with its condition (a while loop).
            let slack = run + p - p * copies;
            for r in 0..=slack.min(p - 1) {
                let s0 = st + r;
                let c = (run - r) / p + 1;
                if c < 2 || p < 2 || self.lf.stmts[s0 as usize].k != SK::Guard || !self.lf.stmts[s0 as usize].wloop {
                    continue;
                }
                if let Some(e) = self.exit_guard(s0, s0 + p * c, hi) {
                    if self.check_only(s0, p, c, Some(e)) {
                        return Some((s0, p, c, true, Some(e)));
                    }
                }
            }
            // A loop without its condition (a for loop, or unrolled).
            if self.check_only(st, p, copies, None) {
                return Some((st, p, copies, false, None));
            }
        }
        self.find_while1(lo, hi)
    }

    /// The check that ends a while loop: the same guard, the other way, right after.
    fn exit_guard(&self, s0: u32, end: u32, hi: u32) -> Option<u32> {
        if end >= hi {
            return None;
        }
        let g = &self.lf.stmts[s0 as usize];
        let e = &self.lf.stmts[end as usize];
        (e.k == SK::Guard && e.proto == g.proto && e.frame == g.frame && e.pc == g.pc && e.aux != g.aux && e.aux != 2 && g.aux != 2).then_some(end)
    }

    /// A while loop that ran once: a guard, a body, the same guard the other way.
    fn find_while1(&mut self, lo: u32, hi: u32) -> Option<(u32, u32, u32, bool, Option<u32>)> {
        for s in lo..hi {
            let g = &self.lf.stmts[s as usize];
            if g.k != SK::Guard || g.aux == 2 || !g.wloop || self.dead[s as usize] {
                continue;
            }
            for e in (s + 1)..hi {
                let x = &self.lf.stmts[e as usize];
                if x.k == SK::Guard && x.proto == g.proto && x.frame == g.frame && x.pc == g.pc {
                    // (a body besides the condition: a loop of only its test never ends)
                    if x.aux != g.aux && x.aux != 2 && e - s >= 2 {
                        if self.check_only(s, e - s, 1, Some(e)) {
                            return Some((s, e - s, 1, true, Some(e)));
                        }
                    }
                    break;
                }
            }
        }
        None
    }

    fn check_only(&mut self, s0: u32, p: u32, c: u32, exit: Option<u32>) -> bool {
        match self.plan(s0, p, c, u32::MAX, exit) {
            // Every carried variable needs its value before the loop.
            Some((_, _, carried)) => c > 1 || carried.values().all(|k| k.init.len() >= k.depth as usize && k.init.iter().all(|i| i.is_some())),
            None => false,
        }
    }

    fn try_roll(&mut self, s0: u32, p: u32, c: u32, lid: u32, _wg: bool, exit: Option<u32>) -> Option<HashMap<u32, Carry>> {
        let (tpl, rew, carried) = self.plan(s0, p, c, lid, exit)?;
        for ((t, o), g) in tpl {
            self.gen[t as usize][o as usize] = g;
        }
        for (t, o, g) in rew {
            if t == u32::MAX {
                self.outs[o as usize] = g;
            } else {
                self.gen[t as usize][o as usize] = g;
            }
        }
        Some(carried)
    }

    /// The generalised operands of the template and the references to rewrite.
    #[allow(clippy::type_complexity)]
    fn plan(&mut self, s0: u32, p: u32, c: u32, lid: u32, exit: Option<u32>) -> Option<(Vec<((u32, u32), Gx)>, Vec<(u32, u32, Gx)>, HashMap<u32, Carry>)> {
        let end = s0 + p * c;
        let inside = |t: u32| t >= s0 && t < end;
        let mut tpl = Vec::new();
        let mut carried: HashMap<u32, Carry> = HashMap::new();
        let mut set_init = |carried: &mut HashMap<u32, Carry>, t: u32, m: u32, g: Gx| -> bool {
            let e = carried.entry(t).or_default();
            if e.init.len() < m as usize {
                e.init.resize(m as usize, None);
            }
            e.depth = e.depth.max(m);
            match &e.init[m as usize - 1] {
                Some(old) => *old == g,
                None => {
                    e.init[m as usize - 1] = Some(g);
                    true
                }
            }
        };
        for j in 0..p {
            let nops = self.gen[(s0 + j) as usize].len();
            for k in 1..c {
                if self.gen[(s0 + k * p + j) as usize].len() != nops {
                    return None;
                }
            }
            for o in 0..nops {
                self.work += c as u64;
                let at = |k: u32| &self.gen[(s0 + k * p + j) as usize][o];
                let last = at(c - 1).clone();
                let g = match &last {
                    Gx::Ref(t, r) if inside(*t) => {
                        let kt = (t - s0) / p;
                        let jt = (t - s0) % p;
                        let d = (c - 1) - kt;
                        if d == 0 {
                            for k in 0..c {
                                if *at(k) != Gx::Ref(s0 + k * p + jt, *r) {
                                    return None;
                                }
                            }
                            Gx::Ref(s0 + jt, *r)
                        } else {
                            for k in 0..c {
                                let x = at(k).clone();
                                if k >= d {
                                    if x != Gx::Ref(s0 + (k - d) * p + jt, *r) {
                                        return None;
                                    }
                                } else {
                                    if x.refs().is_some_and(inside) {
                                        return None;
                                    }
                                    if !set_init(&mut carried, s0 + jt, d - k, x) {
                                        return None;
                                    }
                                }
                            }
                            if *r != 0 {
                                return None;
                            }
                            let e = carried.entry(s0 + jt).or_default();
                            e.depth = e.depth.max(d);
                            Gx::Carry(s0 + jt, d, lid)
                        }
                    }
                    Gx::Lin { .. } | Gx::Val(_) => {
                        let vals: Vec<Gx> = (0..c).map(|k| at(k).clone()).collect();
                        gen_lits(&vals, lid)?
                    }
                    other => {
                        // Must be the same in every iteration (and not inside).
                        if other.refs().is_some_and(inside) {
                            return None;
                        }
                        for k in 0..c {
                            if at(k) != other {
                                return None;
                            }
                        }
                        other.clone()
                    }
                };
                tpl.push(((s0 + j, o as u32), g));
            }
        }
        // References from outside the loop into it: the last iterations only.
        let mut rew = Vec::new();
        let mut need_depth: HashMap<u32, u32> = HashMap::new();
        let mut fix = |g: &Gx, need_depth: &mut HashMap<u32, u32>| -> Result<Option<Gx>, ()> {
            match g {
                Gx::Ref(t, r) if inside(*t) => {
                    let kt = (t - s0) / p;
                    let jt = (t - s0) % p;
                    let m = (c - 1) - kt;
                    if *r != 0 && m != 0 {
                        return Err(());
                    }
                    let e = need_depth.entry(s0 + jt).or_insert(0);
                    *e = (*e).max(m + 1);
                    Ok(Some(Gx::After(s0 + jt, m, lid)))
                }
                Gx::Carry(t, _, _) | Gx::After(t, _, _) if inside(*t) && !(*t >= s0 && *t < s0 + p) => Err(()),
                Gx::Carry(t, _, l) | Gx::After(t, _, l) if inside(*t) && *l != lid => {
                    // An enclosing loop's reference to a statement of this one.
                    let _ = t;
                    Err(())
                }
                _ => Ok(None),
            }
        };
        let n = self.gen.len() as u32;
        for t in 0..n {
            if inside(t) || self.dead[t as usize] || Some(t) == exit {
                continue;
            }
            for (o, g) in self.gen[t as usize].iter().enumerate() {
                match fix(g, &mut need_depth) {
                    Err(()) => return None,
                    Ok(Some(ng)) => rew.push((t, o as u32, ng)),
                    Ok(None) => {}
                }
            }
        }
        for (o, g) in self.outs.iter().enumerate() {
            match fix(g, &mut need_depth) {
                Err(()) => return None,
                Ok(Some(ng)) => rew.push((u32::MAX, o as u32, ng)),
                Ok(None) => {}
            }
        }
        // Carry inits of enclosing loops and existing loops: none may point inside.
        for l in &self.loops {
            for cy in l.carried.values() {
                for g in cy.init.iter().flatten() {
                    if g.refs().is_some_and(inside) {
                        return None;
                    }
                }
            }
        }
        for (t, d) in need_depth {
            if d > c {
                return None;
            }
            let e = carried.entry(t).or_default();
            e.depth = e.depth.max(d);
        }
        // The exit guard's operands: values of the last iteration.
        if let Some(e) = exit {
            for g in &self.gen[e as usize] {
                if let Gx::Ref(t, _) = g {
                    if inside(*t) && (t - s0) / p != c - 1 {
                        return None;
                    }
                }
            }
        }
        for cy in carried.values_mut() {
            if cy.init.len() < cy.depth as usize {
                cy.init.resize(cy.depth as usize, None);
            }
        }
        Some((tpl, rew, carried))
    }
}

/// Constants across the iterations of loop `l`: the same, linear in the
/// index, periodic, or one per iteration.
fn gen_lits(vals: &[Gx], l: u32) -> Option<Gx> {
    if vals.iter().all(|v| *v == vals[0]) {
        return Some(vals[0].clone());
    }
    // Numbers with the same terms: linear in the new index?
    if let Gx::Lin { terms, .. } = &vals[0] {
        if vals.iter().all(|v| matches!(v, Gx::Lin { terms: t, .. } if t == terms)) {
            let c: Vec<f64> = vals.iter().map(|v| if let Gx::Lin { c0, .. } = v { *c0 } else { 0.0 }).collect();
            let b = c[1] - c[0];
            if b.is_finite() && c.iter().enumerate().all(|(k, x)| *x == c[0] + b * k as f64) {
                let mut t = terms.clone();
                t.push((l, b));
                return Some(Gx::Lin { c0: c[0], terms: t });
            }
            if !terms.is_empty() {
                return None;
            }
        }
    }
    // Plain constants: periodic or a table.
    let plain: Option<Vec<Val>> = vals
        .iter()
        .map(|v| match v {
            Gx::Lin { c0, terms } if terms.is_empty() => Some(Val::num(*c0)),
            Gx::Val(x) => Some(*x),
            _ => None,
        })
        .collect();
    let plain = plain?;
    if plain.len() > 4096 {
        return None;
    }
    let n = plain.len();
    for q in 2..=(n / 2).min(64) {
        if (0..n).all(|k| plain[k] == plain[k % q]) {
            return Some(Gx::Seq { vals: plain[..q].to_vec(), q: q as u32, l });
        }
    }
    Some(Gx::Seq { q: n as u32, vals: plain, l })
}
