//! Collapsing: identical statements in a row become one `for` loop, and a
//! `Repeat` event (a site over its event budget) becomes a loop or a
//! "xN, last shown" statement.

use super::blocks::Stmt;
use crate::envlog::model::{EventKind, Value};

/// One simple statement (no binding, no body) waiting to see whether the
/// next ones repeat it.
#[derive(Clone, Debug)]
pub struct Item {
    pub code: String,
    /// The comment as it would be shown alone.
    pub comment: String,
    pub seq: u64,
}

/// Lines to write for one statement: (text, extra indent, seq of the line).
#[derive(Debug, Default)]
pub struct Emit {
    pub lines: Vec<(String, usize, Option<u64>)>,
    pub seq: u64,
}

/// The longest loop body that folds (statements per turn).
const MAX_PERIOD: usize = 4;

/// An integer literal of a statement that may be a loop's counter.
#[derive(Clone, Debug, PartialEq)]
struct Slot {
    range: std::ops::Range<usize>,
    v: i64,
    /// Inside a string literal: (its opening quote's index, its closing quote's index).
    in_str: Option<(usize, usize)>,
}

/// A statement split at its integer literals, and the comment without its
/// measured wait (`waited 16 ms` differs run to run; it does not stop a fold).
#[derive(Clone, Debug)]
struct Tmpl {
    item: Item,
    segs: Vec<String>,
    slots: Vec<Slot>,
    base: String,
    /// Where the wait was in `comment`: (byte index in `base`, separator).
    wait_at: Option<(usize, &'static str)>,
    waited: Option<u64>,
}

impl Tmpl {
    fn new(item: Item) -> Self {
        let slots = slots_of(&item.code);
        let mut segs = Vec::with_capacity(slots.len() + 1);
        let mut at = 0;
        for s in &slots {
            segs.push(item.code[at..s.range.start].to_string());
            at = s.range.end;
        }
        segs.push(item.code[at..].to_string());
        let (base, wait_at, waited) = split_waited(&item.comment);
        Tmpl { item, segs, slots, base, wait_at, waited }
    }

    /// Per slot, how far `next` is from `self`; None if they are not the
    /// same statement.
    fn diff(&self, next: &Tmpl) -> Option<Vec<i64>> {
        if self.segs != next.segs || self.base != next.base || self.slots.len() != next.slots.len() {
            return None;
        }
        Some(self.slots.iter().zip(&next.slots).map(|(a, b)| b.v - a.v).collect())
    }
}

/// Whether every slot that moves moves by the same step (the plain
/// counted loop; other loops need three turns or more before they fold).
fn one_step(steps: &[Vec<i64>]) -> bool {
    let mut it = steps.iter().flatten().filter(|d| **d != 0);
    match it.next() {
        None => true,
        Some(f) => it.all(|d| d == f),
    }
}

/// The loop's axis for slots that move by their own steps (`"k" .. i`
/// by 1, `i * 2` by 2): (first value, step) of the slot whose step divides
/// every other one, else a plain turn counter from 1. Each slot is then
/// `k * i + c` of it.
fn loop_axis(tmpls: &[&Tmpl], steps: &[&[i64]]) -> (i64, i64) {
    let moving: Vec<(i64, i64)> = tmpls
        .iter()
        .zip(steps)
        .flat_map(|(t, st)| t.slots.iter().zip(st.iter()).filter(|(_, d)| **d != 0).map(|(s, d)| (s.v, *d)))
        .collect();
    let Some(&first) = moving.first() else { return (1, 1) };
    if moving.iter().all(|m| m.1 == first.1) {
        return first;
    }
    let mut best: Option<(i64, i64)> = None;
    for &(v, d) in &moving {
        if moving.iter().all(|m| m.1 % d == 0) && best.is_none_or(|b| d.unsigned_abs() < b.1.unsigned_abs()) {
            best = Some((v, d));
        }
    }
    best.unwrap_or((1, 1))
}

/// A moving slot written with the loop variable: `k * var + c`.
fn affine_expr(var: &str, v0: i64, d: i64, b0: i64, s: i64) -> String {
    let k = (d / s) as i128;
    let c = v0 as i128 - k * b0 as i128;
    let head = match k {
        1 => var.to_string(),
        -1 if c > 0 => return format!("{c} - {var}"),
        -1 => format!("-{var}"),
        k => format!("{var} * {k}"),
    };
    match c {
        0 => head,
        c if c > 0 => format!("{head} + {c}"),
        c => format!("{head} - {}", -c),
    }
}

#[derive(Debug)]
struct Loop {
    /// The first turn.
    body: Vec<Tmpl>,
    /// Per statement of the body, per slot: how far it moves each turn.
    steps: Vec<Vec<i64>>,
    /// Complete turns.
    n: u64,
    /// The matched statements of the next turn.
    part: Vec<Tmpl>,
    /// The second turn, as it was (shown as is if the loop stops there).
    second: Vec<Tmpl>,
    /// Per statement of the body: the shortest and longest wait.
    waits: Vec<Option<(u64, u64)>>,
}

impl Loop {
    fn accepts(&self, t: &Tmpl) -> bool {
        let j = self.part.len();
        let b = &self.body[j];
        let Some(d) = b.diff(t) else { return false };
        let turn = self.n as i64;
        d.iter().zip(&self.steps[j]).all(|(d, st)| st.checked_mul(turn) == Some(*d))
            && t.slots.iter().all(|s| s.in_str.is_none() || s.v.abs() < 100_000_000_000_000)
    }

    fn note_wait(&mut self, j: usize, w: Option<u64>) {
        if let Some(w) = w {
            let e = self.waits[j].get_or_insert((w, w));
            e.0 = e.0.min(w);
            e.1 = e.1.max(w);
        }
    }
}

/// Folds runs of simple statements into `for` loops, one block at a time:
/// the same statement again and again (`for _ = 1, N do … end`), one whose
/// numbers count (`for i = 1, 300 do part:SetAttribute("Step", i) end`, the
/// digits of a string too: `"P" .. i`), and short runs of up to
/// `MAX_PERIOD` statements that repeat together (`part.Name = "P" .. i;
/// task.wait(0.1)`). A measured wait never stops a fold: the loop shows the
/// shortest and longest.
#[derive(Debug, Default)]
pub struct Fold {
    buf: Vec<Tmpl>,
    lp: Option<Loop>,
}

impl Fold {
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty() && self.lp.is_none()
    }

    pub fn push(&mut self, item: Item, out: &mut Vec<Emit>) {
        self.push_t(Tmpl::new(item), out);
    }

    fn push_t(&mut self, t: Tmpl, out: &mut Vec<Emit>) {
        if let Some(lp) = self.lp.as_mut() {
            if lp.accepts(&t) {
                let j = lp.part.len();
                lp.note_wait(j, t.waited);
                lp.part.push(t);
                if lp.part.len() == lp.body.len() {
                    lp.part.clear();
                    lp.n += 1;
                    lp.second.clear();
                }
                return;
            }
            let lp = self.lp.take().unwrap();
            let rest = emit_loop(lp, out);
            for r in rest {
                self.push_t(r, out);
            }
            self.push_t(t, out);
            return;
        }
        self.buf.push(t);
        // The shortest run that repeats twice at the end of the buffer.
        let len = self.buf.len();
        for k in 1..=MAX_PERIOD.min(len / 2) {
            let (a, b) = (&self.buf[len - 2 * k..len - k], &self.buf[len - k..]);
            let Some(diffs) = a.iter().zip(b).map(|(x, y)| x.diff(y)).collect::<Option<Vec<_>>>() else { continue };
            let still = diffs.iter().flatten().all(|d| *d == 0);
            let strings_ok = b.iter().all(|t| t.slots.iter().all(|s| s.in_str.is_none() || s.v.abs() < 100_000_000_000_000));
            if !strings_ok || (k > 1 && still && a.iter().zip(a.iter().skip(1)).all(|(x, y)| x.diff(y).is_some_and(|d| d.iter().all(|v| *v == 0)))) {
                continue;
            }
            let mut tail: Vec<Tmpl> = self.buf.drain(len - 2 * k..).collect();
            for t in std::mem::take(&mut self.buf) {
                out.push(flat(t));
            }
            let second: Vec<Tmpl> = tail.split_off(k);
            let mut lp = Loop { body: tail, steps: diffs, n: 2, part: Vec::new(), second: Vec::new(), waits: vec![None; k] };
            for j in 0..k {
                let w = lp.body[j].waited;
                lp.note_wait(j, w);
                lp.note_wait(j, second[j].waited);
            }
            lp.second = second;
            self.lp = Some(lp);
            return;
        }
        if self.buf.len() > 2 * MAX_PERIOD {
            let t = self.buf.remove(0);
            out.push(flat(t));
        }
    }

    /// A counted run that arrives as one (a Repeat whose first and last
    /// turns are known): it joins the loop it continues, else it starts one.
    /// false: the two are not one counted loop (nothing was done).
    pub fn push_run(&mut self, first: Item, last: Item, n: u64, out: &mut Vec<Emit>) -> bool {
        if n < 2 {
            return false;
        }
        let (f, l) = (Tmpl::new(first), Tmpl::new(last));
        let Some(d) = f.diff(&l) else { return false };
        let turns = n as i64 - 1;
        if d.iter().any(|t| t % turns != 0) {
            return false;
        }
        let step: Vec<i64> = d.iter().map(|t| t / turns).collect();
        if !l.slots.iter().all(|s| s.in_str.is_none() || s.v.abs() < 100_000_000_000_000) {
            return false;
        }
        // Continues the loop before it: same statement, same step, next value.
        if let Some(lp) = self.lp.as_mut() {
            if lp.body.len() == 1 && lp.part.is_empty() && lp.accepts(&f) && lp.steps[0] == step {
                lp.note_wait(0, f.waited);
                lp.note_wait(0, l.waited);
                lp.n += n;
                return true;
            }
        }
        // Or the statement just before it, the loop's first turn.
        if self.lp.is_none() {
            if let Some(prev) = self.buf.last() {
                if let Some(pd) = prev.diff(&f) {
                    if pd == step {
                        let prev = self.buf.pop().unwrap();
                        for t in std::mem::take(&mut self.buf) {
                            out.push(flat(t));
                        }
                        let mut lp = Loop { body: vec![prev], steps: vec![step.clone()], n: 1 + n, part: Vec::new(), second: Vec::new(), waits: vec![None] };
                        let w = lp.body[0].waited;
                        lp.note_wait(0, w);
                        lp.note_wait(0, f.waited);
                        lp.note_wait(0, l.waited);
                        self.lp = Some(lp);
                        return true;
                    }
                }
            }
        }
        self.finish(out);
        let mut lp = Loop { body: vec![f], steps: vec![step], n, part: Vec::new(), second: Vec::new(), waits: vec![None] };
        let w = lp.body[0].waited;
        lp.note_wait(0, w);
        lp.note_wait(0, l.waited);
        self.lp = Some(lp);
        true
    }

    /// Writes out everything still waiting.
    pub fn finish(&mut self, out: &mut Vec<Emit>) {
        if let Some(lp) = self.lp.take() {
            for t in emit_loop(lp, out) {
                out.push(flat(t));
            }
        }
        for t in std::mem::take(&mut self.buf) {
            out.push(flat(t));
        }
    }
}

fn flat(t: Tmpl) -> Emit {
    let comment = super::literal::comment_text(&t.item.comment, 400);
    let text = if comment.is_empty() { t.item.code } else { format!("{} -- {comment}", t.item.code) };
    Emit { lines: vec![(text, 0, Some(t.item.seq))], seq: t.item.seq }
}

/// Writes the loop; returns the statements of its unfinished turn.
fn emit_loop(lp: Loop, out: &mut Vec<Emit>) -> Vec<Tmpl> {
    let k = lp.body.len();
    // Slots with steps of their own fold from three turns on (two could be
    // anything).
    if lp.n < 2 || (k > 1 && lp.n == 2) || (lp.n == 2 && !one_step(&lp.steps)) {
        // Two turns of a longer body read better as they are.
        let mut lp = lp;
        for t in lp.body.drain(..).chain(lp.second.drain(..)) {
            out.push(flat(t));
        }
        return lp.part;
    }
    let codes: Vec<&str> = lp.body.iter().map(|t| t.item.code.as_str()).collect();
    let still = lp.steps.iter().flatten().all(|d| *d == 0);
    let tm: Vec<&Tmpl> = lp.body.iter().collect();
    let st: Vec<&[i64]> = lp.steps.iter().map(Vec::as_slice).collect();
    let (b0, step) = loop_axis(&tm, &st);
    let (var, header) = if still {
        ("_".to_string(), format!("for _ = 1, {}", lp.n))
    } else {
        let var = ["i", "_i", "_step", "_turn"].into_iter().find(|v| !codes.iter().any(|c| has_name(c, v))).unwrap_or("_turn").to_string();
        let last = b0 + step * (lp.n as i64 - 1);
        let range = if step == 1 { format!("{b0}, {last}") } else { format!("{b0}, {last}, {step}") };
        (var.clone(), format!("for {var} = {range}"))
    };
    let bodies: Vec<(String, String, u64)> = lp
        .body
        .iter()
        .enumerate()
        .map(|(j, t)| (counted_code(t, &lp.steps[j], &var, b0, step), loop_comment(t, lp.waits[j]), t.item.seq))
        .collect();
    let seq = lp.body[0].item.seq;
    if k == 1 {
        let (code, comment, _) = &bodies[0];
        let text = if comment.is_empty() {
            format!("{header} do {code} end -- x{}", lp.n)
        } else {
            format!("{header} do {code} end -- x{}, {comment}", lp.n)
        };
        out.push(Emit { lines: vec![(text, 0, Some(seq))], seq });
    } else {
        let mut lines = vec![(format!("{header} do -- x{}", lp.n), 0, Some(seq))];
        for (code, comment, s) in bodies {
            let text = if comment.is_empty() { code } else { format!("{code} -- {comment}") };
            lines.push((text, 1, Some(s)));
        }
        lines.push(("end".to_string(), 0, None));
        out.push(Emit { lines, seq });
    }
    lp.part
}

/// The statement with its moving numbers written as the loop variable
/// (`b0`, `step`: the loop's first value and step, `loop_axis`).
fn counted_code(t: &Tmpl, steps: &[i64], var: &str, b0: i64, step: i64) -> String {
    let code = &t.item.code;
    let mut out = String::new();
    let mut at = 0;
    for (s, d) in t.slots.iter().zip(steps) {
        if *d == 0 {
            continue;
        }
        let e = affine_expr(var, s.v, *d, b0, step);
        let off = if e == var { 0 } else { 1 };
        match s.in_str {
            None => {
                out.push_str(&code[at..s.range.start]);
                // A whole argument or field needs no parentheses.
                let before = code[..s.range.start].trim_end();
                let after = code[s.range.end..].trim_start();
                // (" =" is an assignment or a field: `==`, `~=`, `<=` end in another character.)
                let alone = (before.ends_with(['(', ',', '{', '[']) || before.ends_with(" ="))
                    && (after.is_empty() || after.starts_with([')', ',', '}', ']', ';']));
                if off == 0 || alone { out.push_str(&e) } else { out.push_str(&format!("({e})")) }
                at = s.range.end;
            }
            Some((open, close)) => {
                let q = &code[open..open + 1];
                out.push_str(&code[at..open]);
                let pre = &code[open + 1..s.range.start];
                let post = &code[s.range.end..close];
                let mut parts = Vec::new();
                if !pre.is_empty() {
                    parts.push(format!("{q}{pre}{q}"));
                }
                parts.push(if pre.is_empty() && post.is_empty() { format!("tostring({e})") } else if off == 0 { e.clone() } else { format!("({e})") });
                if !post.is_empty() {
                    parts.push(format!("{q}{post}{q}"));
                }
                out.push_str(&parts.join(" .. "));
                at = close + 1;
            }
        }
    }
    out.push_str(&code[at..]);
    out
}

/// The comment of a loop's statement, its wait shown as the range seen.
fn loop_comment(t: &Tmpl, waits: Option<(u64, u64)>) -> String {
    let text = match waits {
        None => return super::literal::comment_text(&t.item.comment, 400),
        Some((a, b)) if a == b => format!("waited {}", super::literal::human_us(a)),
        Some((a, b)) => {
            let (ha, hb) = (super::literal::human_us(a), super::literal::human_us(b));
            match (ha.rsplit_once(' '), hb.rsplit_once(' ')) {
                (Some((na, ua)), Some((nb, ub))) if ua == ub => format!("waited {na}-{nb} {ua}"),
                _ => format!("waited {ha}-{hb}"),
            }
        }
    };
    let c = match t.wait_at {
        Some((at, sep)) => {
            let mut c = t.base.clone();
            let ins = if at == 0 && sep.is_empty() && !c.is_empty() { format!("{text}; ") } else { format!("{sep}{text}") };
            c.insert_str(at, &ins);
            c
        }
        None if t.base.is_empty() => text,
        None => format!("{}; {text}", t.base),
    };
    super::literal::comment_text(&c, 400)
}

/// The comment without its `waited <n> <unit>` (the only measured part):
/// (rest, where it was and the separator before it, the wait in µs).
fn split_waited(c: &str) -> (String, Option<(usize, &'static str)>, Option<u64>) {
    let mut from = 0;
    while let Some(k) = c[from..].find("waited ") {
        let i = from + k;
        from = i + 1;
        let (start, sep): (usize, &'static str) = if c[..i].ends_with("; ") {
            (i - 2, "; ")
        } else if c[..i].ends_with(' ') {
            (i - 1, " ")
        } else if i == 0 {
            (0, "")
        } else {
            continue;
        };
        let rest = &c[i + 7..];
        let num_len = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        if num_len == 0 {
            continue;
        }
        let Ok(v) = rest[..num_len].parse::<f64>() else { continue };
        let after = &rest[num_len..];
        let (mult, ulen) = if after.starts_with(" ms") {
            (1e3, 3)
        } else if after.starts_with(" µs") {
            (1.0, " µs".len())
        } else if after.starts_with(" s") {
            (1e6, 2)
        } else {
            continue;
        };
        let end = i + 7 + num_len + ulen;
        let tail = &c[end..];
        if !(tail.is_empty() || tail.starts_with(';')) {
            continue;
        }
        let mut base = String::with_capacity(c.len());
        base.push_str(&c[..start]);
        // "waited 3 ms; note": the separator after it goes with it.
        let tail = if sep.is_empty() { tail.strip_prefix("; ").unwrap_or(tail) } else { tail };
        base.push_str(tail);
        return (base, Some((start, sep)), Some((v * mult).round() as u64));
    }
    (c.to_string(), None, None)
}

/// A string with one run of digits (no leading zero, under 10^14):
/// (text before, its value, text after).
pub fn digit_run(s: &str) -> Option<(&str, i64, &str)> {
    let b = s.as_bytes();
    let start = b.iter().position(u8::is_ascii_digit)?;
    let end = b[start..].iter().position(|c| !c.is_ascii_digit()).map_or(b.len(), |e| start + e);
    if b[end..].iter().any(u8::is_ascii_digit) || (b[start] == b'0' && end - start > 1) || end - start > 14 {
        return None;
    }
    Some((&s[..start], s[start..end].parse().ok()?, &s[end..]))
}

/// Integer literals of `code` (outside strings and names), and the digits
/// of plain string literals that hold one run of them: the values a loop
/// can count with.
fn slots_of(code: &str) -> Vec<Slot> {
    slots_in(code, false)
}

/// `slots_of`; `whole`: comments too, and a string's last run of digits
/// when it has several ("LocalScript:3: 12"), for whole blocks of lines.
fn slots_in(code: &str, whole: bool) -> Vec<Slot> {
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            let open = i;
            i += 1;
            let mut plain = true;
            while i < b.len() && b[i] != c {
                if whole && b[i] == b'\n' {
                    break;
                }
                if b[i] == b'\\' {
                    plain = false;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if whole && i < b.len() && b[i] == b'\n' {
                // An apostrophe in a comment: no string.
                i = open + 1;
                continue;
            }
            let close = i;
            i += 1;
            if plain && close < b.len() {
                let body = &code[open + 1..close];
                let run = if whole { last_digit_run(body) } else { digit_run(body) };
                if let Some((pre, v, _)) = run {
                    let start = open + 1 + pre.len();
                    let len = v.to_string().len();
                    out.push(Slot { range: start..start + len, v, in_str: Some((open, close)) });
                }
            }
        } else if c == b'[' && i + 1 < b.len() && (b[i + 1] == b'[' || b[i + 1] == b'=') {
            // A long string or comment: skip to its end.
            let mut j = i + 1;
            while j < b.len() && b[j] == b'=' {
                j += 1;
            }
            if j < b.len() && b[j] == b'[' {
                let close = format!("]{}]", "=".repeat(j - i - 1));
                i = code[j..].find(&close).map(|k| j + k + close.len()).unwrap_or(b.len());
            } else {
                i += 1;
            }
        } else if c == b'-' && i + 1 < b.len() && b[i + 1] == b'-' {
            if !whole {
                break;
            }
            i += 2;
        } else if c == b'\n' {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
        } else if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = code[start..i].parse::<i64>() {
                if v.abs() < 1 << 40 && !(i - start > 1 && code[start..i].starts_with('0')) {
                    out.push(Slot { range: start..i, v, in_str: None });
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

/// The last run of digits of a string (no leading zero, under 10^14):
/// (text before, its value, text after).
fn last_digit_run(s: &str) -> Option<(&str, i64, &str)> {
    let b = s.as_bytes();
    let end = b.iter().rposition(u8::is_ascii_digit)? + 1;
    let start = b[..end].iter().rposition(|c| !c.is_ascii_digit()).map_or(0, |p| p + 1);
    if (b[start] == b'0' && end - start > 1) || end - start > 14 {
        return None;
    }
    Some((&s[..start], s[start..end].parse().ok()?, &s[end..]))
}

/// One line of the .lua for `fold_blocks`: its text, the seqs the line map
/// gives it, and the top-level ranges that start / end on it.
#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub seqs: Vec<u64>,
    pub starts: Vec<u64>,
    pub ends: Vec<u64>,
}

fn indent_of(t: &str) -> usize {
    t.bytes().take_while(|b| *b == b'\t').count()
}

/// A statement's lines: the head, then deeper ones and the `end…` lines
/// at its own depth that close its bodies.
fn statements(lines: &[Line], depth: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let start = i;
        i += 1;
        while i < lines.len() {
            let t = &lines[i].text;
            let d = indent_of(t);
            if d > depth || (d == depth && t[d..].starts_with("end") && !t[d..].starts_with("end_") && !t[d..].as_bytes().get(3).is_some_and(|c| c.is_ascii_alphanumeric())) {
                i += 1;
            } else {
                break;
            }
        }
        out.push(start..i);
    }
    out
}

/// The same block of lines (a pcall with a body, a callback) over and over
/// with only its numbers counting (`error(2)`, `error(4)`, ...): one `for`
/// loop around its first turn, its numbers written as the counter.
/// Whole statements of two or more lines, MIN_BLOCK_TURNS turns or more;
/// inner blocks fold first.
pub fn fold_blocks(lines: Vec<Line>, depth: usize) -> Vec<Line> {
    if lines.len() < 2 * MIN_BLOCK_TURNS || depth > 64 {
        return lines;
    }
    let ranges = statements(&lines, depth);
    // Inner blocks first: each statement's deeper lines.
    let mut stmts: Vec<Vec<Line>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        let st = &lines[r];
        if st.len() < 2 * MIN_BLOCK_TURNS + 1 {
            stmts.push(st.to_vec());
            continue;
        }
        let mut v: Vec<Line> = Vec::with_capacity(st.len());
        let mut k = 0;
        while k < st.len() {
            if indent_of(&st[k].text) > depth {
                let from = k;
                while k < st.len() && indent_of(&st[k].text) > depth {
                    k += 1;
                }
                v.extend(fold_blocks(st[from..k].to_vec(), depth + 1));
            } else {
                v.push(st[k].clone());
                k += 1;
            }
        }
        stmts.push(v);
    }
    let tmpls: Vec<Option<Tmpl>> = stmts
        .iter()
        .map(|st| {
            (st.len() >= 2).then(|| {
                let text = st.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
                block_tmpl(text)
            })
        })
        .collect();
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < stmts.len() {
        // The longest run from i whose turns step by one fixed amount.
        let mut n = 1;
        let mut moving: Option<(Vec<bool>, Vec<i64>)> = None;
        if let Some(a) = &tmpls[i] {
            while i + n < stmts.len() {
                let Some(b) = &tmpls[i + n] else { break };
                let prev = tmpls[i + n - 1].as_ref().unwrap();
                let Some(d) = block_diff(prev, b) else { break };
                match &moving {
                    None => moving = Some((d.iter().map(|x| *x != 0).collect(), d)),
                    Some((_, d0)) if *d0 == d => {}
                    _ => break,
                }
                n += 1;
            }
            let _ = a;
        }
        if n < MIN_BLOCK_TURNS || moving.is_none() {
            out.extend(stmts[i].drain(..));
            i += 1;
            continue;
        }
        let (_, steps) = moving.unwrap();
        let still = steps.iter().all(|d| *d == 0);
        let t = tmpls[i].as_ref().unwrap();
        let text = &t.item.code;
        let var = if still { "_" } else { ["i", "_i", "_turn", "_n"].into_iter().find(|v| !has_name(text, v)).unwrap_or("_n") };
        let (base, step) = loop_axis(&[t], &[steps.as_slice()]);
        let header = if still {
            format!("for _ = 1, {n} do -- x{n}")
        } else {
            let last = base + step * (n as i64 - 1);
            let range = if step == 1 { format!("{base}, {last}") } else { format!("{base}, {last}, {step}") };
            format!("for {var} = {range} do -- x{n}, the same block each time with {var} counting")
        };
        let ind = "\t".repeat(depth);
        let first = &stmts[i];
        let code = if still { text.clone() } else { counted_code(t, &steps, var, base, step) };
        // Ranges and line seqs: the loop is the first turn's statement (a
        // top-level range starts at its header and ends at its `end`).
        let head = Line { text: format!("{ind}{header}"), seqs: first[0].seqs.clone(), starts: first[0].starts.clone(), ends: Vec::new() };
        let ends = first[0].starts.clone();
        out.push(head);
        for (k, l) in code.split('\n').enumerate() {
            let src = &first[k.min(first.len() - 1)];
            out.push(Line { text: format!("\t{l}"), seqs: if k == 0 { Vec::new() } else { src.seqs.clone() }, starts: Vec::new(), ends: Vec::new() });
        }
        out.push(Line { text: format!("{ind}end"), seqs: Vec::new(), starts: Vec::new(), ends });
        i += n;
    }
    out
}

/// Block turns that fold into a loop.
const MIN_BLOCK_TURNS: usize = 3;

fn block_tmpl(text: String) -> Tmpl {
    let slots: Vec<Slot> = slots_in(&text, true)
        .into_iter()
        // A measured wait is no counter.
        .filter(|s| !text[..s.range.start].ends_with("waited "))
        .collect();
    let mut segs = Vec::with_capacity(slots.len() + 1);
    let mut at = 0;
    for s in &slots {
        segs.push(text[at..s.range.start].to_string());
        at = s.range.end;
    }
    segs.push(blank_waits(&text[at..]));
    let segs: Vec<String> = segs.into_iter().map(|s| blank_waits(&s)).collect();
    Tmpl { item: Item { code: text, comment: String::new(), seq: 0 }, segs, slots, base: String::new(), wait_at: None, waited: None }
}

/// Without its measured waits (`; waited 3 ms`: they differ every turn,
/// and the first turn may have one where the others have none).
fn blank_waits(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(k) = rest.find("waited ") {
        let after = &rest[k + 7..];
        let n = after.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        let unit = [" ms", " µs", " s"].into_iter().find(|u| after[n..].starts_with(u));
        match (n > 0, unit) {
            (true, Some(u)) => {
                let head = &rest[..k];
                let head = head.strip_suffix("; ").or_else(|| head.strip_suffix(' ')).unwrap_or(head);
                out.push_str(head);
                rest = &after[n + u.len()..];
            }
            _ => {
                out.push_str(&rest[..k + 7]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn block_diff(a: &Tmpl, b: &Tmpl) -> Option<Vec<i64>> {
    if a.segs != b.segs || a.slots.len() != b.slots.len() {
        return None;
    }
    if !b.slots.iter().all(|s| s.in_str.is_none() || s.v.abs() < 100_000_000_000_000) {
        return None;
    }
    Some(a.slots.iter().zip(&b.slots).map(|(x, y)| y.v - x.v).collect())
}

/// Whether `code` uses the name `n` (outside strings).
fn has_name(code: &str, n: &str) -> bool {
    let b = code.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != c {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            if &code[start..i] == n && (start == 0 || b[start - 1] != b'.') {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn is_literal(v: &Value) -> bool {
    match v {
        Value::Nil | Value::Bool { .. } | Value::Num { .. } | Value::Enum { .. } => true,
        Value::Str { cut, taint, .. } => !cut && taint.is_none(),
        Value::Dt { parts, .. } => parts.is_empty(),
        _ => false,
    }
}

/// The statement for `Repeat { of, n }`, built from the rendered `of`.
/// `varied`: the instances had different receivers or arguments (only the
/// last is known), so it is never a loop of the last one.
pub fn repeat_stmt(mut inner: Stmt, n: u64, line: i32, _first_seq: u64, of: &EventKind, varied: bool) -> Stmt {
    let at = if line > 0 { format!(", L{line}") } else { String::new() };
    if inner.code.is_empty() {
        inner.comment = format!("{} (x{n}{at})", inner.comment);
        return inner;
    }
    let literal_call = !varied
        && match of {
            EventKind::Call { args, .. } => args.iter().all(is_literal),
            _ => false,
        };
    if literal_call && inner.simple && inner.bodies.is_empty() {
        inner.code = format!("for _ = 1, {n} do {} end", inner.code);
        inner.comment = if inner.comment.is_empty() { format!("x{n}{at}") } else { format!("x{n}, {}", inner.comment) };
    } else {
        let what = match of {
            EventKind::NewIndex { .. } => "last value shown",
            EventKind::Call { .. } if varied && matches!(of, EventKind::Call { self_: Some(_), .. }) => "objects or args varied; last shown",
            EventKind::Call { .. } => "args varied; last shown",
            _ => "last shown",
        };
        inner.comment = if inner.comment.is_empty() { format!("x{n} ({what})") } else { format!("{} x{n} ({what})", inner.comment) };
    }
    inner.simple = false;
    inner
}
