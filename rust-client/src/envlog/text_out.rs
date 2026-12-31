//! The plain-text view (DESIGN §8: 16 MiB cap). Pure.
//!
//! One line per event, in seq order: time, thread, where, what, flags.
//! Values are summarised as in the .lua comments; protected code and
//! bodies stay size + sha256.
use super::lua_out::blocks::{api_text, flag_text, how_text, summarize};
use super::model::*;
use std::fmt::Write as _;

pub const MAX_TEXT: usize = 16 << 20;

fn args_text(args: &[Value]) -> String {
    let mut out: Vec<String> = args.iter().take(8).map(|a| summarize(a, 80)).collect();
    if args.len() > 8 {
        out.push(format!("… {} more", args.len() - 8));
    }
    out.join(", ")
}

fn callee_text(c: &Callee, self_: Option<&Value>) -> String {
    match c {
        Callee::Executor { name, alias } => match alias {
            Some(a) => format!("{name} (as {a})"),
            None => name.clone(),
        },
        Callee::Builtin { name } => name.clone(),
        Callee::Method { class, method, through_hook } => {
            let who = self_.map(|s| summarize(s, 60)).unwrap_or_else(|| class.clone());
            format!("{who}:{method}{}", if *through_hook { " (through a hook)" } else { "" })
        }
        Callee::GameFunc { name, script, line } => {
            format!("game function {}{}", name.as_deref().unwrap_or("?"), script.as_deref().map(|s| format!(" ({s}:{line})")).unwrap_or_default())
        }
        Callee::ScriptFunc { name, line, .. } => format!("script function {} (line {line})", name.as_deref().unwrap_or("?")),
        Callee::Unknown { vid } => format!("value #{vid}"),
    }
}

fn kind_text(kind: &EventKind) -> String {
    match kind {
        EventKind::GlobalRead { name, value } => format!("read global {name} = {}", summarize(value, 80)),
        EventKind::ImportRead { path, value } => format!("read {} = {}", path.join("."), summarize(value, 80)),
        EventKind::GlobalWrite { name, value } => format!("set global {name} = {}", summarize(value, 80)),
        EventKind::EnvRead { table, key, value } => format!("read {}[{}] = {}", env_name(table), summarize(key, 60), summarize(value, 80)),
        EventKind::EnvWrite { table, key, value } => format!("set {}[{}] = {}", env_name(table), summarize(key, 60), summarize(value, 80)),
        EventKind::Iterate { table, entries } => format!("iterate {} ({entries} entries)", env_name(table)),
        EventKind::Index { target, key, value } => format!("read {}.{key} = {}", summarize(target, 60), summarize(value, 80)),
        EventKind::NewIndex { target, key, value, old } => {
            let was = old.as_ref().map(|o| format!(" (was {})", summarize(o, 40))).unwrap_or_default();
            format!("set {}.{key} = {}{was}", summarize(target, 60), summarize(value, 80))
        }
        EventKind::Call { callee, self_, args, ret, api } => {
            let mut s = format!("call {}({})", callee_text(callee, self_.as_ref()), args_text(args));
            if let Some(r) = ret.as_ref().filter(|r| !r.is_empty()) {
                let _ = write!(s, " -> {}", args_text(r));
            }
            if let Some(a) = api {
                let _ = write!(s, " [{}]", api_text(a));
            }
            s
        }
        EventKind::Spawn { how, child, func, delay_s, .. } => {
            let d = delay_s.map(|d| format!(" after {d} s")).unwrap_or_default();
            format!("{} thread {child}: {}{d}", how_text(*how), summarize(func, 60))
        }
        EventKind::Connect { signal, how, func, .. } => {
            let h = match how {
                ConnectHow::Connect => "Connect".to_owned(),
                ConnectHow::Once => "Once".to_owned(),
                ConnectHow::ConnectParallel => "ConnectParallel".to_owned(),
                ConnectHow::Callback { member } => format!("callback {member}"),
            };
            format!("{h} {} -> {}", summarize(signal, 60), summarize(func, 60))
        }
        EventKind::Resume { child, args } => format!("resume thread {child}({})", args_text(args)),
        EventKind::Yield { values } => format!("yield({})", args_text(values)),
        EventKind::Load { chunk, origin, size, sha256, ok, error } => {
            let e = if *ok { String::new() } else { format!(", failed: {}", error.as_deref().unwrap_or("?")) };
            format!("load chunk {chunk}: {size} B sha256 {} from {}{e}", &sha256[..sha256.len().min(12)], super::lua_out::blocks::origin_text(origin))
        }
        EventKind::Error { message, uncaught, .. } => format!("{}error: {message}", if *uncaught { "uncaught " } else { "" }),
        EventKind::ThreadEnd { result } => match result {
            ThreadResult::Returned { .. } => "thread finished".into(),
            ThreadResult::Errored { message } => format!("thread died: {message}"),
            ThreadResult::Killed => "thread was stopped".into(),
            ThreadResult::StillRunning => "thread still running".into(),
        },
        EventKind::HookRun { hook, method, from_game, from_script, passed_through } => format!(
            "hook #{hook}{} ran {from_game}x for game code, {from_script}x for the script, passed {passed_through}x on",
            method.as_deref().map(|m| format!(" ({m})")).unwrap_or_default()
        ),
        EventKind::Repeat { of, n, first_seq, last_seq, .. } => format!("x{n} (#{first_seq}..#{last_seq}): {}", kind_text(of)),
    }
}

fn env_name(t: &EnvTable) -> String {
    match t {
        EnvTable::Genv => "getgenv()".into(),
        EnvTable::Renv => "getrenv()".into(),
        EnvTable::G => "_G".into(),
        EnvTable::Shared => "shared".into(),
        EnvTable::Metatable { of } => format!("getrawmetatable({})", summarize(of, 40)),
        EnvTable::Fenv { .. } => "getfenv()".into(),
    }
}

fn line(out: &mut String, e: &Event) {
    let at = if e.caller.line > 0 {
        if e.caller.chunk != 0 { format!("chunk {} L{}", e.caller.chunk, e.caller.line) } else { format!("L{}", e.caller.line) }
    } else {
        "-".into()
    };
    let _ = write!(out, "#{:<6} {:>10.3} ms  t{:<3} {:<10} {}", e.seq, e.t_us as f64 / 1000.0, e.tid, at, kind_text(&e.kind));
    if !e.flags.is_empty() {
        let _ = write!(out, "  {{{}}}", flag_text(&e.flags));
    }
    if let Some(n) = &e.note {
        let _ = write!(out, "  ({n})");
    }
    if let Some(err) = &e.errored {
        let _ = write!(out, "  !! errored: {err}");
    }
    out.push('\n');
}

/// The text view's first lines (name, totals, flags, a blank line); `total` is every event of the run.
pub fn head_text(log: &EnvLog, total: u64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Rove env log: {} ({} B, sha256 {})", log.script.name, log.script.size, &log.script.sha256[..log.script.sha256.len().min(12)]);
    let state = match &log.state {
        RunStateKind::Ended { reason } => format!("ended: {reason}"),
        other => format!("{other:?}").to_lowercase(),
    };
    let threads = log.threads.len();
    let _ = writeln!(
        out,
        "{total} event{}, {threads} thread{}, {:.1} s, {state}",
        if total == 1 { "" } else { "s" },
        if threads == 1 { "" } else { "s" },
        log.duration_us as f64 / 1e6
    );
    if !log.flags.is_empty() {
        let f: Vec<String> = log.flags.iter().map(|f| format!("{} x{}", f.label, f.n)).collect();
        let _ = writeln!(out, "Flags: {}", f.join(", "));
    }
    out.push('\n');
    out
}

/// One line per event (a spilled window of a big run).
pub fn event_lines(events: &[Event]) -> String {
    let mut out = String::new();
    for e in events {
        line(&mut out, e);
    }
    out
}

/// What follows the events: the cut, if the run was cut (its size ceiling), and the data trace.
pub fn foot_text(log: &EnvLog) -> String {
    foot_text_with(log, true)
}

/// `data_trace` false: the foot without the data trace (the page's "Data trace: off").
pub fn foot_text_with(log: &EnvLog, data_trace: bool) -> String {
    let mut out = String::new();
    if cut_part(&mut out, log) {
        if let Some(c) = log.crypto.as_deref().filter(|_| data_trace) {
            crypto_text(&mut out, c);
        }
        insights_text(&mut out, log);
    }
    out
}

fn cut_part(out: &mut String, log: &EnvLog) -> bool {
    if let Some(cut) = &log.cut {
        let _ = writeln!(out, "\n-- {} at #{}: {} kept, {} in all. After the cut, by count:", cut.reason, cut.at_seq, cut.kept, cut.total);
        for (what, n) in &cut.top_after {
            let _ = writeln!(out, "--   {what} x{n}");
        }
        if !log.flagged_after_cut.is_empty() {
            let _ = writeln!(out, "\n-- Flagged after the cut:");
            for e in &log.flagged_after_cut {
                line(out, e);
            }
        }
        if !log.tail.is_empty() {
            let _ = writeln!(out, "\n-- The last {} events:", log.tail.len());
            for e in &log.tail {
                line(out, e);
                if out.len() > MAX_TEXT {
                    out.push_str("-- cut: text export cap (16 MiB)\n");
                    return false;
                }
            }
        }
    }
    true
}

pub fn render(log: &EnvLog) -> String {
    render_with(log, true)
}

/// `data_trace` false: the text of before envcrypto (no data trace, no crypto section).
pub fn render_with(log: &EnvLog, data_trace: bool) -> String {
    let total = log.cut.as_ref().map_or(log.events.len() as u64, |c| c.total);
    let mut out = head_text(log, total);
    for e in &log.events {
        line(&mut out, e);
        if out.len() > MAX_TEXT {
            out.push_str("-- cut: text export cap (16 MiB)\n");
            return out;
        }
    }
    if !cut_part(&mut out, log) {
        return out;
    }
    if let Some(c) = log.crypto.as_deref().filter(|_| data_trace) {
        crypto_text(&mut out, c);
    }
    insights_text(&mut out, log);
    out
}

/// envmore: the insights block (a finished run's), after everything else.
fn insights_text(out: &mut String, log: &EnvLog) {
    if let Some(r) = log.insights.as_deref() {
        out.push('\n');
        for l in super::insights::footer_lines(r) {
            // One line each: a script's strings (an error message, a file name) may hold newlines.
            let _ = writeln!(out, "-- {}", super::lua_out::literal::comment_text(&l, 600));
        }
    }
}

/// The data trace and the crypto section (envcrypto), after the events.
fn crypto_text(out: &mut String, c: &super::crypto::CryptoLog) {
    use super::lua_out::trace;
    out.push_str("\n-- Data trace (calls with values, in order; indented = inside the script call above):\n");
    for (t, lines) in trace::groups(c) {
        let _ = writeln!(out, "-- at {:.3} s", t as f64 / 1e6);
        for l in lines {
            let _ = writeln!(out, "   {l}");
            if out.len() > MAX_TEXT {
                out.push_str("-- cut: text export cap (16 MiB)\n");
                return;
            }
        }
    }
    out.push('\n');
    for l in trace::section(c) {
        let _ = writeln!(out, "-- {l}");
    }
}
