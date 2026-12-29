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
    hook_runs: HashMap<(Vid, Option<String>), HookRunCount>,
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
            },
            caps,
            next_seq: 1,
            side: HashMap::new(),
            side_bytes: 0,
            bumps: HashMap::new(),
            hook_runs: HashMap::new(),
        }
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
        for flag in &ev.flags {
            match self.log.flags.iter_mut().find(|f| f.flag == *flag) {
                Some(f) => f.n += 1,
                None => self.log.flags.push(FlagCount { flag: *flag, n: 1, first_seq: ev.seq, label: classify::flag_label(*flag).into() }),
            }
        }
        self.log.flags.sort_by_key(|f| f.flag);
        self.log.duration_us = self.log.duration_us.max(ev.t_us);
        let seq = ev.seq;
        self.log.events.push(ev);
        seq
    }

    /// A counted, not logged, occurrence (quiet builtins, dropped repeats).
    pub fn bump(&mut self, key: &str, flag: Option<Flag>) {
        let _ = flag;
        *self.bumps.entry(key.to_owned()).or_default() += 1;
        self.log.counters.quiet = {
            let mut v: Vec<(String, u64)> = self.bumps.iter().map(|(k, n)| (k.clone(), *n)).collect();
            v.sort();
            v
        };
    }

    /// Count dropped repeated reads.
    pub fn reads(&mut self, n: u64) {
        self.log.counters.reads += n;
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
