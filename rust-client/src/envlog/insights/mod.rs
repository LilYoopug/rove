//! Insights (envmore, 31 Dec): what a run did, put together for the person reading the log.
//! An accumulator fed every event as the builder takes it (so a spilled run and a cut run see
//! all of them, in seq order), and a report made from it on demand (the summary, the JSON
//! export, the .lua and text footers):
//! - `leaks`: which of your data (account values, the cookie, the hwid, the clipboard, a file
//!   it read, the reply of an IP lookup) went to which destination, through which encodings.
//!   Only the kind of data and the encoding are reported, never the value.
//! - `checks` and `executor`: what the script checked about its environment and the executor
//!   (with the value Rove returned), and why the run ended, next to the last check before.
//! - `functions`: a call summary of the script's own functions.
//! - `revealed`: strings the script used (API names, URLs, remote names) that are not text in
//!   its source: what an obfuscator hid.
//!
//! Memory is bounded by the caps below, never by the number of events.
use super::model::*;
use serde::{Deserialize, Serialize};

pub mod checks;
pub mod functions;
pub mod leaks;
pub mod revealed;
#[cfg(test)]
mod tests;

pub const LEAKS_MAX: usize = 256;
pub const CHECKS_MAX: usize = 512;
pub const EXECUTOR_MAX: usize = 1024;
pub const FUNCTIONS_MAX: usize = 2000;
pub const REVEALED_MAX: usize = 5000;
pub const REVEALED_BYTES: usize = 1 << 20;
/// A running run's summary is polled: its lists are shorter (the finished one has them all).
pub const LIVE_FUNCTIONS: usize = 300;
pub const LIVE_REVEALED: usize = 500;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub leaks: Vec<Leak>,
    pub verdict: Verdict,
    pub game: Game,
    pub checks: Vec<Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<End>,
    pub executor: Executor,
    pub functions: Vec<Func>,
    pub revealed: Vec<Revealed>,
    /// Entries past a list's cap, by list name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<(String, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Leak {
    /// http | ws | clipboard | file | remote
    pub sink: String,
    pub dest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub seq: u64,
    pub line: i32,
    pub data: Vec<LeakData>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeakData {
    /// cookie | name | userid | account_age | hwid | executor | jobid | clipboard | file | ip_reply
    pub kind: String,
    /// plain | hex | base64 | url | json | reversed
    pub encoding: String,
    /// The whole chain, outermost first, when there was more than one layer ("json > base64").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    /// dangerous | caution | plain
    pub level: String,
    pub sentence: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub remotes: Vec<RemoteCount>,
    pub teleports: u64,
    pub purchases: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoteCount {
    pub name: String,
    pub calls: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub seq: u64,
    pub line: i32,
    /// identity | closure | integrity | hooks | aliases | timing | game | gc | error_format
    pub kind: String,
    /// What it asked, written as a call or a read (`iscclosure(print)`, `read syn`).
    pub call: String,
    /// The value Rove returned.
    pub answer: String,
    /// The next logged events after it (up to 3).
    pub next: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct End {
    /// finished | error | idle | kick | time_limit | stopped | memory
    pub cause: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_check: Option<u64>,
    /// Always true: what made a script stop is read from the log, not known.
    pub guess: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Executor {
    pub checked: Vec<ExecApi>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExecApi {
    pub name: String,
    /// In the UNC / sUNC lists (true), another executor's own name (false), unknown (absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unc: Option<bool>,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called_seq: Option<u64>,
    /// ok | missing | alias_of:X | error
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_need_guess: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ApiN {
    pub name: String,
    pub n: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Func {
    pub id: Vid,
    pub name: String,
    pub chunk: u32,
    pub line: i32,
    pub runs: u64,
    pub calls_made: u64,
    /// The events logged inside it (calls, reads, writes).
    pub events: u64,
    pub api: Vec<ApiN>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plumbing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_guess: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Revealed {
    /// The string (at most 1 KiB; longer ones are `len` + `sha256` with `s` their start).
    pub s: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// url | api | remote | key_like | other
    #[serde(rename = "type")]
    pub ty: String,
    pub first_seq: u64,
    pub line: i32,
    pub uses: u64,
    #[serde(rename = "fn", default, skip_serializing_if = "Option::is_none")]
    pub func: Option<String>,
    /// With the data trace: the data-lineage line that made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
}

/// The accumulator (one per run, in the builder).
#[derive(Default)]
pub struct Insights {
    leaks: leaks::Leaks,
    checks: checks::Checks,
    functions: functions::Functions,
    revealed: revealed::Strings,
    remotes: Vec<(String, u64)>,
    remotes_more: u64,
    teleports: u64,
    purchases: u64,
}

const REMOTES_MAX: usize = 200;

impl Insights {
    /// The script's source (once, at the start): what counts as text in it.
    pub fn set_source(&mut self, src: &str) {
        self.revealed.set_source(src);
    }

    pub fn add(&mut self, ev: &Event) {
        self.leaks.add(ev);
        self.checks.add(ev);
        self.functions.add(ev);
        self.revealed.add(ev);
        let kind = match &ev.kind {
            EventKind::Repeat { of, .. } => of.as_ref(),
            k => k,
        };
        let n = match &ev.kind {
            EventKind::Repeat { n, .. } => *n,
            _ => 1,
        };
        if let EventKind::Call { api: Some(api), callee, .. } = kind {
            match api {
                ApiDetail::Remote { path, .. } => {
                    let name = path.rsplit('.').next().unwrap_or(path).to_owned();
                    if let Some(i) = self.remotes.iter().position(|(p, _)| *p == name) {
                        self.remotes[i].1 += n;
                    } else if self.remotes.len() < REMOTES_MAX {
                        self.remotes.push((name, n));
                    } else {
                        self.remotes_more += n;
                    }
                }
                ApiDetail::Teleport { .. } => self.teleports += n,
                ApiDetail::Purchase { .. } => self.purchases += n,
                _ => {}
            }
            let _ = callee;
        }
    }

    /// The report: `log` gives the run's end and the data trace (read only); `live` keeps a
    /// running run's lists short (the page polls it).
    pub fn report(&self, log: &EnvLog, live: bool) -> Report {
        let mut dropped = Vec::new();
        let (leaks, more) = self.leaks.report();
        if more > 0 {
            dropped.push(("leaks".to_owned(), more));
        }
        let verdict = leaks::verdict(&leaks, log);
        let (checks, end, executor, more_c, more_x) = self.checks.report(log);
        if more_c > 0 {
            dropped.push(("checks".to_owned(), more_c));
        }
        if more_x > 0 {
            dropped.push(("executor".to_owned(), more_x));
        }
        let (functions, more_f) = self.functions.report(log, if live { LIVE_FUNCTIONS } else { FUNCTIONS_MAX }, live);
        if more_f > 0 {
            dropped.push(("functions".to_owned(), more_f));
        }
        let (revealed, more_r) = self.revealed.report(log, if live { LIVE_REVEALED } else { REVEALED_MAX });
        if more_r > 0 {
            dropped.push(("revealed".to_owned(), more_r));
        }
        let mut remotes: Vec<RemoteCount> = self.remotes.iter().map(|(name, calls)| RemoteCount { name: name.clone(), calls: *calls }).collect();
        remotes.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));
        if self.remotes_more > 0 {
            dropped.push(("remotes".to_owned(), self.remotes_more));
        }
        Report {
            leaks,
            verdict,
            game: Game { remotes, teleports: self.teleports, purchases: self.purchases },
            checks,
            end,
            executor,
            functions,
            revealed,
            dropped,
        }
    }
}

/// A value as a short text (the answer of a check, a call's argument).
pub fn short(v: &Value) -> String {
    match v {
        Value::Nil => "nil".into(),
        Value::Bool { v } => v.to_string(),
        Value::Num { v } => num(*v),
        Value::Str { s, len, .. } => {
            let mut t: String = s.chars().take(60).collect();
            if t.len() < s.len() || *len as usize > s.len() {
                t.push('…');
            }
            format!("{t:?}")
        }
        Value::Table { array, hash, more, .. } => {
            let n = array.len() + hash.len() + *more as usize;
            format!("table ({n} entr{})", if n == 1 { "y" } else { "ies" })
        }
        Value::Instance { class, name, .. } => format!("{name} ({class})"),
        Value::Func { kind, name, .. } => {
            let what = match kind {
                FuncKind::Script => "script function",
                FuncKind::LoadedChunk { .. } => "loaded chunk",
                FuncKind::Game { .. } => "game function",
                FuncKind::Executor => "executor function",
                FuncKind::Builtin => "builtin",
                FuncKind::C => "C function",
            };
            match name {
                Some(n) => format!("{what} {n}"),
                None => what.into(),
            }
        }
        Value::Dt { ty, text, .. } => text.clone().unwrap_or_else(|| ty.clone()),
        Value::Enum { path } => path.clone(),
        Value::Signal { event, .. } => format!("signal {event}"),
        Value::Conn { .. } => "connection".into(),
        Value::Thread { .. } => "thread".into(),
        Value::Buffer { len, .. } => format!("buffer ({len} B)"),
        Value::Userdata { ty, .. } => format!("<{ty}>"),
        Value::Ref { .. } => "(the same value)".into(),
        Value::Code { size, .. } => format!("code ({size} B)"),
        Value::Body { size, .. } => format!("reply body ({size} B)"),
        Value::Unpinned { ty } => ty.clone(),
        Value::Budget => "…".into(),
    }
}

fn num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Every string in a value (table keys and entries too), with a node budget.
pub(crate) fn strings_in<'a>(v: &'a Value, out: &mut Vec<&'a Value>, budget: &mut usize) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    match v {
        Value::Str { .. } => out.push(v),
        Value::Table { array, hash, mt, .. } => {
            for x in array {
                strings_in(x, out, budget);
            }
            for (k, x) in hash {
                strings_in(k, out, budget);
                strings_in(x, out, budget);
            }
            if let Some(m) = mt {
                strings_in(m, out, budget);
            }
        }
        Value::Dt { parts, .. } => {
            for p in parts {
                strings_in(p, out, budget);
            }
        }
        _ => {}
    }
}

/// The lines the .lua and text footers show (empty when there is nothing to say).
pub fn footer_lines(r: &Report) -> Vec<String> {
    let mut f = Vec::new();
    let clip = |s: &str| -> String {
        let t: String = s.chars().take(300).collect();
        if t.len() < s.len() { format!("{t}…") } else { t }
    };
    f.push(format!("What leaves your computer ({}): {}", r.verdict.level, r.verdict.sentence));
    for l in r.leaks.iter().take(12) {
        let data: Vec<String> = l.data.iter().map(|d| format!("{} ({})", d.kind, d.via.as_deref().unwrap_or(&d.encoding))).collect();
        f.push(format!("  #{} L{} {}{} {}: {}", l.seq, l.line, l.sink, l.method.as_deref().map(|m| format!(" {m}")).unwrap_or_default(), clip(&l.dest), data.join(", ")));
    }
    if r.leaks.len() > 12 {
        f.push(format!("  … {} more", r.leaks.len() - 12));
    }
    if !r.checks.is_empty() {
        let mut by: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
        for c in &r.checks {
            *by.entry(c.kind.as_str()).or_default() += 1;
        }
        let kinds: Vec<String> = by.iter().map(|(k, n)| format!("{k} {n}")).collect();
        f.push(format!("Checks it ran on its environment: {} ({})", r.checks.len(), kinds.join(", ")));
        for c in r.checks.iter().take(8) {
            f.push(format!("  #{} L{} {}: {} -> {}", c.seq, c.line, c.kind, clip(&c.call), clip(&c.answer)));
        }
        if r.checks.len() > 8 {
            f.push(format!("  … {} more", r.checks.len() - 8));
        }
    }
    if !r.executor.checked.is_empty() {
        let missing: Vec<&str> = r.executor.checked.iter().filter(|a| a.result == "missing").map(|a| a.name.as_str()).collect();
        let aliases: Vec<String> = r.executor.checked.iter().filter_map(|a| a.result.strip_prefix("alias_of:").map(|x| format!("{} = {x}", a.name))).collect();
        let present = r.executor.checked.iter().filter(|a| a.result == "ok" || a.result.starts_with("alias_of:")).count();
        let mut line = format!("Executor API it looked for or used: {} ({} there, {} missing)", r.executor.checked.len(), present, missing.len());
        if !missing.is_empty() {
            let shown: Vec<&str> = missing.iter().take(24).copied().collect();
            line.push_str(&format!("; missing: {}{}", shown.join(", "), if missing.len() > 24 { ", …" } else { "" }));
        }
        if !aliases.is_empty() {
            let shown: Vec<String> = aliases.iter().take(12).cloned().collect();
            line.push_str(&format!("; Rove's names: {}{}", shown.join(", "), if aliases.len() > 12 { ", …" } else { "" }));
        }
        f.push(line);
    }
    if let Some(e) = &r.end {
        let mut line = format!("Why it ended (a guess from the log): {}", e.cause);
        if let Some(s) = e.seq {
            line.push_str(&format!(" at #{s}"));
        }
        if let Some(m) = &e.message {
            line.push_str(&format!(" ({})", clip(m)));
        }
        if let Some(c) = e.after_check {
            line.push_str(&format!(", soon after the check at #{c}"));
        }
        f.push(line);
    }
    if !r.functions.is_empty() {
        let top: Vec<String> = r.functions.iter().take(8).map(|x| format!("{} x{}", x.name, x.runs)).collect();
        f.push(format!("Its functions: {} with logged work (busiest: {})", r.functions.len(), top.join(", ")));
    }
    if !r.revealed.is_empty() {
        let top: Vec<String> = r.revealed.iter().take(10).map(|x| format!("{:?}", x.s.chars().take(60).collect::<String>())).collect();
        f.push(format!("Strings it revealed (used, not text in the source): {} (first: {})", r.revealed.len(), top.join(", ")));
    }
    let mut out = vec!["===== leaks / checks / executor api =====".to_owned()];
    out.extend(f);
    out
}
