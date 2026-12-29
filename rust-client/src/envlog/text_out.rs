//! The plain-text view (DESIGN §8: 16 MiB cap). Pure.
//!
//! Skeleton version: one line per event. Owned by the reconstructor builder (#2).
use super::model::EnvLog;

pub const MAX_TEXT: usize = 16 << 20;

pub fn render(log: &EnvLog) -> String {
    let mut out = format!("Rove env log: {} ({} events)\n", log.script.name, log.events.len());
    for e in log.events.iter().chain(log.tail.iter()) {
        let kind = serde_json::to_string(&e.kind).unwrap_or_default();
        out.push_str(&format!("#{} t{} L{} {}\n", e.seq, e.tid, e.caller.line, kind));
        if out.len() > MAX_TEXT {
            out.push_str("-- cut: text export cap\n");
            break;
        }
    }
    out
}
