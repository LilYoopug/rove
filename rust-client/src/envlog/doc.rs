//! A big env-log output read in pages (envbig, 31 Dec): the .lua, the plain text and the JSON
//! export of a run past its first window live on disk as zstd frames (`<kind>.z`, each frame at
//! most 1 MiB raw and ending on a line), an index of those frames (`<kind>.ix`, one JSON line per
//! frame), and a head and a foot written when the run ends (`head.<kind>`, `foot.<kind>`). A
//! `Doc` is that file seen as one: head + frames (+ a part still in memory while the run goes) +
//! foot, read a page (about 4 MiB) at a time, searched, or streamed whole.
//!
//! The same file is in the worker (rust-client/src/envlog/doc.rs) and in rove-web
//! (desktop/src-tauri/src/envlog_doc.rs): the worker writes the directory, rove-web reads it once
//! the run ended. Keep the two copies the same.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Raw bytes per zstd frame on disk (a frame ends on a line, so it can be a little more).
pub const FRAME: usize = 1 << 20;
/// Raw bytes per page the viewer loads at once.
pub const PAGE: u64 = 4 << 20;
/// Most a single decompressed frame may be (guards a broken file).
const FRAME_CAP: usize = 64 << 20;

/// One frame of a stream on disk (one line of `<kind>.ix`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameIx {
    /// Raw offset in the body (head not counted) and raw length.
    pub r: u64,
    pub n: u64,
    /// Compressed offset and length in `<kind>.z`.
    pub z: u64,
    pub zn: u64,
    /// First line of the frame in the body (0-based) and its line count.
    pub l: u64,
    pub ln: u64,
    /// First and last event seq in the frame (0: none).
    #[serde(default)]
    pub s0: u64,
    #[serde(default)]
    pub s1: u64,
    /// The frame's line map (`[[line in frame (1-based), seq], ...]`, zstd JSON) in `<kind>.map`.
    #[serde(default)]
    pub mz: u64,
    #[serde(default)]
    pub mn: u64,
    /// Events in the frame (the export) and how many of them carry a flag.
    #[serde(default)]
    pub ev: u64,
    #[serde(default)]
    pub fl: u64,
}

#[derive(Clone)]
pub enum Src {
    Disk { z: Arc<PathBuf>, map: Option<Arc<PathBuf>>, ix: FrameIx },
    Mem { text: Arc<String>, map: Arc<Vec<(u32, u64)>> },
}

/// A piece of the body: a frame on disk, or text still in memory.
#[derive(Clone)]
pub struct Part {
    pub bytes: u64,
    pub lines: u64,
    pub src: Src,
}

impl Part {
    pub fn text(&self) -> Result<String, String> {
        match &self.src {
            Src::Mem { text, .. } => Ok(text.as_str().to_owned()),
            Src::Disk { z, ix, .. } => {
                let raw = read_frame(z, ix.z, ix.zn, ix.n as usize)?;
                String::from_utf8(raw).map_err(|_| "The log isn't text".to_owned())
            }
        }
    }

    pub fn raw(&self) -> Result<Vec<u8>, String> {
        match &self.src {
            Src::Mem { text, .. } => Ok(text.as_bytes().to_vec()),
            Src::Disk { z, ix, .. } => read_frame(z, ix.z, ix.zn, ix.n as usize),
        }
    }

    /// The part's line map, lines 1-based inside the part.
    pub fn map(&self) -> Vec<(u32, u64)> {
        match &self.src {
            Src::Mem { map, .. } => map.as_ref().clone(),
            Src::Disk { map: Some(m), ix, .. } if ix.mn > 0 => read_frame(m, ix.mz, ix.mn, FRAME_CAP)
                .ok()
                .and_then(|raw| serde_json::from_slice(&raw).ok())
                .unwrap_or_default(),
            Src::Disk { .. } => Vec::new(),
        }
    }
}

/// Reads one zstd frame (`len` raw bytes at most).
pub fn read_frame(path: &Path, off: u64, zlen: u64, cap: usize) -> Result<Vec<u8>, String> {
    let mut f = File::open(path).map_err(|e| format!("Couldn't read the log: {e}"))?;
    f.seek(SeekFrom::Start(off)).map_err(|e| format!("Couldn't read the log: {e}"))?;
    let mut z = vec![0u8; zlen as usize];
    f.read_exact(&mut z).map_err(|e| format!("Couldn't read the log: {e}"))?;
    let mut out = Vec::new();
    zstd::stream::read::Decoder::new(&z[..])
        .map_err(|e| format!("Couldn't read the log: {e}"))?
        .take(cap as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("Couldn't read the log: {e}"))?;
    if out.len() > cap {
        return Err("A piece of the log is bigger than it should be".into());
    }
    Ok(out)
}

/// The index of a stream on disk.
pub fn read_index(dir: &Path, kind: &str) -> Vec<FrameIx> {
    let Ok(text) = std::fs::read_to_string(dir.join(format!("{kind}.ix"))) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// The frames of a stream on disk as parts.
pub fn disk_parts(dir: &Path, kind: &str, frames: &[FrameIx]) -> Vec<Part> {
    let z = Arc::new(dir.join(format!("{kind}.z")));
    let map_path = dir.join(format!("{kind}.map"));
    let map = map_path.exists().then(|| Arc::new(map_path));
    frames.iter().map(|ix| Part { bytes: ix.n, lines: ix.ln, src: Src::Disk { z: z.clone(), map: map.clone(), ix: ix.clone() } }).collect()
}

/// Splits text into parts of about `FRAME` bytes on line ends, with its line map (lines 1-based in `text`).
pub fn mem_parts(text: &str, map: &[(u32, u64)]) -> Vec<Part> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let (mut start, mut line0) = (0usize, 0u64);
    let mut mi = 0usize;
    while start < bytes.len() {
        let mut end = (start + FRAME).min(bytes.len());
        if end < bytes.len() {
            end = match bytes[end..].iter().position(|&b| b == b'\n') {
                Some(p) => end + p + 1,
                None => bytes.len(),
            };
        }
        let piece = &text[start..end];
        let lines = piece.bytes().filter(|&b| b == b'\n').count() as u64 + u64::from(!piece.ends_with('\n'));
        let mut m = Vec::new();
        while mi < map.len() && (map[mi].0 as u64) <= line0 + lines {
            if map[mi].0 as u64 > line0 {
                m.push(((map[mi].0 as u64 - line0) as u32, map[mi].1));
            }
            mi += 1;
        }
        out.push(Part { bytes: piece.len() as u64, lines, src: Src::Mem { text: Arc::new(piece.to_owned()), map: Arc::new(m) } });
        line0 += lines;
        start = end;
    }
    out
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct PageIx {
    /// First line (1-based), lines, raw offset, bytes.
    pub line: u64,
    pub lines: u64,
    pub offset: u64,
    pub bytes: u64,
    #[serde(skip)]
    pub parts: (usize, usize),
}

/// One output seen as one file.
#[derive(Clone, Default)]
pub struct Doc {
    pub head: String,
    pub parts: Vec<Part>,
    pub foot: String,
    /// Whether the file is final (the run ended and nothing was cut).
    pub complete: bool,
    pub live: bool,
    /// The log was stopped at its size ceiling (said in its foot).
    pub truncated: bool,
}

fn line_count(s: &str) -> u64 {
    s.bytes().filter(|&b| b == b'\n').count() as u64 + u64::from(!s.is_empty() && !s.ends_with('\n'))
}

pub struct PageOut {
    pub ix: PageIx,
    pub text: String,
    /// `[absolute line (1-based), seq]`
    pub map: Vec<(u64, u64)>,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct SearchOut {
    /// `[line, excerpt]`
    pub hits: Vec<(u64, String)>,
    /// The line to go on from (None: the end was reached).
    pub next: Option<u64>,
    pub scanned_bytes: u64,
}

impl Doc {
    pub fn total_bytes(&self) -> u64 {
        self.head.len() as u64 + self.parts.iter().map(|p| p.bytes).sum::<u64>() + self.foot.len() as u64
    }

    pub fn total_lines(&self) -> u64 {
        line_count(&self.head) + self.parts.iter().map(|p| p.lines).sum::<u64>() + line_count(&self.foot)
    }

    /// The pages: parts grouped greedily up to `PAGE` bytes (head on the first page, foot on the
    /// last). Grouping looks at the body only, so the pages before the last stay put while a run
    /// goes on and its head changes.
    pub fn pages(&self) -> Vec<PageIx> {
        let head_lines = line_count(&self.head);
        let mut out: Vec<PageIx> = Vec::new();
        let (mut i, mut line, mut off) = (0usize, 1u64, 0u64);
        loop {
            let start = i;
            let mut bytes = 0u64;
            let mut lines = 0u64;
            while i < self.parts.len() && (i == start || bytes + self.parts[i].bytes <= PAGE) {
                bytes += self.parts[i].bytes;
                lines += self.parts[i].lines;
                i += 1;
            }
            if out.is_empty() {
                bytes += self.head.len() as u64;
                lines += head_lines;
            }
            let last = i >= self.parts.len();
            if last {
                bytes += self.foot.len() as u64;
                lines += line_count(&self.foot);
            }
            out.push(PageIx { line, lines, offset: off, bytes, parts: (start, i) });
            line += lines;
            off += bytes;
            if last {
                break;
            }
        }
        out
    }

    /// The page holding `line` (1-based).
    pub fn page_of_line(&self, line: u64) -> usize {
        let pages = self.pages();
        pages.iter().position(|p| line < p.line + p.lines).unwrap_or(pages.len().saturating_sub(1))
    }

    pub fn page(&self, n: usize) -> Result<PageOut, String> {
        let pages = self.pages();
        let ix = pages.get(n).cloned().ok_or("No such page")?;
        let mut text = String::with_capacity(ix.bytes as usize);
        let mut map = Vec::new();
        let mut line = ix.line;
        if n == 0 {
            text.push_str(&self.head);
            line += line_count(&self.head);
        }
        for p in &self.parts[ix.parts.0..ix.parts.1] {
            let t = p.text()?;
            for (l, s) in p.map() {
                map.push((line + l as u64 - 1, s));
            }
            text.push_str(&t);
            line += p.lines;
        }
        if n + 1 == pages.len() {
            text.push_str(&self.foot);
        }
        Ok(PageOut { ix, text, map })
    }

    /// Raw bytes from `offset`, at most `max` (the old chunked reads).
    pub fn read_range(&self, offset: u64, max: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut at = 0u64;
        let want_end = offset + max as u64;
        let push = |piece: &[u8], at: u64, out: &mut Vec<u8>| {
            let len = piece.len() as u64;
            if at + len <= offset || at >= want_end {
                return;
            }
            let a = offset.saturating_sub(at) as usize;
            let b = ((want_end - at).min(len)) as usize;
            out.extend_from_slice(&piece[a..b]);
        };
        push(self.head.as_bytes(), at, &mut out);
        at += self.head.len() as u64;
        for p in &self.parts {
            if at >= want_end {
                break;
            }
            if at + p.bytes > offset {
                push(&p.raw()?, at, &mut out);
            }
            at += p.bytes;
        }
        push(self.foot.as_bytes(), at, &mut out);
        Ok(out)
    }

    /// Every byte, in order, a piece at a time (a download).
    pub fn stream(&self, mut each: impl FnMut(Vec<u8>) -> Result<(), String>) -> Result<(), String> {
        each(self.head.as_bytes().to_vec())?;
        for p in &self.parts {
            each(p.raw()?)?;
        }
        each(self.foot.as_bytes().to_vec())
    }

    /// Lines holding `q` (case-insensitive), from line `from` on: at most `limit` hits and about
    /// `budget` bytes looked at per call (`next` says where to go on).
    pub fn search(&self, q: &str, from: u64, limit: usize, budget: u64) -> Result<SearchOut, String> {
        let needle = q.to_lowercase();
        let mut out = SearchOut::default();
        if needle.is_empty() {
            return Ok(out);
        }
        let mut look = |text: &str, first: u64, out: &mut SearchOut| -> bool {
            let n = text.split('\n').count();
            for (i, l) in text.split('\n').enumerate() {
                let line = first + i as u64;
                if line < from || (i + 1 == n && l.is_empty()) {
                    continue;
                }
                if l.len() >= needle.len() && l.to_lowercase().contains(&needle) {
                    let ex: String = l.trim_start().chars().take(160).collect();
                    out.hits.push((line, ex));
                    if out.hits.len() >= limit {
                        out.next = Some(line + 1);
                        return true;
                    }
                }
            }
            false
        };
        let mut line = 1u64;
        let head_lines = line_count(&self.head);
        if from < line + head_lines && look(&self.head, line, &mut out) {
            return Ok(out);
        }
        line += head_lines;
        for p in &self.parts {
            if line + p.lines <= from {
                line += p.lines;
                continue;
            }
            if out.scanned_bytes >= budget {
                out.next = Some(line.max(from));
                return Ok(out);
            }
            let t = p.text()?;
            out.scanned_bytes += p.bytes;
            if look(&t, line, &mut out) {
                return Ok(out);
            }
            line += p.lines;
        }
        look(&self.foot, line, &mut out);
        Ok(out)
    }
}

/// The JSON export's events of the frames on disk whose seqs reach past `after`, frame by frame
/// (each frame is `,{event},{event}...`; the very first has no leading comma). `each` returns
/// false to stop.
pub fn export_events(z: &Path, frames: &[FrameIx], after: u64, mut each: impl FnMut(&serde_json::value::RawValue) -> bool) -> Result<(), String> {
    let from = frames.partition_point(|f| f.s1 <= after);
    for ix in &frames[from..] {
        let raw = read_frame(z, ix.z, ix.zn, ix.n as usize)?;
        let body = raw.strip_prefix(b",").unwrap_or(&raw);
        let mut wrapped = Vec::with_capacity(body.len() + 2);
        wrapped.push(b'[');
        wrapped.extend_from_slice(body);
        wrapped.push(b']');
        let list: Vec<&serde_json::value::RawValue> = serde_json::from_slice(&wrapped).map_err(|e| format!("The log didn't parse: {e}"))?;
        for ev in list {
            if !each(ev) {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_of(head: &str, body: &str, foot: &str) -> Doc {
        Doc { head: head.into(), parts: mem_parts(body, &[(1, 7), (3, 9)]), foot: foot.into(), complete: true, live: false, truncated: false }
    }

    #[test]
    fn pages_cover_the_file_once() {
        let body: String = (0..400_000).map(|i| format!("print({i}) -- some padding to make lines longer\n")).collect();
        let d = doc_of("-- head\n\n", &body, "\n-- foot\n");
        let pages = d.pages();
        assert!(pages.len() >= 4, "{}", pages.len());
        let mut all = String::new();
        for i in 0..pages.len() {
            let p = d.page(i).unwrap();
            assert!(p.text.len() as u64 <= PAGE + FRAME as u64 + 100);
            assert_eq!(p.ix.line, 1 + all.matches('\n').count() as u64);
            all.push_str(&p.text);
        }
        assert_eq!(all.len() as u64, d.total_bytes());
        assert_eq!(all, format!("-- head\n\n{body}\n-- foot\n"));
        assert_eq!(d.total_lines(), all.matches('\n').count() as u64);
        let p0 = d.page(0).unwrap();
        assert_eq!(p0.map[0], (3, 7));
        assert_eq!(d.read_range(5, 10).unwrap(), all.as_bytes()[5..15].to_vec());
        let r = d.search("PRINT(399999)", 1, 10, u64::MAX).unwrap();
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].0, 3 + 399_999);
        assert_eq!(d.page_of_line(r.hits[0].0), pages.len() - 1);
        let r = d.search("print(1", 1, 5, u64::MAX).unwrap();
        assert_eq!(r.hits.len(), 5);
        assert!(r.next.is_some());
        let r = d.search("foot", 1, 5, 1).unwrap();
        assert!(r.hits.is_empty() && r.next.is_some());
    }
}
