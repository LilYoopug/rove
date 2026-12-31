//! `EnvLogBuilder`: collects one run's events (DESIGN §4.1, §8).
//!
//! Skeleton version: real signatures with simple bodies (push appends, no
//! caps). The reconstructor builder (#2) owns this file and adds the caps,
//! the cut, the tail ring, `Repeat` dedupe at the builder level and the
//! rate flags.
use super::classify;
use super::model::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Events per frozen chunk handed to off-thread renderers.
pub const FROZEN_CHUNK: usize = 4096;
const SIDE_STORE_ENTRY: usize = 64 * 1024;
const SIDE_STORE_TOTAL: usize = 32 * 1024 * 1024;

pub struct EnvLogBuilder {
    log: EnvLog,
    caps: Caps,
    next_seq: u64,
    side: HashMap<(u64, String), Vec<u8>>,
    side_bytes: usize,
    bumps: HashMap<String, u64>,
    bumps_dirty: bool,
    hook_runs: HashMap<(Vid, Option<String>), HookRunCount>,
    /// After the cut: (callee display, its loudest flag) -> count.
    after_cut: HashMap<(String, Option<Flag>), u64>,
    /// Rates (§7.5): per remote, the times of its recent calls (µs).
    remote_times: HashMap<String, std::collections::VecDeque<u64>>,
    /// Identical remote calls (path + args) -> count.
    remote_same: HashMap<u64, u64>,
    touch_times: std::collections::VecDeque<u64>,
    chat_times: std::collections::VecDeque<u64>,
    /// getgenv() guard: env keys read, for "already loaded" checks.
    env_reads: std::collections::HashSet<String>,
    /// Env keys the script set (a later read of them is no guard).
    env_written: std::collections::HashSet<String>,
    /// §7.4 identity set: hwid, LocalPlayer UserId (6+ digits), Name and
    /// DisplayName (3+ chars), at most 64 values.
    identity: Vec<String>,
}

/// Every string in a value (table entries included), with a byte budget.
fn strings_in<'a>(v: &'a Value, out: &mut Vec<&'a str>, budget: &mut usize) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    match v {
        Value::Str { s, .. } => out.push(s.as_str()),
        Value::Table { array, hash, .. } => {
            for x in array {
                strings_in(x, out, budget);
            }
            for (k, x) in hash {
                strings_in(k, out, budget);
                strings_in(x, out, budget);
            }
        }
        _ => {}
    }
}

/// `needle` in `hay` on word boundaries (names), or anywhere (digests).
fn contains_word(hay: &str, needle: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut from = 0;
    while let Some(at) = hay[from..].find(needle) {
        let start = from + at;
        let end = start + needle.len();
        if !word(hay[..start].chars().next_back()) && !word(hay[end..].chars().next()) {
            return true;
        }
        from = start + 1;
        while !hay.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

impl EnvLogBuilder {
    pub fn new(run: String, script: ScriptInfo, mode: ModeInfo, caps: Caps) -> Self {
        Self {
            log: EnvLog {
                schema: SCHEMA_VERSION,
                run,
                script,
                mode,
                started_unix_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0),
                duration_us: 0,
                threads: Vec::new(),
                chunks: Vec::new(),
                events: Vec::new(),
                tail: Vec::new(),
                flagged_after_cut: Vec::new(),
                cut: None,
                counters: Counters::default(),
                flags: Vec::new(),
                state: RunStateKind::Running,
                crypto: None,
            },
            caps,
            next_seq: 1,
            side: HashMap::new(),
            side_bytes: 0,
            bumps: HashMap::new(),
            bumps_dirty: false,
            hook_runs: HashMap::new(),
            after_cut: HashMap::new(),
            remote_times: HashMap::new(),
            remote_same: HashMap::new(),
            touch_times: std::collections::VecDeque::new(),
            chat_times: std::collections::VecDeque::new(),
            env_reads: std::collections::HashSet::new(),
            env_written: std::collections::HashSet::new(),
            identity: Vec::new(),
        }
    }

    fn learn_identity(&mut self, v: &str) {
        if self.identity.len() < 64 && !self.identity.iter().any(|x| x == v) {
            self.identity.push(v.to_owned());
        }
    }

    /// Outgoing data at a network, ws, file or clipboard sink that carries
    /// an identity value: exfil + fingerprint (§7.4).
    fn sends_identity(&self, ev: &Event) -> bool {
        if self.identity.is_empty() {
            return false;
        }
        let EventKind::Call { callee, self_, args, api, .. } = &ev.kind else { return false };
        let sink = match api {
            Some(ApiDetail::Http { .. } | ApiDetail::File { .. } | ApiDetail::Clipboard { .. }) => true,
            _ => matches!(callee, Callee::Method { method, .. } if method == "Send")
                && matches!(self_, Some(Value::Userdata { ty, .. }) if ty.contains("WebSocket")),
        };
        if !sink {
            return false;
        }
        let mut strs = Vec::new();
        let mut budget = 4000;
        for a in args {
            strings_in(a, &mut strs, &mut budget);
        }
        if let Some(ApiDetail::Http { body: Some(b), .. }) = api {
            strings_in(b, &mut strs, &mut budget);
        }
        strs.iter().any(|s| self.identity.iter().any(|id| contains_word(s, id)))
    }

    pub fn caps(&self) -> &Caps {
        &self.caps
    }

    /// A thread joins the run (tid order; tid = index + 1).
    pub fn thread(&mut self, info: ThreadInfo) {
        let index = info.tid.saturating_sub(1) as usize;
        if index < self.log.threads.len() {
            self.log.threads[index] = info;
        } else {
            self.log.threads.push(info);
        }
    }

    pub fn thread_end(&mut self, tid: u32, r: ThreadResult) {
        if let Some(t) = self.log.threads.get_mut(tid.saturating_sub(1) as usize) {
            t.ended = Some(r);
        }
    }

    /// A thread ran once more (a resume).
    pub fn thread_ran(&mut self, tid: u32) {
        if let Some(t) = self.log.threads.get_mut(tid.saturating_sub(1) as usize) {
            t.runs = t.runs.saturating_add(1);
        }
    }

    pub fn chunk(&mut self, info: ChunkInfo) {
        let index = info.id as usize;
        if index < self.log.chunks.len() {
            self.log.chunks[index] = info;
        } else {
            self.log.chunks.push(info);
        }
    }

    /// Assigns seq + cat; returns the seq.
    pub fn push(&mut self, mut ev: Event) -> u64 {
        ev.seq = self.next_seq;
        self.next_seq += 1;
        ev.cat = classify::category(&ev.kind);
        for flag in classify::flags_for(&ev) {
            if !ev.flags.contains(&flag) {
                ev.flags.push(flag);
            }
        }
        self.rate_flags(&mut ev);
        for flag in &ev.flags {
            match self.log.flags.iter_mut().find(|f| f.flag == *flag) {
                Some(f) => f.n += 1,
                None => self.log.flags.push(FlagCount { flag: *flag, n: 1, first_seq: ev.seq, label: classify::flag_label(*flag).into() }),
            }
        }
        self.log.flags.sort_by_key(|f| f.flag);
        self.log.duration_us = self.log.duration_us.max(ev.t_us);
        let seq = ev.seq;
        if self.log.cut.is_none() && self.log.events.len() < self.caps.events {
            self.log.events.push(ev);
            return seq;
        }
        // Past the cap (§8): the head stays as it is, the tail ring keeps
        // the latest events, flagged ones are kept apart for the .lua, and
        // everything is counted by callee.
        let kept = self.log.events.len() as u64;
        let cut = self.log.cut.get_or_insert_with(|| CutInfo {
            at_seq: seq,
            at_t_us: ev.t_us,
            reason: format!("event cap {} reached", group_thousands(kept)),
            kept,
            total: kept,
            top_after: Vec::new(),
        });
        cut.total += 1;
        let loudest = ev.flags.iter().copied().min();
        *self.after_cut.entry((display_of(&ev.kind), loudest)).or_default() += 1;
        if cut.total % 1024 == 0 {
            self.refresh_after_cut();
        }
        if ev.flags.iter().any(|f| *f <= Flag::RemoteSpam) && self.log.flagged_after_cut.len() < self.caps.flagged {
            self.log.flagged_after_cut.push(ev.clone());
        }
        self.log.tail.push(ev);
        if self.log.tail.len() >= self.caps.tail.max(1) * 2 {
            let extra = self.log.tail.len() - self.caps.tail;
            self.log.tail.drain(..extra);
        }
        seq
    }

    fn refresh_after_cut(&mut self) {
        let mut v: Vec<(String, Option<Flag>, u64)> = self.after_cut.iter().map(|((d, f), n)| (d.clone(), *f, *n)).collect();
        v.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        if let Some(cut) = &mut self.log.cut {
            cut.top_after = v.iter().take(10).map(|(d, _, n)| (d.clone(), *n)).collect();
        }
        v.truncate(200);
        self.log.counters.after_cut = v;
    }

    /// Rate and sequence flags (§7.5) that one event cannot raise alone;
    /// added to `ev` before it is pushed.
    pub fn rate_flags(&mut self, ev: &mut Event) {
        const SECOND: u64 = 1_000_000;
        let t = ev.t_us;
        let mut adds: Vec<Flag> = Vec::new();
        let window = |q: &mut std::collections::VecDeque<u64>, t: u64, span: u64| {
            q.push_back(t);
            while q.front().is_some_and(|f| t.saturating_sub(*f) > span) {
                q.pop_front();
            }
            q.len()
        };
        match &ev.kind {
            EventKind::Call { callee: Callee::Method { class, method, .. }, self_, args, .. } => {
                let remote = matches!(class.as_str(), "RemoteEvent" | "UnreliableRemoteEvent" | "RemoteFunction")
                    && matches!(method.as_str(), "FireServer" | "InvokeServer");
                if remote {
                    let key = self_.as_ref().map(value_key).unwrap_or_default();
                    let q = self.remote_times.entry(key.clone()).or_default();
                    let in_second = window(q, t, SECOND);
                    let same = {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        key.hash(&mut h);
                        serde_json::to_string(args).unwrap_or_default().hash(&mut h);
                        let n = self.remote_same.entry(h.finish()).or_default();
                        *n += 1;
                        *n
                    };
                    if in_second > 20 || same > 50 {
                        adds.push(Flag::RemoteSpam);
                    }
                }
                let chat = (method == "SendAsync" && class.contains("TextChannel"))
                    || (method == "FireServer" && self_.as_ref().is_some_and(|s| matches!(s, Value::Instance { name, .. } if name == "SayMessageRequest")));
                if chat && window(&mut self.chat_times, t, 10 * SECOND) > 3 {
                    adds.push(Flag::Chat);
                }
            }
            EventKind::Call { callee: Callee::Executor { name, .. }, .. } if name == "firetouchinterest" => {
                if window(&mut self.touch_times, t, SECOND) > 20 {
                    adds.push(Flag::Interaction);
                }
            }
            EventKind::Call { callee: Callee::Executor { name, .. }, ret: Some(r), .. } if name == "gethwid" || name.ends_with(".gethwid") => {
                if let Some(Value::Str { s, .. }) = r.first() {
                    if s.len() >= 8 {
                        let s = s.clone();
                        self.learn_identity(&s);
                    }
                }
            }
            EventKind::Index { target: Value::Instance { class, .. }, key, value } if class == "Player" => {
                match (key.as_str(), value) {
                    ("Name" | "DisplayName", Value::Str { s, .. }) if s.chars().count() >= 3 => {
                        let s = s.clone();
                        self.learn_identity(&s);
                    }
                    ("UserId", Value::Num { v }) if v.fract() == 0.0 && *v >= 100_000.0 && *v < 1e15 => {
                        let text = format!("{}", *v as i64);
                        self.learn_identity(&text);
                    }
                    _ => {}
                }
            }
            EventKind::EnvRead { key, table, .. } => {
                // Only a first contact counts: a key the script set itself
                // and then reads back is no guard.
                if let (Value::Str { s, .. }, true) = (key, shared_env(table)) {
                    if self.env_reads.len() < 10_000 && !self.env_written.contains(s) {
                        self.env_reads.insert(s.clone());
                    }
                }
            }
            EventKind::EnvWrite { key, table, value } => {
                // getgenv().Loaded guard: read the key (not set yet), then set
                // it to something, in an env other scripts share. Clearing a
                // key (= nil) leaves nothing behind; the script's own
                // getfenv() table dies with it.
                if let (Value::Str { s, .. }, true) = (key, shared_env(table)) {
                    if self.env_reads.contains(s) && !matches!(value, Value::Nil) {
                        adds.push(Flag::Persistence);
                    }
                    if self.env_written.len() < 10_000 {
                        self.env_written.insert(s.clone());
                    }
                }
            }
            _ => {}
        }
        if self.sends_identity(ev) {
            adds.push(Flag::Exfil);
            adds.push(Flag::Fingerprint);
        }
        for f in adds {
            if !ev.flags.contains(&f) {
                ev.flags.push(f);
            }
        }
    }

    /// A counted, not logged, occurrence (quiet builtins, dropped repeats).
    pub fn bump(&mut self, key: &str, flag: Option<Flag>) {
        let _ = flag;
        self.bump_n(key, 1);
        self.bumps_done();
    }

    /// `n` more of `key`; `bumps_done` refreshes the log's list once after a batch.
    pub fn bump_n(&mut self, key: &str, n: u64) {
        if n == 0 {
            return;
        }
        match self.bumps.get_mut(key) {
            Some(c) => *c += n,
            None => {
                self.bumps.insert(key.to_owned(), n);
            }
        }
        self.bumps_dirty = true;
    }

    pub fn bumps_done(&mut self) {
        if !std::mem::take(&mut self.bumps_dirty) {
            return;
        }
        let mut v: Vec<(String, u64)> = self.bumps.iter().map(|(k, n)| (k.clone(), *n)).collect();
        v.sort();
        self.log.counters.quiet = v;
    }

    /// The lines with the most folded calls (the summary's busiest lines).
    pub fn busiest(&mut self, lines: Vec<(Site, u64)>) {
        self.log.counters.repeats = lines;
    }

    /// What was still running when the run was cut short.
    pub fn running_at_end(&mut self, what: Option<String>) {
        self.log.counters.running_at_end = what;
    }

    /// Count dropped repeated reads.
    pub fn reads(&mut self, n: u64) {
        self.log.counters.reads += n;
    }

    pub fn mm_dropped(&mut self, n: u64) {
        self.log.counters.mm_dropped += n;
    }

    pub fn raw_overflow(&mut self, n: u64) {
        self.log.counters.raw_overflow += n;
    }

    pub fn unpinned(&mut self, n: u64) {
        self.log.counters.unpinned += n;
    }

    pub fn hook_run(&mut self, hook: Vid, method: Option<&str>, from_game: bool, passed: bool) {
        let key = (hook, method.map(str::to_owned));
        let entry = self.hook_runs.entry(key).or_insert_with(|| HookRunCount {
            hook,
            method: method.map(str::to_owned),
            from_game: 0,
            from_script: 0,
            passed_through: 0,
        });
        if from_game {
            entry.from_game += 1;
        } else {
            entry.from_script += 1;
        }
        if passed {
            entry.passed_through += 1;
        }
        let mut runs: Vec<HookRunCount> = self.hook_runs.values().cloned().collect();
        runs.sort_by(|a, b| (a.hook, &a.method).cmp(&(b.hook, &b.method)));
        self.log.counters.hook_runs = runs;
    }

    /// ≤64 KiB per value, ≤32 MiB per run.
    pub fn side_store(&mut self, seq: u64, path: &str, full: Vec<u8>) {
        if full.len() > SIDE_STORE_ENTRY || self.side_bytes + full.len() > SIDE_STORE_TOTAL {
            return;
        }
        self.side_bytes += full.len();
        self.side.insert((seq, path.to_owned()), full);
    }

    pub fn side_get(&self, seq: u64, path: &str) -> Option<&[u8]> {
        self.side.get(&(seq, path.to_owned())).map(Vec::as_slice)
    }

    pub fn snapshot(&self) -> &EnvLog {
        &self.log
    }

    /// The events so far, in immutable chunks of `FROZEN_CHUNK`, for
    /// off-thread rendering.
    pub fn frozen_chunks(&self) -> Vec<Arc<[Event]>> {
        self.log.events.chunks(FROZEN_CHUNK).map(Arc::from).collect()
    }

    pub fn set_duration(&mut self, us: u64) {
        self.log.duration_us = us;
    }

    pub fn finish(mut self, state: RunStateKind) -> EnvLog {
        self.log.state = state;
        if self.log.cut.is_some() {
            self.refresh_after_cut();
            if self.log.tail.len() > self.caps.tail {
                let extra = self.log.tail.len() - self.caps.tail;
                self.log.tail.drain(..extra);
            }
        }
        self.log
    }

    pub fn page(&self, after: u64, limit: usize, filter: &PageFilter) -> Page {
        let limit = limit.clamp(1, 500);
        let text = filter.text.as_deref().map(str::to_lowercase);
        let events: Vec<Event> = self
            .log
            .events
            .iter()
            .chain(self.log.tail.iter())
            .filter(|e| e.seq > after)
            .filter(|e| filter.cats.as_ref().is_none_or(|c| c.contains(&e.cat)))
            .filter(|e| filter.kinds.as_ref().is_none_or(|k| k.iter().any(|k| k == e.kind.tag())))
            .filter(|e| filter.tid.is_none_or(|t| t == e.tid))
            .filter(|e| !filter.flags_only || !e.flags.is_empty())
            .filter(|e| filter.caller.is_none_or(|c| c == e.caller.chunk))
            .filter(|e| {
                text.as_ref().is_none_or(|t| serde_json::to_string(e).is_ok_and(|s| s.to_lowercase().contains(t)))
            })
            .take(limit)
            .cloned()
            .collect();
        Page {
            seq: events.last().map_or(after, |e| e.seq),
            events,
            cut: self.log.cut.clone(),
            state: self.log.state.clone(),
            restart: false,
        }
    }
}

/// `100000` -> `100,000`.
fn group_thousands(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What the cut's counters call an event: its callee, or its kind.
fn display_of(kind: &EventKind) -> String {
    match kind {
        EventKind::Call { callee, .. } => match callee {
            Callee::Executor { name, .. } | Callee::Builtin { name } => name.clone(),
            Callee::Method { class, method, .. } => format!("{class}:{method}"),
            Callee::GameFunc { name, .. } => name.clone().unwrap_or_else(|| "game function".into()),
            Callee::ScriptFunc { name, .. } => name.clone().unwrap_or_else(|| "script function".into()),
            Callee::Unknown { .. } => "call".into(),
        },
        EventKind::Repeat { of, .. } => display_of(of),
        other => other.tag().to_owned(),
    }
}

/// A stable key for a value (an Instance's path, else its vid).
fn value_key(v: &Value) -> String {
    match v {
        Value::Instance { iref, name, .. } => format!("{iref} {name}"),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// An env table other scripts see too (what a persistence guard lives in).
fn shared_env(t: &EnvTable) -> bool {
    matches!(t, EnvTable::Genv | EnvTable::Renv | EnvTable::G | EnvTable::Shared)
}
