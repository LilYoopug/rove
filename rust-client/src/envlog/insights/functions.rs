//! The script's own functions (envmore): for each closure the log saw work in, how often it
//! ran (a new run when a thread's events move into it; with the data trace, the trace's call
//! count when it is larger), the calls it made and its busiest APIs, a guess at its role, and
//! whether all it did was a protector's own bookkeeping (E3's `plumbing`).
use super::{ApiN, Func};
use crate::envlog::model::*;
use std::collections::HashMap;

const API_PER_FN: usize = 32;

#[derive(Default, Clone)]
struct F {
    name: Option<String>,
    /// The script's main chunk (its first function, unnamed, on the root thread).
    root: bool,
    chunk: u32,
    line: i32,
    runs: u64,
    calls: u64,
    events: u64,
    first_seq: u64,
    api: Vec<(String, u64)>,
}

#[derive(Default)]
pub struct Functions {
    by: HashMap<Vid, F>,
    more: u64,
    /// tid -> the closures its events have been in, outermost first (a guess at its call
    /// stack: moving back to a closure already on it is a return, not a new run).
    stack: HashMap<u32, Vec<Vid>>,
    root_taken: bool,
}

fn api_name(c: &Callee) -> Option<String> {
    match c {
        Callee::Executor { name, .. } | Callee::Builtin { name } => Some(name.clone()),
        Callee::Method { method, .. } => Some(format!(":{method}")),
        Callee::GameFunc { name: Some(n), .. } => Some(n.clone()),
        Callee::ScriptFunc { name, line, .. } => Some(name.clone().unwrap_or_else(|| format!("fn@L{line}"))),
        _ => None,
    }
}

fn is_data(name: &str) -> bool {
    ["string.", "table.", "math.", "bit32.", "utf8.", "buffer."].iter().any(|p| name.starts_with(p))
        || matches!(name, "tostring" | "tonumber" | "type" | "typeof" | "select" | "unpack" | "rawget" | "rawset" | "rawequal" | "rawlen" | "next" | "pairs" | "ipairs" | "setmetatable" | "getmetatable" | "getfenv" | "setfenv" | "newproxy" | "pcall" | "xpcall" | "error" | "assert")
}

fn role(api: &[(String, u64)], runs: u64) -> Option<String> {
    let has = |f: &dyn Fn(&str) -> bool| api.iter().any(|(n, _)| f(n));
    let r = if has(&|n| n.contains("request") || n.ends_with("HttpGet") || n.ends_with("HttpPost") || n.contains("RequestAsync") || n.contains("GetAsync") || n.contains("PostAsync")) {
        "web requests"
    } else if has(&|n| n == "loadstring" || n == "load" || n == "loadfile") {
        "loads code"
    } else if has(&|n| n.starts_with("hook") || n == "replaceclosure" || n == "restorefunction") {
        "hooks functions"
    } else if has(&|n| n == ":FireServer" || n == ":InvokeServer") {
        "talks to the server (remotes)"
    } else if has(&|n| matches!(n, "writefile" | "readfile" | "appendfile" | "listfiles" | "isfile" | "delfile" | "makefolder")) {
        "files"
    } else if has(&|n| n == ":Connect" || n == ":Once") {
        "sets up handlers"
    } else if has(&|n| n == "Instance.new" || n == ":Clone") {
        "builds objects or UI"
    } else if has(&|n| n == "print" || n == "warn") {
        "prints"
    } else if !api.is_empty() && api.iter().all(|(n, _)| is_data(n)) && runs >= 50 {
        "data work (a decoder or a VM step)"
    } else if api.is_empty() && runs >= 50 {
        "busy, no logged calls (a VM step or a loop body)"
    } else {
        return None;
    };
    Some(r.to_owned())
}

impl Functions {
    pub fn add(&mut self, ev: &Event) {
        let Some(c) = ev.caller.closure else { return };
        let n = match &ev.kind {
            EventKind::Repeat { n, .. } => *n,
            _ => 1,
        };
        // A new run when the thread's events move into another closure, except moving back to
        // the thread's first one (the main chunk, a handler's or spawned thread's own function):
        // that is a return from what it called, so the main chunk does not count one run per
        // pcall'd function it calls. (Back to a closure deeper in the stack still counts: a loop
        // calling two functions in turn looks the same as a return.)
        if self.stack.len() >= 65_536 && !self.stack.contains_key(&ev.tid) {
            self.stack.clear();
        }
        let st = self.stack.entry(ev.tid).or_default();
        let new_run = match st.iter().rposition(|x| *x == c) {
            Some(i) if i + 1 == st.len() => false,
            Some(i) => {
                st.truncate(i + 1);
                i > 0
            }
            None => {
                if st.len() >= 256 {
                    st.truncate(1);
                }
                st.push(c);
                true
            }
        };
        let f = match self.by.get_mut(&c) {
            Some(f) => f,
            None => {
                if self.by.len() >= super::FUNCTIONS_MAX {
                    self.more += 1;
                    return;
                }
                let root = !self.root_taken && ev.tid == 1 && ev.caller.chunk == 0 && ev.caller.func.is_none() && ev.caller.linedefined <= 1;
                self.root_taken |= root;
                self.by.entry(c).or_insert(F { name: ev.caller.func.clone(), root, chunk: ev.caller.chunk, line: ev.caller.linedefined, first_seq: ev.seq, ..Default::default() })
            }
        };
        if new_run {
            f.runs += 1;
        }
        f.events += n;
        let kind = match &ev.kind {
            EventKind::Repeat { of, .. } => of.as_ref(),
            k => k,
        };
        if let EventKind::Call { callee, .. } = kind {
            f.calls += n;
            if let Some(name) = api_name(callee) {
                if let Some(i) = f.api.iter().position(|(x, _)| *x == name) {
                    f.api[i].1 += n;
                } else if f.api.len() < API_PER_FN {
                    f.api.push((name, n));
                }
            }
        }
    }

    pub fn report(&self, log: &EnvLog, max: usize, live: bool) -> (Vec<Func>, u64) {
        // The data trace's call counts of script functions (read only): (name, linedefined) -> calls.
        let mut traced: HashMap<(String, i32), u64> = HashMap::new();
        if let Some(c) = log.crypto.as_deref() {
            for s in c.sites.iter().filter(|s| s.kind == crate::envlog::crypto::TraceKind::Script) {
                *traced.entry((s.name.clone(), s.callee_line)).or_default() += s.n;
            }
        }
        // A trace count is only one function's when one function has that name and line (a
        // one-line protector names hundreds of closures "x" at line 1).
        let mut same: HashMap<(Option<&str>, i32), u32> = HashMap::new();
        for f in self.by.values() {
            *same.entry((f.name.as_deref(), f.line)).or_default() += 1;
        }
        // E3's plumbing, when every event of the run is in memory (not spilled, not cut).
        let mut plumbing_of: HashMap<Vid, (u64, u64)> = HashMap::new();
        let whole = !live && log.cut.is_none() && log.events.len() <= 100_000 && log.events.first().is_some_and(|e| e.seq <= 1);
        if whole && !self.by.is_empty() {
            let a = crate::envlog::lua_out::analyze::analyze(log, &[]);
            for (i, e) in log.events.iter().enumerate() {
                if let Some(c) = e.caller.closure {
                    let p = plumbing_of.entry(c).or_default();
                    p.0 += 1;
                    if a.plumbing.contains(&i) {
                        p.1 += 1;
                    }
                }
            }
        }
        let mut out: Vec<Func> = self
            .by
            .iter()
            .map(|(vid, f)| {
                let name = f.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| {
                    if f.root {
                        "(the script's main chunk)".into()
                    } else if f.chunk > 0 && f.line <= 1 {
                        format!("(loaded chunk {})", f.chunk)
                    } else {
                        format!("fn@L{}", f.line)
                    }
                });
                let unique = same.get(&(f.name.as_deref(), f.line)).is_some_and(|n| *n == 1);
                let traced_n = if unique { traced.get(&(name.clone(), f.line)).copied().unwrap_or(0) } else { 0 };
                let runs = traced_n.max(f.runs);
                let mut api = f.api.clone();
                api.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let role_guess = role(&api, runs);
                let plumbing = plumbing_of.get(vid).filter(|(n, _)| *n > 0).map(|(n, p)| n == p && *p > 0).filter(|p| *p);
                Func {
                    id: *vid,
                    name,
                    chunk: f.chunk,
                    line: f.line,
                    runs,
                    calls_made: f.calls,
                    events: f.events,
                    api: api.into_iter().take(8).map(|(name, n)| ApiN { name, n }).collect(),
                    plumbing,
                    role_guess,
                }
            })
            .collect();
        out.sort_by(|a, b| b.runs.cmp(&a.runs).then_with(|| b.events.cmp(&a.events)).then_with(|| a.id.cmp(&b.id)));
        let more = self.more + out.len().saturating_sub(max) as u64;
        out.truncate(max);
        (out, more)
    }
}
