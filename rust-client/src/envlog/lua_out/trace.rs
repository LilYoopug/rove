//! The data trace in the `.lua` (envcrypto): each script call, light call
//! and table write of [`CryptoLog`], as comment lines placed right before the
//! first logged event that came after it, and the `===== crypto =====`
//! section near the summary. Comments only, so the file still compiles.
use std::collections::HashMap;

use super::blocks::Out;
use super::literal::comment_text;
use crate::envlog::crypto::{val_text, CallStatus, CryptoLog, TVal, TraceCall, TraceKind, TraceSite};
use crate::envlog::model::EnvLog;

/// Lines of the inline trace at most (the JSON export has every kept call).
const MAX_INLINE: usize = 6000;
const MAX_INLINE_DEEP: usize = 60_000;
const MAX_GROUP: usize = 400;

pub(crate) struct Namer {
    tables: HashMap<u64, u32>,
}

impl Namer {
    pub(crate) fn new() -> Self {
        Namer { tables: HashMap::new() }
    }
    fn table(&mut self, id: u64) -> String {
        let n = self.tables.len() as u32 + 1;
        format!("t{}", self.tables.entry(id).or_insert(n))
    }
    fn val(&mut self, v: &TVal) -> String {
        match v {
            TVal::Table { id, .. } => {
                let name = self.table(*id);
                format!("{} --[[{name}]]", val_text(v, 48))
            }
            _ => val_text(v, 48),
        }
    }
}

fn site<'a>(c: &'a CryptoLog, call: &TraceCall) -> Option<&'a TraceSite> {
    c.sites.get(call.site as usize)
}

fn where_text(s: &TraceSite) -> String {
    if s.chunk == 0 { format!("L{}", s.line) } else { format!("chunk {} L{}", s.chunk, s.line) }
}

/// One call as a line (no indent, no `-- `).
pub(crate) fn call_text(c: &CryptoLog, call: &TraceCall, names: &mut Namer) -> String {
    let Some(s) = site(c, call) else { return "?".into() };
    let mut args: Vec<String> = call.args.iter().map(|a| names.val(a)).collect();
    if call.cut {
        args.push("…".into());
    }
    let ret = |names: &mut Namer| -> String {
        match (&call.ret, call.status) {
            (Some(r), _) if !r.is_empty() => format!(" --> {}", r.iter().map(|v| names.val(v)).collect::<Vec<_>>().join(", ")),
            (_, CallStatus::Ok) => String::new(),
            (_, CallStatus::Errored) => " --> error".into(),
            (_, CallStatus::Open) => " (still running when the log ended)".into(),
            (_, CallStatus::Dropped) => " (fallback)".into(),
            (_, CallStatus::Never) => " (thread ended first)".into(),
            (_, CallStatus::Lost) => " (results not seen)".into(),
        }
    };
    let sample = if call.sample { format!(", call #{}", call.n) } else { String::new() };
    match call.kind {
        TraceKind::Write => {
            let t = call.args.first().map(|v| names.table(v.id())).unwrap_or_else(|| "t".into());
            let k = call.args.get(1).map(|v| val_text(v, 24)).unwrap_or_default();
            let v = call.args.get(2).map(|v| val_text(v, 48)).unwrap_or_default();
            format!("{t}[{k}] = {v} -- {}", where_text(s))
        }
        TraceKind::Light => {
            let text = if s.namecall && !args.is_empty() {
                let me = args.remove(0);
                let method = s.name.rsplit(['.', ':']).next().unwrap_or(&s.name).to_string();
                format!("{me}:{method}({})", args.join(", "))
            } else {
                format!("{}({})", s.name, args.join(", "))
            };
            format!("{text} -- {}{sample}{}", where_text(s), ret(names))
        }
        TraceKind::Script => {
            let name = if s.name.is_empty() { format!("function_L{}", s.callee_line) } else { s.name.clone() };
            let text = if s.namecall && !args.is_empty() {
                let me = args.remove(0);
                format!("{me}:{name}({})", args.join(", "))
            } else {
                format!("{name}({})", args.join(", "))
            };
            let mut changed = String::new();
            for (k, v) in &call.after {
                changed.push_str(&format!("; argument {} after the call: {}", k + 1, names.val(v)));
            }
            format!("{text} -- {} script function (line {}){sample}{}{changed}", where_text(s), s.callee_line, ret(names))
        }
    }
}

/// The trace as groups: (time of the group's first call, lines).
pub(crate) fn groups(c: &CryptoLog) -> Vec<(u64, Vec<String>)> {
    let deep = c.trace == "deep";
    let max_total = if deep { MAX_INLINE_DEEP } else { MAX_INLINE };
    let max_group = if deep { MAX_GROUP * 10 } else { MAX_GROUP };
    let mut by_id: HashMap<u32, usize> = HashMap::new();
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, x) in c.calls.iter().enumerate() {
        by_id.insert(x.id, i);
    }
    let mut roots: Vec<usize> = Vec::new();
    for (i, x) in c.calls.iter().enumerate() {
        match x.parent.filter(|p| by_id.contains_key(p)) {
            Some(p) => children.entry(p).or_default().push(i),
            None => roots.push(i),
        }
    }
    // The last kept call of each site past its budget: the note goes after it.
    let mut last_of_site: HashMap<u32, usize> = HashMap::new();
    for (i, x) in c.calls.iter().enumerate() {
        if !x.sample {
            last_of_site.insert(x.site, i);
        }
    }
    let mut names = Namer::new();
    let mut out: Vec<(u64, Vec<String>)> = Vec::new();
    let mut total = 0usize;
    let mut omitted = 0usize;
    for &r in &roots {
        let mut lines = Vec::new();
        let mut stack: Vec<(usize, usize)> = vec![(r, 0)];
        let mut skipped = 0usize;
        while let Some((i, depth)) = stack.pop() {
            let call = &c.calls[i];
            if lines.len() >= max_group || total >= max_total {
                skipped += 1;
                continue;
            }
            let indent = "  ".repeat(depth.min(24));
            lines.push(format!("{indent}{}", call_text(c, call, &mut names)));
            total += 1;
            if let Some(s) = site(c, call) {
                if last_of_site.get(&call.site) == Some(&i) && s.n > s.full {
                    lines.push(format!(
                        "{indent}… {} {}: budget of this line reached, {} more call{} counted (crypto section: busy lines)",
                        where_text(s),
                        if s.kind == TraceKind::Write { "table writes".to_string() } else { s.name.clone() },
                        s.n - s.full,
                        if s.n - s.full == 1 { "" } else { "s" }
                    ));
                }
            }
            if let Some(kids) = children.get(&call.id) {
                for &k in kids.iter().rev() {
                    stack.push((k, depth + 1));
                }
            }
        }
        if skipped > 0 {
            lines.push(format!("  -- … {skipped} more traced call{} inside (the JSON export has them)", if skipped == 1 { "" } else { "s" }));
            omitted += skipped;
        }
        if !lines.is_empty() {
            out.push((c.calls[r].t_us, lines));
        }
    }
    let _ = omitted;
    out
}

/// Puts the trace into the body: each group before the first event that
/// came after it (by time), indented like that line; the rest at the end.
pub(crate) fn inline(out: &mut Out, log: &EnvLog, c: &CryptoLog) {
    let groups = groups(c);
    if groups.is_empty() {
        return;
    }
    let mut t_of: HashMap<u64, u64> = HashMap::new();
    for e in log.events.iter().chain(log.tail.iter()) {
        t_of.insert(e.seq, e.t_us);
    }
    // (t_us, 0-based line) of each mapped statement, by time.
    let mut anchors: Vec<(u64, usize)> = out.line_map.iter().filter_map(|(l, s)| t_of.get(s).map(|t| (*t, (*l as usize).saturating_sub(1)))).collect();
    anchors.sort();
    let end = out.lines.len();
    // line -> lines to put before it.
    let mut before: std::collections::BTreeMap<usize, Vec<String>> = std::collections::BTreeMap::new();
    for (t, lines) in groups {
        let at = anchors.partition_point(|(at, _)| *at <= t);
        let mut line = anchors.get(at).map(|(_, l)| *l).unwrap_or(end);
        // The first statement of a block keeps its place under the block's header
        // (`task.spawn(function(...)` then its body): the trace goes above the header.
        let tabs = |l: &str| l.chars().take_while(|c| *c == '\t').count();
        let mut inside = false;
        while line > 0 && line < end && tabs(&out.lines[line]) > tabs(&out.lines[line - 1]) && !out.lines[line - 1].trim_start().starts_with("--") {
            line -= 1;
            inside = true;
        }
        let indent: String = out.lines.get(line).map(|l| l.chars().take_while(|c| *c == '\t').collect()).unwrap_or_default();
        let list = before.entry(line).or_default();
        if list.is_empty() {
            list.push(if inside {
                format!("{indent}-- data trace (ran inside the block below, before its first statement; the crypto section has the totals):")
            } else {
                format!("{indent}-- data trace (what ran before the next statement; the crypto section has the totals):")
            });
        }
        for l in lines {
            list.push(format!("{indent}-- {}", comment_text(&l, 900)));
        }
    }
    let mut lines = Vec::with_capacity(out.lines.len() + 64);
    let mut shift: Vec<(usize, usize)> = Vec::new(); // (old line, added before it)
    let mut added = 0usize;
    for (i, l) in std::mem::take(&mut out.lines).into_iter().enumerate() {
        if let Some(list) = before.remove(&i) {
            added += list.len();
            for x in list {
                out.bytes += x.len() + 1;
                lines.push(x);
            }
        }
        shift.push((i, added));
        lines.push(l);
    }
    if let Some(list) = before.remove(&end) {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        for x in list {
            out.bytes += x.len() + 1;
            lines.push(x);
        }
    }
    out.lines = lines;
    let moved = |l: usize| -> usize { shift.get(l).map(|(_, a)| l + a).unwrap_or(l) };
    for (l, _) in out.line_map.iter_mut() {
        let old = (*l as usize).saturating_sub(1);
        *l = moved(old) as u32 + 1;
    }
    for (a, b, _) in out.top_ranges.iter_mut() {
        *a = moved(*a);
        *b = moved(*b);
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The `===== crypto =====` section (without the `-- `).
pub(crate) fn section(c: &CryptoLog) -> Vec<String> {
    let mut v = vec!["===== crypto =====".to_string()];
    v.push(format!(
        "Data trace ({} mode): {} of {} data calls kept in full above (each line's first calls, in order, with values); the rest are counted per line below.",
        c.trace,
        thousands(c.kept),
        thousands(c.total)
    ));
    // A structure the reconstruction named (Feistel, SPN, ARX, ...) says more than
    // "unknown" when nothing else named the algorithm (the JSON keeps the finding).
    let named_by_recon = if c.findings.iter().all(|f| f.algorithm == "unknown algorithm" || f.algorithm.contains("encoding")) { recon_named(c) } else { None };
    if c.findings.is_empty() && !c.structure.is_empty() {
        match &named_by_recon {
            Some((n, st, l)) => v.push(format!("algorithm: {l} (no known constant matched; named from the reconstruction of {n} below, {st})")),
            None => v.push("algorithm: unknown algorithm (no known constant matched and no recorded call reproduced a known transform; the structure seen is below)".into()),
        }
    }
    for f in &c.findings {
        if let (true, Some((n, st, l))) = (f.algorithm == "unknown algorithm", &named_by_recon) {
            v.push(format!("algorithm: {l} (named from the reconstruction of {n} below, {st}; no known constant matched)"));
        } else {
            v.push(format!("algorithm: {} ({} confidence{})", f.algorithm, f.confidence, if f.verified { ", verified: the recorded inputs reproduce the recorded outputs" } else { "" }));
        }
        for e in &f.evidence {
            v.push(format!("  evidence: {e}"));
        }
        for m in &f.material {
            v.push(format!("  {m}"));
        }
        if let Some(m) = &f.mode {
            v.push(format!("  mode: {m}"));
        }
        for s in f.steps.iter().take(48) {
            v.push(format!("  state: {s}"));
        }
    }
    if !c.structure.is_empty() {
        v.push("structure seen:".into());
        for s in &c.structure {
            v.push(format!("  {s}"));
        }
    }
    if !c.lineage.is_empty() {
        v.push("data lineage (a value returned by one call and passed to the next):".into());
        for l in &c.lineage {
            v.push(format!("  {l}"));
        }
    }
    if !c.functions.is_empty() {
        v.push("script functions (calls, first arguments --> results):".into());
        for l in c.functions.iter().take(64) {
            v.push(format!("  {l}"));
        }
    }
    // Data calls per name.
    let mut per: Vec<(String, u64, u64)> = Vec::new();
    for s in c.sites.iter().filter(|s| s.kind == TraceKind::Light) {
        match per.iter_mut().find(|(n, ..)| *n == s.name) {
            Some(e) => {
                e.1 += s.n;
                e.2 += s.full;
            }
            None => per.push((s.name.clone(), s.n, s.full)),
        }
    }
    for (name, n) in &c.counted {
        per.push((name.clone(), *n, 0));
    }
    per.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    if !per.is_empty() {
        let list: Vec<String> = per.iter().take(40).map(|(n, k, f)| format!("{n} x{} ({} shown)", thousands(*k), thousands(*f))).collect();
        v.push(format!("data calls: {}", list.join(", ")));
    }
    // The busy lines past their budget: totals, stats, the last calls.
    let mut busy: Vec<&TraceSite> = c.sites.iter().filter(|s| s.n > s.full && s.kind != TraceKind::Script).collect();
    busy.sort_by(|a, b| b.n.cmp(&a.n).then(a.line.cmp(&b.line)));
    if !busy.is_empty() {
        v.push("busy lines (past the budget: counted, the last calls kept):".into());
    }
    let mut names = Namer::new();
    for s in busy.iter().take(48) {
        let what = if s.kind == TraceKind::Write { "table writes".to_string() } else { s.name.clone() };
        let mut line = format!("  {} {what} x{} ({} shown)", where_text(s), thousands(s.n), s.full);
        if let Some(f) = &s.func {
            line.push_str(&format!(" in {f}"));
        }
        let ranges: Vec<String> = s.ranges.iter().enumerate().filter(|(_, (a, b))| a.is_finite() && b.is_finite()).map(|(i, (a, b))| format!("arg{} {}..{}", i + 1, crate::envlog::crypto::num_text(*a), crate::envlog::crypto::num_text(*b))).collect();
        if !ranges.is_empty() {
            line.push_str(&format!("; {}", ranges.join(", ")));
        }
        if !s.shifts.is_empty() {
            line.push_str(&format!("; amounts {}", s.shifts.iter().map(u8::to_string).collect::<Vec<_>>().join(", ")));
        }
        if !s.consts.is_empty() {
            line.push_str(&format!("; operands {}", s.consts.iter().take(6).map(|(v, w)| format!("0x{v:08X} x{w}")).collect::<Vec<_>>().join(", ")));
        }
        if s.eq > 0 {
            line.push_str(&format!("; t[k] = k x{}", s.eq));
        }
        v.push(line);
        for r in s.ring.iter().rev().take(4).rev() {
            let args: Vec<String> = r.args.iter().map(|a| names.val(a)).collect();
            let ret = r.ret.as_ref().map(|x| format!(" --> {}", val_text(x, 32))).unwrap_or_default();
            let call = if s.kind == TraceKind::Write { format!("[{}]", args.join(", ")) } else { format!("{}({})", s.name, args.join(", ")) };
            v.push(format!("    call #{}: {call}{ret}", thousands(r.n)));
        }
    }
    if !c.buffers.is_empty() {
        v.push("buffers (bytes where the writing stage changed, and at the end):".into());
        for b in c.buffers.iter().take(64) {
            let shown = &b.hex[..b.hex.len().min(128)];
            v.push(format!("  buffer #{} ({} B, {} writes) {}: {shown}{}", b.buf, b.len, b.writes, b.why, if b.hex.len() > 128 || (b.hex.len() as u64) < b.len * 2 { "…" } else { "" }));
        }
    }
    if c.dropped > 0 {
        v.push(format!("not traced: {} calls past the trace's line cap", thousands(c.dropped)));
    }
    v
}

/// The reconstructed algorithms (envrecon): a header of comments, then the
/// runnable `do ... end` block of each.
pub(crate) fn recon(r: &mut super::blocks::Renderer, c: &CryptoLog) {
    if let Some(n) = &c.recon_note {
        r.comment_line(n);
    }
    let total = c.recon.len();
    for (i, a) in c.recon.iter().enumerate() {
        r.blank_line();
        r.comment_line(&format!("===== reconstructed algorithm {} of {}: {} ({}: {}) =====", i + 1, total, a.name, a.status, a.detail));
        for s in &a.structure {
            r.comment_line(&format!("structure: {s}"));
        }
        for n in &a.notes {
            r.comment_line(n);
        }
        r.comment_line(&format!(
            "rebuilt from {} recorded operations (the VM's dataflow, not the source text); {}",
            thousands(a.ops),
            if a.status == "verified" { "the block replays the recorded calls and asserts each gives what the script got" } else { "the block defines the functions; what the replays gave is listed in it" }
        ));
        for l in &a.code {
            r.raw_line(l);
        }
    }
}

/// The first structure the reconstruction named: (function, status, line).
fn recon_named(c: &CryptoLog) -> Option<(String, String, String)> {
    c.recon.iter().filter(|a| a.status == "verified").chain(c.recon.iter().filter(|a| a.status != "verified")).find_map(|a| {
        a.structure
            .iter()
            .find(|l| !l.starts_with("no known algorithm") && !l.starts_with("loop:") && !l.starts_with("state:") && !l.starts_with("stream") && !l.starts_with("keystream"))
            .map(|l| (a.name.clone(), a.status.clone(), l.strip_prefix("algorithm: ").unwrap_or(l).to_string()))
    })
}
