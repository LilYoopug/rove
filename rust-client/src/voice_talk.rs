//! The talk state machine of voice send (pure: no I/O, the clock is passed in, so the
//! tests drive it with a fake clock). `rust_host::voice_listen` runs it on the VM thread
//! and carries out the steps it returns.
//!
//! ```text
//! Ready ─start(source)→ [unmute steps] Talking ─end→ Draining ─(queue empty + 200 ms)→ [mute steps] Ready
//! Talking ─start(another)→ [clear the queue] Talking (the new talk replaces the old one)
//! any ─stop / ban / removal / server mute / leave / error→ [mute steps, at once] Ready
//! ```
//!
//! Rove puts no limit of its own on talking (owner decision, 29 Dec): no rate limit, no
//! airtime budget, no push-to-talk cap and no lock. What stops a talk is the user (stop,
//! release), the end of the audio (a clip played out, push-to-talk with no frames for
//! 500 ms: the stuck-mic and dropped-connection safety), or Roblox itself: a ban or a
//! removal from voice (its settings answer) and a server mute of our player. Those are
//! Roblox's state, reported as warnings; a talk is refused only while Roblox says so.
//!
//! Transmission only ever starts from `start`, which the worker calls only for an explicit
//! user action (play a clip, push-to-talk pressed, or a `voice.play` call from a script the
//! user allowed). Nothing here starts on its own, queues, loops or replays.
use crate::voice_signal::MuteState;

/// The longest clip (10 minutes, `voice_dsp::MAX_CLIP_SAMPLES`) plus slack for the queue:
/// a clip that somehow never reports done is still muted.
pub const CLIP_HARD_MAX_MS: u64 = voice_dsp::MAX_CLIP_SAMPLES as u64 / 48 + 500;
/// Push-to-talk ends after this long without frames (the stuck-mic safety, not a limit).
pub const PTT_IDLE_MS: u64 = 500;
pub const DRAIN_TAIL_MS: u64 = 200;
const DRAIN_GIVE_UP_MS: u64 = 1_500;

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
    /// Roblox's own `isBanned` (its latest answer; nothing is latched here).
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
    /// A new talk took its place.
    Replaced,
    Moderated,
    Banned,
    ServerMuted,
    Left,
    Error,
}

impl EndReason {
    pub fn name(self) -> &'static str {
        match self {
            EndReason::Done => "done",
            EndReason::Released => "released",
            EndReason::Idle => "idle",
            EndReason::Max => "max",
            EndReason::Stopped => "stopped",
            EndReason::Replaced => "replaced",
            EndReason::Moderated => "moderated",
            EndReason::Banned => "banned",
            EndReason::ServerMuted => "server_muted",
            EndReason::Left => "left",
            EndReason::Error => "error",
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
    /// Clips: `CLIP_HARD_MAX_MS`. Push-to-talk: only what the caller asked for (None:
    /// as long as it is held and frames come).
    pub max_ms: Option<u64>,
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

/// A talk that started: the steps to run, and the talk it replaced (already ended).
#[derive(Clone, Debug, PartialEq)]
pub struct Started {
    pub steps: Vec<Step>,
    pub replaced: Option<TxEnd>,
}

/// What the engine last said about the microphone queue.
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureReport {
    pub queued_ms: u32,
    pub sent_frames: u64,
}

#[derive(Debug, Default)]
pub struct Talk {
    current: Option<Current>,
    /// Roblox's game server muted our player (until it unmutes us).
    server_muted: bool,
    pub scripts_may_talk: bool,
}

impl Talk {
    pub fn current(&self) -> Option<&Current> {
        self.current.as_ref()
    }
    pub fn talking(&self) -> bool {
        self.current.is_some()
    }
    pub fn server_muted(&self) -> bool {
        self.server_muted
    }

    /// Start talking (an explicit user action). On success: the unmute steps, or, when a
    /// talk is already going, only the queue cleared: the new talk replaces it (the
    /// microphone stays open, as when a person keeps talking). A push-to-talk re-press
    /// with the same talk id while it still talks is accepted as is (no steps).
    pub fn start(&mut self, now: u64, cond: Conditions, source: Source, talk_id: &str, clip: Option<(&str, u32)>, max_ms: Option<u64>) -> Result<Started, Refusal> {
        if !cond.send_engine {
            return Err(Refusal::new("voice_unavailable", "This client can't send voice (it was not started with voice on, or this worker has no voice)"));
        }
        if cond.banned {
            return Err(Refusal::new("voice_banned", "Roblox has suspended voice chat on this account"));
        }
        if cond.eligible != Some(true) {
            return Err(Refusal::new("voice_not_eligible", "Roblox hasn't turned on voice chat for this account"));
        }
        if self.server_muted {
            return Err(Refusal::new("voice_server_muted", "The game server has muted this player in voice chat; Roblox won't carry its voice until the server unmutes it"));
        }
        if !cond.connected {
            return Err(Refusal::new("voice_not_connected", "Not in voice yet; try again once voice has connected"));
        }
        let mut replaced = None;
        if let Some(c) = &self.current {
            if c.source == Source::Ptt && source == Source::Ptt && c.talk_id == talk_id && !c.draining() {
                return Ok(Started { steps: Vec::new(), replaced: None });
            }
            let c = self.current.take().expect("talking");
            replaced = Some(TxEnd { talk_id: c.talk_id, source: c.source, played_ms: c.played_ms, reason: EndReason::Replaced });
        }
        let (clip_id, duration_ms) = match clip {
            Some((id, ms)) => (Some(id.to_owned()), ms),
            None => (None, 0),
        };
        let max = match source {
            Source::Ptt => max_ms.filter(|m| *m > 0),
            _ => Some(CLIP_HARD_MAX_MS),
        };
        self.current = Some(Current { talk_id: talk_id.to_owned(), source, clip: clip_id, started_ms: now, duration_ms, max_ms: max, played_ms: 0, base_frames: None, draining: None });
        let steps = if replaced.is_some() { vec![Step::ClearPcm] } else { steps(true) };
        Ok(Started { steps, replaced })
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
        Some(self.mute(reason))
    }

    fn mute(&mut self, reason: EndReason) -> (Vec<Step>, TxEnd) {
        let c = self.current.take().expect("talking");
        (steps(false), TxEnd { talk_id: c.talk_id, source: c.source, played_ms: c.played_ms, reason })
    }

    /// Once a frame: progress, and every end condition. `capture`: the engine's latest
    /// report (None before one arrived); `last_frame_ms`: when push-to-talk audio last came.
    pub fn tick(&mut self, now: u64, capture: Option<CaptureReport>, last_frame_ms: u64) -> Option<(Vec<Step>, TxEnd)> {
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
                return Some(self.mute(reason));
            }
            return None;
        }
        if c.max_ms.is_some_and(|m| elapsed >= m) {
            return Some(self.mute(EndReason::Max));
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

    /// The server muted this player without being asked: mute now; talks are refused
    /// until it unmutes us (Roblox's state; nothing more is held against the account).
    pub fn server_mute(&mut self, now: u64) -> Option<(Vec<Step>, TxEnd)> {
        self.server_muted = true;
        self.end(now, EndReason::ServerMuted)
    }

    pub fn server_unmute(&mut self) {
        self.server_muted = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> Conditions {
        Conditions { send_engine: true, eligible: Some(true), banned: false, connected: true }
    }

    fn start(t: &mut Talk, now: u64, source: Source, id: &str, clip: Option<(&str, u32)>) -> Result<Vec<Step>, Refusal> {
        t.start(now, ok(), source, id, clip, None).map(|s| s.steps)
    }

    #[test]
    fn every_precondition_refuses_with_its_code() {
        let mut t = Talk::default();
        let code = |t: &mut Talk, c: Conditions| t.start(10_000, c, Source::Clip, "t_1", Some(("c_1", 2000)), None).unwrap_err().code;
        assert_eq!(code(&mut t, Conditions { send_engine: false, ..ok() }), "voice_unavailable");
        assert_eq!(code(&mut t, Conditions { eligible: None, ..ok() }), "voice_not_eligible");
        assert_eq!(code(&mut t, Conditions { eligible: Some(false), ..ok() }), "voice_not_eligible");
        assert_eq!(code(&mut t, Conditions { connected: false, ..ok() }), "voice_not_connected");
        assert_eq!(code(&mut t, Conditions { banned: true, ..ok() }), "voice_banned");
        // A ban is Roblox's answer, not a Rove lock: once Roblox lifts it, talks go.
        assert!(t.start(10_000, ok(), Source::Clip, "t_1", Some(("c_1", 2000)), None).is_ok());
    }

    #[test]
    fn talks_start_as_often_as_asked_with_no_spacing_or_budget() {
        let mut t = Talk::default();
        // Fifty back-to-back talks a millisecond apart: every one starts.
        for i in 0..50u64 {
            assert!(start(&mut t, i * 2, Source::Ptt, &format!("p{i}"), None).is_ok(), "talk {i}");
            assert!(t.end(i * 2 + 1, EndReason::Stopped).is_some());
        }
        // Twenty 10-minute clips in a row: no airtime budget.
        let mut now = 1_000;
        for i in 0..20 {
            let s = start(&mut t, now, Source::Clip, &format!("c{i}"), Some(("c", 600_000))).unwrap();
            assert_eq!(s, steps(true));
            assert_eq!(t.current().unwrap().max_ms, Some(CLIP_HARD_MAX_MS));
            now += 600_000;
            t.end(now, EndReason::Stopped).unwrap();
        }
    }

    #[test]
    fn a_new_talk_replaces_the_current_one_without_a_mute() {
        let mut t = Talk::default();
        start(&mut t, 0, Source::Clip, "a", Some(("c1", 5000))).unwrap();
        let s = t.start(100, ok(), Source::Clip, "b", Some(("c2", 3000)), None).unwrap();
        assert_eq!(s.steps, vec![Step::ClearPcm], "the microphone stays open");
        let r = s.replaced.unwrap();
        assert_eq!((r.talk_id.as_str(), r.reason), ("a", EndReason::Replaced));
        let c = t.current().unwrap();
        assert_eq!((c.talk_id.as_str(), c.clip.as_deref(), c.started_ms), ("b", Some("c2"), 100));
        // Push-to-talk over a clip, and a clip over a draining push-to-talk.
        let s = t.start(200, ok(), Source::Ptt, "p", None, None).unwrap();
        assert_eq!(s.replaced.unwrap().reason, EndReason::Replaced);
        assert!(t.end(300, EndReason::Released).is_none());
        let s = t.start(310, ok(), Source::Script, "s", Some(("script", 1000)), None).unwrap();
        assert_eq!(s.replaced.unwrap().talk_id, "p");
        assert!(!t.current().unwrap().draining());
    }

    #[test]
    fn transitions_run_the_real_clients_order() {
        let mut t = Talk::default();
        let s = start(&mut t, 0, Source::Clip, "t", Some(("c", 1000))).unwrap();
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
        start(&mut t, 0, Source::Clip, "t", Some(("c", 1000))).unwrap();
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
    fn push_to_talk_ends_on_release_and_500ms_without_frames_but_has_no_length_cap() {
        let mut t = Talk::default();
        start(&mut t, 0, Source::Ptt, "p", None).unwrap();
        // Re-press with the same id is fine and changes nothing.
        assert_eq!(t.start(100, ok(), Source::Ptt, "p", None, None).map(|s| s.steps), Ok(vec![]));
        assert!(t.tick(400, None, 380).is_none());
        // 500 ms without frames: drains, then mutes after the 200 ms tail.
        assert!(t.tick(900, Some(CaptureReport { queued_ms: 0, sent_frames: 0 }), 380).is_none());
        assert!(t.current().unwrap().draining());
        let (_, e) = t.tick(1_100, Some(CaptureReport { queued_ms: 0, sent_frames: 0 }), 380).unwrap();
        assert_eq!(e.reason, EndReason::Idle);
        // Release drains the 400 ms the queue may hold.
        start(&mut t, 2_000, Source::Ptt, "q", None).unwrap();
        assert!(t.end(2_500, EndReason::Released).is_none());
        assert!(t.tick(2_600, Some(CaptureReport { queued_ms: 300, sent_frames: 50 }), 2_490).is_none());
        let (_, e) = t.tick(2_800, Some(CaptureReport { queued_ms: 0, sent_frames: 80 }), 2_490).unwrap();
        assert_eq!(e.reason, EndReason::Released);
        // Held for 30 minutes with frames coming: still talking (no 60 s cap any more).
        start(&mut t, 4_000, Source::Ptt, "r", None).unwrap();
        assert_eq!(t.current().unwrap().max_ms, None);
        for ms in (4_000..=1_804_000).step_by(100) {
            assert!(t.tick(ms, None, ms).is_none(), "ended at {ms}");
        }
        assert!(t.talking());
        // A cap the caller asked for itself is kept.
        t.end(1_804_001, EndReason::Stopped);
        t.start(1_805_000, ok(), Source::Ptt, "s", None, Some(1_000)).unwrap();
        assert!(t.tick(1_805_900, None, 1_805_900).is_none());
        assert_eq!(t.tick(1_806_000, None, 1_806_000).unwrap().1.reason, EndReason::Max);
    }

    #[test]
    fn stop_is_immediate_even_while_draining() {
        let mut t = Talk::default();
        start(&mut t, 0, Source::Clip, "t", Some(("c", 5000))).unwrap();
        assert!(t.end(100, EndReason::Released).is_none());
        let (s, e) = t.end(120, EndReason::Stopped).unwrap();
        assert_eq!(e.reason, EndReason::Stopped);
        assert_eq!(s[0], Step::ClearPcm);
        assert!(t.end(130, EndReason::Stopped).is_none(), "nothing to stop");
    }

    #[test]
    fn a_server_mute_holds_talks_only_until_the_server_unmutes() {
        let mut t = Talk::default();
        start(&mut t, 0, Source::Ptt, "a", None).unwrap();
        let (s, e) = t.server_mute(100).unwrap();
        assert_eq!(e.reason, EndReason::ServerMuted);
        assert!(s.contains(&Step::Capture(false)));
        assert_eq!(start(&mut t, 2_000, Source::Ptt, "b", None).unwrap_err().code, "voice_server_muted");
        t.server_unmute();
        assert!(start(&mut t, 2_000, Source::Ptt, "b", None).is_ok());
        // Muted and unmuted many times: never a lock.
        for at in 0..10u64 {
            t.server_mute(3_000 + at * 10);
            t.server_unmute();
        }
        assert!(start(&mut t, 4_000, Source::Ptt, "c", None).is_ok());
    }

    #[test]
    fn refusals_have_a_wire_form() {
        let r = Refusal { code: "voice_busy", message: "Wait".into(), retry_after_ms: Some(400) };
        assert_eq!(r.wire(), "voice_busy: Wait retry_after_ms=400");
        assert_eq!(Refusal::new("voice_busy", "Busy").wire(), "voice_busy: Busy");
    }
}
