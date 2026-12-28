//! Test-only checks that the rig posing fast paths answer bit for bit what
//! the paths they replaced answer. Every read a test makes through them runs
//! the old path beside the new one and asserts the same result; `count` shows
//! how many reads a test checked.
use serde_json::Value as Json;
use std::sync::atomic::{AtomicU64, Ordering};

static CHECKS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// `split`: a part frame read that took the split-observation branch.
const LABELS: [&str; 4] = ["pose_property", "frame", "independent", "split"];

thread_local! {
    static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether reads on this thread check the old path (all but the benchmark).
pub(crate) fn checking() -> bool {
    !OFF.with(std::cell::Cell::get)
}

/// Run `f` without the checks, to time the new path alone.
pub(crate) fn unchecked<T>(f: impl FnOnce() -> T) -> T {
    OFF.with(|off| off.set(true));
    let out = f();
    OFF.with(|off| off.set(false));
    out
}

pub(crate) fn note(label: &str) {
    if let Some(i) = LABELS.iter().position(|l| *l == label) {
        CHECKS[i].fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn count(label: &str) -> u64 {
    LABELS.iter().position(|l| *l == label).map_or(0, |i| CHECKS[i].load(Ordering::Relaxed))
}

/// JSON equality with numbers compared by their bits (so -0.0 is not 0.0).
pub(crate) fn same_json(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => match (x.as_f64(), y.as_f64()) {
            _ if x.is_f64() != y.is_f64() => false,
            (Some(p), Some(q)) if x.is_f64() => p.to_bits() == q.to_bits(),
            _ => x == y,
        },
        (Json::Array(x), Json::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_json(p, q)),
        (Json::Object(x), Json::Object(y)) => x.len() == y.len()
            && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w))),
        _ => a == b,
    }
}

pub(crate) fn same_frame(pa: &[f64; 3], ra: &[f64; 9], pb: &[f64; 3], rb: &[f64; 9]) -> bool {
    pa.iter().chain(ra).zip(pb.iter().chain(rb)).all(|(x, y)| x.to_bits() == y.to_bits())
}
