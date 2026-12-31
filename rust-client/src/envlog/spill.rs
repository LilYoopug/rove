//! A big run's log on disk (envbig, 31 Dec): no event cap and no 4 MB .lua cut any more. The
//! builder keeps one window of events in memory (the first 100,000 events, as the old cap, so a
//! small run's outputs are byte for byte what they were; then windows of 50,000 events or about
//! 32 MB). A full window is handed to this module's render thread, which writes its part of the
//! .lua (a `do ... end` section), its lines of the plain text and its events in the JSON export
//! as zstd frames to the run's directory (doc.rs reads them), then frees it. At most one window
//! waits for that thread, so a run's memory stays near two windows whatever it logs. Past the
//! ceiling (1 GiB of .lua or `max_bytes` written in all) nothing more is written: the builder
//! goes back to counting (the old cut), and the files say "log truncated".
use super::doc::{FrameIx, FRAME};
use super::lua_out::{render_section, LuaOptions};
use super::model::*;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};

/// Events in a window after the first. An event takes about 1.5 KB in memory (more than its
/// estimate), and up to three windows are held at once (the one filling, the one rendering, the
/// one queued), so this keeps a spilling run's events to about 70 MB.
pub const WINDOW: usize = 16_000;
/// Estimated bytes in memory that seal a window early.
pub const WINDOW_BYTES: usize = 12 << 20;
/// The first window: a run that never fills it is written whole, the classic way.
pub const FIRST_WINDOW: usize = 25_000;
pub const FIRST_WINDOW_BYTES: usize = 16 << 20;
/// Default ceiling of raw .lua bytes, and of compressed bytes written in all.
pub const MAX_BYTES: u64 = 1 << 30;

/// Where a run spills (the start frame's `envlog.spill`, or a temp dir of the worker's own).
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct SpillOpts {
    pub dir: String,
    pub max_bytes: u64,
}

/// What the summary counts as windows go by (the events are gone from memory).
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub events: u64,
    pub counts: std::collections::HashMap<String, u64>,
    pub files: Vec<serde_json::Value>,
    pub files_more: u64,
    pub requests: Vec<serde_json::Value>,
    pub requests_more: u64,
    /// (chunk, line) -> (latest Repeat seq there, what it repeated)
    pub repeats: std::collections::HashMap<(u32, i32), (u64, Option<String>)>,
}

pub const LIST_MAX: usize = 1000;

impl Stats {
    /// Counts one event (`summary` calls this for the window in memory too).
    pub fn add(&mut self, e: &Event) {
        self.events += 1;
        let cat = serde_json::to_value(e.cat).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        *self.counts.entry(cat).or_default() += 1;
        if let EventKind::Call { api: Some(api), .. } = &e.kind {
            match api {
                ApiDetail::File { op, path, size, sha256, head } if op != "read" => {
                    if self.files.len() < LIST_MAX {
                        self.files.push(serde_json::json!({"op":op,"path":path,"size":size,"sha256":sha256,"head":head,"seq":e.seq}));
                    } else {
                        self.files_more += 1;
                    }
                }
                ApiDetail::Http { url, method, sent, fake, status, url_class, .. } => {
                    if self.requests.len() < LIST_MAX {
                        self.requests.push(serde_json::json!({"url":url,"method":method,"sent":sent,"fake":fake,"status":status,"url_class":url_class,"seq":e.seq}));
                    } else {
                        self.requests_more += 1;
                    }
                }
                _ => {}
            }
        }
        if let EventKind::Repeat { site, of, .. } = &e.kind {
            let display = serde_json::to_value(of.as_ref()).ok().and_then(|v| {
                let c = v.get("callee")?;
                c.get("name").or_else(|| c.get("method")).and_then(|x| x.as_str()).map(str::to_owned)
            });
            self.repeats.insert((site.chunk, site.line), (e.seq, display));
        }
    }
}

/// One stream being written (`<kind>.z` + `<kind>.ix`, and `<kind>.map` for the .lua).
struct Stream {
    z: File,
    ix: File,
    map: Option<File>,
    raw: u64,
    zoff: u64,
    moff: u64,
    lines: u64,
    frames: Vec<FrameIx>,
}

impl Stream {
    fn open(dir: &Path, kind: &'static str, with_map: bool) -> std::io::Result<Self> {
        let open = |name: String| OpenOptions::new().create(true).truncate(true).write(true).open(dir.join(name));
        Ok(Self {
            z: open(format!("{kind}.z"))?,
            ix: open(format!("{kind}.ix"))?,
            map: if with_map { Some(open(format!("{kind}.map"))?) } else { None },
            raw: 0,
            zoff: 0,
            moff: 0,
            lines: 0,
            frames: Vec::new(),
        })
    }

    /// One frame: `text` (ending on a line), its map (lines 1-based in it), its seqs.
    fn frame(&mut self, text: &[u8], lines: u64, map: &[(u32, u64)], seqs: (u64, u64), ev: (u64, u64)) -> std::io::Result<u64> {
        let z = zstd::bulk::compress(text, 3)?;
        self.z.write_all(&z)?;
        let (mz, mn) = match &mut self.map {
            Some(m) if !map.is_empty() => {
                let raw = serde_json::to_vec(map).unwrap_or_default();
                let mzb = zstd::bulk::compress(&raw, 3)?;
                m.write_all(&mzb)?;
                let at = self.moff;
                self.moff += mzb.len() as u64;
                (at, mzb.len() as u64)
            }
            _ => (0, 0),
        };
        let ix = FrameIx { r: self.raw, n: text.len() as u64, z: self.zoff, zn: z.len() as u64, l: self.lines, ln: lines, s0: seqs.0, s1: seqs.1, mz, mn, ev: ev.0, fl: ev.1 };
        let mut line = serde_json::to_vec(&ix).unwrap_or_default();
        line.push(b'\n');
        self.ix.write_all(&line)?;
        self.raw += text.len() as u64;
        self.zoff += z.len() as u64;
        self.lines += lines;
        self.frames.push(ix);
        Ok(z.len() as u64 + mn)
    }

    /// Text cut into frames on line ends, with its line map (1-based lines in `text`).
    fn text(&mut self, text: &str, map: &[(u32, u64)], seqs: (u64, u64)) -> std::io::Result<u64> {
        let mut written = 0;
        for p in super::doc::mem_parts(text, map) {
            let super::doc::Src::Mem { text: t, map: m } = &p.src else { continue };
            let s0 = m.first().map_or(seqs.0, |x| x.1);
            let s1 = m.last().map_or(seqs.1, |x| x.1);
            written += self.frame(t.as_bytes(), p.lines, m, (s0, s1), (0, 0))?;
        }
        Ok(written)
    }
}

/// A sealed window on its way to the render thread.
pub struct Job {
    pub log: EnvLog,
    pub title: Option<String>,
    pub opts: LuaOptions,
}

/// What the writer has done so far (shared with the builder and the readers).
#[derive(Default)]
pub struct State {
    pub lua: Vec<FrameIx>,
    pub txt: Vec<FrameIx>,
    pub ev: Vec<FrameIx>,
    pub lua_bytes: u64,
    pub written: u64,
    pub events: u64,
    pub sections: u32,
    pub r_used: bool,
    pub truncated: bool,
    pub stats: Stats,
    pub error: Option<String>,
    /// Windows handed over and not yet written.
    pub pending: u32,
}

pub struct Spill {
    pub dir: PathBuf,
    /// The worker made the directory (and removes it when the run is gone).
    pub own: bool,
    pub max_bytes: u64,
    pub state: Arc<Mutex<State>>,
    tx: Option<SyncSender<Job>>,
    thread: Option<std::thread::JoinHandle<Streams>>,
    streams: Option<Streams>,
}

struct Streams {
    lua: Stream,
    txt: Stream,
    ev: Stream,
}

impl Spill {
    /// Opens the run's directory: `opts.dir` (made if missing), else a temp dir of our own.
    pub fn open(run: &str, opts: Option<&SpillOpts>) -> Result<Self, String> {
        let (dir, own) = match opts.filter(|o| !o.dir.is_empty()) {
            Some(o) => (PathBuf::from(&o.dir), false),
            None => (std::env::temp_dir().join(format!("rove-envlog-{}-{run}", std::process::id())), true),
        };
        std::fs::create_dir_all(&dir).map_err(|e| format!("spill dir: {e}"))?;
        let max_bytes = opts.map(|o| o.max_bytes).filter(|m| *m > 0).unwrap_or(MAX_BYTES).min(MAX_BYTES * 4);
        let mut lua = Stream::open(&dir, "lua", true).map_err(|e| e.to_string())?;
        let mut txt = Stream::open(&dir, "txt", false).map_err(|e| e.to_string())?;
        let mut ev = Stream::open(&dir, "ev", false).map_err(|e| e.to_string())?;
        let state = Arc::new(Mutex::new(State::default()));
        let (tx, rx): (SyncSender<Job>, Receiver<Job>) = sync_channel(1);
        let st = state.clone();
        let thread = std::thread::Builder::new()
            .name("envlog-spill".into())
            .spawn(move || {
                for job in rx {
                    let r = write_window(&st, job, &mut lua, &mut txt, &mut ev, max_bytes);
                    let mut s = st.lock().unwrap();
                    s.pending = s.pending.saturating_sub(1);
                    if let Err(e) = r {
                        s.error.get_or_insert(e.to_string());
                        s.truncated = true;
                    }
                }
                Streams { lua, txt, ev }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { dir, own, max_bytes, state, tx: Some(tx), thread: Some(thread), streams: None })
    }

    /// Hands a window over (waits while one is already waiting: the backpressure).
    pub fn send(&self, job: Job) {
        self.state.lock().unwrap().pending += 1;
        if let Some(tx) = &self.tx {
            if tx.send(job).is_err() {
                self.state.lock().unwrap().pending -= 1;
            }
        }
    }

    pub fn truncated(&self) -> bool {
        self.state.lock().unwrap().truncated
    }

    /// Waits for every window handed over to be written.
    pub fn drain(&mut self) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            if let Ok(s) = t.join() {
                self.streams = Some(s);
            }
        }
    }

    /// A run that never filled its first window: its outputs as one piece each, rendered the
    /// classic way (`lua` with its line map, `txt`, the export's events part).
    pub fn write_whole(&mut self, lua: (&str, &[(u32, u64)]), txt: &str, events: &[Event]) -> Result<(), String> {
        self.drain();
        let Some(st) = self.streams.as_mut() else { return Err("spill writer gone".into()) };
        let seqs = (events.first().map_or(0, |e| e.seq), events.last().map_or(0, |e| e.seq));
        let e = |e: std::io::Error| e.to_string();
        let mut written = st.lua.text(lua.0, lua.1, seqs).map_err(e)?;
        written += st.txt.text(txt, &[], seqs).map_err(e)?;
        written += write_events(&mut st.ev, events, true).map_err(e)?;
        let mut s = self.state.lock().unwrap();
        s.lua = st.lua.frames.clone();
        s.txt = st.txt.frames.clone();
        s.ev = st.ev.frames.clone();
        s.lua_bytes = st.lua.raw;
        s.written += written;
        s.events += events.len() as u64;
        Ok(())
    }

    /// envtoggle on a run written whole: its .lua without the data trace (`lua-plain.*`, the
    /// page's "Data trace: off"; the text differs only in its foot, `foot.plain.txt`).
    pub fn write_whole_plain(&mut self, lua: (&str, &[(u32, u64)]), seqs: (u64, u64)) -> Result<(), String> {
        let e = |e: std::io::Error| e.to_string();
        let mut st = Stream::open(&self.dir, "lua-plain", true).map_err(e)?;
        let written = st.text(lua.0, lua.1, seqs).map_err(e)?;
        self.state.lock().unwrap().written += written;
        Ok(())
    }

    /// Writes the head and foot of each stream, the summary, and `done` (last).
    pub fn finish(&mut self, files: &[(&str, &[u8])]) -> Result<(), String> {
        self.drain();
        for (name, bytes) in files {
            std::fs::write(self.dir.join(name), bytes).map_err(|e| format!("spill {name}: {e}"))?;
        }
        let f = File::create(self.dir.join("done")).map_err(|e| e.to_string())?;
        let _ = f.sync_all();
        Ok(())
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        self.drain();
        if self.own {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn write_window(st: &Arc<Mutex<State>>, job: Job, lua: &mut Stream, txt: &mut Stream, ev: &mut Stream, max_bytes: u64) -> std::io::Result<()> {
    // A window handed over is always written (past the ceiling the builder stops sealing more:
    // at most one window over).
    let events = &job.log.events;
    let seqs = (events.first().map_or(0, |e| e.seq), events.last().map_or(0, |e| e.seq));
    let section = render_section(&job.log, &job.opts, job.title.as_deref());
    let mut written = lua.text(&section.text, &section.line_map, seqs)?;
    written += txt.text(&super::text_out::event_lines(events), &[], seqs)?;
    let first_of_run = st.lock().unwrap().events == 0;
    written += write_events(ev, events, first_of_run)?;
    let mut stats = Stats::default();
    for e in events {
        stats.add(e);
    }
    let mut s = st.lock().unwrap();
    s.lua = lua.frames.clone();
    s.txt = txt.frames.clone();
    s.ev = ev.frames.clone();
    s.lua_bytes = lua.raw;
    s.written += written;
    s.events += events.len() as u64;
    s.sections += 1;
    s.r_used |= section.r_used;
    merge_stats(&mut s.stats, stats);
    if s.lua_bytes >= max_bytes.min(MAX_BYTES) || s.written >= max_bytes {
        s.truncated = true;
    }
    Ok(())
}

/// The export's events: `,{event}` each (the run's very first event without its comma), in
/// frames of about FRAME bytes ending on an event.
fn write_events(ev: &mut Stream, events: &[Event], first_of_run: bool) -> std::io::Result<u64> {
    let mut written = 0;
    let mut buf: Vec<u8> = Vec::with_capacity(FRAME + 4096);
    let (mut s0, mut n, mut fl, mut last) = (0u64, 0u64, 0u64, 0u64);
    for (i, e) in events.iter().enumerate() {
        if !(first_of_run && i == 0) {
            buf.push(b',');
        }
        serde_json::to_writer(&mut buf, e).map_err(std::io::Error::other)?;
        if n == 0 {
            s0 = e.seq;
        }
        n += 1;
        last = e.seq;
        if !e.flags.is_empty() {
            fl += 1;
        }
        if buf.len() >= FRAME {
            written += ev.frame(&buf, 0, &[], (s0, last), (n, fl))?;
            buf.clear();
            n = 0;
            fl = 0;
        }
    }
    if !buf.is_empty() {
        written += ev.frame(&buf, 0, &[], (s0, last), (n, fl))?;
    }
    Ok(written)
}

fn merge_stats(into: &mut Stats, from: Stats) {
    into.events += from.events;
    for (k, n) in from.counts {
        *into.counts.entry(k).or_default() += n;
    }
    for f in from.files {
        if into.files.len() < LIST_MAX {
            into.files.push(f);
        } else {
            into.files_more += 1;
        }
    }
    into.files_more += from.files_more;
    for r in from.requests {
        if into.requests.len() < LIST_MAX {
            into.requests.push(r);
        } else {
            into.requests_more += 1;
        }
    }
    into.requests_more += from.requests_more;
    into.repeats.extend(from.repeats);
}

/// A rough size in memory of an event (to seal a window before it gets too big).
pub fn approx_size(e: &Event) -> usize {
    fn val(v: &Value, budget: &mut usize) -> usize {
        if *budget == 0 {
            return 0;
        }
        *budget -= 1;
        match v {
            Value::Str { s, .. } => 48 + s.len(),
            Value::Table { array, hash, .. } => 64 + array.iter().map(|x| val(x, budget)).sum::<usize>() + hash.iter().map(|(k, x)| val(k, budget) + val(x, budget)).sum::<usize>(),
            Value::Instance { name, class, .. } => 64 + name.len() + class.len(),
            _ => 48,
        }
    }
    fn kind(k: &EventKind, budget: &mut usize) -> usize {
        match k {
            EventKind::Call { args, ret, self_, .. } => {
                args.iter().map(|a| val(a, budget)).sum::<usize>()
                    + ret.iter().flatten().map(|a| val(a, budget)).sum::<usize>()
                    + self_.as_ref().map_or(0, |s| val(s, budget))
                    + 160
            }
            EventKind::Index { target, value, .. } | EventKind::NewIndex { target, value, .. } => val(target, budget) + val(value, budget) + 64,
            EventKind::Repeat { of, first, .. } => 200 + kind(of, budget) + first.as_ref().map_or(0, |f| kind(f, budget)),
            _ => 128,
        }
    }
    let mut budget = 2000;
    let kind = kind(&e.kind, &mut budget);
    240 + kind + e.note.as_ref().map_or(0, String::len) + e.errored.as_ref().map_or(0, String::len)
}

/// A window's log: the run's facts as they are now, with only the window's events.
pub fn window_log(snapshot: &EnvLog, events: Vec<Event>) -> EnvLog {
    EnvLog {
        schema: snapshot.schema,
        run: snapshot.run.clone(),
        script: snapshot.script.clone(),
        mode: snapshot.mode.clone(),
        started_unix_ms: snapshot.started_unix_ms,
        duration_us: snapshot.duration_us,
        threads: snapshot.threads.clone(),
        chunks: snapshot.chunks.clone(),
        events,
        tail: Vec::new(),
        flagged_after_cut: Vec::new(),
        cut: None,
        counters: Counters::default(),
        flags: Vec::new(),
        state: snapshot.state.clone(),
        // The data trace goes once, in the foot (spill_foot), not in every window.
        crypto: None,
        insights: None,
    }
}

/// `100000` -> `100,000`.
pub fn thousands(n: u64) -> String {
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

/// `1.0 GB`-style size.
pub fn size_text(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GB", n as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.0} MB", n as f64 / (1u64 << 20) as f64)
    }
}
