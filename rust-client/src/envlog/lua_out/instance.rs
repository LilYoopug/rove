//! Instances as Luau: the GetService / index / FindFirstChild /
//! WaitForChild chain from `PathSeg`s, and the prefix keys that let a bound
//! local stand for the start of a longer path.

use super::literal::{long_comment, lua_string, member, num};
use crate::envlog::model::{PathSeg, SegVia};

/// The text one segment adds after its parent.
pub fn seg_suffix(seg: &PathSeg) -> String {
    match &seg.via {
        SegVia::Service => format!(":GetService({})", lua_string(&seg.name)),
        SegVia::Index => member(&seg.name),
        SegVia::FindFirstChild => format!(":FindFirstChild({})", lua_string(&seg.name)),
        SegVia::WaitForChild { timeout: None } => format!(":WaitForChild({})", lua_string(&seg.name)),
        SegVia::WaitForChild { timeout: Some(t) } => format!(":WaitForChild({}, {})", lua_string(&seg.name), num(*t)),
        SegVia::OfClass => format!(":FindFirstChildOfClass({})", lua_string(&seg.class)),
        SegVia::Ancestor => format!(":FindFirstAncestor({})", lua_string(&seg.name)),
        SegVia::ChildIndex { i, of_n } => {
            format!(":GetChildren()[{}] {}", i, long_comment(&format!("{} of {}: {}", i, of_n, seg.name)))
        }
        // Only valid as the first segment; the caller handles it there.
        SegVia::NilParent => member(&seg.name),
    }
}

/// The root expression of a path (the part before segment `start`), and the
/// index of the first segment it has not consumed.
pub fn root(path: &[PathSeg], class: &str, name: &str) -> (String, usize) {
    match path.first() {
        None if class == "DataModel" => ("game".into(), 0),
        None => (format!("(nil {})", long_comment(&format!("{class} {name:?}: no path"))), 0),
        Some(PathSeg { via: SegVia::Service, name: svc, .. }) => {
            (format!("game:GetService({})", lua_string(svc)), 1)
        }
        Some(PathSeg { via: SegVia::NilParent, name: n, class: c }) => {
            (format!("(nil {})", long_comment(&format!("nil-parented {c} {n:?}"))), 1)
        }
        Some(_) => ("game".into(), 0),
    }
}

/// 128-bit identity hashes (two independent 64-bit lanes) for keys: no
/// allocation per lookup, and a collision is out of reach in one log.
pub fn mix(h: u128, bytes: &[u8]) -> u128 {
    let (mut a, mut b) = ((h >> 64) as u64, h as u64);
    for &c in bytes {
        a = (a ^ c as u64).wrapping_mul(0x0000_0100_0000_01b3);
        b = (b.rotate_left(5) ^ c as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let l = bytes.len() as u64;
    a = (a ^ l ^ 0xff).wrapping_mul(0x0000_0100_0000_01b3);
    b = (b.rotate_left(5) ^ l).wrapping_mul(0x517c_c1b7_2722_0a95);
    ((a as u128) << 64) | b as u128
}

pub const SEED: u128 = (0xcbf2_9ce4_8422_2325u128 << 64) | 0x9e37_79b9_7f4a_7c15;

pub fn hash_str(tag: u8, s: &str) -> u128 {
    mix(mix(SEED, &[tag]), s.as_bytes())
}

/// The key of every prefix: `out[k - 1]` identifies the first `k` segments.
pub fn prefix_hashes(path: &[PathSeg]) -> Vec<u128> {
    let mut h = mix(SEED, b"path");
    let mut out = Vec::with_capacity(path.len());
    for seg in path {
        let (tag, extra): (u8, u32) = match &seg.via {
            SegVia::Service => (b's', 0),
            SegVia::Index => (b'i', 0),
            SegVia::FindFirstChild => (b'f', 0),
            SegVia::WaitForChild { .. } => (b'w', 0),
            SegVia::OfClass => (b'c', 0),
            SegVia::Ancestor => (b'a', 0),
            SegVia::ChildIndex { i, .. } => (b'n', *i),
            SegVia::NilParent => (b'0', 0),
        };
        h = mix(h, &[tag]);
        h = mix(h, &extra.to_le_bytes());
        h = mix(h, seg.name.as_bytes());
        out.push(h);
    }
    out
}

/// The key of the whole path.
pub fn path_hash(path: &[PathSeg]) -> u128 {
    prefix_hashes(path).last().copied().unwrap_or(SEED)
}

/// A readable one-line description for comments: `ReplicatedStorage.Remotes.Buy`.
pub fn describe(path: &[PathSeg], class: &str, name: &str) -> String {
    if path.is_empty() {
        return if class == "DataModel" { "game".into() } else { format!("{class} {name:?}") };
    }
    let mut s = String::new();
    for (i, seg) in path.iter().enumerate() {
        if i > 0 {
            s.push('.');
        }
        if matches!(seg.via, SegVia::NilParent) {
            s.push_str("(nil)");
            s.push('.');
        }
        s.push_str(&seg.name);
    }
    s
}
