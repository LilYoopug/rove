//! The data trace and the crypto report (envcrypto, 30 Dec): what a script
//! did with data, so a reader can see how it was transformed. Pure: the
//! engine side (`rust_host::envlog::crypto`) fills [`CryptoLog`] from the VM's
//! tap (`vm_envlog_tap.h`) and calls [`analyze`]; the renderers print it
//! (`lua_out::trace`).
//!
//! - `calls`: light calls (bit32.*, string.*, buffer.*, math.*, table.concat,
//!   ...), calls of the script's own functions and writes into its tables,
//!   with their values, in call order, each inside the script call it ran in
//!   (`parent`), up to a per-line budget;
//! - `sites`: every line's totals past the budget, with the last calls and
//!   operand stats (shift amounts, the 32-bit constants it used);
//! - `buffers`: buffer bytes where the writing stage changed;
//! - `findings`: algorithms, named by the constants and structure seen, and
//!   verified where the recorded inputs reproduce the recorded outputs.
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::collections::{HashMap, HashSet};

use super::model::num;

/// A value of the data trace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum TVal {
    Nil,
    Bool { v: bool },
    Num { #[serde(with = "num")] v: f64 },
    /// `hex`: the first bytes (up to 256); `full` (not serialized) up to 4 KB
    /// for the analysis.
    Str {
        hex: String,
        len: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        id: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        redacted: bool,
        #[serde(skip)]
        full: Vec<u8>,
    },
    Buf { hex: String, len: u64, id: u64 },
    /// The array part when it was passed (index 0 first when `zero`).
    /// `fields`: up to 8 string-keyed fields holding plain values.
    Table {
        id: u64,
        arr: Vec<TVal>,
        zero: bool,
        asize: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<(String, TVal)>,
    },
    Func { name: Option<String>, line: i32 },
    Other { ty: String },
    /// Hidden: derived from a secret (a cookie's bytes).
    Hidden,
}

impl TVal {
    pub fn num(v: f64) -> Self {
        TVal::Num { v }
    }
    pub fn str_bytes(b: &[u8], id: u64) -> Self {
        let head = &b[..b.len().min(256)];
        TVal::Str {
            hex: hex(head),
            len: b.len() as u64,
            sha256: (b.len() > 256).then(|| sha256_hex(b)),
            id,
            redacted: false,
            full: b[..b.len().min(4096)].to_vec(),
        }
    }
    /// The bytes it stands for, when all of them are known: a string, a
    /// buffer's head when that is all of it, a table of bytes.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        match self {
            TVal::Str { full, len, hex: h, redacted: false, .. } => {
                if full.len() as u64 == *len {
                    Some(full.clone())
                } else {
                    let b = unhex(h);
                    (b.len() as u64 == *len).then_some(b)
                }
            }
            TVal::Buf { hex: h, len, .. } => {
                let b = unhex(h);
                (b.len() as u64 == *len).then_some(b)
            }
            TVal::Table { arr, asize, zero, .. } if !arr.is_empty() && (arr.len() as u32 >= *asize || *zero) => {
                let mut out = Vec::with_capacity(arr.len());
                for v in arr {
                    match v {
                        TVal::Num { v } if *v >= 0.0 && *v <= 255.0 && v.fract() == 0.0 => out.push(*v as u8),
                        _ => return None,
                    }
                }
                Some(out)
            }
            _ => None,
        }
    }
    /// The numbers of a table (all of them numbers).
    pub fn numbers(&self) -> Option<Vec<f64>> {
        match self {
            TVal::Table { arr, .. } if !arr.is_empty() => arr.iter().map(|v| if let TVal::Num { v } = v { Some(*v) } else { None }).collect(),
            _ => None,
        }
    }
    pub fn id(&self) -> u64 {
        match self {
            TVal::Str { id, .. } | TVal::Buf { id, .. } | TVal::Table { id, .. } => *id,
            _ => 0,
        }
    }
    pub fn as_num(&self) -> Option<f64> {
        if let TVal::Num { v } = self { Some(*v) } else { None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    Light,
    Script,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    Open,
    Ok,
    Errored,
    Lost,
    Dropped,
    Never,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceCall {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub kind: TraceKind,
    pub site: u32,
    /// The site's call number.
    pub n: u64,
    pub tid: u32,
    pub t_us: u64,
    pub depth: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sample: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    pub args: Vec<TVal>,
    pub ret: Option<Vec<TVal>>,
    pub status: CallStatus,
    /// A script call's arguments that it changed in place (index, value after the call).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<(u32, TVal)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RingRow {
    pub n: u64,
    pub args: Vec<TVal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ret: Option<TVal>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceSite {
    pub id: u32,
    pub kind: TraceKind,
    /// `bit32.bxor`, `string.sub` (a method when `namecall`), the script
    /// function's name, or `""` for a write.
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub namecall: bool,
    pub chunk: u32,
    pub line: i32,
    /// The function the line is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub func: Option<String>,
    pub func_line: i32,
    /// A script callee's linedefined.
    pub callee_line: i32,
    pub n: u64,
    pub full: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<(f64, f64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shifts: Vec<u8>,
    /// 32-bit operands it used most (value, weight).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consts: Vec<(u32, u32)>,
    /// Writes: how many wrote t[k] = k.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub eq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ring: Vec<RingRow>,
    #[serde(skip)]
    pub proto: usize,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BufSnap {
    /// Buffer number in this log (1, 2, ...).
    pub buf: u32,
    pub len: u64,
    pub hex: String,
    pub why: String,
    pub writes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<u32>,
    pub t_us: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub algorithm: String,
    /// high / medium / low
    pub confidence: String,
    /// The recorded inputs reproduce the recorded outputs.
    pub verified: bool,
    pub evidence: Vec<String>,
    /// Keys, IVs, nonces, alphabets: `what: value`.
    pub material: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Intermediate states (first block / call).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    /// Calls (trace ids) it is about.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<u32>,
}

const JSON_CALLS: usize = 500;
const JSON_SITES: usize = 200;

fn first_calls<S: serde::Serializer>(v: &[TraceCall], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(v.iter().take(JSON_CALLS))
}

fn first_sites<S: serde::Serializer>(v: &[TraceSite], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(v.iter().take(JSON_SITES))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CryptoLog {
    /// "normal" or "deep".
    pub trace: String,
    /// The JSON export keeps the first `JSON_CALLS` calls and `JSON_SITES` lines
    /// (the .lua and .txt have them all): a busy run's trace is 10 MB+ in full.
    #[serde(serialize_with = "first_calls")]
    pub calls: Vec<TraceCall>,
    #[serde(serialize_with = "first_sites")]
    pub sites: Vec<TraceSite>,
    pub buffers: Vec<BufSnap>,
    pub findings: Vec<Finding>,
    /// Data lineage chains, one line each.
    pub lineage: Vec<String>,
    /// Script functions: one summary line each (calls, sample in -> out).
    pub functions: Vec<String>,
    /// What was seen when nothing was named (round counts, rotates, tables).
    pub structure: Vec<String>,
    /// Calls kept in full / counted in all.
    pub kept: u64,
    pub total: u64,
    /// Calls the tap could not place (site cap).
    pub dropped: u64,
    /// Fast calls of untraced builtins, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub counted: Vec<(String, u64)>,
    /// Algorithms rebuilt from the run's VM dataflow (envrecon), runnable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recon: Vec<ReconAlg>,
    /// What the reconstruction trace saw (ops, cut), when it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recon_note: Option<String>,
}

/// One reconstructed algorithm (envrecon): Lua that reproduces what a script
/// function computed, rebuilt from the values the VM recorded (not from the
/// source text), and how it was checked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReconAlg {
    /// The function's name (debug info) or what it is called by.
    pub name: String,
    /// "verified" (every recorded call reproduced, nothing unseen) or "partial".
    pub status: String,
    /// The header's detail: what reproduced what, or what differed.
    pub detail: String,
    /// Named structure and algorithm lines.
    pub structure: Vec<String>,
    /// Why it is partial, and other remarks.
    pub notes: Vec<String>,
    /// The reconstruction: a `do ... end` block, runnable on its own.
    pub code: Vec<String>,
    /// Recorded operations it was rebuilt from.
    pub ops: u64,
    pub calls: u32,
    pub matched: u32,
}

/// The constants of one proto (code-order numbers, long strings).
#[derive(Clone, Debug, Default)]
pub struct ProtoConsts {
    pub proto: usize,
    pub chunk: u32,
    pub line: i32,
    pub name: Option<String>,
    pub ints: Vec<i64>,
    pub strs: Vec<Vec<u8>>,
}

/// A string a logged event carried (setclipboard, request, print...), for
/// the lineage: (event label, seq, bytes or prefix, full length).
#[derive(Clone, Debug)]
pub struct EventString {
    pub label: String,
    pub seq: u64,
    pub bytes: Vec<u8>,
    pub len: u64,
}

/// A block cipher the engine side can run (AES, behind the rust-host
/// feature): (key, block) -> (encrypt, decrypt).
pub type BlockFn<'a> = &'a dyn Fn(&[u8], &[u8; 16]) -> Option<([u8; 16], [u8; 16])>;

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

pub fn unhex(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let v = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    };
    for p in b.chunks_exact(2) {
        out.push(v(p[0]) << 4 | v(p[1]));
    }
    out
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex(&sha2::Sha256::digest(b))
}

/// Bytes as a short Luau string literal (`"…"` past `max`).
pub fn bytes_lit(b: &[u8], max: usize) -> String {
    let mut out = String::from("\"");
    for &c in b.iter().take(max) {
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(c as char),
            _ => out.push_str(&format!("\\x{c:02X}")),
        }
    }
    if b.len() > max {
        out.push('…');
    }
    out.push('"');
    out
}

pub fn num_text(v: f64) -> String {
    if v.is_nan() {
        "0/0".into()
    } else if v.is_infinite() {
        if v > 0.0 { "math.huge".into() } else { "-math.huge".into() }
    } else if v.fract() == 0.0 && v.abs() < 9.007_199_254_740_992e15 {
        let i = v as i64;
        if (65536..=0xffff_ffff).contains(&i) {
            format!("0x{i:08X}")
        } else {
            format!("{i}")
        }
    } else {
        format!("{v:?}")
    }
}

/// A value for a trace line.
pub fn val_text(v: &TVal, max: usize) -> String {
    match v {
        TVal::Nil => "nil".into(),
        TVal::Bool { v } => v.to_string(),
        TVal::Num { v } => num_text(*v),
        TVal::Str { redacted: true, len, .. } => format!("\"<redacted>\" --[[{len} B]]"),
        TVal::Str { hex: h, len, sha256, .. } => {
            let b = unhex(h);
            let shown = b.len().min(max);
            let mut s = bytes_lit(&b[..shown], max);
            if (shown as u64) < *len {
                s.push_str(&format!(" --[[{len} B{}]]", sha256.as_deref().map(|x| format!(", sha256 {}", &x[..x.len().min(12)])).unwrap_or_default()));
            }
            s
        }
        TVal::Buf { hex: h, len, .. } => {
            let b = unhex(h);
            let shown = b.len().min(max / 2);
            format!("buffer[{len}]({}{})", hex(&b[..shown]), if (shown as u64) < *len { "…" } else { "" })
        }
        TVal::Table { arr, zero, asize, fields, .. } => {
            let mut parts: Vec<String> = Vec::new();
            let mut budget = max * 2;
            for (k, x) in fields {
                let t = format!("{k} = {}", val_text(x, 24));
                if budget < t.len() {
                    break;
                }
                budget -= t.len();
                parts.push(t);
            }
            for (i, x) in arr.iter().enumerate() {
                let t = val_text(x, 24);
                if budget < t.len() {
                    parts.push("…".into());
                    break;
                }
                budget -= t.len();
                parts.push(if i == 0 && *zero { format!("[0] = {t}") } else { t });
            }
            let more = (*asize as usize).saturating_sub(arr.len() - *zero as usize);
            if more > 0 && parts.last().is_none_or(|p| p != "…") {
                parts.push(format!("… {more} more"));
            }
            format!("{{{}}}", parts.join(", "))
        }
        TVal::Func { name, line } => match name {
            Some(n) => format!("function {n} (line {line})"),
            None => format!("function (line {line})"),
        },
        TVal::Other { ty } => format!("<{ty}>"),
        TVal::Hidden => "<secret-derived>".into(),
    }
}

// ---------------------------------------------------------------------------
// Transforms the analysis can check.

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    if key.is_empty() {
        return Vec::new();
    }
    let mut s: Vec<u8> = (0..=255u8).collect();
    let mut j: u8 = 0;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|b| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[i as usize]);
            s.swap(i as usize, j as usize);
            b ^ s[s[i as usize].wrapping_add(s[j as usize]) as usize]
        })
        .collect()
}

fn chacha_block(key: &[u8], counter: u32, nonce: &[u8]) -> [u8; 64] {
    let le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let mut st = [0u32; 16];
    st[0] = 0x6170_7865;
    st[1] = 0x3320_646e;
    st[2] = 0x7962_2d32;
    st[3] = 0x6b20_6574;
    for i in 0..8 {
        st[4 + i] = le(&key[i * 4..]);
    }
    st[12] = counter;
    for i in 0..3 {
        st[13 + i] = le(&nonce[i * 4..]);
    }
    let mut x = st;
    fn qr(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        x[a] = x[a].wrapping_add(x[b]);
        x[d] = (x[d] ^ x[a]).rotate_left(16);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] = (x[b] ^ x[c]).rotate_left(12);
        x[a] = x[a].wrapping_add(x[b]);
        x[d] = (x[d] ^ x[a]).rotate_left(8);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] = (x[b] ^ x[c]).rotate_left(7);
    }
    for _ in 0..10 {
        qr(&mut x, 0, 4, 8, 12);
        qr(&mut x, 1, 5, 9, 13);
        qr(&mut x, 2, 6, 10, 14);
        qr(&mut x, 3, 7, 11, 15);
        qr(&mut x, 0, 5, 10, 15);
        qr(&mut x, 1, 6, 11, 12);
        qr(&mut x, 2, 7, 8, 13);
        qr(&mut x, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&x[i].wrapping_add(st[i]).to_le_bytes());
    }
    out
}

fn xxtea_encrypt(data: &[u8], key: &[u8], big: bool) -> Option<Vec<u8>> {
    if data.len() < 8 || data.len() % 4 != 0 || key.len() < 16 {
        return None;
    }
    let w = |b: &[u8]| if big { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) };
    let v: Vec<u32> = data.chunks_exact(4).map(w).collect();
    let k: Vec<u32> = key[..16].chunks_exact(4).map(w).collect();
    let v = xxtea_words(v, &k);
    Some(v.iter().flat_map(|x| if big { x.to_be_bytes() } else { x.to_le_bytes() }).collect())
}

/// XXTEA (Corrected Block TEA) encryption of 32-bit words.
fn xxtea_words(mut v: Vec<u32>, k: &[u32]) -> Vec<u32> {
    let n = v.len();
    let delta: u32 = 0x9E37_79B9;
    let mut rounds = 6 + 52 / n;
    let mut sum: u32 = 0;
    let mut z = v[n - 1];
    while rounds > 0 {
        sum = sum.wrapping_add(delta);
        let e = (sum >> 2) & 3;
        for p in 0..n {
            let y = v[(p + 1) % n];
            let mx = ((z >> 5 ^ y << 2).wrapping_add(y >> 3 ^ z << 4)) ^ ((sum ^ y).wrapping_add(k[(p & 3) ^ e as usize] ^ z));
            v[p] = v[p].wrapping_add(mx);
            z = v[p];
        }
        rounds -= 1;
    }
    v
}

/// A table of 32-bit words (each an integer in 0..2^32).
fn words(v: &TVal) -> Option<Vec<u32>> {
    let n = v.numbers()?;
    n.iter().map(|x| (x.fract() == 0.0 && *x >= 0.0 && *x <= 4_294_967_295.0).then_some(*x as u32)).collect()
}

fn hmac<D: sha2::Digest + sha2::digest::core_api::BlockSizeUser>(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let bs = D::block_size();
    let mut k = if key.len() > bs { D::digest(key).to_vec() } else { key.to_vec() };
    k.resize(bs, 0);
    let mut inner = D::new();
    inner.update(k.iter().map(|b| b ^ 0x36).collect::<Vec<u8>>());
    inner.update(msg);
    let ih = inner.finalize();
    let mut outer = D::new();
    outer.update(k.iter().map(|b| b ^ 0x5c).collect::<Vec<u8>>());
    outer.update(ih);
    outer.finalize().to_vec()
}

/// Every form a digest may come back in: raw bytes, hex (both cases).
fn digest_forms(d: &[u8]) -> [Vec<u8>; 3] {
    let h = hex(d);
    [d.to_vec(), h.clone().into_bytes(), h.to_uppercase().into_bytes()]
}

fn base64_std(b: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(b).into_bytes()
}

const STD64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// A custom base64 alphabet that maps `input`'s standard encoding onto
/// `out` (char by char, consistently): the alphabet so far.
fn base64_alphabet(input: &[u8], out: &[u8]) -> Option<Vec<u8>> {
    let std = base64_std(input);
    let strip = |s: &[u8]| s.iter().copied().filter(|c| *c != b'=').collect::<Vec<u8>>();
    let (a, b) = (strip(&std), strip(out));
    if a.len() != b.len() || a.len() < 4 || a == b {
        return None;
    }
    let mut map: [u8; 128] = [0; 128];
    let mut rev: HashMap<u8, u8> = HashMap::new();
    for (x, y) in a.iter().zip(b.iter()) {
        if map[*x as usize] == 0 {
            if rev.contains_key(y) {
                return None;
            }
            map[*x as usize] = *y;
            rev.insert(*y, *x);
        } else if map[*x as usize] != *y {
            return None;
        }
    }
    Some(STD64.iter().map(|c| if map[*c as usize] == 0 { b'?' } else { map[*c as usize] }).collect())
}

fn periodic(k: &[u8]) -> Option<usize> {
    (1..=k.len().min(64)).find(|&p| k.iter().enumerate().all(|(i, b)| *b == k[i % p]))
}

// ---------------------------------------------------------------------------
// The analysis.

struct Ix<'a> {
    log: &'a CryptoLog,
    by_id: HashMap<u32, usize>,
    children: HashMap<u32, Vec<usize>>,
}

impl<'a> Ix<'a> {
    fn new(log: &'a CryptoLog) -> Self {
        let mut by_id = HashMap::new();
        let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, c) in log.calls.iter().enumerate() {
            by_id.insert(c.id, i);
            if let Some(p) = c.parent {
                children.entry(p).or_default().push(i);
            }
        }
        Ix { log, by_id, children }
    }
    fn site(&self, c: &TraceCall) -> Option<&'a TraceSite> {
        self.log.sites.get(c.site as usize)
    }
    fn name(&self, c: &TraceCall) -> &'a str {
        self.site(c).map(|s| s.name.as_str()).unwrap_or("?")
    }
    fn descendants(&self, id: u32, out: &mut Vec<usize>, depth: usize) {
        if depth > 64 || out.len() > 100_000 {
            return;
        }
        if let Some(list) = self.children.get(&id) {
            for &i in list {
                out.push(i);
                self.descendants(self.log.calls[i].id, out, depth + 1);
            }
        }
    }
    fn label(&self, c: &TraceCall) -> String {
        let s = self.site(c);
        format!("{}() L{}", self.name(c), s.map(|s| s.line).unwrap_or(0))
    }
}

fn add(findings: &mut Vec<Finding>, f: Finding) {
    if let Some(old) = findings.iter_mut().find(|x| x.algorithm == f.algorithm) {
        for e in f.evidence {
            if !old.evidence.contains(&e) && old.evidence.len() < 12 {
                old.evidence.push(e);
            }
        }
        for m in f.material {
            if !old.material.contains(&m) && old.material.len() < 12 {
                old.material.push(m);
            }
        }
        if f.verified && !old.verified {
            old.verified = true;
            old.confidence = "high".into();
        }
        if old.mode.is_none() {
            old.mode = f.mode;
        }
        if old.steps.is_empty() {
            old.steps = f.steps;
        }
        for c in f.calls {
            if !old.calls.contains(&c) && old.calls.len() < 16 {
                old.calls.push(c);
            }
        }
        if rank(&f.confidence) > rank(&old.confidence) {
            old.confidence = f.confidence;
        }
        return;
    }
    findings.push(f);
}

fn rank(c: &str) -> u8 {
    match c {
        "high" => 3,
        "medium" => 2,
        _ => 1,
    }
}

fn finding(alg: &str, conf: &str, verified: bool, evidence: Vec<String>, material: Vec<String>) -> Finding {
    Finding { algorithm: alg.into(), confidence: conf.into(), verified, evidence, material, mode: None, steps: Vec::new(), calls: Vec::new() }
}

fn short_bytes(b: &[u8]) -> String {
    let printable = b.iter().all(|c| (0x20..0x7f).contains(c));
    if printable && b.len() <= 64 {
        format!("{} ({} B)", bytes_lit(b, 64), b.len())
    } else {
        format!("{}{} ({} B)", hex(&b[..b.len().min(32)]), if b.len() > 32 { "…" } else { "" }, b.len())
    }
}

/// Integer constants: (value or values, algorithm, what).
const MAGIC: &[(&[u32], &str, &str)] = &[
    (&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574], "ChaCha20/Salsa20", "\"expand 32-byte k\" words"),
    (&[0x9E37_79B9], "TEA family (XXTEA/XTEA/TEA)", "delta 0x9E3779B9"),
    (&[0x61C8_8647], "TEA family (XXTEA/XTEA/TEA)", "delta 0x61C88647 (-0x9E3779B9)"),
    (&[0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5], "SHA-256", "round constants K"),
    (&[0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a], "SHA-256", "initial hash values"),
    (&[0xc105_9ed8, 0x367c_d507], "SHA-224", "initial hash values"),
    (&[0xf3bc_c908, 0x84ca_a73b, 0xd728_ae22], "SHA-512", "64-bit constants (low words)"),
    (&[0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee], "MD5", "sine table T"),
    (&[0x5A82_7999, 0x6ED9_EBA1, 0x8F1B_BCDC, 0xCA62_C1D6], "SHA-1", "round constants"),
    (&[0xC3D2_E1F0], "SHA-1", "fifth initial word"),
    (&[0xEDB8_8320], "CRC-32", "reflected polynomial 0xEDB88320"),
    (&[0x04C1_1DB7], "CRC-32", "polynomial 0x04C11DB7"),
    (&[0x7707_3096, 0xEE0E_612C], "CRC-32", "lookup table"),
    (&[0x82F6_3B78], "CRC-32C", "polynomial 0x82F63B78"),
    (&[0x243F_6A88, 0x85A3_08D3, 0x1319_8A2E], "Blowfish", "P-array (pi digits)"),
    (&[0xc663_63a5, 0xf87c_7c84], "AES", "T-table Te0"),
    (&[0x811C_9DC5], "FNV-1a", "offset basis"),
    (&[0xcc9e_2d51, 0x1b87_3593], "MurmurHash3", "constants"),
    (&[0x9908_B0DF], "Mersenne Twister", "matrix A"),
    (&[1_812_433_253], "Mersenne Twister", "seeding multiplier"),
    (&[1_103_515_245, 12345], "LCG (ANSI C rand)", "multiplier and increment"),
    (&[214_013, 2_531_011], "LCG (MSVC rand)", "multiplier and increment"),
    (&[2_147_483_647, 16807], "LCG (MINSTD)", "modulus and multiplier"),
    (&[2_147_483_647, 48271], "LCG (MINSTD)", "modulus and multiplier"),
    (&[1_664_525, 1_013_904_223], "LCG (Numerical Recipes)", "multiplier and increment"),
    (&[22_695_477], "LCG (Borland)", "multiplier 22695477"),
    (&[134_775_813], "LCG (Delphi/Turbo Pascal)", "multiplier 134775813"),
    (&[0x2C9277B5, 0xAC564B05], "PCG", "32-bit multiplier/increment"),
];

/// Small-int sequences (in code or table order).
const SEQS: &[(&[i64], &str, &str)] = &[
    (&[0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5], "AES", "S-box"),
    (&[0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38], "AES", "inverse S-box"),
    (&[0x40, 0x80, 0x1b, 0x36], "AES", "round constants (Rcon)"),
    (&[14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7], "DES", "S-box 1"),
    (&[58, 50, 42, 34, 26, 18, 10, 2], "DES", "initial permutation"),
    (&[57, 49, 41, 33, 25, 17, 9, 1], "DES", "permuted choice 1"),
    (&[7, 12, 17, 22, 7, 12, 17, 22], "MD5", "per-round shift amounts"),
];

fn find_seq(hay: &[i64], needle: &[i64]) -> bool {
    hay.len() >= needle.len() && hay.windows(needle.len()).any(|w| w == needle)
}

fn alphabet_kind(s: &[u8]) -> Option<(String, String)> {
    for (i, w) in s.windows(64).enumerate().take(4096) {
        let mut seen = [false; 256];
        if w.iter().all(|c| {
            let fresh = !seen[*c as usize];
            seen[*c as usize] = true;
            fresh && (0x21..0x7f).contains(c)
        }) {
            let _ = i;
            if w == STD64 {
                return Some(("base64".into(), "standard alphabet".into()));
            }
            if w == b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_" {
                return Some(("base64".into(), "URL-safe alphabet".into()));
            }
            let alnum = w.iter().filter(|c| c.is_ascii_alphanumeric()).count();
            if alnum >= 60 {
                return Some(("base64 (custom alphabet)".into(), format!("alphabet {}", bytes_lit(w, 64))));
            }
        }
    }
    if s.windows(32).any(|w| w == b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567") {
        return Some(("base32".into(), "RFC 4648 alphabet".into()));
    }
    None
}

/// Base85 encodings of `d`: (name, variant, text).
fn base85_forms(d: &[u8]) -> Vec<(&'static str, &'static str, Vec<u8>)> {
    const Z85: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#";
    const RFC1924: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    let digits = |alpha: Option<&[u8]>, zero_z: bool| -> Vec<u8> {
        let mut out = Vec::new();
        for ch in d.chunks(4) {
            let mut w = [0u8; 4];
            w[..ch.len()].copy_from_slice(ch);
            let mut n = u32::from_be_bytes(w);
            if zero_z && n == 0 && ch.len() == 4 {
                out.push(b'z');
                continue;
            }
            let mut g = [0u8; 5];
            for k in (0..5).rev() {
                let v = (n % 85) as usize;
                g[k] = match alpha {
                    Some(a) => a[v],
                    None => v as u8 + 33,
                };
                n /= 85;
            }
            out.extend_from_slice(&g[..ch.len() + 1]);
        }
        out
    };
    let a85 = digits(None, true);
    let mut adobe = b"<~".to_vec();
    adobe.extend_from_slice(&a85);
    adobe.extend_from_slice(b"~>");
    let mut v = vec![("Ascii85", "Adobe framing <~ ~>", adobe), ("Ascii85", "no framing", a85), ("Ascii85", "no z shortcut", digits(None, false))];
    if d.len() % 4 == 0 {
        v.push(("Z85", "ZeroMQ alphabet", digits(Some(Z85), false)));
    }
    v.push(("base85 (RFC 1924)", "RFC 1924 alphabet", digits(Some(RFC1924), false)));
    v
}

/// `out` is `d` in base32 (RFC 4648, padded or not; upper or lower case).
fn base32_of(d: &[u8], out: &[u8]) -> Option<&'static str> {
    if d.is_empty() || out.len() < 8 {
        return None;
    }
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    const HEX: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    for (alpha, what) in [(A, "RFC 4648 alphabet"), (HEX, "base32hex alphabet")] {
        let mut s = Vec::new();
        let (mut acc, mut bits) = (0u32, 0u32);
        for b in d {
            acc = (acc << 8) | *b as u32;
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                s.push(alpha[((acc >> bits) & 31) as usize]);
            }
            acc &= (1 << bits) - 1;
        }
        if bits > 0 {
            s.push(alpha[((acc << (5 - bits)) & 31) as usize]);
        }
        let unpadded = s.clone();
        while s.len() % 8 != 0 {
            s.push(b'=');
        }
        let up = out.to_ascii_uppercase();
        if up == s || up == unpadded {
            return Some(what);
        }
    }
    None
}

/// The key length of an AES key schedule of `b`'s length (176/208/240 B), when its words expand from its head.
fn expanded_key_len(b: &[u8]) -> Option<usize> {
    match b.len() {
        176 => Some(16),
        208 => Some(24),
        240 => Some(32),
        _ => None,
    }
}

/// AES of a whole message: (mode, IV used, encrypt?) when `out` is `data` under `key` in ECB, CBC or CTR
/// (PKCS#7, zero or no padding).
fn aes_message<'a>(block: BlockFn, key: &[u8], data: &[u8], ivs: &[(usize, &'a Vec<u8>)], out: &[u8]) -> Option<(&'static str, Option<(usize, &'a Vec<u8>)>, bool, Vec<u8>)> {
    let pads = |d: &[u8]| -> Vec<Vec<u8>> {
        let n = 16 - d.len() % 16;
        let mut v = Vec::new();
        let mut p = d.to_vec();
        p.extend(std::iter::repeat_n(n as u8, n));
        v.push(p);
        if d.len() % 16 == 0 {
            v.push(d.to_vec());
        } else {
            let mut z = d.to_vec();
            z.extend(std::iter::repeat_n(0u8, n));
            v.push(z);
        }
        v
    };
    let enc = |b: &[u8]| -> Option<[u8; 16]> { block(key, b.try_into().ok()?).map(|x| x.0) };
    let dec = |b: &[u8]| -> Option<[u8; 16]> { block(key, b.try_into().ok()?).map(|x| x.1) };
    // Encryption: data padded -> out.
    for p in pads(data) {
        if p.len() != out.len() {
            continue;
        }
        let ecb = p.chunks(16).zip(out.chunks(16)).all(|(a, b)| enc(a).is_some_and(|x| x[..] == *b));
        if ecb {
            return Some(("ECB", None, true, p));
        }
        for iv in ivs {
            let mut prev: Vec<u8> = iv.1.clone();
            let mut ok = true;
            for (a, b) in p.chunks(16).zip(out.chunks(16)) {
                let x: Vec<u8> = a.iter().zip(prev.iter()).map(|(m, n)| m ^ n).collect();
                match enc(&x) {
                    Some(e) if e[..] == *b => prev = b.to_vec(),
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                return Some(("CBC", Some(*iv), true, p));
            }
        }
    }
    // CTR (no padding): out = data XOR E(counter block), counter big-endian in the last 4 bytes.
    if data.len() == out.len() {
        for iv in ivs {
            let mut ctr: [u8; 16] = iv.1.as_slice().try_into().ok()?;
            let mut ok = true;
            for (a, b) in data.chunks(16).zip(out.chunks(16)) {
                let Some(ks) = enc(&ctr) else { return None };
                if !a.iter().zip(b.iter()).zip(ks.iter()).all(|((x, y), k)| x ^ k == *y) {
                    ok = false;
                    break;
                }
                for i in (12..16).rev() {
                    ctr[i] = ctr[i].wrapping_add(1);
                    if ctr[i] != 0 {
                        break;
                    }
                }
            }
            if ok && !data.is_empty() {
                return Some(("CTR", Some(*iv), true, data.to_vec()));
            }
        }
    }
    // Decryption: data (whole blocks) -> out, maybe unpadded.
    if data.len() % 16 == 0 && !data.is_empty() {
        let ecb: Vec<u8> = data.chunks(16).filter_map(dec).flatten().collect();
        if ecb.len() == data.len() && (ecb.starts_with(out) && out.len() + 16 > ecb.len()) {
            return Some(("ECB", None, false, ecb));
        }
        for iv in ivs {
            let mut prev: Vec<u8> = iv.1.clone();
            let mut pt = Vec::new();
            for a in data.chunks(16) {
                let Some(d) = dec(a) else { return None };
                pt.extend(d.iter().zip(prev.iter()).map(|(m, n)| m ^ n));
                prev = a.to_vec();
            }
            if pt.starts_with(out) && out.len() + 16 > pt.len() {
                return Some(("CBC", Some(*iv), false, pt));
            }
        }
    }
    None
}

/// Names what the trace shows. `block`: AES when the engine has it.
pub fn analyze(log: &mut CryptoLog, protos: &[ProtoConsts], events: &[EventString], block: Option<BlockFn>) {
    let mut findings: Vec<Finding> = Vec::new();
    let ix = Ix::new(log);

    // 1. Constants of the loaded code.
    for p in protos {
        let at = format!("{} L{} (chunk {})", p.name.as_deref().unwrap_or("function"), p.line, p.chunk);
        let set: HashSet<u32> = p.ints.iter().filter(|v| **v >= -2_147_483_648 && **v <= 0xffff_ffff).map(|v| *v as u32).collect();
        for (vals, alg, what) in MAGIC {
            let hits = vals.iter().filter(|v| set.contains(v)).count();
            if hits >= vals.len().min(2) {
                let conf = if hits >= 2 || vals.len() == 1 { "medium" } else { "low" };
                add(&mut findings, finding(alg, conf, false, vec![format!("{what} in the constants of {at}")], vec![]));
            }
        }
        for (seq, alg, what) in SEQS {
            if find_seq(&p.ints, seq) {
                add(&mut findings, finding(alg, "medium", false, vec![format!("{what} table in {at}")], vec![]));
            }
        }
        for s in &p.strs {
            if s.windows(16).any(|w| w == b"expand 32-byte k" || w == b"expand 16-byte k") {
                add(&mut findings, finding("ChaCha20/Salsa20", "medium", false, vec![format!("\"expand 32-byte k\" string in {at}")], vec![]));
            }
            if let Some((alg, what)) = alphabet_kind(s) {
                add(&mut findings, finding(&alg, "medium", false, vec![format!("{what} string in {at}")], vec![what.clone()]));
            }
            if s.len() >= 512 {
                // An S-box written as hex in a string.
                let lower = s.to_ascii_lowercase();
                if lower.windows(16).any(|w| w == b"637c777bf26b6fc5") {
                    add(&mut findings, finding("AES", "medium", false, vec![format!("S-box as hex text in {at}")], vec![]));
                }
            }
        }
    }

    // 2. Values seen at run time: tables passed around, buffers, bit32 operands.
    let mut runtime_seq: Vec<(Vec<i64>, String)> = Vec::new();
    for c in &log.calls {
        for v in c.args.iter().chain(c.ret.iter().flatten()) {
            if let Some(nums) = v.numbers() {
                if nums.len() >= 8 {
                    runtime_seq.push((nums.iter().map(|x| *x as i64).collect(), format!("a table passed to {}", ix.label(c))));
                }
            }
        }
    }
    for b in &log.buffers {
        runtime_seq.push((unhex(&b.hex).into_iter().map(i64::from).collect(), format!("buffer #{}", b.buf)));
    }
    for (vals, at) in &runtime_seq {
        for (seq, alg, what) in SEQS {
            if find_seq(vals, seq) {
                add(&mut findings, finding(alg, "medium", false, vec![format!("{what} in {at}")], vec![]));
            }
        }
        let set: HashSet<u32> = vals.iter().map(|v| *v as u32).collect();
        for (mv, alg, what) in MAGIC {
            if mv.len() >= 2 && mv.iter().filter(|v| set.contains(v)).count() >= 2 {
                add(&mut findings, finding(alg, "medium", false, vec![format!("{what} in {at}")], vec![]));
            }
        }
    }
    let mut site_consts: HashMap<usize, HashSet<u32>> = HashMap::new();
    for s in &log.sites {
        let e = site_consts.entry(s.proto).or_default();
        for (v, _) in &s.consts {
            e.insert(*v);
        }
        for r in &s.ring {
            for a in &r.args {
                if let Some(v) = a.as_num() {
                    if v >= 256.0 && v <= 4_294_967_295.0 && v.fract() == 0.0 {
                        e.insert(v as u32);
                    }
                }
            }
        }
    }
    for c in &log.calls {
        if c.kind != TraceKind::Light {
            continue;
        }
        let Some(s) = ix.site(c) else { continue };
        if !s.name.starts_with("bit32.") {
            continue;
        }
        let e = site_consts.entry(s.proto).or_default();
        for a in &c.args {
            if let Some(v) = a.as_num() {
                if v >= 256.0 && v <= 4_294_967_295.0 && v.fract() == 0.0 {
                    e.insert(v as u32);
                }
            }
        }
    }
    let all_consts: HashSet<u32> = site_consts.values().flatten().copied().collect();
    for (vals, alg, what) in MAGIC {
        let hits = vals.iter().filter(|v| all_consts.contains(v)).count();
        if hits >= vals.len().min(2) {
            add(&mut findings, finding(alg, "medium", false, vec![format!("{what} used as bit32 operands")], vec![]));
        }
    }
    // Strings handed to light calls (an alphabet indexed with :sub, a key).
    let mut seen_strs: HashSet<u64> = HashSet::new();
    for c in &log.calls {
        for v in &c.args {
            if let TVal::Str { id, len, .. } = v {
                if *len >= 32 && seen_strs.insert(*id) {
                    if let Some(b) = v.bytes() {
                        if let Some((alg, what)) = alphabet_kind(&b) {
                            add(&mut findings, finding(&alg, "medium", false, vec![format!("{what} string used by {}", ix.label(c))], vec![what.clone()]));
                        }
                    }
                }
            }
        }
    }

    // 3. Script functions whose recorded inputs reproduce their outputs.
    let script: Vec<&TraceCall> = log.calls.iter().filter(|c| c.kind == TraceKind::Script && c.status == CallStatus::Ok).collect();
    let mut checked = 0usize;
    for c in &script {
        if checked > 4000 {
            break;
        }
        checked += 1;
        let ins: Vec<Vec<u8>> = c.args.iter().filter_map(TVal::bytes).collect();
        let outs: Vec<(usize, Vec<u8>)> = c.ret.iter().flatten().enumerate().filter_map(|(i, v)| v.bytes().map(|b| (i, b))).collect();
        let ret_num: Option<f64> = c.ret.as_ref().and_then(|r| r.first()).and_then(TVal::as_num);
        let who = ix.label(c);
        let mut hit = |alg: &str, mat: Vec<String>, how: String| {
            let mut f = finding(alg, "high", true, vec![format!("{who}: {how}")], mat);
            f.calls.push(c.id);
            add(&mut findings, f);
        };
        for (ai, a) in ins.iter().enumerate() {
            if a.is_empty() {
                continue;
            }
            if let Some(n) = ret_num {
                if crc32fast::hash(a) as f64 == n {
                    hit("CRC-32", vec![], format!("returns crc32 of argument {} (0x{:08X})", ai + 1, n as u32));
                }
            }
            for (_, o) in &outs {
                if o.is_empty() {
                    continue;
                }
                let tests: [(&str, Vec<u8>); 5] = [
                    ("MD5", md5::Md5::digest(a).to_vec()),
                    ("SHA-1", sha1::Sha1::digest(a).to_vec()),
                    ("SHA-256", sha2::Sha256::digest(a).to_vec()),
                    ("SHA-224", sha2::Sha224::digest(a).to_vec()),
                    ("SHA-512", sha2::Sha512::digest(a).to_vec()),
                ];
                for (alg, d) in tests.iter() {
                    if digest_forms(d).iter().any(|f| f == o) {
                        hit(alg, vec![format!("input: {}", short_bytes(a))], format!("returns {alg} of its argument"));
                    }
                }
                if *o == base64_std(a) {
                    hit("base64", vec!["standard alphabet".into()], "returns the base64 of its argument".into());
                } else if let Some(alpha) = base64_alphabet(a, o) {
                    hit("base64 (custom alphabet)", vec![format!("alphabet {}", bytes_lit(&alpha, 64))], "returns base64 of its argument in a custom alphabet".into());
                }
                if *a == base64_std(o) {
                    hit("base64", vec!["standard alphabet".into()], "decodes base64".into());
                }
                for (alg, what, enc) in base85_forms(a) {
                    if *o == enc {
                        hit(alg, vec![what.into()], format!("returns the {alg} of its argument"));
                    }
                }
                if a.len() >= 2 {
                    for (alg, what, enc) in base85_forms(o) {
                        if *a == enc {
                            hit(alg, vec![what.into()], format!("decodes {alg}"));
                        }
                    }
                }
                if let Some(what) = base32_of(a, o) {
                    hit("base32", vec![what.into()], "returns the base32 of its argument".into());
                }
                if o.as_slice() == hex(a).as_bytes() || o.as_slice() == hex(a).to_uppercase().as_bytes() {
                    hit("hex encoding", vec![], "returns the hex of its argument".into());
                }
                // XOR with another argument as a repeating key.
                for (ki, k) in ins.iter().enumerate() {
                    if ki == ai || k.is_empty() {
                        continue;
                    }
                    let same = o.len() == a.len();
                    if same && a.iter().zip(o.iter()).enumerate().all(|(i, (x, y))| x ^ k[i % k.len()] == *y) {
                        hit("repeating-key XOR", vec![format!("key: {}", short_bytes(k))], format!("output = argument {} XOR argument {} (repeated)", ai + 1, ki + 1));
                    }
                    if same && rc4(k, a) == *o {
                        hit("RC4", vec![format!("key: {}", short_bytes(k))], format!("output = RC4(key = argument {}, data = argument {})", ki + 1, ai + 1));
                    }
                    for big in [false, true].into_iter().filter(|_| same) {
                        if xxtea_encrypt(a, k, big).as_deref() == Some(o.as_slice()) {
                            hit("XXTEA", vec![format!("key: {}", short_bytes(k))], format!("output = XXTEA(argument {}, key argument {}, {} words)", ai + 1, ki + 1, if big { "big-endian" } else { "little-endian" }));
                        }
                    }
                    for (alg, d) in [
                        ("HMAC-SHA256", hmac::<sha2::Sha256>(k, a)),
                        ("HMAC-SHA1", hmac::<sha1::Sha1>(k, a)),
                        ("HMAC-MD5", hmac::<md5::Md5>(k, a)),
                    ] {
                        if digest_forms(&d).iter().any(|f| f == o) {
                            hit(alg, vec![format!("key: {}", short_bytes(k)), format!("message: {}", short_bytes(a))], format!("returns {alg}(key = argument {}, message = argument {})", ki + 1, ai + 1));
                        }
                    }
                }
                // XOR with a key recovered from input and output.
                if o.len() == a.len() && a.len() >= 4 && a != o {
                    let ks: Vec<u8> = a.iter().zip(o.iter()).map(|(x, y)| x ^ y).collect();
                    if let Some(p) = periodic(&ks).filter(|p| *p * 2 <= ks.len()) {
                        hit("repeating-key XOR", vec![format!("key: {}", short_bytes(&ks[..p]))], format!("output = input XOR a {p}-byte key (recovered from input and output)"));
                    } else if a.iter().all(|c| c.is_ascii_alphabetic() || !c.is_ascii_graphic()) && a.iter().any(|c| c.is_ascii_alphabetic()) {
                        let shift: Option<u8> = a.iter().zip(o.iter()).filter(|(x, _)| x.is_ascii_alphabetic()).map(|(x, y)| {
                            let base = if x.is_ascii_lowercase() { b'a' } else { b'A' };
                            if !y.is_ascii_alphabetic() { 255 } else { (y.wrapping_sub(base).wrapping_add(26 * 4) - (x - base)) % 26 }
                        }).try_fold(None, |acc: Option<u8>, s| if s == 255 || acc.is_some_and(|a| a != s) { Err(()) } else { Ok(Some(s)) }).ok().flatten();
                        if let Some(k) = shift.filter(|k| *k != 0) {
                            hit(if k == 13 { "ROT13" } else { "Caesar shift" }, vec![format!("shift: {k}")], format!("each letter moved by {k}"));
                        }
                    }
                }
            }
        }
        // ChaCha20: (key 32, nonce 12, counter) -> keystream or data XOR keystream.
        if ins.iter().any(|b| b.len() == 32) && ins.iter().any(|b| b.len() == 12) {
            let key = ins.iter().find(|b| b.len() == 32).unwrap();
            let nonce = ins.iter().find(|b| b.len() == 12).unwrap();
            let counters: Vec<u32> = c.args.iter().filter_map(TVal::as_num).filter(|v| *v >= 0.0 && *v < 4e9).map(|v| v as u32).chain([0, 1]).collect();
            'outer: for ctr in counters {
                let ks = chacha_block(key, ctr, nonce);
                for (_, o) in &outs {
                    let data = ins.iter().find(|b| b.len() == o.len() && b.len() != 32 && b.len() != 12);
                    let ok = (o.len() == 64 && o[..] == ks[..]) || data.is_some_and(|d| d.iter().zip(o.iter()).take(64).enumerate().all(|(i, (x, y))| x ^ ks[i] == *y));
                    if ok {
                        hit("ChaCha20", vec![format!("key: {}", short_bytes(key)), format!("nonce: {}", short_bytes(nonce)), format!("counter: {ctr}")], "the recorded output is the ChaCha20 keystream for these arguments".into());
                        break 'outer;
                    }
                }
            }
        }
    }

    // AES: 16-byte blocks in and out, with a key passed somewhere.
    if let Some(block) = block {
        let mut keys: Vec<Vec<u8>> = Vec::new();
        for c in &script {
            for v in &c.args {
                if let Some(b) = v.bytes() {
                    if matches!(b.len(), 16 | 24 | 32) && !keys.contains(&b) && keys.len() < 48 {
                        keys.push(b);
                    } else if let Some(n) = expanded_key_len(&b) {
                        // An expanded key schedule (176/208/240 B): the key is its head.
                        let k = b[..n].to_vec();
                        if !keys.contains(&k) && keys.len() < 48 {
                            keys.push(k);
                        }
                    }
                }
            }
        }
        let mut pairs: Vec<(&TraceCall, [u8; 16], [u8; 16])> = Vec::new();
        for c in &script {
            let ins: Vec<Vec<u8>> = c.args.iter().filter_map(TVal::bytes).filter(|b| b.len() == 16).collect();
            let mut outs: Vec<Vec<u8>> = c.ret.iter().flatten().filter_map(TVal::bytes).filter(|b| b.len() == 16).collect();
            // In-place block functions: the argument after the call is the output.
            outs.extend(c.after.iter().filter_map(|(_, v)| v.bytes()).filter(|b| b.len() == 16));
            for i in &ins {
                for o in &outs {
                    if pairs.len() < 256 {
                        pairs.push((c, i.as_slice().try_into().unwrap(), o.as_slice().try_into().unwrap()));
                    }
                }
            }
        }
        let mut done: HashSet<(usize, bool)> = HashSet::new();
        for k in &keys {
            for (c, i, o) in &pairs {
                let Some((enc, dec)) = block(k, i) else { continue };
                let dir = if enc == *o { Some(true) } else if dec == *o { Some(false) } else { None };
                let Some(dir) = dir else { continue };
                let alg = format!("AES-{}", k.len() * 8);
                if !done.insert((k.len(), dir)) {
                    if let Some(f) = findings.iter_mut().find(|f| f.algorithm == alg) {
                        if !f.calls.contains(&c.id) && f.calls.len() < 16 {
                            f.calls.push(c.id);
                        }
                        let m = format!("key: {}", short_bytes(k));
                        if !f.material.contains(&m) && f.material.len() < 8 {
                            f.material.push(m);
                        }
                    }
                    continue;
                }
                let mut f = finding(&alg, "high", true, vec![format!("{}: AES {} of a 16-byte block with this key reproduces its output", ix.label(c), if dir { "encryption" } else { "decryption" })], vec![format!("key: {}", short_bytes(k))]);
                f.calls.push(c.id);
                add(&mut findings, f);
            }
        }
        // Mode: a call holding the plaintext, the blocks inside it.
        for f in findings.iter_mut().filter(|f| f.algorithm.starts_with("AES-") && f.verified) {
            let block_ids: HashSet<u32> = f.calls.iter().copied().collect();
            let block_site: Option<u32> = f.calls.first().and_then(|id| ix.by_id.get(id)).map(|i| log.calls[*i].site);
            'parents: for p in &script {
                let mut d = Vec::new();
                ix.descendants(p.id, &mut d, 0);
                let blocks: Vec<&TraceCall> = d.iter().map(|i| &log.calls[*i]).filter(|c| Some(c.site) == block_site || block_ids.contains(&c.id)).collect();
                if blocks.len() < 2 {
                    continue;
                }
                let io = |c: &TraceCall| -> Option<(Vec<u8>, Vec<u8>)> {
                    let i = c.args.iter().filter_map(TVal::bytes).find(|b| b.len() == 16)?;
                    let o = c.ret.iter().flatten().filter_map(TVal::bytes).find(|b| b.len() == 16).or_else(|| c.after.iter().filter_map(|(_, v)| v.bytes()).find(|b| b.len() == 16))?;
                    Some((i, o))
                };
                let padded: Vec<Vec<u8>> = p.args.iter().filter_map(TVal::bytes).filter(|b| b.len() >= 17).flat_map(|b| {
                    if b.len() % 16 == 0 {
                        vec![b]
                    } else {
                        let n = 16 - b.len() % 16;
                        let mut pk = b.clone();
                        pk.extend(std::iter::repeat_n(n as u8, n));
                        let mut z = b;
                        z.extend(std::iter::repeat_n(0u8, n));
                        vec![pk, z]
                    }
                }).collect();
                for pt in padded.iter() {
                    let ios: Vec<(Vec<u8>, Vec<u8>)> = blocks.iter().filter_map(|c| io(c)).collect();
                    if ios.len() < 2 {
                        continue;
                    }
                    let ecb = ios.iter().enumerate().all(|(n, (i, _))| pt.get(n * 16..n * 16 + 16).is_some_and(|b| b == i.as_slice()));
                    let cbc = ios.iter().enumerate().skip(1).all(|(n, (i, _))| {
                        pt.get(n * 16..n * 16 + 16).is_some_and(|b| b.iter().zip(ios[n - 1].1.iter()).map(|(x, y)| x ^ y).eq(i.iter().copied()))
                    });
                    let mode = if ecb {
                        format!("ECB: block n's input is plaintext block n ({})", ix.label(p))
                    } else if cbc {
                        let iv: Vec<u8> = pt[..16].iter().zip(ios[0].0.iter()).map(|(x, y)| x ^ y).collect();
                        let m = format!("IV: {} ({})", short_bytes(&iv), ix.label(p));
                        if !f.material.contains(&m) {
                            f.material.push(m);
                        }
                        format!("CBC: block n's input is plaintext block n XOR the previous output ({})", ix.label(p))
                    } else {
                        continue;
                    };
                    let kind = &mode[..3];
                    let known = f.mode.as_deref().unwrap_or("");
                    if !known.contains(kind) {
                        f.mode = Some(if known.is_empty() { mode } else { format!("{known}; {mode}") });
                    }
                    if f.steps.len() < 8 {
                        let label = ix.label(p);
                        f.steps.extend(ios.iter().take(3).enumerate().map(|(n, (i, o))| format!("{label} block {}: {} -> {}", n + 1, hex(i), hex(o))));
                    }
                    continue 'parents;
                }
            }
            // The state inside the first block: each step's 16-byte result (returned or written in place).
            if let Some(c) = f.calls.first().and_then(|id| ix.by_id.get(id)).map(|i| &log.calls[*i]) {
                let mut d = Vec::new();
                ix.descendants(c.id, &mut d, 0);
                let mut states: Vec<String> = Vec::new();
                for x in d.iter().map(|i| &log.calls[*i]).filter(|x| x.kind == TraceKind::Script) {
                    let o = x.ret.iter().flatten().filter_map(TVal::bytes).find(|b| b.len() == 16).or_else(|| x.after.iter().filter_map(|(_, v)| v.bytes()).find(|b| b.len() == 16));
                    if let Some(o) = o {
                        states.push(format!("inside {} block 1: {} -> {}", ix.label(c), ix.label(x), hex(&o)));
                    }
                    if states.len() >= 40 {
                        break;
                    }
                }
                if !states.is_empty() {
                    f.steps.extend(states);
                }
            }
            if f.mode.is_none() {
                let first = f.calls.first().and_then(|id| ix.by_id.get(id)).map(|i| &log.calls[*i]);
                if let Some(c) = first {
                    let mut d = Vec::new();
                    ix.descendants(c.id, &mut d, 0);
                    f.steps = d.iter().map(|i| &log.calls[*i]).filter(|x| x.kind == TraceKind::Script).take(24).filter_map(|x| {
                        let o = x.ret.iter().flatten().find_map(TVal::bytes)?;
                        Some(format!("{} -> {}", ix.label(x), hex(&o[..o.len().min(32)])))
                    }).collect();
                }
            }
        }
    }

    // AES over a whole message: f(key, iv, data) -> ciphertext (or plaintext), the block function inlined or not.
    if let Some(block) = block {
        let mut tried = 0usize;
        for c in &script {
            if tried > 64 {
                break;
            }
            let ins: Vec<Vec<u8>> = c.args.iter().filter_map(TVal::bytes).collect();
            let outs: Vec<Vec<u8>> = c.ret.iter().flatten().filter_map(TVal::bytes).filter(|o| o.len() >= 16 && o.len() <= 4096).collect();
            if outs.is_empty() || !ins.iter().any(|b| matches!(b.len(), 16 | 24 | 32)) {
                continue;
            }
            tried += 1;
            'msg: for (ki, k) in ins.iter().enumerate().filter(|(_, b)| matches!(b.len(), 16 | 24 | 32)) {
                for (di, d) in ins.iter().enumerate().filter(|(i, b)| *i != ki && !b.is_empty()) {
                    let ivs: Vec<(usize, &Vec<u8>)> = ins.iter().enumerate().filter(|(i, b)| *i != ki && *i != di && b.len() == 16).collect();
                    for o in &outs {
                        if let Some((mode, iv, dir, plain)) = aes_message(block, k, d, ivs.as_slice(), o) {
                            let alg = format!("AES-{}", k.len() * 8);
                            let mut mat = vec![format!("key: {}", short_bytes(k))];
                            if let Some((_, iv)) = iv {
                                mat.push(format!("IV: {} ({})", short_bytes(iv), ix.label(c)));
                            }
                            let mut f = finding(&alg, "high", true, vec![format!("{}: AES-{} {mode} {} of argument {} reproduces its output", ix.label(c), k.len() * 8, if dir { "encryption" } else { "decryption" }, di + 1)], mat);
                            f.mode = Some(format!("{mode} ({})", ix.label(c)));
                            f.calls.push(c.id);
                            let label = ix.label(c);
                            let (src, dst) = if dir { (plain.as_slice(), o.as_slice()) } else { (plain.as_slice(), d.as_slice()) };
                            f.steps = src.chunks(16).zip(dst.chunks(16)).take(3).enumerate().map(|(n, (a, b))| format!("{label} block {}: plaintext {} -> ciphertext {}", n + 1, hex(a), hex(b))).collect();
                            if let Some(old) = findings.iter_mut().find(|x| x.algorithm == alg) {
                                let m = format!("{mode} ({})", ix.label(c));
                                match &old.mode {
                                    Some(x) if x.contains(mode) => {}
                                    Some(x) => old.mode = Some(format!("{x}; {m}")),
                                    None => old.mode = Some(m),
                                }
                                for st in std::mem::take(&mut f.steps) {
                                    if old.steps.len() < 10 && !old.steps.contains(&st) {
                                        old.steps.push(st);
                                    }
                                }
                            }
                            add(&mut findings, f);
                            break 'msg;
                        }
                    }
                }
            }
        }
    }

    // 3b. Block ciphers on word tables: encrypt(v, k) with v, k and the result tables of 32-bit words.
    for c in &script {
        let Some(out) = c.ret.iter().flatten().find_map(words) else { continue };
        if out.len() < 2 {
            continue;
        }
        let ins: Vec<Vec<u32>> = c.args.iter().filter_map(words).collect();
        'pair: for (vi, v) in ins.iter().enumerate() {
            for (ki, k) in ins.iter().enumerate() {
                if vi == ki || k.len() != 4 || v.len() != out.len() {
                    continue;
                }
                if xxtea_words(v.clone(), k) == out {
                    let key: Vec<u8> = k.iter().flat_map(|w| w.to_le_bytes()).collect();
                    let mut f = finding(
                        "XXTEA",
                        "high",
                        true,
                        vec![format!("{}: output = XXTEA(words argument {}, key words argument {})", ix.label(c), vi + 1, ki + 1)],
                        vec![format!("key: {} (little-endian words {})", short_bytes(&key), k.iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(", "))],
                    );
                    f.calls.push(c.id);
                    f.steps.push(format!("block: {} -> {}", v.iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(" "), out.iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(" ")));
                    add(&mut findings, f);
                    break 'pair;
                }
            }
        }
    }

    // 4. Light-call data flow: string.byte -> bit32.bxor -> string.char, by value.
    // A bxor whose operand came from string.byte(K, i) of one string K in each call: K is the key.
    let mut by_parent: HashMap<Option<u32>, Vec<usize>> = HashMap::new();
    for (i, c) in log.calls.iter().enumerate() {
        if c.kind == TraceKind::Light {
            by_parent.entry(c.parent).or_default().push(i);
        }
    }
    for (parent, list) in &by_parent {
        let mut keys: HashMap<u64, (Vec<u8>, usize, Vec<u8>)> = HashMap::new(); // key string id -> (bytes, uses, data bytes seen)
        let mut last_byte: Vec<(f64, u64)> = Vec::new(); // (result, source string id)
        let mut sources: HashMap<u64, Vec<u8>> = HashMap::new();
        let mut xors = 0usize;
        let mut single: Option<u32> = None;
        let mut single_ok = true;
        for &i in list {
            let c = &log.calls[i];
            let name = ix.name(c);
            if name == "string.byte" || name == "string:byte" {
                if let (Some(s), Some(r)) = (c.args.first(), c.ret.as_ref().and_then(|r| r.first()).and_then(TVal::as_num)) {
                    if let TVal::Str { id, .. } = s {
                        if let Some(b) = s.bytes() {
                            sources.insert(*id, b);
                        }
                        last_byte.push((r, *id));
                        if last_byte.len() > 8 {
                            last_byte.remove(0);
                        }
                    }
                }
            } else if name == "bit32.bxor" && c.args.len() == 2 {
                xors += 1;
                let vals: Vec<f64> = c.args.iter().filter_map(TVal::as_num).collect();
                if vals.len() != 2 {
                    continue;
                }
                let src = |v: f64| last_byte.iter().rev().find(|(r, _)| *r == v).map(|(_, id)| *id);
                let (sa, sb) = (src(vals[0]), src(vals[1]));
                match (sa, sb) {
                    (Some(a), Some(b)) if a != b => {
                        // bxor(dataByte, keyByte): the key is the second operand's string.
                        let e = keys.entry(b).or_insert_with(|| (sources.get(&b).cloned().unwrap_or_default(), 0, Vec::new()));
                        e.1 += 1;
                        e.2.push(vals[0] as u8);
                    }
                    _ => {
                        // One operand a constant: a single-byte XOR.
                        let k = if sa.is_some() { vals[1] } else if sb.is_some() { vals[0] } else { f64::NAN };
                        if k.is_finite() {
                            let k = k as u32;
                            if single.is_some_and(|s| s != k) {
                                single_ok = false;
                            }
                            single = Some(k);
                        }
                    }
                }
            }
        }
        let where_ = parent.and_then(|p| ix.by_id.get(&p)).map(|i| ix.label(&log.calls[*i])).unwrap_or_else(|| "the main chunk".into());
        let verified_xor = findings.iter().any(|f| f.algorithm == "repeating-key XOR" && f.verified);
        for (_, (k, uses, _data)) in keys.iter().filter(|(_, (_, u, _))| *u >= 1).take(4) {
            if k.is_empty() || verified_xor {
                continue;
            }
            let mut f = finding(
                "repeating-key XOR",
                if *uses >= 2 { "high" } else { "medium" },
                false,
                vec![format!("in {where_}: bit32.bxor of string.byte(data, i) and string.byte(key, (i - 1) % {} + 1), {uses} time{}", k.len(), if *uses == 1 { "" } else { "s" })],
                vec![format!("key: {}", short_bytes(k))],
            );
            add(&mut findings, f);
        }
        if keys.is_empty() && xors >= 4 && single_ok {
            if let Some(k) = single {
                add(&mut findings, finding("single-byte XOR", "medium", false, vec![format!("in {where_}: string bytes XOR {k} ({xors} calls)")], vec![format!("key byte: 0x{k:02X}")]));
            }
        }
    }

    // HMAC pads: 0x36 / 0x5c as XOR operands, 64 times or more.
    {
        // A pad is a bxor line whose operand is always 0x36 (or 0x5c), over a block's worth of calls.
        let pad = |v: f64, w: f64| -> u64 {
            log.sites
                .iter()
                .filter(|s| s.name == "bit32.bxor" && s.n >= 16 && s.ranges.iter().any(|r| *r == (v, v) || *r == (w, w)))
                .map(|s| s.n)
                .sum()
        };
        let n36 = pad(54.0, 909_522_486.0);
        let n5c = pad(92.0, 1_549_556_828.0);
        let pads_in_code = protos.iter().any(|p| p.ints.contains(&0x36) && p.ints.contains(&0x5c));
        if (n36 >= 16 && n5c >= 16) || (pads_in_code && findings.iter().any(|f| f.algorithm.starts_with("SHA") || f.algorithm == "MD5")) {
            let hash = findings.iter().find(|f| f.algorithm.starts_with("SHA") || f.algorithm == "MD5").map(|f| f.algorithm.clone());
            let name = match hash {
                Some(h) => format!("HMAC-{}", h.replace("SHA-", "SHA")),
                None => "HMAC".into(),
            };
            if !findings.iter().any(|f| f.algorithm.starts_with("HMAC") && f.verified) {
                add(&mut findings, finding(&name, "medium", false, vec![format!("ipad 0x36 / opad 0x5c XOR pads ({n36} / {n5c} bxor calls with a constant pad{})", if pads_in_code { ", both in the code's constants" } else { "" })], vec![]));
            }
        }
    }

    // RC4 by structure: a table filled with t[i] = i for 0..255, then swaps.
    for s in log.sites.iter().filter(|s| s.kind == TraceKind::Write && s.eq >= 256) {
        let range = s.ranges.first().copied().unwrap_or((0.0, 0.0));
        if range.0 <= 1.0 && range.1 >= 255.0 && range.1 <= 256.0 {
            let swaps = log.sites.iter().filter(|w| w.kind == TraceKind::Write && w.proto == s.proto && w.id != s.id && w.n >= 256).count();
            // A VM runs every script line in one function: dozens of busy write lines are not a KSA.
            let lines = log.sites.iter().filter(|w| w.kind == TraceKind::Write && w.proto == s.proto).count();
            if swaps >= 1 && lines <= 12 && !findings.iter().any(|f| f.algorithm == "RC4" && f.verified) {
                let mut f = finding("RC4", "medium", false, vec![format!("L{}: a 256-entry table set to t[i] = i, then swapped ({} other write lines in {})", s.line, swaps, s.func.as_deref().unwrap_or("the same function"))], vec![]);
                // The key: a string read with string.byte in the same function.
                for c in &log.calls {
                    if ix.site(c).is_some_and(|x| x.proto == s.proto && (x.name == "string.byte" || x.name == "string:byte")) {
                        if let Some(k) = c.args.first().and_then(TVal::bytes) {
                            let m = format!("key candidate: {}", short_bytes(&k));
                            if !f.material.contains(&m) && f.material.len() < 3 {
                                f.material.push(m);
                            }
                        }
                    }
                }
                add(&mut findings, f);
            }
        }
    }

    // TEA family: which one by the shift amounts next to the delta.
    if let Some(f) = findings.iter_mut().find(|f| f.algorithm.starts_with("TEA family")) {
        let shifts: HashSet<u8> = log.sites.iter().flat_map(|s| s.shifts.iter().copied()).collect();
        if [5u8, 2, 3, 4].iter().all(|s| shifts.contains(s)) {
            f.algorithm = "XXTEA".into();
            f.evidence.push("shift amounts 5, 2, 3, 4 (XXTEA's MX)".into());
        } else if [4u8, 5, 11].iter().all(|s| shifts.contains(s)) {
            f.algorithm = "XTEA".into();
            f.evidence.push("shift amounts 4, 5, 11".into());
        } else if [4u8, 5].iter().all(|s| shifts.contains(s)) {
            f.algorithm = "TEA".into();
            f.evidence.push("shift amounts 4, 5".into());
        }
    }
    // Merge a named TEA variant into a verified one of the same name.
    dedupe(&mut findings);
    // ChaCha rotates.
    if let Some(f) = findings.iter_mut().find(|f| f.algorithm.starts_with("ChaCha20")) {
        let shifts: HashSet<u8> = log.sites.iter().filter(|s| s.name == "bit32.lrotate").flat_map(|s| s.shifts.iter().copied()).collect();
        if [16u8, 12, 8, 7].iter().all(|s| shifts.contains(s)) {
            f.evidence.push("quarter-round rotates 16, 12, 8, 7".into());
            if f.algorithm != "ChaCha20" {
                f.algorithm = "ChaCha20".into();
            }
        } else if [7u8, 9, 13, 18].iter().all(|s| shifts.contains(s)) {
            f.evidence.push("rotates 7, 9, 13, 18 (Salsa20)".into());
            f.algorithm = "Salsa20".into();
        }
    }
    dedupe(&mut findings);
    // Key material for unverified ciphers: what the functions near them took.
    for f in findings.iter_mut().filter(|f| !f.verified && f.material.is_empty()) {
        let want: &[usize] = match f.algorithm.as_str() {
            a if a.starts_with("AES") => &[16, 24, 32],
            "ChaCha20" | "Salsa20" | "ChaCha20/Salsa20" => &[32, 12, 8],
            "XXTEA" | "XTEA" | "TEA" | "TEA family (XXTEA/XTEA/TEA)" | "Blowfish" | "RC4" => &[16, 8, 32],
            _ => &[],
        };
        if want.is_empty() {
            continue;
        }
        let mut seen: HashSet<Vec<u8>> = HashSet::new();
        for c in &script {
            for v in &c.args {
                if let Some(b) = v.bytes() {
                    if want.contains(&b.len()) && seen.insert(b.clone()) && f.material.len() < 4 {
                        f.material.push(format!("{} B argument of {}: {}", b.len(), ix.label(c), short_bytes(&b)));
                    }
                }
            }
        }
    }

    // 5. Structure when nothing is named.
    let mut structure = Vec::new();
    let bits: u64 = log.sites.iter().filter(|s| s.name.starts_with("bit32.")).map(|s| s.n).sum();
    if bits >= 64 {
        let mut ops: HashMap<&str, u64> = HashMap::new();
        for s in log.sites.iter().filter(|s| s.name.starts_with("bit32.")) {
            *ops.entry(s.name.as_str()).or_default() += s.n;
        }
        let mut v: Vec<(&str, u64)> = ops.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        structure.push(format!("bit32 mix: {}", v.iter().take(8).map(|(n, k)| format!("{} x{k}", n.trim_start_matches("bit32."))).collect::<Vec<_>>().join(", ")));
        let mut rot: Vec<u8> = log.sites.iter().filter(|s| s.name.contains("rotate")).flat_map(|s| s.shifts.iter().copied()).collect();
        rot.sort();
        rot.dedup();
        if !rot.is_empty() {
            structure.push(format!("rotate amounts: {}", rot.iter().map(u8::to_string).collect::<Vec<_>>().join(", ")));
        }
        let mut sh: Vec<u8> = log.sites.iter().filter(|s| s.name.contains("shift")).flat_map(|s| s.shifts.iter().copied()).collect();
        sh.sort();
        sh.dedup();
        if !sh.is_empty() {
            structure.push(format!("shift amounts: {}", sh.iter().map(u8::to_string).collect::<Vec<_>>().join(", ")));
        }
        let mut consts: Vec<u32> = log.sites.iter().filter(|s| s.name.starts_with("bit32.")).flat_map(|s| s.consts.iter().filter(|(_, w)| *w >= 3).map(|(v, _)| *v)).collect();
        consts.sort();
        consts.dedup();
        if !consts.is_empty() {
            structure.push(format!("32-bit operands used most: {}", consts.iter().take(12).map(|v| format!("0x{v:08X}")).collect::<Vec<_>>().join(", ")));
        }
    }
    // S-box-like tables: a permutation of 0..255.
    for c in &log.calls {
        for v in c.args.iter().chain(c.ret.iter().flatten()) {
            if let Some(b) = v.bytes() {
                if b.len() == 256 {
                    let mut seen = [false; 256];
                    if b.iter().all(|x| !std::mem::replace(&mut seen[*x as usize], true)) && structure.len() < 16 {
                        structure.push(format!("a 256-entry permutation of 0-255 (an S-box) passed to {}", ix.label(c)));
                    }
                }
            }
        }
    }
    // Round counts: how many times a script function ran per call of its caller.
    let mut per: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    for c in log.calls.iter().filter(|c| c.kind == TraceKind::Script && !c.sample) {
        // Only sites whose every call was kept count (past the budget the count is not the round count).
        if ix.site(c).is_some_and(|s| s.n > s.full) {
            continue;
        }
        if let Some(p) = c.parent {
            if let Some(pi) = ix.by_id.get(&p) {
                let ps = log.calls[*pi].site;
                let v = per.entry((ps, c.site)).or_default();
                v.push(p);
            }
        }
    }
    // Only functions that do bit32 work themselves (directly or one level down) are round candidates.
    let mut bitwise: HashSet<u32> = HashSet::new();
    for c in log.calls.iter().filter(|c| c.kind == TraceKind::Light && ix.site(c).is_some_and(|s| s.name.starts_with("bit32."))) {
        let mut up = c.parent;
        for _ in 0..2 {
            let Some(p) = up.and_then(|p| ix.by_id.get(&p)).map(|i| &log.calls[*i]) else { break };
            bitwise.insert(p.site);
            up = p.parent;
        }
    }
    const ROUNDS: &[u32] = &[8, 9, 10, 11, 12, 13, 14, 16, 20, 24, 32, 48, 64, 80];
    for ((ps, cs), parents) in per.iter() {
        if !bitwise.contains(cs) {
            continue;
        }
        let mut counts: HashMap<u32, u32> = HashMap::new();
        for p in parents {
            *counts.entry(*p).or_default() += 1;
        }
        let mut k: Vec<u32> = counts.values().copied().collect();
        k.sort();
        k.dedup();
        if k.len() == 1 && ROUNDS.contains(&k[0]) && structure.len() < 24 {
            let pn = log.sites.get(*ps as usize).map(|s| s.name.clone()).unwrap_or_default();
            let cn = log.sites.get(*cs as usize).map(|s| s.name.clone()).unwrap_or_default();
            structure.push(format!("{cn}() runs {} times per {pn}() call (rounds?)", k[0]));
        }
    }
    // Transforms nothing above explains: a script function that takes bytes and returns other
    // bytes, doing bit32 / buffer work, with no known algorithm in or around it. Named as unknown,
    // with what a reader needs to work it out (sizes, the per-byte difference when lengths match).
    {
        // By site: every call of a function a verified finding explains is explained.
        let fn_of = |c: &TraceCall| ix.site(c).map(|s| (s.name.clone(), s.callee_line));
        let explained_fns: HashSet<(String, i32)> = findings.iter().filter(|f| f.verified).flat_map(|f| f.calls.iter()).filter_map(|id| ix.by_id.get(id)).filter_map(|i| fn_of(&log.calls[*i])).collect();
        let explained: HashSet<u32> = log.calls.iter().filter(|c| c.kind == TraceKind::Script && fn_of(c).is_some_and(|f| explained_fns.contains(&f))).map(|c| c.id).collect();
        let mut unknown: Vec<String> = Vec::new();
        let mut unknown_calls: Vec<u32> = Vec::new();
        let mut seen_sites: HashSet<u32> = HashSet::new();
        for c in script.iter() {
            if unknown.len() >= 6 {
                break;
            }
            if explained.contains(&c.id) || seen_sites.contains(&c.site) {
                continue;
            }
            let Some(inp) = c.args.iter().filter_map(TVal::bytes).filter(|b| b.len() >= 4).max_by_key(|b| b.len()) else { continue };
            let Some(out) = c.ret.iter().flatten().filter_map(TVal::bytes).chain(c.after.iter().filter_map(|(_, v)| v.bytes())).filter(|b| b.len() >= 4).max_by_key(|b| b.len()) else {
                continue;
            };
            if out == inp || out.starts_with(&inp) || hex(&inp).as_bytes() == out.as_slice() || hex(&inp).to_uppercase().as_bytes() == out.as_slice() || base64_std(&inp) == out {
                continue;
            }
            // Ancestors or descendants already explained: part of a known algorithm.
            let mut up = c.parent;
            let mut inside = false;
            for _ in 0..32 {
                let Some(p) = up else { break };
                if explained.contains(&p) {
                    inside = true;
                    break;
                }
                up = ix.by_id.get(&p).and_then(|i| log.calls[*i].parent);
            }
            let mut d = Vec::new();
            ix.descendants(c.id, &mut d, 0);
            if inside || d.iter().any(|i| explained.contains(&log.calls[*i].id)) {
                continue;
            }
            let work = d.iter().filter(|i| {
                let x = &log.calls[**i];
                x.kind == TraceKind::Light && ix.site(x).is_some_and(|s| s.name.starts_with("bit32.") || s.name.starts_with("buffer.write"))
            }).count();
            if work < 8 {
                continue;
            }
            seen_sites.insert(c.site);
            let mut line = format!("{}: {} B in -> {} B out", ix.label(c), inp.len(), out.len());
            if out.len() == inp.len() {
                let n = out.len().min(16);
                let x: Vec<u8> = inp.iter().zip(out.iter()).take(n).map(|(a, b)| a ^ b).collect();
                let sub: Vec<u8> = inp.iter().zip(out.iter()).take(n).map(|(a, b)| b.wrapping_sub(*a)).collect();
                line.push_str(&format!(" (same length: a stream cipher or byte-wise transform?); out XOR in: {}; out - in: {}", hex(&x), hex(&sub)));
            } else if out.len() % 16 == 0 && out.len() > inp.len() && out.len() - inp.len() <= 16 {
                line.push_str(" (padded to 16-byte blocks: a block cipher?)");
            } else if out.len() % 8 == 0 && out.len() > inp.len() && out.len() - inp.len() <= 8 {
                line.push_str(" (padded to 8-byte blocks: a 64-bit block cipher?)");
            } else if matches!(out.len(), 16 | 20 | 28 | 32 | 48 | 64) && out.len() < inp.len() {
                line.push_str(" (fixed-size output: a hash or MAC?)");
            }
            line.push_str(&format!("; first input {}, first output {}", hex(&inp[..inp.len().min(16)]), hex(&out[..out.len().min(16)])));
            unknown.push(line);
            unknown_calls.push(c.id);
        }
        if !unknown.is_empty() {
            let mut f = finding("unknown algorithm", "low", false, unknown, vec![]);
            f.calls = unknown_calls;
            add(&mut findings, f);
        }
    }
    if findings.is_empty() && !structure.is_empty() {
        let mut f = finding("unknown algorithm", "low", false, vec!["no known constant or transform matched".into()], vec![]);
        f.steps = structure.clone();
        if bits >= 64 {
            findings.push(f);
        }
    }
    structure.sort();
    structure.dedup();
    log.structure = structure;
    // An unverified family finding ("AES", "TEA family") joins its verified variant ("AES-128", "XXTEA").
    let family = |a: &str, b: &str| b.starts_with(a) || (a.starts_with("TEA family") && matches!(b, "XXTEA" | "XTEA" | "TEA"));
    let mut i = 0;
    while i < findings.len() {
        let target = (!findings[i].verified).then(|| findings.iter().enumerate().position(|(j, v)| j != i && v.verified && family(&findings[i].algorithm, &v.algorithm))).flatten();
        if let Some(t) = target {
            let f = findings.remove(i);
            let t = if t > i { t - 1 } else { t };
            let v = &mut findings[t];
            for e in f.evidence {
                if !v.evidence.contains(&e) && v.evidence.len() < 16 {
                    v.evidence.push(e);
                }
            }
            continue;
        }
        i += 1;
    }
    findings.sort_by(|a, b| b.verified.cmp(&a.verified).then(rank(&b.confidence).cmp(&rank(&a.confidence))).then(a.algorithm.cmp(&b.algorithm)));
    findings.truncate(24);
    log.findings = findings;

    // 6. Script functions: one line each.
    let ix = Ix::new(log);
    let mut per_fn: Vec<(u32, u64, Vec<usize>)> = Vec::new(); // site, calls, samples
    for (i, c) in log.calls.iter().enumerate() {
        if c.kind != TraceKind::Script {
            continue;
        }
        match per_fn.iter_mut().find(|(s, ..)| *s == c.site) {
            Some(e) => {
                if e.2.len() < 2 {
                    e.2.push(i);
                }
            }
            None => per_fn.push((c.site, 0, vec![i])),
        }
    }
    let mut functions = Vec::new();
    for (site, _, samples) in per_fn.iter().take(64) {
        let Some(s) = log.sites.get(*site as usize) else { continue };
        let mut line = format!("{}() (defined L{}) called at L{}: {} call{}", s.name, s.callee_line, s.line, s.n, if s.n == 1 { "" } else { "s" });
        if s.full < s.n {
            line.push_str(&format!(" ({} kept)", s.full));
        }
        for &i in samples {
            let c = &log.calls[i];
            let args: Vec<String> = c.args.iter().take(4).map(|v| val_text(v, 24)).collect();
            let ret: Vec<String> = c.ret.iter().flatten().take(3).map(|v| val_text(v, 24)).collect();
            line.push_str(&format!("; ({}) --> {}", args.join(", "), if ret.is_empty() { "nothing".into() } else { ret.join(", ") }));
            for (k, v) in c.after.iter().take(2) {
                line.push_str(&format!(" (argument {} after: {})", k + 1, val_text(v, 24)));
            }
        }
        functions.push(line);
    }
    let _ = &ix;
    log.functions = functions;

    // 7. Lineage: values returned by one call and passed to a later one (or to a logged event).
    let ix = Ix::new(log);
    let mut produced: HashMap<u64, usize> = HashMap::new(); // value id -> call index that returned it
    let mut by_content: HashMap<(u64, Vec<u8>), usize> = HashMap::new();
    let mut next: HashMap<usize, Vec<String>> = HashMap::new();
    let mut fed: HashSet<usize> = HashSet::new();
    for (i, c) in log.calls.iter().enumerate() {
        if c.kind == TraceKind::Light {
            // Pieces and copies keep the lineage: string.sub(digest, 1, 16) is still the digest's.
            if matches!(ix.name(c), "string.sub" | "string:sub" | "buffer.fromstring" | "buffer.tostring" | "string.reverse" | "string:reverse" | "buffer.readstring") {
                if let Some(p) = c.args.first().map(TVal::id).filter(|id| *id != 0).and_then(|id| produced.get(&id).copied()) {
                    for r in c.ret.iter().flatten() {
                        if r.id() != 0 {
                            produced.insert(r.id(), p);
                        }
                        if let TVal::Str { len, hex: h, .. } = r {
                            if *len >= 4 {
                                by_content.entry((*len, unhex(h).into_iter().take(32).collect())).or_insert(p);
                            }
                        }
                    }
                }
            }
            continue;
        }
        if c.kind != TraceKind::Script {
            continue;
        }
        for a in &c.args {
            let id = a.id();
            let src = (id != 0).then(|| produced.get(&id).copied()).flatten().or_else(|| match a {
                TVal::Str { len, hex: h, .. } if *len >= 4 => by_content.get(&(*len, unhex(h).into_iter().take(32).collect())).copied(),
                _ => None,
            });
            if let Some(p) = src.filter(|p| *p != i) {
                let t = format!("{}", ix.label(c));
                let v = next.entry(p).or_default();
                if !v.contains(&t) {
                    v.push(t);
                }
                fed.insert(i);
            }
        }
        for r in c.ret.iter().flatten() {
            if r.id() != 0 {
                produced.insert(r.id(), i);
            }
            if let TVal::Str { len, hex: h, .. } = r {
                if *len >= 4 {
                    by_content.insert((*len, unhex(h).into_iter().take(32).collect()), i);
                }
            }
        }
    }
    let mut sinks: HashMap<usize, Vec<String>> = HashMap::new();
    for e in events {
        if e.len < 4 {
            continue;
        }
        let key = (e.len, e.bytes.iter().copied().take(32).collect::<Vec<u8>>());
        if let Some(p) = by_content.get(&key) {
            sinks.entry(*p).or_default().push(format!("{} (event #{})", e.label, e.seq));
        }
    }
    let mut lineage = Vec::new();
    for (i, c) in log.calls.iter().enumerate() {
        if c.kind != TraceKind::Script || fed.contains(&i) || !(next.contains_key(&i) || sinks.contains_key(&i)) {
            continue;
        }
        // Follow the first edge each time (a chain, not the whole graph).
        let input = c.args.iter().find(|a| matches!(a, TVal::Str { .. } | TVal::Buf { .. } | TVal::Table { .. })).map(|a| val_text(a, 24)).unwrap_or_else(|| "()".into());
        let mut chain = vec![input, ix.label(c)];
        let mut at = i;
        let mut guard = 0;
        loop {
            guard += 1;
            if guard > 12 {
                break;
            }
            if let Some(s) = sinks.get(&at) {
                chain.push(s.join(", "));
                break;
            }
            let Some(n) = next.get(&at).and_then(|v| v.first()).cloned() else { break };
            // The call index of that label after `at`.
            let found = log.calls.iter().enumerate().skip(at + 1).find(|(_, x)| x.kind == TraceKind::Script && ix.label(x) == n).map(|(j, _)| j);
            chain.push(n);
            match found {
                Some(j) => at = j,
                None => break,
            }
        }
        if chain.len() >= 3 && lineage.len() < 24 {
            lineage.push(chain.join(" -> "));
        }
    }
    lineage.dedup();
    log.lineage = lineage;
}

fn dedupe(findings: &mut Vec<Finding>) {
    let mut out: Vec<Finding> = Vec::new();
    for f in findings.drain(..) {
        add(&mut out, f);
    }
    *findings = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(b: &[u8], id: u64) -> TVal {
        TVal::str_bytes(b, id)
    }

    fn site(id: u32, kind: TraceKind, name: &str) -> TraceSite {
        TraceSite { id, kind, name: name.into(), namecall: false, chunk: 0, line: 10 + id as i32, func: None, func_line: 0, callee_line: 1, n: 1, full: 1, ranges: vec![], shifts: vec![], consts: vec![], eq: 0, ring: vec![], proto: 1 }
    }

    fn call(id: u32, parent: Option<u32>, kind: TraceKind, site: u32, args: Vec<TVal>, ret: Vec<TVal>) -> TraceCall {
        TraceCall { id, parent, kind, site, n: 1, tid: 1, t_us: id as u64, depth: 1, sample: false, cut: false, args, ret: Some(ret), status: CallStatus::Ok, after: Vec::new() }
    }

    #[test]
    fn owner_xor_names_the_key() {
        let mut log = CryptoLog::default();
        log.sites = vec![site(0, TraceKind::Script, "encrypt"), site(1, TraceKind::Light, "string.byte"), site(2, TraceKind::Light, "string.byte"), site(3, TraceKind::Light, "bit32.bxor")];
        log.calls = vec![
            call(0, None, TraceKind::Script, 0, vec![s(b"hi", 1), s(b"rove", 2)], vec![s(b"\x1a\x06", 3)]),
            call(1, Some(0), TraceKind::Light, 1, vec![s(b"hi", 1), TVal::num(1.0)], vec![TVal::num(104.0)]),
            call(2, Some(0), TraceKind::Light, 2, vec![s(b"rove", 2), TVal::num(1.0)], vec![TVal::num(114.0)]),
            call(3, Some(0), TraceKind::Light, 3, vec![TVal::num(104.0), TVal::num(114.0)], vec![TVal::num(26.0)]),
            call(4, Some(0), TraceKind::Light, 1, vec![s(b"hi", 1), TVal::num(2.0)], vec![TVal::num(105.0)]),
            call(5, Some(0), TraceKind::Light, 2, vec![s(b"rove", 2), TVal::num(2.0)], vec![TVal::num(111.0)]),
            call(6, Some(0), TraceKind::Light, 3, vec![TVal::num(105.0), TVal::num(111.0)], vec![TVal::num(6.0)]),
        ];
        analyze(&mut log, &[], &[], None);
        let f = log.findings.iter().find(|f| f.algorithm == "repeating-key XOR").expect("xor finding");
        assert!(f.verified, "{f:?}");
        assert!(f.material.iter().any(|m| m.contains("\"rove\"")), "{f:?}");
    }

    #[test]
    fn transforms_are_verified() {
        let data = b"token=abc123;session=xyz".to_vec();
        let mut log = CryptoLog::default();
        log.sites = vec![site(0, TraceKind::Script, "rc4"), site(1, TraceKind::Script, "sha256"), site(2, TraceKind::Script, "hmac"), site(3, TraceKind::Script, "b64")];
        let mac = hmac::<sha2::Sha256>(b"key", b"msg");
        log.calls = vec![
            call(0, None, TraceKind::Script, 0, vec![s(b"Key", 1), s(b"Plaintext", 2)], vec![s(&rc4(b"Key", b"Plaintext"), 3)]),
            call(1, None, TraceKind::Script, 1, vec![s(&data, 4)], vec![s(hex(&sha2::Sha256::digest(&data)).as_bytes(), 5)]),
            call(2, None, TraceKind::Script, 2, vec![s(b"key", 6), s(b"msg", 7)], vec![s(&mac, 8)]),
            call(3, None, TraceKind::Script, 3, vec![s(&data, 4)], vec![s(&base64_std(&data), 9)]),
        ];
        analyze(&mut log, &[], &[], None);
        let names: Vec<&str> = log.findings.iter().filter(|f| f.verified).map(|f| f.algorithm.as_str()).collect();
        for want in ["RC4", "SHA-256", "HMAC-SHA256", "base64"] {
            assert!(names.contains(&want), "{want} missing: {:?}", log.findings);
        }
        assert_eq!(hex(&rc4(b"Key", b"Plaintext")), "bbf316e8d940af0ad3");
    }

    #[test]
    fn constants_name_algorithms() {
        let mut log = CryptoLog::default();
        let protos = vec![
            ProtoConsts { proto: 1, chunk: 0, line: 3, name: None, ints: vec![0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 1], strs: vec![] },
            ProtoConsts { proto: 2, chunk: 0, line: 9, name: Some("h".into()), ints: vec![0x6a09e667, 0xbb67ae85, 0x428a2f98, 0x71374491], strs: vec![] },
            ProtoConsts { proto: 3, chunk: 0, line: 12, name: None, ints: vec![0xEDB88320], strs: vec![b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".to_vec()] },
        ];
        analyze(&mut log, &protos, &[], None);
        let names: Vec<&str> = log.findings.iter().map(|f| f.algorithm.as_str()).collect();
        for want in ["AES", "SHA-256", "CRC-32", "base64"] {
            assert!(names.contains(&want), "{want}: {names:?}");
        }
        assert_eq!(hex(&chacha_block(&(0..32).collect::<Vec<u8>>(), 1, &[0, 0, 0, 9, 0, 0, 0, 0x4a, 0, 0, 0, 0])[..4]), "10f1e7e4");
    }
}
