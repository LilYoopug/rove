//! The JSON export (DESIGN §8: 64 MiB cap). Pure; serde, pretty, stable key order.
use super::model::{CutInfo, EnvLog};

pub const MAX_JSON: usize = 64 << 20;

pub fn render(log: &EnvLog) -> String {
    let compact = serde_json::to_string(log).unwrap_or_else(|e| format!("{{\"error\":{:?}}}", e.to_string()));
    if compact.len() <= MAX_JSON {
        return compact;
    }
    // Over the cap: keep a prefix of the events (cut at a seq boundary) and
    // say so; the timeline and the .lua are not affected (§8).
    let per_event = compact.len() / (log.events.len() + log.tail.len() + log.flagged_after_cut.len()).max(1);
    let mut keep = (MAX_JSON / per_event.max(1)).min(log.events.len()) * 9 / 10;
    loop {
        let mut cut = log.clone();
        let at = cut.events.get(keep).map(|e| e.seq);
        cut.events.truncate(keep);
        cut.tail.clear();
        let c = cut.cut.get_or_insert_with(|| CutInfo { at_seq: at.unwrap_or(0), at_t_us: 0, reason: String::new(), kept: keep as u64, total: (log.events.len() + log.tail.len()) as u64, top_after: Vec::new() });
        c.reason = format!("json export cap (64 MiB): {} events exported", keep);
        let text = serde_json::to_string(&cut).unwrap_or_default();
        if text.len() <= MAX_JSON || keep == 0 {
            return text;
        }
        keep = keep * 3 / 4;
    }
}

pub fn parse(text: &str) -> Result<EnvLog, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envlog::{builder::EnvLogBuilder, model::*};

    #[test]
    fn a_log_round_trips() {
        let mut b = EnvLogBuilder::new("el_test".into(), ScriptInfo { name: "a.lua".into(), size: 1, sha256: "00".into(), source_shown: true }, ModeInfo::Sandbox { allow_network: false, fake_status: 200 }, Caps::default());
        b.push(Event { seq: 0, t_us: 1, tid: 1, cat: Category::Other, caller: Caller::default(), kind: EventKind::GlobalRead { name: "x".into(), value: Value::num(-0.0) }, flags: vec![], note: None, waited_us: None, errored: None });
        let log = b.finish(RunStateKind::Ended { reason: "stopped".into() });
        let text = render(&log);
        let back = parse(&text).unwrap();
        assert_eq!(render(&back), text);
        assert_eq!(back.events[0].cat, Category::Globals);
    }
}
