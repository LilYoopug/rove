//! What the client knows about a StreamingEnabled world's regions, and the report a
//! Roblox client sends about how much of it the server may stream.
//!
//! The client reports its streaming capacity with `ClientQuotaStreamUpdateItem` (item 28;
//! 0.749 `sub_104DB9768` writes it through `sub_104DBF930`, 0.751 `sub_104EF55E8`): a
//! low-memory flag, an instance-quota delta and the largest region radius (64-stud
//! regions) it wants.
//!
//! - The quota is a rate. The server adds every delta to the quota it holds for the client
//!   (`sub_104F83428`) and budgets each streaming step from it (`sub_104F8E7D0`). While the
//!   quota is zero or less it streams nothing beyond its own `StreamingMinRadius`
//!   (`sub_104F8CFE8`): a client that never reports a quota sees that radius around its
//!   character and no other player's parts past it, whatever `StreamingTargetRadius` says.
//!   A client's first report is `DFIntClientInstanceQuotaInitial` (2000 in 0.749 and 0.751,
//!   and Roblox's client settings do not override it; reason `QuotaInitialValueCount`), sent
//!   as soon as streaming runs; a client short of memory takes its quota back
//!   (`QuotaNotEnoughMemoryFirstLowCount`).
//! - The server clamps every focus to the reported radius (never below its own minimum) and
//!   shrinks it at once when the flag says memory is low. The first report carries `0x7FFF`
//!   (no cap). From the next one on (the client reports at most every 0.125 s) the radius is
//!   the one the client's performance control holds, its "Streaming Distance":
//!   `StreamingTargetRadius` in whole regions (`sub_1050A431C` rounds the target down to
//!   64 studs, `sub_1050940D4` hands it over, `sub_1050A404C` lowers the cap to it and
//!   `sub_105093DC8` reports the smaller of the two), so a client on a fast device sends a
//!   second report with no quota change and that radius. Every capture of a real 0.751
//!   client that holds its first report (nine, 19 to 21 December; the five that name their
//!   place are Crossroads, target 400 studs) has `+2000, 0x7FFF` and then radius 6, 0.1 to
//!   0.9 s later. A target under one region leaves the cap at `0x7FFF`.
//!
//! Rove reports the initial quota and no cap once the first region arrives, then the target
//! radius once it knows it (`ROVE_STREAM_QUOTA`, 0 to 1000000, replaces the quota; 0 reports
//! none, the old behaviour), and reports like a low-memory client in two cases:
//! - the AFK profile (`ROVE_AFK=1`, `--afk`): low memory from the first streamed region,
//!   radius 1 and no quota, so the server streams only its minimum radius around the character;
//! - a streaming memory budget (`ROVE_STREAM_MEMORY_MB`): while the process is over it the
//!   quota is taken back and the radius halves; once well under it the quota returns and the
//!   radius grows back one region at a time, the way the client widens its radius only after
//!   memory allows (`sub_104F68520`).
//!
//! Not modelled: after stream data has been read the client recomputes the quota from its
//! own frame timings (`QuotaFractionProcessTimeCount`, 1 to `DFIntClientInstanceQuotaCap`:
//! 10000 in the binary, 1000000 in Roblox's client settings of December 2026) whenever
//! stream data is more than `StreamQuotaMinDataPercent` (10%) of the packets it processed;
//! below that share the quota stays where it is. A fast client so reaches a higher rate
//! than the initial one; the regions it ends up with are the same.

use serde_json::{json, Value};

use std::time::{Duration, Instant};

/// The client's "no cap" radius.
pub(crate) const NO_REGION_CAP: u16 = 0x7FFF;
/// `DFIntClientInstanceQuotaInitial`: the instance quota a client reports first.
pub(crate) const INSTANCE_QUOTA_INITIAL: i32 = 2000;
/// `DFIntClientInstanceQuotaCap` as Roblox's client settings give it: the largest quota a
/// client ever reports.
const INSTANCE_QUOTA_CAP: i32 = 1_000_000;
/// The client reports at most this often (`sub_104EF55E8` runs every 0.125 s).
const REPORT_INTERVAL: Duration = Duration::from_millis(125);
/// How often the memory budget is checked.
const BUDGET_INTERVAL: Duration = Duration::from_secs(1);
/// How long memory must stay low before the radius grows by one region.
const GROW_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamProfile {
    Normal,
    Afk,
}

impl StreamProfile {
    pub(crate) fn from_env() -> Self {
        if std::env::var("ROVE_AFK").as_deref() == Ok("1") {
            Self::Afk
        } else {
            Self::Normal
        }
    }
}

#[derive(Debug)]
pub(crate) struct StreamingState {
    profile: StreamProfile,
    budget_bytes: Option<u64>,
    last_info: Option<([i32; 3], i32, u32)>,
    stream_regions: u64,
    info_items: u64,
    /// The radius cap Rove reports (regions) and whether it reports low memory.
    cap: u16,
    memory_low: bool,
    /// The instance quota Rove reports while memory allows.
    quota: i32,
    /// What the server holds: the sum of the deltas sent so far.
    quota_granted: i32,
    /// The radius the client's performance control holds, in regions: `StreamingTargetRadius`
    /// in whole regions, `NO_REGION_CAP` under one region; `None` until the Workspace has it.
    target_cap: Option<u16>,
    sent: Option<(bool, u16, i32)>,
    last_sent: Option<Instant>,
    capacity_updates: u64,
    last_check: Option<Instant>,
    last_grow: Option<Instant>,
    last_rss: Option<u64>,
    extended: bool,
}

impl StreamingState {
    pub(crate) fn memory_low(&self) -> bool {
        self.memory_low || self.profile == StreamProfile::Afk
    }

    pub(crate) fn new(profile: StreamProfile) -> Self {
        let budget_bytes = std::env::var("ROVE_STREAM_MEMORY_MB")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|mb| *mb > 0)
            .map(|mb| mb * 1_000_000);
        Self {
            profile,
            budget_bytes,
            last_info: None,
            stream_regions: 0,
            info_items: 0,
            cap: NO_REGION_CAP,
            memory_low: false,
            quota: std::env::var("ROVE_STREAM_QUOTA")
                .ok()
                .and_then(|value| value.trim().parse::<i32>().ok())
                .map_or(INSTANCE_QUOTA_INITIAL, |quota| quota.clamp(0, INSTANCE_QUOTA_CAP)),
            quota_granted: 0,
            target_cap: None,
            sent: None,
            last_sent: None,
            capacity_updates: 0,
            last_check: None,
            last_grow: None,
            last_rss: None,
            extended: std::env::var("ROVE_STREAM_CAPACITY_EXTENDED").as_deref() == Ok("1"),
        }
    }

    /// Any region record seen (stream data, streaming info or pin).
    pub(crate) fn has_regions(&self) -> bool {
        self.stream_regions != 0 || self.info_items != 0
    }

    /// True while the world streams and its `StreamingTargetRadius` is not known yet.
    pub(crate) fn wants_target_radius(&self) -> bool {
        self.target_cap.is_none() && self.has_regions()
    }

    /// `Workspace.StreamingTargetRadius` as the server replicated it, in studs. The client
    /// divides it by 64 rounding toward zero; under one region its cap stays `0x7FFF`.
    pub(crate) fn set_target_radius(&mut self, studs: f64) {
        if !studs.is_finite() {
            return;
        }
        let regions = (studs / 64.0).trunc();
        self.target_cap = Some(if regions >= 1.0 && regions < f64::from(NO_REGION_CAP) {
            regions as u16
        } else {
            NO_REGION_CAP
        });
    }

    /// Record the regions of one committed packet. Returns how many records it held.
    pub(crate) fn observe<'a>(&mut self, regions: impl IntoIterator<Item = &'a Value>) -> usize {
        let mut count = 0;
        for region in regions {
            count += 1;
            let Some(cell) = cell_of(&region["coordinate"]) else {
                continue;
            };
            if let Some(radius) = region["radius"].as_i64() {
                self.info_items += 1;
                let radius = radius.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                let version = region["version"].as_u64().unwrap_or(0) as u32;
                self.last_info = Some((cell, radius, version));
            } else {
                self.stream_regions += 1;
            }
        }
        count
    }

    /// The capacity report to send now, if it changed. `rss` is the process RSS when known.
    pub(crate) fn capacity_update(&mut self, now: Instant, rss: impl FnOnce() -> Option<u64>) -> Option<Vec<u8>> {
        if !self.has_regions() || self.last_sent.is_some_and(|at| now.duration_since(at) < REPORT_INTERVAL) {
            return None;
        }
        match (self.profile, self.budget_bytes) {
            (StreamProfile::Afk, _) => {
                self.memory_low = true;
                self.cap = 1;
            }
            (StreamProfile::Normal, Some(budget)) => {
                if self.last_check.is_none_or(|at| now.duration_since(at) >= BUDGET_INTERVAL) {
                    self.last_check = Some(now);
                    if let Some(used) = rss() {
                        self.last_rss = Some(used);
                        self.step_budget(now, used, budget);
                    }
                }
            }
            (StreamProfile::Normal, None) => {}
        }
        // A client short of memory holds no quota; otherwise the server keeps the initial one.
        let quota = if self.memory_low { 0 } else { self.quota };
        // The first report goes out before the performance control has a radius; every later
        // one reports the smaller of the two caps.
        let radius = match (self.sent, self.target_cap) {
            (Some(_), Some(target)) => self.cap.min(target),
            _ => self.cap,
        };
        let report = (self.memory_low, radius, quota);
        if self.sent == Some(report) || (self.sent.is_none() && report == (false, NO_REGION_CAP, 0)) {
            return None;
        }
        let delta = quota - self.quota_granted;
        self.quota_granted = quota;
        self.sent = Some(report);
        self.last_sent = Some(now);
        self.capacity_updates += 1;
        Some(if self.extended {
            rove_client_core::replication_out::client_stream_capacity_update_extended(
                self.memory_low, delta, radius, 0, 0,
            )
        } else {
            rove_client_core::replication_out::client_stream_capacity_update(
                u8::from(self.memory_low),
                delta,
                radius,
            )
        })
    }

    fn step_budget(&mut self, now: Instant, used: u64, budget: u64) {
        let server_radius = self
            .last_info
            .map(|(_, radius, _)| radius.clamp(1, i32::from(NO_REGION_CAP) - 1) as u16);
        if used > budget {
            let current = if self.cap == NO_REGION_CAP {
                server_radius.unwrap_or(16)
            } else {
                self.cap
            };
            self.cap = (current / 2).max(1);
            self.memory_low = true;
            self.last_grow = Some(now);
        } else if used < budget - budget / 5 && self.cap != NO_REGION_CAP {
            self.memory_low = false;
            if self.last_grow.is_none_or(|at| now.duration_since(at) >= GROW_INTERVAL) {
                self.last_grow = Some(now);
                self.cap += 1;
                if server_radius.is_none_or(|radius| self.cap > radius) {
                    self.cap = NO_REGION_CAP;
                }
            }
        }
    }

    pub(crate) fn report(&self) -> Value {
        json!({
            "profile": match self.profile { StreamProfile::Normal => "normal", StreamProfile::Afk => "afk" },
            "stream_regions_received": self.stream_regions,
            "streaming_info_items": self.info_items,
            "server_radius": self.last_info.map(|(_, radius, _)| radius),
            "server_center": self.last_info.map(|(center, _, _)| center),
            "reported_max_regions": self.sent.map(|(_, cap, _)| cap),
            "reported_memory_low": self.sent.map(|(low, _, _)| low),
            "reported_instance_quota": self.sent.map(|(_, _, quota)| quota),
            "target_regions": self.target_cap,
            "capacity_updates_sent": self.capacity_updates,
            "memory_budget_mb": self.budget_bytes.map(|bytes| bytes / 1_000_000),
            "last_rss_mb": self.last_rss.map(|bytes| bytes / 1_000_000),
        })
    }
}

fn cell_of(value: &Value) -> Option<[i32; 3]> {
    let values = value.as_array().filter(|values| values.len() == 3)?;
    let mut cell = [0i32; 3];
    for (slot, value) in cell.iter_mut().zip(values) {
        *slot = i32::try_from(value.as_i64()?).ok()?;
    }
    Some(cell)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_with_memory_reports_the_initial_instance_quota_once_streaming_starts() {
        let mut state = StreamingState::new(StreamProfile::Normal);
        let now = Instant::now();
        assert_eq!(state.capacity_update(now, || None), None, "not a streaming world yet");
        assert_eq!(state.report()["reported_instance_quota"], Value::Null);
        // The first streamed region: quota +2000 (`DFIntClientInstanceQuotaInitial`), no low-memory
        // flag, no radius cap. Without it the server never streams past its minimum radius.
        state.observe([&json!({"flags":0,"coordinate":[-2,0,2]})]);
        assert_eq!(
            state.capacity_update(now, || None),
            Some(vec![131, 28, 0, 0xD0, 0x07, 0, 0, 0xFF, 0x7F, 0])
        );
        assert_eq!(state.capacity_update(now, || None), None, "sent once");
        state.observe([&json!({"coordinate":[-2,0,2],"radius":1,"version":0})]);
        assert_eq!(state.capacity_update(now + Duration::from_secs(30), || None), None, "nothing changed");
        let report = state.report();
        assert_eq!(report["reported_instance_quota"], INSTANCE_QUOTA_INITIAL);
        assert_eq!(report["reported_max_regions"], NO_REGION_CAP);
        assert_eq!(report["reported_memory_low"], false);
        assert_eq!(report["capacity_updates_sent"], 1);
    }

    #[test]
    fn after_the_first_report_the_radius_is_the_target_radius_in_whole_regions() {
        // A real 0.751 client in Crossroads (StreamingTargetRadius 400): `+2000, 0x7FFF`, then
        // `+0, 6` on a later tick (rolog captures of 19 to 21 December).
        let mut state = StreamingState::new(StreamProfile::Normal);
        let start = Instant::now();
        assert!(!state.wants_target_radius(), "not a streaming world yet");
        state.observe([&json!({"flags":0,"coordinate":[2,0,1]})]);
        assert!(state.wants_target_radius());
        state.set_target_radius(400.0);
        assert!(!state.wants_target_radius());
        assert_eq!(
            state.capacity_update(start, || None),
            Some(vec![131, 28, 0, 0xD0, 0x07, 0, 0, 0xFF, 0x7F, 0]),
            "the first report: the initial quota and no cap"
        );
        let soon = start + Duration::from_millis(100);
        assert_eq!(state.capacity_update(soon, || None), None, "at most one report per 0.125 s");
        let tick = start + Duration::from_millis(130);
        assert_eq!(
            state.capacity_update(tick, || None),
            Some(vec![131, 28, 0, 0, 0, 0, 0, 6, 0, 0]),
            "no quota change and 400 studs in whole regions"
        );
        assert_eq!(state.capacity_update(tick + Duration::from_secs(30), || None), None, "then nothing changes");
        let report = state.report();
        assert_eq!(report["reported_max_regions"], 6);
        assert_eq!(report["reported_instance_quota"], INSTANCE_QUOTA_INITIAL);
        assert_eq!(report["target_regions"], 6);
        assert_eq!(report["capacity_updates_sent"], 2);

        // Under one region the cap stays 0x7FFF; the AFK radius 1 is already the smaller one.
        let mut small = StreamingState::new(StreamProfile::Normal);
        small.observe([&json!({"flags":0,"coordinate":[0,0,0]})]);
        small.set_target_radius(63.0);
        assert!(small.capacity_update(start, || None).is_some());
        assert_eq!(small.capacity_update(tick, || None), None, "a 63-stud target leaves no cap");
        assert_eq!(small.report()["reported_max_regions"], NO_REGION_CAP);
        let mut afk = StreamingState::new(StreamProfile::Afk);
        afk.observe([&json!({"flags":0,"coordinate":[0,0,0]})]);
        afk.set_target_radius(1024.0);
        assert_eq!(afk.capacity_update(start, || None), Some(vec![131, 28, 1, 0, 0, 0, 0, 1, 0, 0]));
        assert_eq!(afk.capacity_update(tick, || None), None, "radius 1 is below 16 regions");

        // A memory budget's cap and the target: the smaller one is reported.
        let mut budget = StreamingState::new(StreamProfile::Normal);
        budget.budget_bytes = Some(100_000_000);
        budget.observe([&json!({"coordinate":[0,0,0],"radius":4,"version":0})]);
        budget.set_target_radius(1024.0);
        assert!(budget.capacity_update(start, || Some(50_000_000)).is_some());
        assert_eq!(
            budget.capacity_update(tick, || Some(50_000_000)),
            Some(vec![131, 28, 0, 0, 0, 0, 0, 16, 0, 0]),
            "under budget: the target's 16 regions"
        );
        let t = start + Duration::from_secs(1);
        assert_eq!(
            budget.capacity_update(t, || Some(120_000_000)),
            Some(vec![131, 28, 1, 0x30, 0xF8, 0xFF, 0xFF, 2, 0, 0]),
            "over budget: half the server's radius of 4"
        );
    }

    #[test]
    fn afk_reports_low_memory_and_the_smallest_radius_once_streaming_starts() {
        let mut state = StreamingState::new(StreamProfile::Afk);
        let now = Instant::now();
        assert_eq!(state.capacity_update(now, || None), None, "not a streaming world yet");
        state.observe([&json!({"coordinate":[0,0,0],"radius":16,"version":0})]);
        // No quota: the server stays at its minimum radius.
        assert_eq!(state.capacity_update(now, || None), Some(vec![131, 28, 1, 0, 0, 0, 0, 1, 0, 0]));
        assert_eq!(state.capacity_update(now, || None), None, "sent once");
        assert_eq!(state.report()["reported_max_regions"], 1);
        assert_eq!(state.report()["reported_instance_quota"], 0);
    }

    #[test]
    fn budget_takes_the_quota_back_and_halves_the_radius_over_budget_and_restores_them_slowly() {
        let mut state = StreamingState::new(StreamProfile::Normal);
        state.budget_bytes = Some(100_000_000);
        let start = Instant::now();
        state.observe([&json!({"coordinate":[0,0,0],"radius":16,"version":0})]);
        assert_eq!(
            state.capacity_update(start, || Some(50_000_000)),
            Some(vec![131, 28, 0, 0xD0, 0x07, 0, 0, 0xFF, 0x7F, 0]),
            "under budget: the initial quota, no cap"
        );
        let t = start + Duration::from_secs(1);
        assert_eq!(
            state.capacity_update(t, || Some(120_000_000)),
            Some(vec![131, 28, 1, 0x30, 0xF8, 0xFF, 0xFF, 8, 0, 0]),
            "over budget: quota -2000, half the server's radius"
        );
        let t = t + Duration::from_secs(1);
        assert_eq!(state.capacity_update(t, || Some(120_000_000)), Some(vec![131, 28, 1, 0, 0, 0, 0, 4, 0, 0]));
        let t = t + Duration::from_secs(1);
        assert_eq!(state.capacity_update(t, || Some(90_000_000)), None, "between 80% and 100%: hold");
        let t = t + Duration::from_secs(5);
        assert_eq!(
            state.capacity_update(t, || Some(50_000_000)),
            Some(vec![131, 28, 0, 0xD0, 0x07, 0, 0, 5, 0, 0]),
            "well under budget: the quota returns and the radius grows by one"
        );
        let t = t + Duration::from_secs(1);
        assert_eq!(state.capacity_update(t, || Some(50_000_000)), None, "grows once per interval");
        let mut t = t;
        for _ in 0..12 {
            t += Duration::from_secs(5);
            state.capacity_update(t, || Some(50_000_000));
        }
        assert_eq!(state.report()["reported_max_regions"], NO_REGION_CAP);
        assert_eq!(state.report()["reported_memory_low"], false);
        assert_eq!(state.report()["reported_instance_quota"], INSTANCE_QUOTA_INITIAL);
    }
}
