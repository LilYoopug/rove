//! Strings it revealed (envmore): strings the script handed to Roblox or executor APIs, used
//! as keys and member names, remote names and URLs, that are not text in its source (neither
//! as written nor as a string literal after its escapes are read the way Luau reads them).
//! What an obfuscator decoded at run time shows up here. Strings that came from a reply body
//! or from code (taint) stay out; long ones are a prefix with their size and sha256.
use super::Revealed;
use crate::envlog::model::*;
use std::collections::{HashMap, HashSet};

const ENTRY_MAX: usize = 1024;
/// Bytes of source looked through, in all, to place new strings (then new strings are counted).
const SCAN_BUDGET: u64 = 2 << 30;

#[derive(Default)]
pub struct Strings {
    /// The source and its unescaped string literals, `\0`-separated.
    hay: String,
    literals: HashSet<String>,
    has_source: bool,
    seen: HashMap<String, Option<usize>>,
    /// Strings the game or the executor handed it (a player's name, a property): its data,
    /// not something it hid.
    given: HashSet<String>,
    found: Vec<Revealed>,
    bytes: usize,
    more: u64,
    scanned: u64,
}

/// The string literals of Luau source, with their escapes read as Luau reads them (`\n`, `\ddd`,
/// `\xHH`, `\u{...}`, `\z`, a backslash-newline), long brackets as they are, and the text parts
/// of backtick strings. Comments are skipped.
pub fn source_literals(src: &str) -> Vec<String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let long_open = |at: usize| -> Option<usize> {
        // `[` `=`* `[`: the level.
        if b.get(at) != Some(&b'[') {
            return None;
        }
        let mut j = at + 1;
        while b.get(j) == Some(&b'=') {
            j += 1;
        }
        (b.get(j) == Some(&b'[')).then_some(j - at - 1)
    };
    let long_close = |from: usize, level: usize| -> (usize, usize) {
        // (end of content, index after the close)
        let mut j = from;
        while j < b.len() {
            if b[j] == b']' {
                let mut k = j + 1;
                let mut n = 0;
                while b.get(k) == Some(&b'=') {
                    k += 1;
                    n += 1;
                }
                if n == level && b.get(k) == Some(&b']') {
                    return (j, k + 1);
                }
            }
            j += 1;
        }
        (b.len(), b.len())
    };
    while i < b.len() {
        let c = b[i];
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            if let Some(level) = long_open(i + 2) {
                let (_, after) = long_close(i + 2 + level + 2, level);
                i = after;
            } else {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            continue;
        }
        if c == b'[' {
            if let Some(level) = long_open(i) {
                let mut start = i + level + 2;
                // A newline right after the opening is not part of the string.
                if b.get(start) == Some(&b'\r') {
                    start += 1;
                }
                if b.get(start) == Some(&b'\n') {
                    start += 1;
                }
                let (end, after) = long_close(start, level);
                out.push(String::from_utf8_lossy(&b[start..end.max(start)]).into_owned());
                i = after;
                continue;
            }
        }
        if c == b'"' || c == b'\'' || c == b'`' {
            let q = c;
            let mut s: Vec<u8> = Vec::new();
            let mut j = i + 1;
            while j < b.len() && b[j] != q {
                if q == b'`' && b[j] == b'{' {
                    // An interpolation: the text so far is one piece; skip to the matching brace.
                    out.push(String::from_utf8_lossy(&s).into_owned());
                    s.clear();
                    let mut depth = 1;
                    j += 1;
                    while j < b.len() && depth > 0 {
                        match b[j] {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    continue;
                }
                if b[j] == b'\n' && q != b'`' {
                    break;
                }
                if b[j] == b'\\' && j + 1 < b.len() {
                    j += 1;
                    match b[j] {
                        b'n' => s.push(b'\n'),
                        b't' => s.push(b'\t'),
                        b'r' => s.push(b'\r'),
                        b'a' => s.push(7),
                        b'b' => s.push(8),
                        b'f' => s.push(12),
                        b'v' => s.push(11),
                        b'\n' => s.push(b'\n'),
                        b'\r' => {
                            s.push(b'\n');
                            if b.get(j + 1) == Some(&b'\n') {
                                j += 1;
                            }
                        }
                        b'z' => {
                            while j + 1 < b.len() && b[j + 1].is_ascii_whitespace() {
                                j += 1;
                            }
                        }
                        b'x' => {
                            let h = std::str::from_utf8(&b[(j + 1).min(b.len())..(j + 3).min(b.len())]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                            if let Some(v) = h {
                                s.push(v);
                                j += 2;
                            }
                        }
                        b'u' if b.get(j + 1) == Some(&b'{') => {
                            let close = b[j..].iter().position(|x| *x == b'}').map(|p| j + p);
                            if let Some(cl) = close {
                                if let Some(ch) = std::str::from_utf8(&b[j + 2..cl]).ok().and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
                                    let mut buf = [0u8; 4];
                                    s.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                }
                                j = cl;
                            }
                        }
                        d if d.is_ascii_digit() => {
                            let mut v: u32 = 0;
                            let mut k = 0;
                            while k < 3 && j < b.len() && b[j].is_ascii_digit() {
                                v = v * 10 + (b[j] - b'0') as u32;
                                j += 1;
                                k += 1;
                            }
                            j -= 1;
                            s.push((v & 0xff) as u8);
                        }
                        other => s.push(other),
                    }
                    j += 1;
                    continue;
                }
                s.push(b[j]);
                j += 1;
            }
            out.push(String::from_utf8_lossy(&s).into_owned());
            i = j + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// `s` without a leading `chunk:line: ` (an error message's position).
fn strip_position(s: &str) -> &str {
    let Some(colon) = s.find(": ") else { return s };
    let head = &s[..colon];
    match head.rsplit_once(':') {
        Some((chunk, line)) if !chunk.is_empty() && !chunk.contains(' ') && !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => &s[colon + 2..],
        _ => s,
    }
}

fn ty_of(s: &str, hint: &'static str) -> &'static str {
    let l = s.to_ascii_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("ws://") || l.starts_with("wss://") {
        return "url";
    }
    if hint == "remote" || hint == "api" {
        return hint;
    }
    let alnum = s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_+/=".contains(&b));
    let (up, low, dig) = (s.bytes().any(|b| b.is_ascii_uppercase()), s.bytes().any(|b| b.is_ascii_lowercase()), s.bytes().any(|b| b.is_ascii_digit()));
    if s.len() >= 16 && alnum && (up as u8 + low as u8 + dig as u8) >= 2 && dig {
        return "key_like";
    }
    "other"
}

fn data_fn(name: &str) -> bool {
    ["string.", "table.", "math.", "bit32.", "utf8.", "buffer.", "crypt.", "debug."].iter().any(|p| name.starts_with(p))
        || matches!(name, "tostring" | "tonumber" | "type" | "typeof" | "select" | "unpack" | "rawget" | "rawset" | "rawequal" | "rawlen" | "next" | "pairs" | "ipairs" | "loadstring" | "load" | "setclipboard" | "writefile" | "appendfile" | "base64_encode" | "base64_decode" | "lz4compress" | "lz4decompress")
}

impl Strings {
    pub fn set_source(&mut self, src: &str) {
        let lits = source_literals(src);
        let mut hay = String::with_capacity(src.len() + lits.iter().map(|l| l.len() + 1).sum::<usize>() + 1);
        hay.push_str(src);
        for l in &lits {
            hay.push('\0');
            hay.push_str(l);
        }
        self.literals = lits.into_iter().filter(|l| l.len() <= 4096).collect();
        self.hay = hay.to_lowercase();
        self.has_source = true;
    }

    /// Whether `s` is text of the source: as written, as a literal after its escapes, in
    /// another letter case (`("x"):upper()`), or an error message whose text after the
    /// `chunk:line:` prefix is.
    fn in_source(&mut self, s: &str) -> bool {
        let s = strip_position(s);
        if self.literals.contains(s) {
            return true;
        }
        self.scanned += self.hay.len() as u64;
        let low = s.to_lowercase();
        if self.hay.contains(&low) {
            return true;
        }
        // Made from the source's own pieces ("k" .. i, "PROBE|" .. name .. "=" .. v, an enum's
        // name): every word in it (digits aside, 3 letters or more) is text of the source.
        let words: Vec<String> = low
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map(|w| w.chars().filter(|c| !c.is_ascii_digit()).collect::<String>())
            .filter(|w| w.chars().count() >= 3 && !matches!(w.as_str(), "true" | "false" | "nil" | "nan" | "inf"))
            .collect();
        self.scanned += self.hay.len() as u64 * words.len().min(16) as u64;
        words.iter().take(16).all(|w| self.hay.contains(w.as_str()))
    }

    fn note(&mut self, ev: &Event, s: &str, hint: &'static str) {
        // Numbers, and hex digests (data it computed, not a name it hid), are no revealed strings.
        if !self.has_source
            || s.len() < 3
            || s.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
            || (s.len() >= 4 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b.is_ascii_digit()))
            || s.contains('\0')
            || s.contains("_|WARNING") || s.contains("ROBLOSECURITY")
            || s.starts_with("Enum.")
        {
            return;
        }
        let short_key: Option<String> = (s.len() > ENTRY_MAX).then(|| s.chars().take(256).collect());
        if let Some(ix) = self.seen.get(short_key.as_deref().unwrap_or(s)) {
            if let Some(i) = ix {
                self.found[*i].uses += 1;
            }
            return;
        }
        let key = short_key.unwrap_or_else(|| s.to_owned());
        if self.seen.len() >= 4 * super::REVEALED_MAX || self.scanned >= SCAN_BUDGET {
            self.more += 1;
            return;
        }
        if self.given.contains(s) || self.in_source(s) {
            self.seen.insert(key, None);
            return;
        }
        if self.found.len() >= super::REVEALED_MAX || self.bytes + key.len() > super::REVEALED_BYTES {
            self.seen.insert(key, None);
            self.more += 1;
            return;
        }
        let long = s.len() > ENTRY_MAX;
        let (len, sha256) = if long {
            use sha2::Digest as _;
            (Some(s.len() as u64), Some(crate::envlog::crypto::hex(&sha2::Sha256::digest(s.as_bytes()))))
        } else {
            (None, None)
        };
        self.bytes += key.len();
        self.found.push(Revealed {
            s: key.clone(),
            len,
            sha256,
            ty: ty_of(s, hint).to_owned(),
            first_seq: ev.seq,
            line: ev.caller.line,
            uses: 1,
            func: ev.caller.func.clone().filter(|f| !f.is_empty()),
            how: None,
        });
        self.seen.insert(key, Some(self.found.len() - 1));
    }

    fn value(&mut self, ev: &Event, v: &Value, hint: &'static str) {
        let mut vals = Vec::new();
        let mut budget = 200;
        super::strings_in(v, &mut vals, &mut budget);
        for x in vals {
            if let Value::Str { s, taint, redacted, bin, .. } = x {
                if taint.is_none() && redacted.is_none() && !bin {
                    let s = s.clone();
                    self.note(ev, &s, hint);
                }
            }
        }
    }

    fn given_value(&mut self, v: &Value) {
        let mut vals = Vec::new();
        let mut budget = 64;
        super::strings_in(v, &mut vals, &mut budget);
        for x in vals {
            if let Value::Str { s, .. } = x {
                if s.len() >= 3 && s.len() <= 256 && self.given.len() < 20_000 && !self.given.contains(s.as_str()) {
                    self.given.insert(s.clone());
                }
            }
        }
    }

    pub fn add(&mut self, ev: &Event) {
        if !self.has_source {
            return;
        }
        let kind = match &ev.kind {
            EventKind::Repeat { of, .. } => of.as_ref(),
            k => k,
        };
        // What the game and the executor gave it.
        match kind {
            EventKind::Index { target: Value::Instance { .. }, value, .. } | EventKind::GlobalRead { value, .. } | EventKind::ImportRead { value, .. } => self.given_value(value),
            EventKind::EnvRead { value, .. } => self.given_value(value),
            EventKind::Call { callee: Callee::Method { .. } | Callee::GameFunc { .. }, ret: Some(r), .. } => {
                for v in r.iter().take(4) {
                    self.given_value(v);
                }
            }
            EventKind::Call { callee: Callee::Executor { name, .. }, ret: Some(r), .. } if !data_fn(name) => {
                for v in r.iter().take(4) {
                    self.given_value(v);
                }
            }
            _ => {}
        }
        match kind {
            EventKind::GlobalRead { name, .. } | EventKind::GlobalWrite { name, .. } => self.note(ev, name, "api"),
            EventKind::ImportRead { path, .. } => {
                for p in path.clone() {
                    self.note(ev, &p, "api");
                }
            }
            EventKind::EnvRead { key, .. } | EventKind::EnvWrite { key, .. } => self.value(ev, key, "api"),
            EventKind::Index { key, .. } | EventKind::NewIndex { key, .. } => {
                let k = key.clone();
                self.note(ev, &k, "api");
            }
            EventKind::Call { callee, args, api, .. } => {
                match callee {
                    Callee::Method { method, .. } => {
                        let m = method.clone();
                        self.note(ev, &m, "api");
                    }
                    Callee::Executor { name, .. } | Callee::Builtin { name } if data_fn(name) => return,
                    _ => {}
                }
                match api {
                    Some(ApiDetail::Http { url, .. }) => {
                        let u = url.clone();
                        self.note(ev, &u, "url");
                        return;
                    }
                    Some(ApiDetail::Remote { path, .. }) => {
                        let name = path.rsplit('.').next().unwrap_or(path).to_owned();
                        self.note(ev, &name, "remote");
                    }
                    Some(ApiDetail::File { .. } | ApiDetail::Clipboard { .. }) => return,
                    _ => {}
                }
                for a in args {
                    self.value(ev, a, "other");
                }
            }
            _ => {}
        }
    }

    pub fn report(&self, log: &EnvLog, max: usize) -> (Vec<Revealed>, u64) {
        let mut out: Vec<Revealed> = self.found.iter().take(max).cloned().collect();
        // With the data trace: the lineage line that made it (read only).
        if let Some(c) = log.crypto.as_deref() {
            for r in out.iter_mut().take(500) {
                if r.s.len() >= 6 {
                    if let Some(l) = c.lineage.iter().take(2000).find(|l| l.contains(r.s.as_str())) {
                        r.how = Some(l.chars().take(300).collect());
                    }
                }
            }
        }
        (out, self.more + self.found.len().saturating_sub(max) as u64)
    }
}
