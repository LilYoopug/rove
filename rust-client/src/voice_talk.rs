//! The talk state machine of voice send (pure: no I/O, the clock is passed in, so the
//! tests drive it with a fake clock). `rust_host::voice_listen` runs it on the VM thread
//! and carries out the steps it returns.
//!
//! ```text
//! Ready ─start(source)→ [unmute steps] Talking ─end→ Draining ─(queue empty + 200 ms)→ [mute steps] Ready
//! any ─stop / moderation / leave / error→ [mute steps, at once] Ready or Locked
//! Locked: refused for the rest of the VM (moderated, server-muted 3x in 10 min); banned
//!         and the rate limits / airtime carry over to the next VM of the same account
//!         in this worker (`Carry`), so a teleport resets neither
//! ```
//!
//! Transmission only ever starts from `start`, which the worker calls only for an explicit
//! user action (play a clip, push-to-talk pressed, or a `voice.play` call from a script the
//! user allowed). Nothing here starts on its own, queues, loops or replays.
use crate::voice_signal::MuteState;

/// The most one clip plays (30 s) plus slack for the queue.
pub const CLIP_HARD_MAX_MS: u64 = 30_500;
pub const PTT_MAX_MS: u64 = 60_000;
pub const PTT_IDLE_MS: u64 = 500;
pub const DRAIN_TAIL_MS: u64 = 200;
const DRAIN_GIVE_UP_MS: u64 = 1_500;
pub const MIN_TRANSITION_GAP_MS: u64 = 500;
const BUCKET_CAPACITY: f64 = 2.0;
const BUCKET_REFILL_PER_MS: f64 = 1.0 / 1000.0;
pub const AIRTIME_BUDGET_MS: u64 = 120_000;
pub const AIRTIME_WINDOW_MS: u64 = 600_000;
const SERVER_MUTE_LOCK_COUNT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Clip,
    Ptt,
    Script,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Clip => "clip",
            Source::Ptt => "ptt",
            Source::Script => "script",
        }
    }
}

/// One thing the worker does for a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The publisher track's enabled flag (publisher pause/resume; real vtable +352).
    SendEnabled(bool),
    /// `PublishStateChange(muteState, sessionId)` to RCC.
    PublishStateChange(MuteState),
    /// `VoiceChatPlayerMuteStateChangedClientToServer(muteState)`.
    MuteStateChanged(MuteState),
    /// LocalPlayer's default AudioDeviceInput `Muted`.
    DeviceMuted(bool),
    /// The engine's microphone switch.
    Capture(bool),
    /// Drop everything queued for the microphone.
    ClearPcm,
}

/// The kinds of steps, in the order a transition runs them. One table each, so a
/// ground-truth capture of the real client (DESIGN §5.3, C1) can reorder them here
/// without touching the logic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    SendEnabled,
    PublishStateChange,
    MuteStateChanged,
    DeviceMuted,
    Capture,
}

/// Unmute: publisher resume, the two RCC events, the device, then the microphone.
pub const UNMUTE_STEPS: &[StepKind] = &[StepKind::SendEnabled, StepKind::PublishStateChange, StepKind::MuteStateChanged, StepKind::DeviceMuted, StepKind::Capture];
/// Mute: the microphone goes off first (queue dropped), then the rest.
pub const MUTE_STEPS: &[StepKind] = &[StepKind::Capture, StepKind::SendEnabled, StepKind::PublishStateChange, StepKind::MuteStateChanged, StepKind::DeviceMuted];

pub fn steps(unmute: bool) -> Vec<Step> {
    let mute = if unmute { MuteState::Unmuted } else { MuteState::Muted };
    let mut out = Vec::new();
    for k in if unmute { UNMUTE_STEPS } else { MUTE_STEPS } {
        match k {
            StepKind::SendEnabled => out.push(Step::SendEnabled(unmute)),
            StepKind::PublishStateChange => out.push(Step::PublishStateChange(mute)),
            StepKind::MuteStateChanged => out.push(Step::MuteStateChanged(mute)),
            StepKind::DeviceMuted => out.push(Step::DeviceMuted(!unmute)),
            StepKind::Capture if unmute => out.push(Step::Capture(true)),
            StepKind::Capture => {
                out.push(Step::ClearPcm);
                out.push(Step::Capture(false));
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
    pub retry_after_ms: Option<u64>,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Refusal { code, message: message.into(), retry_after_ms: None }
    }
    /// The live_reply error text: `<code>: <message>` plus ` retry_after_ms=N` (what rove-web reads).
    pub fn wire(&self) -> String {
        match self.retry_after_ms {
            Some(ms) => format!("{}: {} retry_after_ms={ms}", self.code, self.message),
            None => format!("{}: {}", self.code, self.message),
        }
    }
}

/// What the worker knows when a talk is asked for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Conditions {
    /// Feature, ROVE_VOICE=1 and an engine that can send.
    pub send_engine: bool,
    /// Roblox's own `isVoiceEnabled` (None before it answered).
    pub eligible: Option<bool>,
    /// Roblox's own `isBanned`.
    pub banned: bool,
    /// In voice with the publisher connected.
    pub connected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Done,
    Released,
    Idle,
    Max,
    Stopped,
    Moderated,
    Banned,
    ServerMuted,
    Left,
    Error,
    Airtime,
}

impl EndReason {
    pub fn name(self) -> &'static str {
        match self {
            EndReason::Done => "done",
            EndReason::Released => "released",
            EndReason::Idle => "idle",
            EndReason::Max => "max",
            EndReason::Stopped => "stopped",
            EndReason::Moderated => "moderated",
            EndReason::Banned => "banned",
            EndReason::ServerMuted => "server_muted",
            EndReason::Left => "left",
            EndReason::Error => "error",
            EndReason::Airtime => "airtime",
        }
    }
    /// Ends that let what is queued play out (with the 200 ms tail); the rest mute now.
    fn drains(self) -> bool {
        matches!(self, EndReason::Done | EndReason::Released | EndReason::Idle)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub talk_id: String,
    pub source: Source,
    pub clip: Option<String>,
    pub started_ms: u64,
    /// The clip's length (0 for push-to-talk).
    pub duration_ms: u32,
    pub max_ms: u64,
    pub played_ms: u64,
    base_frames: Option<u64>,
    draining: Option<(u64, EndReason)>,
}

impl Current {
    pub fn draining(&self) -> bool {
        self.draining.is_some()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TxEnd {
    pub talk_id: String,
    pub source: Source,
    pub played_ms: u64,
    pub reason: EndReason,
}

/// What the engine last said about the microphone queue.
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureReport {
    pub queued_ms: u32,
    pub sent_frames: u64,
}

#[derive(Debug)]
pub struct Talk {
    current: Option<Current>,
    locked: Option<&'static str>,
    server_muted: bool,
    server_mutes: Vec<u64>,
    tokens: f64,
    tokens_at: u64,
    last_transition: Option<u64>,
    /// Finished transmissions (start, end) within the airtime window.
    intervals: Vec<(u64, u64)>,
    pub scripts_may_talk: bool,
}

impl Default for Talk {
    fn default() -> Self {
        Talk { current: None, locked: None, server_muted: false, server_mutes: Vec::new(), tokens: BUCKET_CAPACITY, tokens_at: 0, last_transition: None, intervals: Vec::new(), scripts_may_talk: false }
    }
}

/// What outlives one VM (a teleport) for the same account in this worker: the transition
/// bucket, the airtime spent (the talk running at the time counts up to then) and a ban.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carry {
    tokens: f64,
    tokens_at: u64,
    last_transition: Option<u64>,
    intervals: Vec<(u64, u64)>,
    banned: bool,
}

impl Talk {
    /// The limits to hand to the next VM (see `Carry`).
    pub fn carry(&self, now: u64) -> Carry {
        let from = now.saturating_sub(AIRTIME_WINDOW_MS);
        let mut intervals: Vec<(u64, u64)> = self.intervals.iter().copied().filter(|(_, b)| *b > from).collect();
        let mut last_transition = self.last_transition;
        if let Some(c) = &self.current {
            intervals.push((c.started_ms, now));
            // The talk was cut by the VM going away: that is a transition too.
            last_transition = Some(now);
        }
        Carry { tokens: self.tokens, tokens_at: self.tokens_at, last_transition, intervals, banned: self.locked == Some("voice_banned") }
    }

    /// A new VM's talk state, starting from what the last one left (no talk, not muted).
    pub fn restore(c: Carry) -> Self {
        Talk {
            tokens: c.tokens,
            tokens_at: c.tokens_at,
            last_transition: c.last_transition,
            intervals: c.intervals,
            locked: c.banned.then_some("voice_banned"),
            ..Talk::default()
        }
    }

    pub fn current(&self) -> Option<&Current> {
        self.current.as_ref()
    }
    pub fn talking(&self) -> bool {
        self.current.is_some()
    }
    pub fn locked(&self) -> Option<&'static str> {
        self.locked
    }
    pub fn server_muted(&self) -> bool {
        self.server_muted
    }

    pub fn airtime_left(&self, now: u64) -> u64 {
        AIRTIME_BUDGET_MS.saturating_sub(self.airtime_used(now))
    }

    fn airtime_used(&self, now: u64) -> u64 {
        let from = now.saturating_sub(AIRTIME_WINDOW_MS);
        let mut used: u64 = self.intervals.iter().map(|(a, b)| b.saturating_sub((*a).max(from))).sum();
        if let Some(c) = &self.current {
            used += now.saturating_sub(c.started_ms.max(from));
        }
        used
    }

    /// How long until `need` ms of airtime is free again.
    fn airtime_retry(&self, now: u64, need: u64) -> u64 {
        let mut t = now;
        while self.airtime_left(t) < need && t < now + AIRTIME_WINDOW_MS {
            t += 1_000;
        }
        t - now
    }

    fn refill(&mut self, now: u64) {
        let dt = now.saturating_sub(self.tokens_at) as f64;
        self.tokens = (self.tokens + dt * BUCKET_REFILL_PER_MS).min(BUCKET_CAPACITY);
        self.tokens_at = now;
    }

    /// Start talking (an explicit user action). On success: the unmute steps.
    /// A push-to-talk re-press with the same talk id while it still talks is accepted as is
    /// (no steps).
    pub fn start(&mut self, now: u64, cond: Conditions, source: Source, talk_id: &str, clip: Option<(&str, u32)>, max_ms: u64) -> Result<Vec<Step>, Refusal> {
        if !cond.send_engine {
            return Err(Refusal::new("voice_unavailable", "This client can't send voice (it was not started with voice on, or this worker has no voice)"));
        }
        if cond.banned {
            self.locked = Some("voice_banned");
            return Err(Refusal::new("voice_banned", "Roblox has suspended voice chat on this account"));
        }
        if cond.eligible != Some(true) {
            return Err(Refusal::new("voice_not_eligible", "Roblox hasn't turned on voice chat for this account"));
        }
        if let Some(code) = self.locked {
            return Err(Refusal::new(if code == "voice_banned" { "voice_banned" } else { "voice_locked" }, "Voice is locked for the rest of this session (moderation)"));
        }
        if self.server_muted {
            return Err(Refusal::new("voice_locked", "The game server muted this player; wait until it unmutes you"));
        }
        if !cond.connected {
            return Err(Refusal::new("voice_not_connected", "Not in voice yet; try again once voice has connected"));
        }
        if let Some(c) = &self.current {
            if c.source == Source::Ptt && source == Source::Ptt && c.talk_id == talk_id && !c.draining() {
                return Ok(Vec::new());
            }
            return Err(Refusal::new("voice_busy", "This client is already talking"));
        }
        self.refill(now);
        if let Some(t) = self.last_transition {
            let since = now.saturating_sub(t);
            if since < MIN_TRANSITION_GAP_MS {
                return Err(Refusal { retry_after_ms: Some(MIN_TRANSITION_GAP_MS - since), ..Refusal::new("voice_rate_limited", "Too many mute changes; wait a moment") });
            }
        }
        if self.tokens < 1.0 {
            let wait = ((1.0 - self.tokens) / BUCKET_REFILL_PER_MS).ceil() as u64;
            return Err(Refusal { retry_after_ms: Some(wait.max(1)), ..Refusal::new("voice_rate_limited", "Too many mute changes; wait a moment") });
        }
        let need = clip.map(|(_, ms)| ms as u64).unwrap_or(1_000).max(1_000);
        let left = self.airtime_left(now);
        if left < need {
            return Err(Refusal {
                retry_after_ms: Some(self.airtime_retry(now, need)),
                ..Refusal::new("voice_airtime", format!("This client has talked for {} s in the last 10 minutes; the limit is {} s", (AIRTIME_BUDGET_MS - left) / 1000, AIRTIME_BUDGET_MS / 1000))
            });
        }
        self.tokens -= 1.0;
        self.last_transition = Some(now);
        let (clip_id, duration_ms) = match clip {
            Some((id, ms)) => (Some(id.to_owned()), ms),
            None => (None, 0),
        };
        let max = match source {
            Source::Ptt => max_ms.clamp(1, PTT_MAX_MS),
            _ => CLIP_HARD_MAX_MS,
        };
        self.current = Some(Current { talk_id: talk_id.to_owned(), source, clip: clip_id, started_ms: now, duration_ms, max_ms: max, played_ms: 0, base_frames: None, draining: None });
        Ok(steps(true))
    }

    /// End the current talk. Draining ends (done, released, idle) return None and finish
    /// in `tick`; the rest mute now.
    pub fn end(&mut self, now: u64, reason: EndReason) -> Option<(Vec<Step>, TxEnd)> {
        let c = self.current.as_mut()?;
        if reason.drains() {
            if c.draining.is_none() {
                c.draining = Some((now, reason));
            }
            return None;
        }
        Some(self.mute(now, reason))
    }

    fn mute(&mut self, now: u64, reason: EndReason) -> (Vec<Step>, TxEnd) {
        let c = self.current.take().expect("talking");
        self.intervals.push((c.started_ms, now));
        let from = now.saturating_sub(AIRTIME_WINDOW_MS);
        self.intervals.retain(|(_, b)| *b > from);
        self.last_transition = Some(now);
        (steps(false), TxEnd { talk_id: c.talk_id, source: c.source, played_ms: c.played_ms, reason })
    }

    /// Once a frame: progress, and every end condition. `capture`: the engine's latest
    /// report (None before one arrived); `last_frame_ms`: when push-to-talk audio last came.
    pub fn tick(&mut self, now: u64, capture: Option<CaptureReport>, last_frame_ms: u64) -> Option<(Vec<Step>, TxEnd)> {
        let used = self.airtime_used(now);
        let c = self.current.as_mut()?;
        if let Some(r) = capture {
            let base = *c.base_frames.get_or_insert(r.sent_frames);
            c.played_ms = r.sent_frames.saturating_sub(base) * 10;
        } else if c.source == Source::Ptt {
            c.played_ms = now.saturating_sub(c.started_ms);
        }
        let elapsed = now.saturating_sub(c.started_ms);
        let queued = capture.map(|r| r.queued_ms).unwrap_or(u32::MAX);
        if let Some((since, reason)) = c.draining {
            let waited = now.saturating_sub(since);
            if (queued == 0 && waited >= DRAIN_TAIL_MS) || waited >= DRAIN_GIVE_UP_MS {
                return Some(self.mute(now, reason));
            }
            return None;
        }
        if used >= AIRTIME_BUDGET_MS {
            return Some(self.mute(now, EndReason::Airtime));
        }
        if elapsed >= c.max_ms {
            return Some(self.mute(now, EndReason::Max));
        }
        match c.source {
            Source::Ptt => {
                if now.saturating_sub(last_frame_ms.max(c.started_ms)) >= PTT_IDLE_MS {
                    c.draining = Some((now, EndReason::Idle));
                }
            }
            Source::Clip | Source::Script => {
                // Done once every sample was fed (frames played cover the clip) and nothing waits.
                if queued == 0 && c.played_ms + 20 >= c.duration_ms as u64 {
                    c.draining = Some((now, EndReason::Done));
                }
            }
        }
        None
    }

    /// The server muted this player without being asked: mute now, refuse talks until it
    /// unmutes; three times in 10 minutes locks voice for the session.
    pub fn server_mute(&mut self, now: u64) -> Option<(Vec<Step>, TxEnd)> {
        self.server_muted = true;
        self.server_mutes.push(now);
        let from = now.saturating_sub(AIRTIME_WINDOW_MS);
        self.server_mutes.retain(|t| *t >= from);
        if self.server_mutes.len() >= SERVER_MUTE_LOCK_COUNT {
            self.locked.get_or_insert("voice_locked");
        }
        self.end(now, EndReason::ServerMuted)
    }

    pub fn server_unmute(&mut self) {
        self.server_muted = false;
    }

    /// Lock for the rest of the VM (`voice_banned` or `voice_locked`), muting now.
    pub fn lock(&mut self, now: u64, code: &'static str, reason: EndReason) -> Option<(Vec<Step>, TxEnd)> {
        if self.locked != Some("voice_banned") {
            self.locked = Some(code);
        }
        self.end(now, reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> Conditions {
        Conditions { send_engine: true, eligible: Some(true), banned: false, connected: true }
    }

    #[test]
    fn every_precondition_refuses_with_its_code() {
        let mut t = Talk::default();
        let code = |t: &mut Talk, c: Conditions| t.start(10_000, c, Source::Clip, "t_1", Some(("c_1", 2000)), 0).unwrap_err().code;
        assert_eq!(code(&mut t, Conditions { send_engine: false, ..ok() }), "voice_unavailable");
        assert_eq!(code(&mut t, Conditions { eligible: None, ..ok() }), "voice_not_eligible");
        assert_eq!(code(&mut t, Conditions { eligible: Some(false), ..ok() }), "voice_not_eligible");
        assert_eq!(code(&mut t, Conditions { connected: false, ..ok() }), "voice_not_connected");
        assert!(t.locked().is_none());
        assert_eq!(code(&mut t, Conditions { banned: true, ..ok() }), "voice_banned");
        // Banned locks: even a clean answer afterwards is refused.
        assert_eq!(code(&mut t, ok()), "voice_banned");
        let mut t = Talk::default();
        assert!(t.start(10_000, ok(), Source::Clip, "t_1", Some(("c_1", 2000)), 0).is_ok());
        assert_eq!(code(&mut t, ok()), "voice_busy");
    }

    #[test]
    fn transitions_are_debounced_and_bucketed() {
        let mut t = Talk::default();
        assert!(t.start(0, ok(), Source::Ptt, "a", None, 60_000).is_ok());
        assert!(t.end(10, EndReason::Stopped).is_some());
        // 500 ms after the last transition (the mute at 10).
        let r = t.start(300, ok(), Source::Ptt, "b", None, 60_000).unwrap_err();
        assert_eq!((r.code, r.retry_after_ms), ("voice_rate_limited", Some(210)));
        assert!(t.start(510, ok(), Source::Ptt, "b", None, 60_000).is_ok());
        t.end(511, EndReason::Stopped);
        // 2 tokens, 1 a second: every 500 ms works three times, the fourth waits.
        assert!(t.start(1_011, ok(), Source::Ptt, "c", None, 60_000).is_ok());
        t.end(1_012, EndReason::Stopped);
        let r = t.start(1_512, ok(), Source::Ptt, "d", None, 60_000).unwrap_err();
        assert_eq!(r.code, "voice_rate_limited");
        let wait = r.retry_after_ms.unwrap();
        assert!(wait > 0 && wait <= 1000, "{r:?}");
        assert!(t.start(1_512 + wait, ok(), Source::Ptt, "d", None, 60_000).is_ok());
        // Five rapid starts 120 ms apart: only the first gets through.
        let mut t = Talk::default();
        let mut through = 0;
        for i in 0..5u64 {
            let now = i * 120;
            if t.start(now, ok(), Source::Ptt, &format!("p{i}"), None, 60_000).is_ok() {
                through += 1;
                t.end(now + 1, EndReason::Stopped);
            }
        }
        assert_eq!(through, 1, "only one start within 500 ms windows");
    }

    #[test]
    fn transitions_run_the_real_clients_order() {
        let mut t = Talk::default();
        let s = t.start(0, ok(), Source::Clip, "t", Some(("c", 1000)), 0).unwrap();
        assert_eq!(
            s,
            vec![Step::SendEnabled(true), Step::PublishStateChange(MuteState::Unmuted), Step::MuteStateChanged(MuteState::Unmuted), Step::DeviceMuted(false), Step::Capture(true)]
        );
        let (m, end) = t.end(5, EndReason::Stopped).unwrap();
        assert_eq!(
            m,
            vec![Step::ClearPcm, Step::Capture(false), Step::SendEnabled(false), Step::PublishStateChange(MuteState::Muted), Step::MuteStateChanged(MuteState::Muted), Step::DeviceMuted(true)]
        );
        assert_eq!(end.reason, EndReason::Stopped);
    }

    #[test]
    fn a_clip_ends_once_played_then_drains_200ms() {
        let mut t = Talk::default();
        t.start(0, ok(), Source::Clip, "t", Some(("c", 1000)), 0).unwrap();
        // The first report sets the frame base; the queue still holds the clip.
        assert!(t.tick(50, Some(CaptureReport { queued_ms: 990, sent_frames: 100 }), 0).is_none());
        // A report before the clip was queued (queued 0, nothing played) is not "done".
        assert!(t.tick(60, Some(CaptureReport { queued_ms: 0, sent_frames: 101 }), 0).is_none());
        assert!(!t.current().unwrap().draining());
        assert!(t.tick(1_050, Some(CaptureReport { queued_ms: 0, sent_frames: 200 }), 0).is_none());
        assert!(t.current().unwrap().draining());
        assert!(t.tick(1_200, Some(CaptureReport { queued_ms: 0, sent_frames: 215 }), 0).is_none());
        let (steps, end) = t.tick(1_250, Some(CaptureReport { queued_ms: 0, sent_frames: 220 }), 0).unwrap();
        assert_eq!((end.reason, end.played_ms), (EndReason::Done, 1200));
        assert!(steps.contains(&Step::MuteStateChanged(MuteState::Muted)));
        assert!(!t.talking());
    }

    #[test]
    fn push_to_talk_ends_on_release_idle_and_max() {
        let mut t = Talk::default();
        t.start(0, ok(), Source::Ptt, "p", None, 60_000).unwrap();
        // Re-press with the same id is fine and changes nothing.
        assert_eq!(t.start(100, ok(), Source::Ptt, "p", None, 60_000), Ok(vec![]));
        assert!(t.tick(400, None, 380).is_none());
        // 500 ms without frames: drains, then mutes after the 200 ms tail.
        assert!(t.tick(900, Some(CaptureReport { queued_ms: 0, sent_frames: 0 }), 380).is_none());
        assert!(t.current().unwrap().draining());
        let (_, e) = t.tick(1_100, Some(CaptureReport { queued_ms: 0, sent_frames: 0 }), 380).unwrap();
        assert_eq!(e.reason, EndReason::Idle);
        // Release drains the 400 ms the queue may hold.
        t.start(2_000, ok(), Source::Ptt, "q", None, 60_000).unwrap();
        assert!(t.end(2_500, EndReason::Released).is_none());
        assert!(t.tick(2_600, Some(CaptureReport { queued_ms: 300, sent_frames: 50 }), 2_490).is_none());
        let (_, e) = t.tick(2_800, Some(CaptureReport { queued_ms: 0, sent_frames: 80 }), 2_490).unwrap();
        assert_eq!(e.reason, EndReason::Released);
        // Max: the requested cap (never above 60 s).
        t.start(4_000, ok(), Source::Ptt, "r", None, 1_000_000).unwrap();
        assert_eq!(t.current().unwrap().max_ms, PTT_MAX_MS);
        let mut last = None;
        for ms in (4_000..=64_000).step_by(100) {
            if let Some(x) = t.tick(ms, None, ms) {
                last = Some((ms, x.1.reason));
                break;
            }
        }
        assert_eq!(last, Some((64_000, EndReason::Max)));
    }

    #[test]
    fn stop_is_immediate_even_while_draining() {
        let mut t = Talk::default();
        t.start(0, ok(), Source::Clip, "t", Some(("c", 5000)), 0).unwrap();
        assert!(t.end(100, EndReason::Released).is_none());
        let (s, e) = t.end(120, EndReason::Stopped).unwrap();
        assert_eq!(e.reason, EndReason::Stopped);
        assert_eq!(s[0], Step::ClearPcm);
        assert!(t.end(130, EndReason::Stopped).is_none(), "nothing to stop");
    }

    #[test]
    fn airtime_is_120s_per_10_minutes() {
        let mut t = Talk::default();
        let mut now = 0;
        for i in 0..4 {
            t.start(now, ok(), Source::Clip, &format!("t{i}"), Some(("c", 30_000)), 0).unwrap();
            now += 30_000;
            t.end(now, EndReason::Stopped).unwrap();
            now += 1_000;
        }
        assert_eq!(t.airtime_left(now), 0);
        let r = t.start(now, ok(), Source::Clip, "t5", Some(("c", 2_000)), 0).unwrap_err();
        assert_eq!(r.code, "voice_airtime");
        // The first 30 s talk leaves the window 10 minutes after it ended.
        let wait = r.retry_after_ms.unwrap();
        assert!(wait <= 600_000 && wait >= 400_000, "{wait}");
        assert!(t.start(now + wait, ok(), Source::Clip, "t5", Some(("c", 2_000)), 0).is_ok());
        // A talk running into the budget is cut.
        let mut t = Talk::default();
        t.start(0, ok(), Source::Ptt, "a", None, 60_000).unwrap();
        t.end(40_000, EndReason::Stopped);
        t.start(41_000, ok(), Source::Ptt, "b", None, 60_000).unwrap();
        t.end(81_000, EndReason::Stopped);
        t.start(82_000, ok(), Source::Ptt, "c", None, 60_000).unwrap();
        let mut cut = None;
        for ms in (82_000..150_000).step_by(100) {
            if let Some((_, e)) = t.tick(ms, None, ms) {
                cut = Some((ms, e.reason));
                break;
            }
        }
        assert_eq!(cut, Some((122_000, EndReason::Airtime)));
    }

    #[test]
    fn server_mutes_and_locks() {
        let mut t = Talk::default();
        t.start(0, ok(), Source::Ptt, "a", None, 60_000).unwrap();
        let (s, e) = t.server_mute(100).unwrap();
        assert_eq!(e.reason, EndReason::ServerMuted);
        assert!(s.contains(&Step::Capture(false)));
        assert_eq!(t.start(2_000, ok(), Source::Ptt, "b", None, 60_000).unwrap_err().code, "voice_locked");
        t.server_unmute();
        assert!(t.start(2_000, ok(), Source::Ptt, "b", None, 60_000).is_ok());
        t.server_mute(3_000);
        t.server_unmute();
        t.server_mute(4_000);
        t.server_unmute();
        assert_eq!(t.locked(), Some("voice_locked"));
        assert_eq!(t.start(9_000, ok(), Source::Ptt, "c", None, 60_000).unwrap_err().code, "voice_locked");
        let mut t = Talk::default();
        t.start(0, ok(), Source::Clip, "a", Some(("c", 3000)), 0).unwrap();
        let (_, e) = t.lock(10, "voice_locked", EndReason::Moderated).unwrap();
        assert_eq!(e.reason, EndReason::Moderated);
        assert_eq!(t.locked(), Some("voice_locked"));
    }

    #[test]
    fn limits_and_a_ban_carry_over_to_the_next_vm() {
        let mut t = Talk::default();
        t.start(0, ok(), Source::Clip, "a", Some(("c", 30_000)), 0).unwrap();
        t.end(30_000, EndReason::Stopped);
        t.start(31_000, ok(), Source::Clip, "b", Some(("c", 30_000)), 0).unwrap();
        t.end(61_000, EndReason::Stopped);
        t.start(62_000, ok(), Source::Ptt, "c", None, 60_000).unwrap();
        // The VM goes away 50 s into push-to-talk (a teleport): 110 s are spent.
        let mut n = Talk::restore(t.carry(112_000));
        assert!(!n.talking());
        assert_eq!(n.airtime_left(112_000), 10_000);
        assert_eq!(n.start(112_100, ok(), Source::Ptt, "d", None, 60_000).unwrap_err().code, "voice_rate_limited");
        assert_eq!(n.start(113_000, ok(), Source::Clip, "e", Some(("c", 20_000)), 0).unwrap_err().code, "voice_airtime");
        assert!(n.start(113_000, ok(), Source::Ptt, "f", None, 60_000).is_ok());
        // A ban stays; a server-mute lock does not.
        let mut b = Talk::default();
        assert_eq!(b.start(0, Conditions { banned: true, ..ok() }, Source::Clip, "a", Some(("c", 1000)), 0).unwrap_err().code, "voice_banned");
        assert_eq!(Talk::restore(b.carry(10)).start(5_000, ok(), Source::Clip, "a", Some(("c", 1000)), 0).unwrap_err().code, "voice_banned");
        let mut m = Talk::default();
        for at in [0, 1_000, 2_000] {
            m.server_mute(at);
            m.server_unmute();
        }
        assert_eq!(m.locked(), Some("voice_locked"));
        assert!(Talk::restore(m.carry(3_000)).start(5_000, ok(), Source::Clip, "a", Some(("c", 1000)), 0).is_ok());
    }

    #[test]
    fn refusals_have_a_wire_form() {
        let r = Refusal { code: "voice_rate_limited", message: "Wait".into(), retry_after_ms: Some(400) };
        assert_eq!(r.wire(), "voice_rate_limited: Wait retry_after_ms=400");
        assert_eq!(Refusal::new("voice_busy", "Busy").wire(), "voice_busy: Busy");
    }
}
