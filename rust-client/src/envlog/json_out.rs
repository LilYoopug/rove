//! The JSON export (DESIGN §8: 64 MiB cap). Pure; serde, pretty, stable key order.
use super::model::EnvLog;

pub const MAX_JSON: usize = 64 << 20;

pub fn render(log: &EnvLog) -> String {
    serde_json::to_string_pretty(log).unwrap_or_else(|e| format!("{{\"error\":{:?}}}", e.to_string()))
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
