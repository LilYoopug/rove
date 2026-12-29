#![cfg_attr(not(feature = "voice-listen-core"), allow(dead_code))]
//! Voice send's input-thread ops (DESIGN §1.4 b): answered on the worker's stdin thread
//! next to `op:"net"`, never waiting for the VM.
//!
//! - `{"op":"voice_clip","id","clip":"c_<12 hex>","seq":n,"last":bool,"pcm":"<base64 s16le 48k mono>"}`
//!   stores a clip (≤ 10 minutes, ≤ 192,000 bytes a line, seq 0..299) for `voice.play`; replies
//!   with a `live_reply` (`{"clip","seq","complete"}` or `voice_clip_too_long`,
//!   `voice_clip_bad_seq`, `voice_clip_store_full`).
//! - `{"op":"voice_frames","talk_id","seq","pcm":"<base64, 1..5 × 960 samples>"}`: push-to-
//!   talk audio, no reply. Taken only while that talk is live (the VM thread sets the
//!   flag); levelled, clamped and queued with at most 400 ms waiting.
//! - `{"op":"voice_stop","id"?,"reason"?}`: the microphone goes off at once (queue
//!   dropped, capture off) from this thread; the VM thread then sends the mute events.
//!   Answered ok when it has an id (no reply without one). A stop only ends what talks
//!   when it arrives: a talk started after it is not muted by it.
use base64::Engine as _;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub const MAX_LINE_PCM_BYTES: usize = 192_000;
/// 300 lines of 2 s: a 10-minute clip.
pub const MAX_SEQ: u64 = 299;
pub const MAX_CLIPS: usize = 4;
/// Memory safety, not a talk limit: all stored clips together hold at most two
/// 10-minute clips' samples (about 110 MiB); the least recently used clip that isn't
/// playing makes room for a new one.
pub const MAX_STORE_SAMPLES: usize = 2 * voice_dsp::MAX_CLIP_SAMPLES;
/// At most this much push-to-talk audio waits to be sent (400 ms).
pub const PTT_MAX_QUEUED: usize = 19_200;

/// Whether this worker does voice: built with it and started with ROVE_VOICE=1 (or the
/// older ROVE_VOICE_LISTEN=1). Without it nothing of voice runs.
pub fn enabled() -> bool {
    #[cfg(test)]
    if FORCE_ENABLED.load(Ordering::Acquire) {
        return cfg!(feature = "voice-listen-core");
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "voice-listen-core")
            && ["ROVE_VOICE", "ROVE_VOICE_LISTEN"].iter().any(|k| std::env::var(k).is_ok_and(|v| v == "1"))
    })
}

/// Whether this worker can send audio (built with the libwebrtc engine).
pub fn can_send() -> bool {
    #[cfg(feature = "voice-listen-core")]
    {
        crate::voice_rtc::SEND_CAPABLE
    }
    #[cfg(not(feature = "voice-listen-core"))]
    {
        false
    }
}

/// What `live.status` reports beside compiled/enabled/send (set by the VM thread).
static CAP: Mutex<(Option<bool>, &'static str)> = Mutex::new((None, "off"));

/// Roblox's eligibility answer (None before it answered) and the voice state.
pub fn capability_state() -> (Option<bool>, &'static str) {
    CAP.lock().map(|c| *c).unwrap_or((None, "off"))
}

pub(crate) fn set_capability_state(eligible: Option<bool>, state: &'static str) {
    if let Ok(mut c) = CAP.lock() {
        *c = (eligible, state);
    }
}

pub fn handles(op: &str) -> bool {
    matches!(op, "voice_clip" | "voice_frames" | "voice_stop")
}

/// Monotonic milliseconds (shared clock of the VM and input threads).
pub fn now_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[derive(Debug)]
struct StoredClip {
    id: String,
    /// Shared with what plays it (no copy per play).
    pcm: Arc<Vec<i16>>,
    next_seq: u64,
    complete: bool,
    used_at: u64,
}

static CLIPS: Mutex<Vec<StoredClip>> = Mutex::new(Vec::new());

/// The live talk as the input thread sees it.
struct TalkShared {
    on: AtomicBool,
    talk_id: Mutex<String>,
    last_frame_ms: AtomicU64,
    stop_requested: AtomicBool,
    dropped: AtomicU64,
    frames: AtomicU64,
    leveler: Mutex<Option<voice_dsp::StreamLeveler>>,
    /// The clip now playing (never evicted).
    playing: Mutex<Option<String>>,
}

static TALK: TalkShared = TalkShared {
    on: AtomicBool::new(false),
    talk_id: Mutex::new(String::new()),
    last_frame_ms: AtomicU64::new(0),
    stop_requested: AtomicBool::new(false),
    dropped: AtomicU64::new(0),
    frames: AtomicU64::new(0),
    leveler: Mutex::new(None),
    playing: Mutex::new(None),
};

fn valid_clip_id(id: &str) -> bool {
    id.len() == 14 && id.starts_with("c_") && id[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn valid_talk_id(id: &str) -> bool {
    id.len() <= 64 && id.len() > 2 && id.starts_with("t_") && id[2..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn reply(id: &Value, result: Result<Value, String>) -> Value {
    match result {
        Ok(data) => json!({"kind":"live_reply","id":id,"ok":true,"data":data}),
        Err(error) => json!({"kind":"live_reply","id":id,"ok":false,"error":error}),
    }
}

/// Answer one input-thread voice line; `None` when it gets no reply (frames, or a stop
/// without an id).
pub fn handle(request: &Value) -> Option<Value> {
    let id = request.get("id").cloned().filter(|i| i.is_u64() || i.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 64));
    match request["op"].as_str().unwrap_or("") {
        "voice_clip" => {
            let id = id.unwrap_or(Value::Null);
            Some(reply(&id, store_clip(request)))
        }
        "voice_frames" => {
            frames(request);
            None
        }
        "voice_stop" => {
            stop_now();
            id.map(|id| reply(&id, Ok(json!({}))))
        }
        _ => None,
    }
}

fn store_clip(request: &Value) -> Result<Value, String> {
    if !enabled() || !can_send() {
        return Err("voice_unavailable: This client can't send voice".into());
    }
    store_clip_unchecked(request)
}

fn store_clip_unchecked(request: &Value) -> Result<Value, String> {
    let clip = request["clip"].as_str().filter(|c| valid_clip_id(c)).ok_or("bad_request: A clip id looks like c_ and 12 hex digits")?;
    let seq = request["seq"].as_u64().filter(|s| *s <= MAX_SEQ).ok_or("voice_clip_bad_seq: seq must be 0 to 299")?;
    let last = request["last"].as_bool().unwrap_or(false);
    let b64 = request["pcm"].as_str().ok_or("bad_request: pcm is missing")?;
    if b64.len() > MAX_LINE_PCM_BYTES / 3 * 4 + 4 {
        return Err("voice_clip_too_long: One line carries at most 2 s (192,000 bytes)".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| "bad_request: pcm is not base64")?;
    if bytes.len() > MAX_LINE_PCM_BYTES || bytes.len() % 2 != 0 {
        return Err("bad_request: pcm must be whole 16-bit samples, at most 192,000 bytes".into());
    }
    let mut pcm: Vec<i16> = bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    voice_dsp::clamp(&mut pcm);
    let playing = TALK.playing.lock().map(|p| p.clone()).unwrap_or(None);
    let mut store = CLIPS.lock().map_err(|_| "voice_unavailable: clip store unavailable")?;
    let now = now_ms();
    if seq == 0 {
        store.retain(|c| c.id != clip);
        if store.len() >= MAX_CLIPS {
            // The least recently used clip that is not playing makes room.
            let victim = store.iter().enumerate().filter(|(_, c)| Some(&c.id) != playing.as_ref()).min_by_key(|(_, c)| c.used_at).map(|(i, _)| i);
            match victim {
                Some(i) => {
                    store.remove(i);
                }
                None => return Err("voice_clip_store_full: Every stored clip is in use".into()),
            }
        }
        store.push(StoredClip { id: clip.to_owned(), pcm: Arc::new(Vec::new()), next_seq: 0, complete: false, used_at: now });
    }
    let Some(pos) = store.iter().position(|c| c.id == clip) else {
        return Err("voice_clip_bad_seq: Send this clip from seq 0".into());
    };
    let entry = &mut store[pos];
    if entry.complete || entry.next_seq != seq {
        let expected = entry.next_seq;
        store.remove(pos);
        return Err(format!("voice_clip_bad_seq: Expected seq {expected}; send the clip again from seq 0"));
    }
    if entry.pcm.len() + pcm.len() > voice_dsp::MAX_CLIP_SAMPLES {
        store.remove(pos);
        return Err("voice_clip_too_long: A clip is at most 10 minutes".into());
    }
    // Room in memory: the least recently used other clips that aren't playing go first.
    let mut pos = pos;
    while store.iter().map(|c| c.pcm.len()).sum::<usize>() + pcm.len() > store_budget() {
        let victim = store.iter().enumerate().filter(|(i, c)| *i != pos && Some(&c.id) != playing.as_ref()).min_by_key(|(_, c)| c.used_at).map(|(i, _)| i);
        match victim {
            Some(i) => {
                store.remove(i);
                if i < pos {
                    pos -= 1;
                }
            }
            None => {
                store.remove(pos);
                return Err("voice_clip_store_full: The clips stored on this client fill its memory; drop one or wait for the playing clip to end".into());
            }
        }
    }
    let entry = &mut store[pos];
    Arc::make_mut(&mut entry.pcm).extend_from_slice(&pcm);
    entry.next_seq += 1;
    entry.used_at = now;
    if last {
        if entry.pcm.is_empty() {
            store.remove(pos);
            return Err("bad_request: The clip is empty".into());
        }
        entry.complete = true;
    }
    Ok(json!({"clip": clip, "seq": seq, "complete": last}))
}

fn frames(request: &Value) {
    let talk = request["talk_id"].as_str().unwrap_or("");
    let live = TALK.on.load(Ordering::Acquire) && TALK.talk_id.lock().is_ok_and(|t| *t == talk);
    let Some(bytes) = request["pcm"].as_str().filter(|_| live).and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()) else {
        TALK.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let samples = bytes.len() / 2;
    if bytes.len() % 2 != 0 || samples % voice_dsp::FRAME != 0 || samples == 0 || samples > 5 * voice_dsp::FRAME {
        TALK.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut pcm: Vec<i16> = bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    if let Ok(mut lev) = TALK.leveler.lock() {
        let lev = lev.get_or_insert_with(voice_dsp::StreamLeveler::new);
        for f in pcm.chunks_mut(voice_dsp::FRAME) {
            lev.process(f);
        }
    }
    voice_dsp::clamp(&mut pcm);
    TALK.last_frame_ms.store(now_ms(), Ordering::Release);
    TALK.frames.fetch_add((samples / voice_dsp::FRAME) as u64, Ordering::Relaxed);
    push(pcm);
}

#[cfg(feature = "voice-listen-core")]
fn push(pcm: Vec<i16>) {
    if !crate::voice_rtc::fast_send(crate::voice_rtc::Command::PushPcm { pcm, keep: Some(PTT_MAX_QUEUED) }) {
        TALK.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(not(feature = "voice-listen-core"))]
fn push(_: Vec<i16>) {
    TALK.dropped.fetch_add(1, Ordering::Relaxed);
}

/// The instant stop: frames refused from now on, the microphone queue dropped and
/// capture off, straight to the engine. The VM thread sends the mute events next frame.
pub fn stop_now() {
    TALK.on.store(false, Ordering::Release);
    TALK.stop_requested.store(true, Ordering::Release);
    #[cfg(feature = "voice-listen-core")]
    {
        crate::voice_rtc::fast_send(crate::voice_rtc::Command::ClearPcm);
        crate::voice_rtc::fast_send(crate::voice_rtc::Command::SetCapture(false));
    }
}

// ---- the VM thread's side

/// Push-to-talk `talk_id` is live: its frames are taken from now on.
pub(crate) fn talk_begin(talk_id: &str) {
    if let Ok(mut t) = TALK.talk_id.lock() {
        *t = talk_id.to_owned();
    }
    if let Ok(mut l) = TALK.leveler.lock() {
        *l = Some(voice_dsp::StreamLeveler::new());
    }
    TALK.last_frame_ms.store(now_ms(), Ordering::Release);
    TALK.dropped.store(0, Ordering::Relaxed);
    TALK.frames.store(0, Ordering::Relaxed);
    TALK.on.store(true, Ordering::Release);
}

/// No talk takes frames any more.
pub(crate) fn talk_end() {
    TALK.on.store(false, Ordering::Release);
    if let Ok(mut p) = TALK.playing.lock() {
        *p = None;
    }
}

pub(crate) fn set_playing(clip: Option<&str>) {
    if let Ok(mut p) = TALK.playing.lock() {
        *p = clip.map(str::to_owned);
    }
}

/// An input-thread stop arrived since the last call.
pub(crate) fn take_stop() -> bool {
    TALK.stop_requested.swap(false, Ordering::AcqRel)
}

pub(crate) fn last_frame_ms() -> u64 {
    TALK.last_frame_ms.load(Ordering::Acquire)
}

pub(crate) fn dropped_frames() -> u64 {
    TALK.dropped.load(Ordering::Relaxed)
}

/// A complete stored clip's samples.
pub(crate) fn clip(id: &str) -> Option<Arc<Vec<i16>>> {
    let mut store = CLIPS.lock().ok()?;
    let c = store.iter_mut().find(|c| c.id == id && c.complete)?;
    c.used_at = now_ms();
    Some(c.pcm.clone())
}

/// The stored, complete clips: (id, duration ms).
pub(crate) fn clips() -> Vec<(String, u32)> {
    CLIPS.lock().map(|s| s.iter().filter(|c| c.complete).map(|c| (c.id.clone(), (c.pcm.len() / 48) as u32)).collect()).unwrap_or_default()
}

pub(crate) fn clip_drop(id: &str) {
    if let Ok(mut s) = CLIPS.lock() {
        s.retain(|c| c.id != id);
    }
}

/// A new VM (teleport): the clips belonged to the old one, and so did any talk. Its
/// engine (if it still runs; the new VM's starts later) gets its microphone switched off.
pub(crate) fn clear_clips() {
    if let Ok(mut s) = CLIPS.lock() {
        s.clear();
    }
    talk_end();
    #[cfg(feature = "voice-listen-core")]
    {
        crate::voice_rtc::fast_send(crate::voice_rtc::Command::ClearPcm);
        crate::voice_rtc::fast_send(crate::voice_rtc::Command::SetCapture(false));
    }
    TALK.stop_requested.store(false, Ordering::Release);
}

fn store_budget() -> usize {
    #[cfg(test)]
    {
        let b = TEST_STORE_BUDGET.load(Ordering::Relaxed);
        if b > 0 {
            return b;
        }
    }
    MAX_STORE_SAMPLES
}

/// Tests: a smaller clip memory budget (0: the real one).
#[cfg(test)]
pub(crate) static TEST_STORE_BUDGET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Tests: act as if started with ROVE_VOICE=1.
#[cfg(test)]
pub(crate) static FORCE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Tests that touch the process-wide clip store and talk flag take this.
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn test_store(clip: &str, pcm: &[i16]) {
    let b64 = base64::engine::general_purpose::STANDARD.encode(pcm.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
    store_clip_unchecked(&json!({"clip": clip, "seq": 0, "last": true, "pcm": b64})).unwrap();
}

#[cfg(test)]
pub(crate) fn test_reset() {
    clear_clips();
    TALK.dropped.store(0, Ordering::Relaxed);
    TALK.frames.store(0, Ordering::Relaxed);
    TEST_STORE_BUDGET.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(pcm: &[i16]) -> String {
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn put(clip: &str, seq: u64, last: bool, pcm: &[i16]) -> Result<Value, String> {
        store_clip_unchecked(&json!({"op":"voice_clip","id":1,"clip":clip,"seq":seq,"last":last,"pcm":b64(pcm)}))
    }

    #[test]
    fn stop_always_answers_and_frames_never_do() {
        let _g = lock();
        test_reset();
        assert_eq!(handle(&json!({"op":"voice_stop","id":7})).unwrap().get("ok"), Some(&json!(true)));
        assert!(handle(&json!({"op":"voice_stop"})).is_none());
        assert!(take_stop());
        assert!(handle(&json!({"op":"voice_frames","talk_id":"t_x","seq":0,"pcm":b64(&[0; 960])})).is_none());
        assert!(handles("voice_clip") && handles("voice_frames") && handles("voice_stop") && !handles("voice"));
    }

    #[test]
    fn clips_arrive_in_order_and_complete_on_last() {
        let _g = lock();
        test_reset();
        let a = "c_0123456789ab";
        assert_eq!(put(a, 0, false, &[1; 96_000]).unwrap(), json!({"clip":a,"seq":0,"complete":false}));
        assert!(clip(a).is_none(), "not complete yet");
        assert_eq!(put(a, 1, true, &[40_000i32.min(32_767) as i16; 480]).unwrap()["complete"], true);
        let pcm = clip(a).unwrap();
        assert_eq!(pcm.len(), 96_480);
        // Clamped to the ceiling on arrival.
        assert_eq!(*pcm.last().unwrap(), voice_dsp::CEILING);
        assert_eq!(clips(), vec![(a.to_owned(), 2010)]);
        // Out of order: the clip is dropped and must start again.
        let b = "c_bbbbbbbbbbbb";
        put(b, 0, false, &[1; 10]).unwrap();
        assert!(put(b, 2, false, &[1; 10]).unwrap_err().starts_with("voice_clip_bad_seq"));
        assert!(put(b, 1, false, &[1; 10]).unwrap_err().starts_with("voice_clip_bad_seq"));
        assert!(put(b, 15, false, &[1; 10]).unwrap_err().starts_with("voice_clip_bad_seq"));
        // A resend from seq 0 replaces it.
        put(a, 0, true, &[5; 4800]).unwrap();
        assert_eq!(clip(a).unwrap().len(), 4800);
        assert!(put("c_xyz", 0, true, &[1]).unwrap_err().starts_with("bad_request"));
        assert!(put(b, 0, true, &[]).unwrap_err().starts_with("bad_request"));
    }

    #[test]
    fn clips_are_capped_at_10_minutes_and_the_store_at_four() {
        let _g = lock();
        test_reset();
        let c = "c_cccccccccccc";
        // 300 lines of 2 s (seq 0..299) are exactly 10 minutes; a 301st can't be sent.
        for seq in 0..300u64 {
            put(c, seq, seq == 299, &[1; 96_000]).unwrap();
        }
        assert_eq!(clips(), vec![(c.to_owned(), 600_000)]);
        // Playing it shares the stored samples (no copy).
        assert!(Arc::ptr_eq(&clip(c).unwrap(), &clip(c).unwrap()));
        let d = "c_dddddddddddd";
        put(d, 0, false, &[1; 96_000]).unwrap();
        assert!(put(d, 300, true, &[1; 10]).unwrap_err().starts_with("voice_clip_bad_seq"));
        clear_clips();
        let r = store_clip_unchecked(&json!({"clip":c,"seq":0,"last":true,"pcm":"A".repeat(300_000)}));
        assert!(r.unwrap_err().starts_with("voice_clip_too_long"));
        // Four clips; the fifth evicts the least recently used one that isn't playing.
        let ids = ["c_000000000001", "c_000000000002", "c_000000000003", "c_000000000004", "c_000000000005"];
        for id in &ids[..4] {
            put(id, 0, true, &[1; 480]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        set_playing(Some(ids[0]));
        clip(ids[1]);
        put(ids[4], 0, true, &[1; 480]).unwrap();
        let have: Vec<String> = clips().into_iter().map(|c| c.0).collect();
        assert!(have.contains(&ids[0].to_owned()) && have.contains(&ids[1].to_owned()) && !have.contains(&ids[2].to_owned()), "{have:?}");
        set_playing(None);
        clip_drop(ids[0]);
        assert_eq!(clips().len(), 3);
        clear_clips();
        assert!(clips().is_empty());
    }

    #[test]
    fn the_clip_memory_budget_drops_the_least_recently_used_clip() {
        let _g = lock();
        test_reset();
        TEST_STORE_BUDGET.store(10_000, Ordering::Relaxed);
        let (a, b, c) = ("c_00000000000a", "c_00000000000b", "c_00000000000c");
        put(a, 0, true, &[1; 4_000]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        put(b, 0, true, &[1; 4_000]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        // b plays: a (older, idle) goes to make room for c.
        set_playing(Some(b));
        put(c, 0, false, &[1; 3_000]).unwrap();
        let have: Vec<String> = clips().into_iter().map(|x| x.0).collect();
        assert_eq!(have, vec![b.to_owned()], "a dropped, c not complete yet");
        // c growing past what is left with b playing: refused, c dropped, b kept.
        assert!(put(c, 1, true, &[1; 4_000]).unwrap_err().starts_with("voice_clip_store_full"));
        assert_eq!(clips(), vec![(b.to_owned(), 83)]);
        set_playing(None);
        test_reset();
    }

    #[test]
    fn frames_need_the_live_talk_and_stop_closes_it() {
        let _g = lock();
        test_reset();
        let line = |id: &str, n: usize| json!({"op":"voice_frames","talk_id":id,"seq":0,"pcm":b64(&vec![1000; n])});
        handle(&line("t_a", 960));
        assert_eq!(dropped_frames(), 1, "no talk yet");
        talk_begin("t_a");
        let before = last_frame_ms();
        std::thread::sleep(std::time::Duration::from_millis(3));
        handle(&line("t_b", 960));
        assert_eq!(dropped_frames(), 1, "talk_begin resets the count");
        handle(&line("t_a", 961));
        handle(&line("t_a", 6 * 960));
        assert_eq!(dropped_frames(), 3, "another talk id, a partial frame and too many frames are dropped");
        handle(&line("t_a", 2 * 960));
        assert!(last_frame_ms() > before, "an accepted frame refreshes the idle timer");
        assert_eq!(TALK.frames.load(Ordering::Relaxed), 2);
        handle(&json!({"op":"voice_stop","id":"s"}));
        assert!(take_stop());
        assert!(!take_stop(), "taken once");
        handle(&line("t_a", 960));
        assert!(dropped_frames() >= 4, "after the stop frames are dropped");
        assert_eq!(TALK.frames.load(Ordering::Relaxed), 2);
    }

    // Clips need ROVE_VOICE=1 and a send engine; this module's tests that store clips run
    // only in voice builds (the env is read once per process).
    #[cfg(not(feature = "voice-listen-core"))]
    #[test]
    fn without_voice_a_clip_is_refused() {
        let r = handle(&json!({"op":"voice_clip","id":1,"clip":"c_0123456789ab","seq":0,"last":true,"pcm":b64(&[1, 2])})).unwrap();
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().starts_with("voice_unavailable"));
    }
}
