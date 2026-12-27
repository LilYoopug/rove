//! Roblox's generic challenges on a join request, handed to a person.
//!
//! When gamejoin answers a join with HTTP 403 and the three `rblx-challenge-*`
//! headers, the real 0.751 client holds that request (GenericChallengeService,
//! sub_103DBAAE4), shows Roblox's own challenge page
//! (`www.roblox.com/challenge/cdn/hybrid?...`, a WebView for every type but
//! rocaptcha and denied), and when the page reports `challengeCompleted` it
//! resends the held request with `rblx-challenge-id`, `rblx-challenge-type`
//! and `rblx-challenge-metadata` = base64(JSON(the page's metadata))
//! (SignalChallengeCompleted, sub_103DB97F0).
//!
//! Rove does the same, except that the page opens where the person is (their
//! browser or the desktop app) and its result comes back through the app.
//! Nothing here solves anything: a person completes Roblox's page, and the
//! one answer that page gave is sent once, for that same challenge.
//!
//! The challenge id and metadata are secrets for logs: Debug prints the type
//! only, and the page address is only ever given to the app.

use base64::Engine;
use serde_json::Value;
use std::{
    fmt,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

const MAX_ID: usize = 128;
const MAX_TYPE: usize = 64;
/// Roblox sends about 500 base64 characters; the client keeps what it gets.
pub(crate) const MAX_METADATA: usize = 8 * 1024;
/// How long a challenge waits for its person. Roblox's captchav2 challenges
/// were gone within 16 minutes of being issued (`/v2/captcha` 404).
pub const ANSWER_WAIT: Duration = Duration::from_secs(10 * 60);
/// A person may get a fresh check after a failed or chained one, at most
/// this many in one join.
pub const MAX_CHALLENGES: u8 = 3;

/// Challenge types the client draws natively, not with the page: there is
/// nothing for Roblox's web page to show for them.
const NATIVE_ONLY: &[&str] = &["rocaptcha", "denied", "blocksession"];

/// One challenge Roblox asked for, from a reply's headers.
#[derive(Clone, PartialEq, Eq)]
pub struct RobloxChallenge {
    id: String,
    kind: String,
    /// The `rblx-challenge-metadata` header as sent (base64 JSON).
    metadata: String,
}

impl fmt::Debug for RobloxChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RobloxChallenge")
            .field("kind", &self.kind)
            .field("id", &"[REDACTED]")
            .field("metadata", &"[REDACTED]")
            .finish()
    }
}

fn header_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| (33..=126).contains(&b))
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim_end_matches('=');
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed))
        .ok()
}

impl RobloxChallenge {
    /// The challenge a reply carries, read as the client's check does
    /// (sub_10221B8EC): a 403 with all three headers. Anything else is not
    /// a challenge the page can show.
    pub fn from_headers(status: u16, id: Option<&str>, kind: Option<&str>, metadata: Option<&str>) -> Option<Self> {
        let (id, kind, metadata) = (id?.trim(), kind?.trim(), metadata?.trim());
        if status != 403 || !header_text(id, MAX_ID) || !header_text(metadata, MAX_METADATA) {
            return None;
        }
        if kind.is_empty() || kind.len() > MAX_TYPE
            || !kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        Some(Self { id: id.to_owned(), kind: kind.to_ascii_lowercase(), metadata: metadata.to_owned() })
    }

    /// `captchav2`, `proofofwork`, `rocaptcha`, ...
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The metadata's JSON (unified captcha id, action type ...), if it reads.
    fn metadata_json(&self) -> Option<Value> {
        serde_json::from_slice(&decode_base64(&self.metadata)?).ok()
    }

    /// What Roblox wants checked, e.g. `ACTION_TYPE_GAME_JOIN`.
    pub fn action_type(&self) -> Option<String> {
        self.metadata_json()?["actionType"]
            .as_str()
            .filter(|s| s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .map(str::to_owned)
    }

    /// Whether Roblox's web page can show it (every type but the ones the
    /// client draws itself).
    pub fn page_can_show(&self) -> bool {
        !NATIVE_ONLY.contains(&self.kind.as_str())
    }

    /// Roblox's own challenge page for it, as the client's
    /// GenericChallenges renderer opens it. The metadata goes as URL-safe
    /// base64 of its JSON (the page does not parse URL-encoded JSON). This
    /// address holds the challenge: give it only to the person's app.
    pub fn hybrid_url(&self, app_type: &str, dark_mode: bool) -> Option<String> {
        if !self.page_can_show() {
            return None;
        }
        let json = decode_base64(&self.metadata)?;
        serde_json::from_slice::<Value>(&json).ok()?.as_object()?;
        let metadata = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        let app_type = if matches!(app_type, "osx" | "windows" | "ios" | "android" | "unknown") { app_type } else { "unknown" };
        let mut url = url::Url::parse("https://www.roblox.com/challenge/cdn/hybrid").ok()?;
        url.query_pairs_mut()
            .append_pair("app-type", app_type)
            .append_pair("challenge-type", "generic")
            .append_pair("dark-mode", if dark_mode { "true" } else { "false" })
            .append_pair("generic-challenge-id", &self.id)
            .append_pair("generic-challenge-type", &self.kind)
            .append_pair("challenge-metadata-json", &metadata);
        Some(url.into())
    }

    /// The three headers the client puts on the held request when the page
    /// is done, in its order.
    pub(crate) fn resend_headers(&self, answer: &ChallengeAnswer) -> [(&'static str, String); 3] {
        [
            ("rblx-challenge-id", self.id.clone()),
            ("rblx-challenge-type", self.kind.clone()),
            ("rblx-challenge-metadata", answer.metadata.clone()),
        ]
    }
}

/// What the person's completed page gave back, ready for the resend.
#[derive(Clone, PartialEq, Eq)]
pub struct ChallengeAnswer {
    /// base64(JSON(metadata)), as SignalChallengeCompleted gets it.
    metadata: String,
}

impl fmt::Debug for ChallengeAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChallengeAnswer([REDACTED])")
    }
}

impl ChallengeAnswer {
    /// The page's `challengeCompleted` metadata (`{"redemptionToken": ...}`),
    /// or the whole `#challenge-completed` value
    /// (`{"challengeType": ..., "metadata": {...}}`), encoded the way the
    /// client encodes it. `None` (the person pressed "Done" and the app had
    /// no result to hand over) sends an empty redemption token, which is
    /// what the page itself reports for checks that finish without one.
    pub fn from_page(result: Option<&Value>) -> Result<Self, &'static str> {
        let metadata = match result {
            None | Some(Value::Null) => serde_json::json!({"redemptionToken": ""}),
            Some(Value::String(text)) => {
                let parsed: Value = serde_json::from_str(text).map_err(|_| "The check's result isn't JSON")?;
                return Self::from_page(Some(&parsed));
            }
            Some(value @ Value::Object(map)) => match map.get("metadata") {
                Some(inner @ Value::Object(_)) if map.contains_key("challengeType") => inner.clone(),
                Some(Value::String(text)) if map.contains_key("challengeType") => {
                    serde_json::from_str(text).map_err(|_| "The check's result isn't JSON")?
                }
                _ => value.clone(),
            },
            Some(_) => return Err("The check's result isn't an object"),
        };
        if !metadata.is_object() {
            return Err("The check's result isn't an object");
        }
        let json = serde_json::to_vec(&metadata).map_err(|_| "The check's result isn't JSON")?;
        let metadata = base64::engine::general_purpose::STANDARD.encode(json);
        if metadata.len() > MAX_METADATA {
            return Err("The check's result is too long");
        }
        Ok(Self { metadata })
    }
}

/// What came of asking a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChallengeReply {
    Answer(ChallengeAnswer),
    /// The person closed the check or left.
    Cancelled,
    /// Nobody answered in time.
    TimedOut,
}

/// Why a join ended on a challenge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChallengeEnd {
    /// No one could be asked (no app attached, a CLI run, a teleport).
    NotAsked,
    /// A type the web page can't show (rocaptcha, denied, blocksession).
    Unsupported,
    Cancelled,
    TimedOut,
    /// Roblox didn't accept the answers (MAX_CHALLENGES used).
    Failed,
}

impl ChallengeEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotAsked => "not_asked",
            Self::Unsupported => "unsupported",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Failed => "failed",
        }
    }
}

/// Where the app's answer arrives (the worker's stdin thread puts it here;
/// the join thread waits on it). One challenge at a time.
#[derive(Clone, Default)]
pub struct ChallengeInbox(Arc<(Mutex<InboxState>, Condvar)>);

#[derive(Default)]
struct InboxState {
    waiting: bool,
    reply: Option<ChallengeReply>,
}

impl ChallengeInbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// The app's answer. Refused when no check is waiting, so an answer
    /// meant for an earlier challenge never reaches a later one.
    pub fn deliver(&self, reply: ChallengeReply) -> Result<(), &'static str> {
        let (lock, wake) = &*self.0;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !state.waiting {
            return Err("No Roblox check is waiting for an answer");
        }
        if state.reply.is_some() {
            return Err("This check already has an answer");
        }
        state.reply = Some(reply);
        wake.notify_all();
        Ok(())
    }

    /// Opens the inbox for a new challenge (dropping anything stale).
    pub fn open(&self) {
        let mut state = self.0 .0.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting = true;
        state.reply = None;
    }

    /// Waits for the answer to the open challenge until `limit`, or until
    /// `stop` says the session is over (polled every 100 ms).
    pub fn wait(&self, limit: Duration, stop: impl Fn() -> bool) -> ChallengeReply {
        let (lock, wake) = &*self.0;
        let end = Instant::now() + limit;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        let reply = loop {
            if let Some(reply) = state.reply.take() {
                break reply;
            }
            if stop() {
                break ChallengeReply::Cancelled;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break ChallengeReply::TimedOut;
            }
            state = wake.wait_timeout(state, left.min(Duration::from_millis(100)))
                .unwrap_or_else(|e| e.into_inner()).0;
        };
        state.waiting = false;
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata() -> String {
        base64::engine::general_purpose::STANDARD.encode(
            json!({"challengeId":"aa-bbbbbbb-id","redemptionToken":"","sharedParameters":{"shouldAnalyze":false},
                "mode":"CAPTCHA_MODE_INVALID","actionType":"ACTION_TYPE_GAME_JOIN"}).to_string())
    }

    fn sample() -> RobloxChallenge {
        RobloxChallenge::from_headers(403, Some("aa-bbbbbbb-id"), Some("captchav2"), Some(&metadata())).unwrap()
    }

    #[test]
    fn reads_a_challenge_only_from_a_403_with_all_three_headers() {
        let m = metadata();
        assert!(RobloxChallenge::from_headers(403, Some("id"), Some("captchav2"), Some(&m)).is_some());
        assert!(RobloxChallenge::from_headers(200, Some("id"), Some("captchav2"), Some(&m)).is_none());
        assert!(RobloxChallenge::from_headers(403, None, Some("captchav2"), Some(&m)).is_none());
        assert!(RobloxChallenge::from_headers(403, Some("id"), None, Some(&m)).is_none());
        assert!(RobloxChallenge::from_headers(403, Some("id"), Some("captchav2"), None).is_none());
        assert!(RobloxChallenge::from_headers(403, Some("i d"), Some("captchav2"), Some(&m)).is_none());
        assert!(RobloxChallenge::from_headers(403, Some("id"), Some("cap tcha"), Some(&m)).is_none());
        assert!(RobloxChallenge::from_headers(403, Some("id"), Some("captchav2"), Some(&"A".repeat(MAX_METADATA + 1))).is_none());
        let c = sample();
        assert_eq!(c.kind(), "captchav2");
        assert_eq!(c.action_type().as_deref(), Some("ACTION_TYPE_GAME_JOIN"));
    }

    #[test]
    fn debug_never_shows_the_id_or_metadata() {
        let c = sample();
        let text = format!("{c:?}");
        assert!(text.contains("captchav2"));
        assert!(!text.contains("aa-bbbbbbb-id") && !text.contains(&metadata()[..20]));
        let answer = ChallengeAnswer::from_page(Some(&json!({"redemptionToken":"secret-token"}))).unwrap();
        assert!(!format!("{answer:?}").contains("secret"));
    }

    #[test]
    fn hybrid_url_is_roblox_s_own_page_with_url_safe_metadata() {
        let url = url::Url::parse(&sample().hybrid_url("unknown", true).unwrap()).unwrap();
        assert_eq!(url.host_str(), Some("www.roblox.com"));
        assert_eq!(url.path(), "/challenge/cdn/hybrid");
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["app-type"], "unknown");
        assert_eq!(q["challenge-type"], "generic");
        assert_eq!(q["dark-mode"], "true");
        assert_eq!(q["generic-challenge-id"], "aa-bbbbbbb-id");
        assert_eq!(q["generic-challenge-type"], "captchav2");
        let meta = &q["challenge-metadata-json"];
        assert!(!meta.contains('=') && !meta.contains('+') && !meta.contains('/'));
        let decoded: Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(meta).unwrap()).unwrap();
        assert_eq!(decoded["actionType"], "ACTION_TYPE_GAME_JOIN");
        assert_eq!(sample().hybrid_url("evil\"", false).unwrap().contains("app-type=unknown"), true);
        let native = RobloxChallenge::from_headers(403, Some("id"), Some("rocaptcha"), Some(&metadata())).unwrap();
        assert!(!native.page_can_show() && native.hybrid_url("osx", true).is_none());
    }

    #[test]
    fn answers_encode_like_signal_challenge_completed() {
        let b64 = |a: ChallengeAnswer| String::from_utf8(base64::engine::general_purpose::STANDARD.decode(a.metadata).unwrap()).unwrap();
        // The bridge's metadata as is.
        assert_eq!(b64(ChallengeAnswer::from_page(Some(&json!({"redemptionToken":"t"}))).unwrap()), r#"{"redemptionToken":"t"}"#);
        // The page's whole #challenge-completed value, as an object or as its text.
        let done = json!({"challengeType":"captchav2","metadata":{"redemptionToken":"t"}});
        assert_eq!(b64(ChallengeAnswer::from_page(Some(&done)).unwrap()), r#"{"redemptionToken":"t"}"#);
        assert_eq!(b64(ChallengeAnswer::from_page(Some(&json!(done.to_string()))).unwrap()), r#"{"redemptionToken":"t"}"#);
        // "Done" with no result: an empty token.
        assert_eq!(b64(ChallengeAnswer::from_page(None).unwrap()), r#"{"redemptionToken":""}"#);
        assert!(ChallengeAnswer::from_page(Some(&json!(5))).is_err());
        assert!(ChallengeAnswer::from_page(Some(&json!("not json"))).is_err());
        assert!(ChallengeAnswer::from_page(Some(&json!({"redemptionToken":"x".repeat(MAX_METADATA)}))).is_err());
        let headers = sample().resend_headers(&ChallengeAnswer::from_page(None).unwrap());
        assert_eq!(headers.clone().map(|(k, _)| k), ["rblx-challenge-id", "rblx-challenge-type", "rblx-challenge-metadata"]);
        assert_eq!(headers[0].1, "aa-bbbbbbb-id");
        assert_eq!(headers[1].1, "captchav2");
    }

    #[test]
    fn inbox_takes_one_answer_for_the_open_challenge_only() {
        let inbox = ChallengeInbox::new();
        assert!(inbox.deliver(ChallengeReply::Cancelled).is_err(), "nothing is waiting yet");
        inbox.open();
        let other = inbox.clone();
        let t = std::thread::spawn(move || other.wait(Duration::from_secs(5), || false));
        std::thread::sleep(Duration::from_millis(50));
        let answer = ChallengeAnswer::from_page(None).unwrap();
        inbox.deliver(ChallengeReply::Answer(answer.clone())).unwrap();
        assert_eq!(t.join().unwrap(), ChallengeReply::Answer(answer));
        assert!(inbox.deliver(ChallengeReply::Cancelled).is_err(), "closed after the answer");
        inbox.open();
        assert_eq!(inbox.wait(Duration::from_millis(150), || false), ChallengeReply::TimedOut);
        inbox.open();
        assert_eq!(inbox.wait(Duration::from_secs(5), || true), ChallengeReply::Cancelled);
    }
}
