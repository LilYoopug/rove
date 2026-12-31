//! The `.lua` reconstruction (DESIGN §13, `SPEC.md`): an env log as a
//! readable, valid Luau file of what the script did, in order. Pure: no Lua
//! state, no World, no I/O. Deterministic: the same log and options give the
//! same bytes.
//!
//! Pipeline: `analyze` (which thread bodies go in which statement, folded
//! neighbours, reserved names) -> plan pass (binding candidates and their
//! uses) -> `allocate` (local, `R` field or nothing, within the Luau local
//! and upvalue budgets) -> print pass -> `check` (compile with Luau; on a
//! failure the offending top-level statement becomes a marker comment).

pub(crate) mod analyze;
pub(crate) mod blocks;
pub(crate) mod check;
mod collapse;
pub(crate) use collapse::digit_run;
mod instance;
pub(crate) mod literal;
mod names;
pub(crate) mod trace;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod identity_tests;
#[cfg(test)]
mod e1_tests;

use std::collections::{HashMap, HashSet};

use self::blocks::{allocate, flag_name, is_loud, Mode, Renderer};
use self::literal::{comment_text, human_bytes, human_us, short_sha};
use super::model::{EnvLog, ModeInfo, RunStateKind, SpawnHow};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadsMode {
    None,
    #[default]
    First,
    All,
}

#[derive(Clone, Debug)]
pub struct LuaOptions {
    pub reads: ReadsMode,
    pub max_statements: usize,
    pub max_bytes: usize,
    pub date_utc: String,
    pub executor_names: Vec<String>,
    /// Line 2 `do return end -- Rove: this file is a log; delete this line to run it`.
    pub guard: bool,
    /// The data trace and the crypto section (envcrypto), when the log has
    /// them; false = the .lua of before envcrypto (the page's "Data trace: off").
    pub data_trace: bool,
}

impl Default for LuaOptions {
    fn default() -> Self {
        Self {
            reads: ReadsMode::First,
            max_statements: 20_000,
            max_bytes: 4 << 20,
            date_utc: String::new(),
            executor_names: Vec::new(),
            guard: true,
            data_trace: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LuaOutput {
    pub text: String,
    /// (line in `text`, event seq)
    pub line_map: Vec<(u32, u64)>,
    pub complete: bool,
    pub cut_at_seq: Option<u64>,
    pub fallback_used: bool,
    /// Lines of the header (+ the blank after it is not counted) and of the footer (its blank
    /// line counted): what is left between them is the body (`render_section`).
    pub head_lines: u32,
    pub foot_lines: u32,
}

pub const GUARD_LINE: &str = "do return end -- Rove: this file is a log; delete this line to run it";

/// Stack for the renderer's thread: nesting (spawn in a callback in a
/// hook ...) recurses up to `MAX_DEPTH` levels, several frames each.
const RENDER_STACK: usize = 64 << 20;

pub fn render(log: &EnvLog, opts: &LuaOptions) -> LuaOutput {
    // On its own thread with a known stack: the caller's (a worker thread,
    // a 2 MiB test thread) is not enough for a log nested 100 deep.
    #[cfg(test)]
    let inject = tests::INJECT_BAD.with(|c| c.get());
    std::thread::scope(|sc| {
        let h = std::thread::Builder::new().name("envlog-render".into()).stack_size(RENDER_STACK).spawn_scoped(sc, || {
            #[cfg(test)]
            tests::INJECT_BAD.with(|c| c.set(inject));
            render_here(log, opts)
        });
        match h {
            Ok(h) => h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            // No thread to be had: render on this one.
            Err(_) => render_here(log, opts),
        }
    })
}

fn render_here(log: &EnvLog, opts: &LuaOptions) -> LuaOutput {
    let an = analyze::analyze(log, &opts.executor_names);
    let mut bad: HashSet<u64> = HashSet::new();
    let mut banned: HashSet<String> = HashSet::new();
    let mut fallback = false;
    for force_r in [false, true] {
        for _attempt in 0..24 {
            let (mut out, header_lines, ranges) = render_pass(log, opts, &an, force_r, &bad, &banned);
            match check::compile(&out.text) {
                Ok(()) => {
                    // An R field used where nothing set it (its binding went
                    // with a run that merged into another, or comes later):
                    // those uses are written as the value instead.
                    let unset = unset_r_fields(&out.text);
                    let before = banned.len();
                    banned.extend(unset);
                    if banned.len() > before && _attempt < 20 {
                        continue;
                    }
                    out.fallback_used = fallback;
                    return out;
                }
                Err((line, _msg)) => {
                    fallback = true;
                    // Find the top-level statement holding the error line.
                    let hit = line.and_then(|l| {
                        let body_line = l.checked_sub(header_lines + 2)?;
                        ranges.iter().find(|(a, b, _)| *a <= body_line && body_line <= *b).map(|r| r.2)
                    });
                    match hit {
                        Some(seq) if bad.insert(seq) => continue,
                        _ => break,
                    }
                }
            }
        }
    }
    // Nothing helped: a header and a note, still valid Luau.
    let head = header(log, opts, false);
    let head_lines = head.len() as u32;
    let mut text = head.join("\n");
    text.push_str("\n-- rove: could not render this log as Luau; use the timeline or the JSON export\n");
    LuaOutput { text, line_map: Vec::new(), complete: false, cut_at_seq: None, fallback_used: true, head_lines: head_lines.saturating_sub(1), foot_lines: 0 }
}

fn render_pass(log: &EnvLog, opts: &LuaOptions, an: &analyze::Analysis, force_r: bool, bad: &HashSet<u64>, banned: &HashSet<String>) -> (LuaOutput, usize, Vec<(usize, usize, u64)>) {
    // Plan.
    let mut p = Renderer::new(Mode::Plan, log, an, opts, None, None);
    p.render_head();
    if !log.flagged_after_cut.is_empty() {
        p.render_flat(&log.flagged_after_cut);
    }
    let plan = p.into_plan();
    let mut namer = names::Namer::new(an.reserved.iter().map(String::as_str));
    let dec = allocate(&plan, &mut namer, force_r);

    // Print.
    let mut r = Renderer::new(Mode::Print, log, an, opts, Some(plan), Some(&dec));
    r.fallback_bad = bad.clone();
    r.banned_r = banned.clone();
    r.render_head();
    // The print pass must follow the plan step for step (tests: always
    // checked; a cut stops both passes at different places).
    #[cfg(test)]
    if r.out.cut_at.is_none() && log.flagged_after_cut.is_empty() {
        if let Err(e) = r.in_step_with_plan() {
            panic!("print pass out of step with the plan: {e}");
        }
    }
    fold_block_runs(&mut r.out);
    let body_cut = r.out.cut_at;
    if let Some(c) = log.crypto.as_deref().filter(|_| opts.data_trace) {
        trace::inline(&mut r.out, log, c);
    }
    // The .lua's own cut is where the body stopped: said there, before the
    // event cap's section.
    if let Some(seq) = body_cut {
        r.blank_line();
        r.comment_line(&format!(
            "===== .lua cut: {} statements or {} reached at seq {seq}; the timeline and the JSON export have the rest. Open blocks were closed. =====",
            thousands(opts.max_statements as u64),
            human_bytes(opts.max_bytes as u64)
        ));
    }
    if let Some(c) = &log.cut {
        r.blank_line();
        r.comment_line(&format!(
            "===== cut: {} at seq {} (kept {} of {} events) =====",
            c.reason,
            c.at_seq,
            thousands(c.kept),
            thousands(c.total)
        ));
        if !c.top_after.is_empty() {
            let top: Vec<String> = c.top_after.iter().take(10).map(|(n, k)| format!("{n} x{}", thousands(*k))).collect();
            r.comment_line(&format!("Most frequent after the cut: {}", top.join(", ")));
        }
        if !log.counters.after_cut.is_empty() {
            let mut v: Vec<&(String, Option<super::model::Flag>, u64)> = log.counters.after_cut.iter().collect();
            v.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
            let top: Vec<String> = v
                .iter()
                .take(10)
                .map(|(n, f, k)| match f {
                    Some(f) => format!("{n} ({}) x{}", flag_name(*f), thousands(*k)),
                    None => format!("{n} x{}", thousands(*k)),
                })
                .collect();
            r.comment_line(&format!("Counted after the cut: {}", top.join(", ")));
        }
        if !log.flagged_after_cut.is_empty() {
            r.comment_line(&format!("Flagged events after the cut ({}), in order:", log.flagged_after_cut.len()));
            r.render_flat(&log.flagged_after_cut);
        }
    }
    let cut_at = body_cut;
    if let Some(c) = log.crypto.as_deref().filter(|_| opts.data_trace) {
        r.blank_line();
        for line in trace::section(c) {
            r.comment_line(&line);
        }
        trace::recon(&mut r, c);
    }
    let mut plumbing: Vec<String> = Vec::new();
    if r.getfenv_again > 0 {
        plumbing.push(format!("getfenv x{} (the env already named, or the result unused)", thousands(r.getfenv_again)));
    }
    for (what, n) in &an.plumbing_counts {
        plumbing.push(format!("{what} x{}", thousands(*n)));
    }
    r.blank_line();
    let foot = footer(log);
    let mut foot_lines = foot.len() as u32 + 1;
    if !plumbing.is_empty() {
        r.comment_line(&format!("Not shown (a protector's own bookkeeping, no effect on what the script did): {}", plumbing.join("; ")));
        foot_lines += 1;
    }
    for line in foot {
        r.comment_line(&line);
    }
    let r_used = r.r_used;
    let mut head = header(log, opts, true);
    if r_used {
        head.push("local R = {} -- what the log cannot name as a local: game functions, overflow".into());
    }
    let n_head = head.len();
    let mut text = String::with_capacity(r.out.bytes + 1024);
    for h in &head {
        text.push_str(h);
        text.push('\n');
    }
    text.push('\n');
    for l in &r.out.lines {
        text.push_str(l);
        text.push('\n');
    }
    let offset = n_head as u32 + 1;
    let line_map = r.out.line_map.iter().map(|(l, s)| (l + offset, *s)).collect();
    let ranges = std::mem::take(&mut r.out.top_ranges);
    (LuaOutput { text, line_map, complete: cut_at.is_none(), cut_at_seq: cut_at, fallback_used: false, head_lines: n_head as u32, foot_lines }, n_head, ranges)
}

/// Runs of the same multi-line block (`collapse::fold_blocks`) in the
/// written lines, with their line map and top-level ranges kept in step.
fn fold_block_runs(out: &mut blocks::Out) {
    if out.lines.len() < 6 {
        return;
    }
    let mut lines: Vec<collapse::Line> = std::mem::take(&mut out.lines)
        .into_iter()
        .map(|text| collapse::Line { text, seqs: Vec::new(), starts: Vec::new(), ends: Vec::new() })
        .collect();
    for (l, s) in out.line_map.drain(..) {
        if let Some(x) = lines.get_mut(l as usize - 1) {
            x.seqs.push(s);
        }
    }
    for (a, b, s) in out.top_ranges.drain(..) {
        if a < lines.len() && b < lines.len() {
            lines[a].starts.push(s);
            lines[b].ends.push(s);
        }
    }
    let before = lines.len();
    let lines = collapse::fold_blocks(lines, 0);
    let mut open: HashMap<u64, usize> = HashMap::new();
    out.bytes = out.bytes.saturating_sub(0);
    if lines.len() != before {
        out.bytes = lines.iter().map(|l| l.text.len() + 1).sum();
    }
    for (k, l) in lines.into_iter().enumerate() {
        for s in l.seqs {
            out.line_map.push((k as u32 + 1, s));
        }
        for s in l.starts {
            open.insert(s, k);
        }
        for s in l.ends {
            if let Some(a) = open.remove(&s) {
                out.top_ranges.push((a, k, s));
            }
        }
        out.lines.push(l.text);
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `2026-12-29 05:00 UTC` from unix milliseconds.
fn utc_date(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, (rem % 3600) / 60)
}

fn header(log: &EnvLog, opts: &LuaOptions, with_guard: bool) -> Vec<String> {
    let events = log.cut.as_ref().map(|c| c.total).unwrap_or(log.events.len() as u64);
    header_n(log, opts, with_guard, events)
}

fn header_n(log: &EnvLog, opts: &LuaOptions, with_guard: bool, events: u64) -> Vec<String> {
    let name = comment_text(&log.script.name, 80);
    let (mode, place) = match &log.mode {
        ModeInfo::Sandbox { allow_network, fake_status } => (
            "sandbox".to_string(),
            // env.rove.wtf runs get the real internet: their requests went out.
            if *allow_network { "real internet".to_string() } else { format!("offline, network off (answered {fake_status})") },
        ),
        ModeInfo::Client { place_id, place_name, job_prefix, .. } => {
            let mut p = String::from("place ");
            match (place_name, place_id) {
                (Some(n), Some(id)) => p.push_str(&format!("{} ({id})", comment_text(n, 60))),
                (Some(n), None) => p.push_str(&comment_text(n, 60)),
                (None, Some(id)) => p.push_str(&id.to_string()),
                (None, None) => p.push('?'),
            }
            if let Some(j) = job_prefix {
                p.push_str(&format!(", server {}", comment_text(j, 12)));
            }
            ("live game".to_string(), p)
        }
    };
    let date = if opts.date_utc.is_empty() { utc_date(log.started_unix_ms) } else { comment_text(&opts.date_utc, 40) };
    let mut h = vec![format!("-- Rove env log: {name}, {mode}, {place}, {date}")];
    if opts.guard && with_guard {
        h.push(GUARD_LINE.to_string());
    }
    let state = match &log.state {
        RunStateKind::Running => "still running".to_string(),
        RunStateKind::Ended { reason } => format!("ended: {}", comment_text(reason, 60)),
    };
    let mut line = format!(
        "-- Script {name}: {}, sha256 {}. {} events, {} thread{}, {}, {state}.",
        human_bytes(log.script.size),
        short_sha(&log.script.sha256),
        thousands(events),
        log.threads.len().max(1),
        if log.threads.len() <= 1 { "" } else { "s" },
        human_us(log.duration_us)
    );
    if let ModeInfo::Client { account_display: Some(a), .. } = &log.mode {
        line.push_str(&format!(" Account: {}.", comment_text(a, 40)));
    }
    h.push(line);
    if log.flags.is_empty() {
        h.push("-- Flags: none".into());
    } else {
        let v: Vec<String> = log
            .flags
            .iter()
            .map(|f| {
                let bang = if is_loud(f.flag) { "!! " } else { "" };
                let name = flag_name(f.flag);
                let label = if f.label.is_empty() || f.label.eq_ignore_ascii_case(&name) { String::new() } else { format!(" ({})", comment_text(&f.label, 60)) };
                format!("{bang}{} x{}{label}", flag_name(f.flag), thousands(f.n))
            })
            .collect();
        h.push(format!("-- Flags: {}", v.join(", ")));
    }
    h.push(
        "-- Read it top to bottom: each statement is something the script did, in order. \"L12\" is the line in the script, \"!!\" marks what to check, and remote code and bodies show as size + sha256."
            .into(),
    );
    h.push(
        "-- Replaying it (delete the guard line) makes the logged calls again, in this order. It cannot reproduce what the log did not see: work inside functions that made no logged call, values computed between calls, and remote or obfuscated code (only its size and sha256); a function's body shows its logged runs where it was handed over."
            .into(),
    );
    h
}

fn footer(log: &EnvLog) -> Vec<String> {
    // envmore: one block of what the run did, put together, before the summary.
    let mut f = match log.insights.as_deref() {
        Some(r) => {
            let mut v = super::insights::footer_lines(r);
            v.push(String::new());
            v
        }
        None => Vec::new(),
    };
    f.push("===== summary =====".to_string());
    let mut by_how: std::collections::BTreeMap<&'static str, u32> = std::collections::BTreeMap::new();
    for t in &log.threads {
        if t.how != SpawnHow::Root {
            *by_how.entry(blocks::how_text(t.how)).or_default() += 1;
        }
    }
    if !by_how.is_empty() {
        let v: Vec<String> = by_how.iter().map(|(k, n)| format!("{n} {k}")).collect();
        f.push(format!("Threads: {} besides the script's own ({})", log.threads.iter().filter(|t| t.how != SpawnHow::Root).count(), v.join(", ")));
    }
    let simulated: Vec<&str> = log.threads.iter().filter_map(|t| t.simulated.as_deref()).collect();
    if !simulated.is_empty() {
        let mut uniq: Vec<&str> = Vec::new();
        for s in &simulated {
            if !uniq.contains(s) {
                uniq.push(s);
            }
        }
        let more = uniq.len().saturating_sub(12);
        let mut list: Vec<String> = uniq.iter().take(12).map(|s| s.to_string()).collect();
        if more > 0 {
            list.push(format!("{more} more"));
        }
        f.push(format!(
            "Simulated input (sandbox, not the script): the logger fired the script's handlers with fake input (once the script went idle, or 5 s in if it never did), {} handler run{}: {}",
            simulated.len(),
            if simulated.len() == 1 { "" } else { "s" },
            list.join("; ")
        ));
    }
    for h in &log.counters.hook_runs {
        f.push(format!(
            "Your hook #{}{} ran {} times from game code, {} from this script, {} passed through",
            h.hook,
            h.method.as_deref().map(|m| format!(" ({m})")).unwrap_or_default(),
            thousands(h.from_game),
            thousands(h.from_script),
            thousands(h.passed_through)
        ));
    }
    if !log.counters.quiet.is_empty() {
        let mut v: Vec<&(String, u64)> = log.counters.quiet.iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let top: Vec<String> = v.iter().take(12).map(|(n, k)| format!("{n} x{}", thousands(*k))).collect();
        f.push(format!("Quiet calls (counted, not shown): {}", top.join(", ")));
    }
    if log.counters.reads > 0 {
        f.push(format!("Repeated reads folded: {}", thousands(log.counters.reads)));
    }
    if !log.counters.repeats.is_empty() {
        let mut v: Vec<_> = log.counters.repeats.iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let top: Vec<String> = v.iter().take(10).map(|(s, n)| format!("L{} x{}", s.line, thousands(*n))).collect();
        f.push(format!("Busiest lines: {}", top.join(", ")));
    }
    if log.counters.mm_dropped > 0 {
        f.push(format!(
            "Reads and writes that ran the script's __index / __newindex past the recorder's budget (not recorded; runs with logged calls inside merge into the ones shown): {}",
            thousands(log.counters.mm_dropped)
        ));
    }
    if log.counters.raw_overflow > 0 || log.counters.unpinned > 0 {
        f.push(format!("Not recorded: {} over the per-frame buffer, {} values freed before they were read", log.counters.raw_overflow, log.counters.unpinned));
    }
    if let Some(what) = &log.counters.running_at_end {
        f.push(format!("Still running when the log ended: {what}"));
    }
    f.push(match &log.state {
        RunStateKind::Running => format!("End of log so far ({} in).", human_us(log.duration_us)),
        RunStateKind::Ended { reason } => format!("End of log: {} after {}.", reason, human_us(log.duration_us)),
    });
    f
}

/// One window of a big run's events as a part of the .lua (envbig): the body of its render,
/// in `do ... end` (each window's locals stay inside it, under Luau's 200), after a title line.
pub struct Section {
    pub text: String,
    /// (line in `text`, 1-based; seq)
    pub line_map: Vec<(u32, u64)>,
    /// The body names things `R.x`: the file's header must declare `R`.
    pub r_used: bool,
    pub fallback_used: bool,
}

pub fn render_section(log: &EnvLog, opts: &LuaOptions, title: Option<&str>) -> Section {
    let out = render(log, opts);
    let lines: Vec<&str> = out.text.split_terminator('\n').collect();
    let a = (out.head_lines as usize + 1).min(lines.len());
    let b = lines.len().saturating_sub(out.foot_lines as usize).max(a);
    let r_used = lines[..a].iter().any(|l| l.starts_with("local R = {}"));
    let mut text = String::with_capacity(out.text.len() + 64);
    let mut top = 0usize;
    if let Some(t) = title {
        text.push_str(&format!("-- {}\n", literal::comment_text(t, 600)));
        top += 1;
    }
    text.push_str("do\n");
    top += 1;
    for l in &lines[a..b] {
        text.push_str(l);
        text.push('\n');
    }
    text.push_str("end\n");
    let line_map = out
        .line_map
        .iter()
        .filter(|(l, _)| (*l as usize) > a && (*l as usize) <= b)
        .map(|(l, s)| ((*l as usize - a + top) as u32, *s))
        .collect();
    Section { text, line_map, r_used, fallback_used: out.fallback_used }
}

/// The head of a big run's .lua: the header with every event counted (`events`), `R` declared
/// when a section uses it, and the blank line before the body.
pub fn spill_head(log: &EnvLog, opts: &LuaOptions, events: u64, r_used: bool) -> String {
    let mut head = header_n(log, opts, true, events);
    if r_used {
        head.push("local R = {} -- what the log cannot name as a local: game functions, overflow".into());
    }
    let mut s = head.join("\n");
    s.push_str("\n\n");
    s
}

/// The foot of a big run's .lua: a blank line, the data trace's crypto section (envcrypto) and
/// the summary comments.
pub fn spill_foot(log: &EnvLog) -> String {
    spill_foot_with(log, true)
}

/// `data_trace` false: the foot without the crypto section (the page's "Data trace: off").
pub fn spill_foot_with(log: &EnvLog, data_trace: bool) -> String {
    let mut s = String::from("\n");
    if let Some(c) = log.crypto.as_deref().filter(|_| data_trace) {
        for line in trace::section(c) {
            let t = literal::comment_text(&line, 600);
            s.push_str(&if t.is_empty() { "--\n".to_owned() } else { format!("-- {t}\n") });
        }
        s.push('\n');
    }
    for line in footer(log) {
        let t = literal::comment_text(&line, 600);
        if t.is_empty() {
            s.push_str("--\n");
        } else {
            s.push_str(&format!("-- {t}\n"));
        }
    }
    s
}

/// Whether `text` compiles as Luau (tests of big outputs).
pub fn compiles(text: &str) -> bool {
    check::compile(text).is_ok()
}

pub fn render_text(log: &EnvLog) -> String {
    super::text_out::render(log)
}

pub fn render_json(log: &EnvLog) -> String {
    super::json_out::render(log)
}

#[cfg(test)]
fn render_pass_for_tests(log: &EnvLog, opts: &LuaOptions, an: &analyze::Analysis) -> (LuaOutput, usize, Vec<(usize, usize, u64)>) {
    render_pass(log, opts, an, false, &HashSet::new(), &HashSet::new())
}

/// `R.<field>` names the text uses where nothing set them: never assigned
/// anywhere, or used at the top level (no indentation: it runs right there)
/// before the first line that assigns them. Strings and comments are
/// skipped; `R.x = (R.x or 0) + 1` sets and reads on one line.
pub(crate) fn unset_r_fields(text: &str) -> HashSet<String> {
    // (line, top level, field) of each use; first assignment line per field.
    let mut uses: Vec<(usize, bool, String)> = Vec::new();
    let mut set_at: HashMap<String, usize> = HashMap::new();
    let mut long_level: Option<usize> = None;
    for (ln, line) in text.lines().enumerate() {
        let toks = r_tokens(line, &mut long_level);
        if toks.is_empty() {
            continue;
        }
        let top = !line.starts_with('\t');
        for (field, assigned) in toks {
            if assigned {
                set_at.entry(field).or_insert(ln);
            } else {
                uses.push((ln, top, field));
            }
        }
    }
    let mut out = HashSet::new();
    for (ln, top, f) in uses {
        match set_at.get(&f) {
            None => {
                out.insert(f);
            }
            Some(&at) if top && at > ln => {
                out.insert(f);
            }
            _ => {}
        }
    }
    out
}

/// The `R.<field>` tokens of one line outside strings and comments, and
/// whether each is an assignment target (`R.a = …`, `_, R.a = …`,
/// `local x; x, R.a = …`). `long`: an open `--[[ … ]]` / `[[ … ]]` level
/// carried between lines.
fn r_tokens(line: &str, long: &mut Option<usize>) -> Vec<(String, bool)> {
    let b = line.as_bytes();
    let mut i = 0;
    let mut toks: Vec<(String, usize)> = Vec::new();
    // Byte index of the first `=` that is an assignment at bracket depth 0.
    let mut assign_at: Option<usize> = None;
    let mut depth = 0i32;
    let close_long = |i: usize, lvl: usize| -> Option<usize> {
        let pat = format!("]{}]", "=".repeat(lvl));
        line[i..].find(&pat).map(|k| i + k + pat.len())
    };
    let long_open = |i: usize| -> Option<(usize, usize)> {
        // `[`, `=`*, `[` at i: (level, index after it)
        if b.get(i) != Some(&b'[') {
            return None;
        }
        let mut j = i + 1;
        while b.get(j) == Some(&b'=') {
            j += 1;
        }
        (b.get(j) == Some(&b'[')).then_some((j - i - 1, j + 1))
    };
    if let Some(lvl) = *long {
        match close_long(0, lvl) {
            Some(e) => {
                *long = None;
                i = e;
            }
            None => return Vec::new(),
        }
    }
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' | b'\'' => {
                i += 1;
                while i < b.len() && b[i] != c {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                if let Some((lvl, after)) = long_open(i + 2) {
                    match close_long(after, lvl) {
                        Some(e) => {
                            i = e;
                            continue;
                        }
                        None => {
                            *long = Some(lvl);
                            break;
                        }
                    }
                }
                break;
            }
            b'[' => {
                if let Some((lvl, after)) = long_open(i) {
                    match close_long(after, lvl) {
                        Some(e) => {
                            i = e;
                            continue;
                        }
                        None => {
                            *long = Some(lvl);
                            break;
                        }
                    }
                }
                depth += 1;
                i += 1;
            }
            b'(' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'=' => {
                let prev = if i > 0 { b[i - 1] } else { b' ' };
                let next = b.get(i + 1).copied().unwrap_or(b' ');
                if depth == 0 && assign_at.is_none() && next != b'=' && !matches!(prev, b'=' | b'~' | b'<' | b'>') {
                    assign_at = Some(i);
                }
                i += if next == b'=' { 2 } else { 1 };
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let prev_dot = start > 0 && (b[start - 1] == b'.' || b[start - 1] == b':');
                if &line[start..i] == "R" && !prev_dot && b.get(i) == Some(&b'.') {
                    let fs = i + 1;
                    let mut j = fs;
                    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                        j += 1;
                    }
                    if j > fs {
                        toks.push((line[fs..j].to_string(), start));
                    }
                    i = j;
                }
            }
            _ => i += 1,
        }
    }
    // Targets: before the assignment `=`, after a `local a, b;` prefix,
    // and only when that part is a plain list of names / fields.
    let targets_ok = assign_at.is_some_and(|a| {
        let lhs = &line[..a];
        let lhs = lhs.rsplit_once(';').map_or(lhs, |(_, r)| r).trim();
        let lhs = lhs.strip_prefix("local ").unwrap_or(lhs);
        !lhs.is_empty() && lhs.split(',').all(|t| {
            let t = t.trim();
            let t = t.strip_prefix("R.").unwrap_or(t);
            !t.is_empty() && t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
    });
    toks.into_iter().map(|(f, at)| (f, targets_ok && assign_at.is_some_and(|a| at < a))).collect()
}
