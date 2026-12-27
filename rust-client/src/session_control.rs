//! What a live session's scripts ask of the session itself, shared between
//! the Luau engine thread and the network loop of this process.
use std::sync::Mutex;
use std::time::{Duration, Instant};

static KICK: Mutex<Option<String>> = Mutex::new(None);
static CLIPS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether setclipboard is reported to the app that started this worker
/// (ROVE_CLIPBOARD_TO_HOST=1 from rove-web: the browser does the copying;
/// "both" from the desktop app: this machine's clipboard, plus the app's
/// clipboard history).
pub fn clipboard_to_host() -> bool {
    clipboard_mode() != 0
}

/// Whether setclipboard should also write this machine's clipboard.
pub fn clipboard_to_system() -> bool {
    clipboard_mode() != 1
}

fn clipboard_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("ROVE_CLIPBOARD_TO_HOST").as_deref() {
        Ok("1") => 1,
        Ok("both") => 2,
        _ => 0,
    })
}

/// Queues text for the host app's clipboard; only the newest 16 are kept.
pub fn push_clipboard(text: String) {
    let mut clips = CLIPS.lock().unwrap();
    clips.push(text);
    let excess = clips.len().saturating_sub(16);
    clips.drain(..excess);
}

/// The clipboard writes queued since the last call, oldest first.
pub fn take_clipboard() -> Vec<String> {
    std::mem::take(&mut *CLIPS.lock().unwrap())
}
static ROBLOX_HEADERS: Mutex<Option<(String, String)>> = Mutex::new(None);
/// (PlaceId, UniverseId) of the joined server, for game.PlaceId / game.GameId.
static PLACE: Mutex<Option<(i64, i64)>> = Mutex::new(None);

pub(crate) fn place_ids() -> Option<(i64, i64)> {
    *PLACE.lock().unwrap()
}

/// `LocalPlayer:Kick(message)`: the session ends at its next tick.
pub fn request_kick(message: String) {
    *KICK.lock().unwrap() = Some(message);
}

/// The pending kick message, once.
pub fn take_kick() -> Option<String> {
    KICK.lock().unwrap().take()
}

static SEND_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// A FireServer/InvokeServer whose arguments a Roblox client's replicator
/// refuses to write (`message` is the exception it throws): Roblox's send job
/// catches it and disconnects with DisconnectSendPacketError (262), so the
/// session ends at its next tick. The first error is kept.
pub fn request_send_error(message: String) {
    let mut pending = SEND_ERROR.lock().unwrap();
    if pending.is_none() {
        *pending = Some(message);
    }
}

/// The pending send error, once.
pub fn take_send_error() -> Option<String> {
    SEND_ERROR.lock().unwrap().take()
}

/// The `Roblox-Session-Id` and `Roblox-Game-Id` (the server's JobId) that
/// game:HttpGet/HttpPost and request() send. The session header carries only
/// GameId and PlaceId: the join's full SessionId JSON also holds the player's
/// IP address, location and age, which every site a script calls would get.
/// (Luarmor's executor guide asks for `{"GameId": game.JobId, ...}`.)
pub fn set_roblox_session(session_json: Option<&str>, game_id: Option<&str>) {
    let _ = configure_session(session_json, game_id, None);
}

// A job string is not a universe ID. Only use numeric universe claims
// bound to the allocated place; never resolve a conflict by dropping the
// experience constraint for the host while Luau sees a different value.
pub(crate) fn resolve_place(
    session: Option<&serde_json::Value>,
    allocation: Option<(u64, &serde_json::Value)>,
) -> Result<Option<(i64, i64)>, &'static str> {
    let number = |row: &serde_json::Value, key: &str| row.get(key).and_then(crate::login::public_place_id);
    let reported = session.and_then(|s| number(s, "PlaceId"));
    let Some(place) = allocation.map(|(place, _)| place).or(reported) else { return Ok(None) };
    if !(1..=9_007_199_254_740_991).contains(&place) { return Err("invalid-place-id"); }
    let nested = session.filter(|_| reported == Some(place)).and_then(|s| number(s, "UniverseId"));
    let issued = allocation.filter(|(_, fields)| number(fields, "PlaceId") == Some(place))
        .and_then(|(_, fields)| number(fields, "UniverseId"));
    if matches!((nested, issued), (Some(a), Some(b)) if a != b) {
        return Err("conflicting-universe-ids");
    }
    Ok(Some((place as i64, nested.or(issued).unwrap_or(0) as i64)))
}

// Capture the public numeric IDs at join, before another world can replace
// process-level session state. GameId in the join is a job, not a universe.
pub(crate) fn configure_session(
    session_json: Option<&str>, game_id: Option<&str>, allocation: Option<(u64, &serde_json::Value)>,
) -> Result<Option<(i64, i64)>, &'static str> {
    let session = session_json.and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok());
    let ids = resolve_place(session.as_ref(), allocation).inspect_err(|_| {
        *PLACE.lock().unwrap() = None;
        *ROBLOX_HEADERS.lock().unwrap() = None;
    })?;
    *PLACE.lock().unwrap() = ids;
    // The join puts the JobId inside SessionId ("GameId").
    let game_id = game_id
        .map(str::to_owned)
        .or_else(|| session.as_ref()?.get("GameId")?.as_str().map(str::to_owned))
        .filter(|g| !g.is_empty() && header_safe(g));
    let Some(game_id) = game_id else {
        *ROBLOX_HEADERS.lock().unwrap() = None;
        return Ok(ids);
    };
    let mut header = serde_json::json!({ "GameId": game_id });
    if let Some(place) = session.as_ref().and_then(|s| s.get("PlaceId"))
        .and_then(serde_json::Value::as_i64).filter(|&p| Some(p) == ids.map(|pair| pair.0)) {
        header["PlaceId"] = place.into();
    }
    *ROBLOX_HEADERS.lock().unwrap() = Some((header.to_string(), game_id));
    Ok(ids)
}

pub(crate) fn roblox_headers() -> Option<(String, String)> {
    ROBLOX_HEADERS.lock().unwrap().clone()
}

fn header_safe(text: &str) -> bool {
    text.len() <= 8192 && !text.contains(['\r', '\n'])
}

#[cfg(test)]
mod tests {
    #[test]
    fn incomplete_join_does_not_inherit_previous_place_or_universe() {
        let data = Some(r#"{"PlaceId":17,"UniverseId":9000000001,"GameId":"job"}"#);
        let fields = serde_json::json!({"PlaceId":17,"UniverseId":9000000001_u64});
        let join = |s, place| super::configure_session(s, None, Some((place, &fields))).unwrap();
        assert_eq!(join(data, 17), Some((17,9000000001)));
        let decimal = Some(r#"{"PlaceId":"17","UniverseId":"9000000001"}"#);
        assert_eq!(join(decimal, 17), Some((17,9000000001)));
        assert_eq!(join(data, 18), Some((18,0)));
        assert_eq!(join(None, 19), Some((19,0)));
        assert!(super::roblox_headers().is_none());
        assert_eq!(join(None, 17), super::place_ids());
        assert_eq!(super::place_ids(), Some((17,9000000001)));
        let other = serde_json::json!({"PlaceId":17,"UniverseId":11});
        assert_eq!(super::configure_session(data, None, Some((17,&other))), Err("conflicting-universe-ids"));
        assert_eq!(super::place_ids(), None);
        super::set_roblox_session(None, None);
        assert_eq!(super::place_ids(), None);
    }

    #[test]
    fn session_header_keeps_only_game_and_place() {
        super::set_roblox_session(Some(r#"{"GameId":"job-1","PlaceId":5,"RandomSeed2":"secret","ClientIpAddress":"1.2.3.4","Latitude":1.5}"#), Some("job-1"));
        let (session, game) = super::roblox_headers().unwrap();
        assert_eq!(game, "job-1");
        assert_eq!(session, r#"{"GameId":"job-1","PlaceId":5}"#);
        super::set_roblox_session(Some(r#"{"GameId":"job-3"}"#), None);
        assert_eq!(super::roblox_headers().unwrap(), (r#"{"GameId":"job-3"}"#.to_owned(), "job-3".to_owned()));
        super::set_roblox_session(Some("not json"), Some("job-2"));
        assert_eq!(super::roblox_headers().unwrap().0, r#"{"GameId":"job-2"}"#);
        super::request_kick("bye".into());
        assert_eq!(super::take_kick().as_deref(), Some("bye"));
        assert_eq!(super::take_kick(), None);
        super::request_send_error("first".into());
        super::request_send_error("second".into());
        assert_eq!(super::take_send_error().as_deref(), Some("first"));
        assert_eq!(super::take_send_error(), None);
    }
}

/// A teleport this client makes: the game server asked for it (it fires
/// `Player.OnTeleportInternal(RequestedFromServer, info)` on the local player,
/// after `Player.OnTeleport(RequestedFromServer, placeId, spawnName)`), or a
/// LocalScript called `TeleportService:Teleport` and its kin. The client then
/// joins the destination itself. `info` holds the destination server's
/// credentials (a reserved server's access code, the signed join data), so
/// they never appear in reports or logs.
#[derive(Clone)]
pub struct TeleportRequest {
    pub place_id: u64,
    access_code: Option<String>,
    /// The server's signed permission for this teleport; gamejoin refuses a
    /// teleport join without it ("Teleport validation failed").
    teleport_token: Option<String>,
    /// The kind the server named (`TeleportToPrivateServer`, ...), if any.
    pub teleport_type: Option<String>,
    /// The keys the server sent, without their values (diagnostics).
    pub keys: Vec<String>,
    /// The destination's handshake `RawJoinData`, as the real 0.751 client's
    /// TeleportService saves it when the teleport starts (sub_1041EFAFC,
    /// "[FLog::Teleport] Save joinData"): one JSON object holding
    /// `trustedDataTable` (when `isTrustedTeleport`), `auth`, `partyData`,
    /// `joinData` and `teleportClientStartMsSinceEpoch`. The destination server
    /// checks `joinData` against `auth` (an HMAC) and builds the player's
    /// `GetJoinData()` (TeleportData, SourcePlaceId, Members ...) from it.
    raw_join_data: Option<String>,
    /// What the destination's client reads: `{data, screen?, settings?}` for
    /// `client_api.teleportArrival` (GetLocalPlayerTeleportData,
    /// LocalPlayerArrivedFromTeleport, GetArrivingTeleportGui).
    arrival: Option<serde_json::Value>,
    /// The universe this client is leaving (the handshake's PreviousUniverseId).
    pub source_universe: u64,
    /// A particular server of the place (TeleportToPlaceInstance).
    instance: Option<String>,
    /// The local TeleportService request id, when a LocalScript asked.
    pub local_request: Option<u64>,
}

impl std::fmt::Debug for TeleportRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeleportRequest")
            .field("place_id", &self.place_id)
            .field("reserved", &self.access_code.is_some())
            .field("teleport_type", &self.teleport_type)
            .field("join_data", &self.raw_join_data.is_some())
            .finish()
    }
}

/// A Variant dictionary in a replicated event argument decodes as a list of
/// `[key, value]` pairs (client-core replication, Variant tags 31/32), an
/// array as a plain list. Teleport data is a Lua table: give it back its
/// shape. The server's signed join data carries the same table as JSON, which
/// is preferred when present (it cannot confuse a list of pairs with a map).
fn variant_table(value: &serde_json::Value, depth: usize) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Array(items) if depth < 32 && !items.is_empty() && items.iter().all(|pair| {
            pair.as_array().is_some_and(|pair| pair.len() == 2 && pair[0].is_string())
        }) => Value::Object(items.iter()
            .map(|pair| (pair[0].as_str().unwrap_or_default().to_owned(), variant_table(&pair[1], depth + 1)))
            .collect()),
        Value::Array(items) if depth < 32 => Value::Array(items.iter().map(|v| variant_table(v, depth + 1)).collect()),
        other => other.clone(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// The most teleport data a destination receives (Roblox's own limit is
/// far below this; the signed join data is about 1 KiB here).
const MAX_ARRIVAL_BYTES: usize = 256 * 1024;

impl TeleportRequest {
    /// Read the server's `OnTeleportInternal` info list (`[[key, value], ...]`).
    pub fn from_info(place_id: u64, info: &serde_json::Value) -> Option<Self> {
        if place_id == 0 {
            return None;
        }
        let mut request = Self::to_place(place_id);
        let (mut auth, mut join, mut party, mut trusted, mut is_trusted, mut data) =
            (None, None, None, None, false, None);
        for pair in info.as_array()?.iter().take(64) {
            let (Some(key), Some(value)) = (pair.get(0).and_then(|v| v.as_str()), pair.get(1)) else {
                continue;
            };
            if request.keys.len() < 32 {
                request.keys.push(key.chars().take(64).collect());
            }
            let text = || value.as_str().filter(|t| t.len() <= MAX_ARRIVAL_BYTES).map(str::to_owned);
            match key {
                "reservedServerAccessCode" => {
                    request.access_code = value.as_str().filter(|code| !code.is_empty()).map(str::to_owned);
                }
                "teleportToken" => {
                    request.teleport_token = value.as_str().filter(|token| !token.is_empty() && token.len() <= 16384).map(str::to_owned);
                }
                "placeId" => {
                    if let Some(place) = value.as_u64().or_else(|| value.as_str().and_then(|t| t.parse().ok())).filter(|p| *p > 0) {
                        request.place_id = place;
                    }
                }
                "joinData" => {
                    join = text();
                    request.teleport_type = join.as_deref()
                        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                        .and_then(|data| data["internalData"]["teleportType"].as_str().map(|t| t.chars().take(64).collect()));
                }
                // A server TeleportToPlaceInstance / TeleportAsync with
                // ServerInstanceId names the server (the real client reads
                // info.instanceId in sub_1041EFAFC and sub_1041F210C).
                "instanceId" => {
                    request.instance = value.as_str()
                        .filter(|job| job.len() == 36 && job.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()))
                        .map(str::to_owned);
                }
                "auth" => auth = text(),
                "partyData" => party = text(),
                "trustedDataTable" => trusted = Some(variant_table(value, 0)),
                "isTrustedTeleport" => is_trusted = value.as_bool() == Some(true),
                "teleportData" => data = Some(variant_table(value, 0)),
                _ => {}
            }
        }
        // As sub_1041EFAFC builds it: a copy of trustedDataTable for a
        // trusted teleport, then auth, partyData and joinData when the server
        // sent them, then the time the teleport started.
        let mut raw = match trusted.filter(|_| is_trusted) {
            Some(serde_json::Value::Object(table)) => table,
            _ => serde_json::Map::new(),
        };
        for (key, value) in [("auth", auth), ("partyData", party), ("joinData", join.clone())] {
            if let Some(value) = value {
                raw.insert(key.into(), value.into());
            }
        }
        raw.insert("teleportClientStartMsSinceEpoch".into(), now_ms().into());
        request.raw_join_data = serde_json::to_string(&raw).ok().filter(|t| t.len() <= MAX_ARRIVAL_BYTES);
        // The destination client's GetLocalPlayerTeleportData: the table the
        // source server passed (null when it passed none).
        let signed = join.as_deref()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
            .and_then(|join| join.get("userData").and_then(|u| u.get("TeleportData")).cloned())
            .filter(|v| !v.is_null());
        let data = signed.or(data).unwrap_or(serde_json::Value::Null);
        request.arrival = Some(serde_json::json!({"data": data}));
        Some(request)
    }

    fn to_place(place_id: u64) -> Self {
        Self { place_id, access_code: None, teleport_token: None, teleport_type: None, keys: Vec::new(),
            raw_join_data: None, arrival: None, source_universe: 0, instance: None, local_request: None }
    }

    /// A teleport a LocalScript asked for (`TeleportService:Teleport`,
    /// `TeleportToPlaceInstance`, `TeleportToSpawnByName`): `arrival` is the
    /// local TeleportService's handoff (`take_teleport_arrival`).
    pub fn local(place_id: u64, instance: Option<String>, request_id: u64, arrival: Option<serde_json::Value>) -> Option<Self> {
        if place_id == 0 || place_id > 9_007_199_254_740_991 {
            return None;
        }
        let mut request = Self::to_place(place_id);
        request.instance = instance.filter(|job| job.len() == 36);
        request.local_request = Some(request_id);
        request.teleport_type = Some(if request.instance.is_some() { "TeleportToPlaceInstance" } else { "Teleport" }.into());
        // No server join data: the start time is all the client sends.
        request.raw_join_data = serde_json::to_string(&serde_json::json!({
            "teleportClientStartMsSinceEpoch": now_ms()})).ok();
        request.arrival = Some(arrival.filter(|a| a.is_object()).unwrap_or_else(|| serde_json::json!({"data": null})));
        Some(request)
    }

    /// The universe this client is leaving, for the destination's handshake.
    pub fn from_universe(mut self, universe: u64) -> Self {
        self.source_universe = universe;
        self
    }

    pub fn access_code(&self) -> Option<&str> {
        self.access_code.as_deref()
    }

    pub fn teleport_token(&self) -> Option<&str> {
        self.teleport_token.as_deref()
    }

    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// The destination handshake's RawJoinData (holds the signed join data).
    pub fn raw_join_data(&self) -> Option<&str> {
        self.raw_join_data.as_deref()
    }

    /// The destination client's `client_api.teleportArrival` record.
    pub fn arrival(&self) -> Option<&serde_json::Value> {
        self.arrival.as_ref()
    }

    /// The names of the claims in the teleport token (a JWT), never their values.
    fn token_claims(&self) -> Vec<String> {
        use base64::Engine;
        let Some(payload) = self.teleport_token.as_deref().and_then(|t| t.split('.').nth(1)) else {
            return Vec::new();
        };
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload.trim_end_matches('='))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|claims| claims.as_object().map(|o| o.keys().take(32).cloned().collect()))
            .unwrap_or_default()
    }

    /// What may be reported: no credentials, and not the teleport data
    /// (games put access codes and server ids in it).
    pub fn summary(&self) -> serde_json::Value {
        let data = self.arrival.as_ref().map(|a| &a["data"]).filter(|d| !d.is_null());
        serde_json::json!({"place_id": self.place_id, "reserved_server": self.access_code.is_some(),
            "teleport_token": self.teleport_token.is_some(), "token_claims": self.token_claims(),
            "teleport_type": self.teleport_type, "keys": self.keys,
            "join_data": self.raw_join_data.is_some(), "teleport_data": data.is_some(),
            "from_script": self.local_request.is_some()})
    }
}

type TeleportAnswer = Result<crate::join_coordinator::JoinOutcome, String>;

// A refusal and a new request can both arrive between two resolver polls.
// Identify requests by generation, even when they have the same place ID.
#[derive(Default)]
struct TeleportSlot {
    generation: u64,
    deadline: Option<Instant>,
    request: Option<TeleportRequest>,
    answer: Option<TeleportAnswer>,
}

impl TeleportSlot {
    fn replace(&mut self, request: TeleportRequest) {
        self.generation = self.generation.wrapping_add(1);
        self.deadline = Some(Instant::now() + Duration::from_secs(60));
        self.request = Some(request);
        self.answer = None;
    }

    fn unresolved(&self) -> Option<(u64, TeleportRequest)> {
        if self.answer.is_some() {
            return None;
        }
        Some((self.generation, self.request.clone()?))
    }

    fn publish(&mut self, generation: u64, answer: TeleportAnswer) {
        if self.request.is_some() && self.generation == generation && self.answer.is_none()
            && self.deadline.is_some_and(|end| Instant::now() < end)
        {
            self.answer = Some(answer);
            self.deadline = None;
        }
    }

    fn can_step(&self, can_report: bool) -> bool {
        can_report || matches!(self.answer, Some(Ok(crate::join_coordinator::JoinOutcome::Ready { .. })))
    }

    fn expire(&mut self, now: Instant) -> Option<TeleportFailure> {
        if self.answer.is_some() || now < self.deadline? {
            return None;
        }
        let (request, _) = self.take()?;
        Some(TeleportFailure {
            place: request.place_id,
            result: "Failure",
            message: "Teleport timed out. You are still in the current server.".into(),
        })
    }

    fn take(&mut self) -> Option<(TeleportRequest, Option<TeleportAnswer>)> {
        self.deadline = None;
        Some((self.request.take()?, self.answer.take()))
    }
}

static TELEPORT: Mutex<TeleportSlot> = Mutex::new(TeleportSlot {
    generation: 0, deadline: None, request: None, answer: None,
});
static TELEPORT_CHANGED: std::sync::Condvar = std::sync::Condvar::new();
static TELEPORT_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Start a fresh wait for this destination, independent of prior attempts.
/// The request leaves from the session's own universe unless it says otherwise.
pub fn request_teleport(mut request: TeleportRequest) {
    if request.source_universe == 0 {
        request.source_universe = place_ids().map_or(0, |(_, universe)| u64::try_from(universe).unwrap_or(0));
    }
    let mut slot = TELEPORT.lock().unwrap();
    slot.replace(request);
    TELEPORT_PENDING.store(true, std::sync::atomic::Ordering::SeqCst);
    TELEPORT_CHANGED.notify_one();
}

/// Whether a teleport is waiting for the session to end.
pub fn teleport_pending() -> bool {
    TELEPORT_PENDING.load(std::sync::atomic::Ordering::SeqCst)
}

/// The requested teleport, once.
pub fn take_teleport() -> Option<TeleportRequest> {
    let mut slot = TELEPORT.lock().unwrap();
    TELEPORT_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
    slot.request.take()
}

/// Consume the request and its matching answer in one critical section.
pub fn take_teleport_pair() -> Option<(TeleportRequest, Option<TeleportAnswer>)> {
    let mut slot = TELEPORT.lock().unwrap();
    TELEPORT_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
    slot.take()
}

/// A queued request is not permission to follow it after an unrelated
/// disconnect, kick, session deadline or user leave. Drain both halves
/// even then, so the next session cannot inherit the old destination.
pub fn take_session_teleport(report: &serde_json::Value) -> Option<(TeleportRequest, Option<TeleportAnswer>)> {
    let pair = take_teleport_pair()?;
    (report["stage"] == "teleport_requested" && report["ok"] == true
        && report["stopped_by_user"] != true).then_some(pair)
}

/// The requested teleport, left in place.
pub fn peek_teleport() -> Option<TeleportRequest> {
    TELEPORT.lock().unwrap().request.clone()
}

pub(crate) fn wait_for_teleport(stop: &std::sync::atomic::AtomicBool) -> Option<(u64, TeleportRequest, Instant)> {
    let mut slot = TELEPORT.lock().unwrap();
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        if let Some(end) = slot.deadline.filter(|end| Instant::now() < *end) {
            if let Some((generation, request)) = slot.unresolved() {
                return Some((generation, request, end));
            }
        }
        slot = TELEPORT_CHANGED.wait(slot).unwrap();
    }
    None
}

pub(crate) fn stop_teleport_wait(stop: &std::sync::atomic::AtomicBool) {
    // Hold the predicate lock so shutdown can't land between the check
    // above and the resolver going to sleep.
    let _slot = TELEPORT.lock().unwrap();
    stop.store(true, std::sync::atomic::Ordering::Release);
    TELEPORT_CHANGED.notify_all();
}

/// A Roblox client asks gamejoin for the destination while it is still in the
/// source server and leaves only once the join is ready (gamejoin refused a
/// teleport join made after the client had left: "Teleport validation
/// failed"). With a resolver running (`join_coordinator::TeleportResolver`),
/// the session stays until the resolver has an answer.
static TELEPORT_RESOLVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_teleport_resolver(on: bool) {
    TELEPORT_RESOLVER.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// What the session does about a requested teleport this tick.
#[derive(Debug, PartialEq, Eq)]
pub enum TeleportStep {
    /// The destination's join is still being requested: stay.
    Wait,
    /// Leave; the caller joins the destination.
    Leave,
    /// The join was refused: stay in this server, as a Roblox client does
    /// when a teleport fails. Carries why (no credentials).
    Stay(TeleportFailure),
}

#[derive(Debug, PartialEq, Eq)]
pub struct TeleportFailure {
    pub place: u64,
    pub result: &'static str,
    pub message: String,
}

impl TeleportFailure {
    pub(crate) fn from_answer(place: u64, answer: TeleportAnswer) -> Self {
        let report = crate::join_coordinator::teleport_destination(answer, false).err();
        let reason = report.as_ref().and_then(|r| r["error"].as_str())
            .unwrap_or("Teleport cancelled.");
        let result = match report.as_ref().and_then(|r| r["teleport_reason"].as_str()) {
            Some("server_full") => "GameFull",
            Some("rate_limited") => "Flooded",
            _ => "Failure",
        };
        Self { place, result, message: reason.to_owned() }
    }
}

pub fn teleport_step() -> TeleportStep {
    teleport_step_with_capacity(true)
}

pub(crate) fn teleport_step_with_capacity(can_report: bool) -> TeleportStep {
    if !TELEPORT_RESOLVER.load(std::sync::atomic::Ordering::SeqCst) {
        return TeleportStep::Leave;
    }
    let mut slot = TELEPORT.lock().unwrap();
    if !slot.can_step(can_report) {
        return TeleportStep::Wait;
    }
    if let Some(failure) = slot.expire(Instant::now()) {
        TELEPORT_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
        return TeleportStep::Stay(failure);
    }
    match slot.answer.as_ref() {
        None => TeleportStep::Wait,
        Some(Ok(crate::join_coordinator::JoinOutcome::Ready { .. })) => TeleportStep::Leave,
        Some(_) => {
            let Some((request, Some(answer))) = slot.take() else { return TeleportStep::Wait };
            TELEPORT_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
            drop(slot);
            TeleportStep::Stay(TeleportFailure::from_answer(request.place_id, answer))
        }
    }
}

pub(crate) fn set_teleport_outcome(generation: u64, outcome: TeleportAnswer) {
    TELEPORT.lock().unwrap().publish(generation, outcome);
}

/// The resolver's answer for the last teleport, once.
pub fn take_teleport_outcome() -> Option<Result<crate::join_coordinator::JoinOutcome, String>> {
    TELEPORT.lock().unwrap().answer.take()
}

static CHARACTER_PHYSICS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this process runs a live session whose predictor simulates the
/// local character (`--physics`). The Luau engine's own bounded physics then
/// leaves that character alone from the first frame: two simulators moving
/// one character fought, and the engine's copy (which took the character
/// before the first prediction arrived) kept it for the whole session.
pub fn set_character_physics(on: bool) {
    CHARACTER_PHYSICS.store(on, std::sync::atomic::Ordering::SeqCst);
}

pub fn character_physics() -> bool {
    CHARACTER_PHYSICS.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
mod teleport_tests {
    use super::TeleportRequest;
    use serde_json::json;

    static SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn unrelated_session_exit_discards_queued_destination() {
        let _session = SESSION.lock().unwrap();
        for (stage, ok, stopped, follow) in [
            ("receive_duration_complete", true, false, false),
            ("receive_session_ended", false, false, false),
            ("user_left", true, true, false),
            ("kicked_by_script", false, false, false),
            ("teleport_requested", false, false, false),
            ("teleport_requested", true, true, false),
            ("teleport_requested", true, false, true),
        ] {
            super::request_teleport(TeleportRequest::from_info(9, &json!([])).unwrap());
            let report = json!({"stage":stage,"ok":ok,"stopped_by_user":stopped});
            assert_eq!(super::take_session_teleport(&report).is_some(), follow, "{stage}");
            assert!(!super::teleport_pending());
            assert!(super::take_teleport_pair().is_none());
        }
    }

    #[test]
    fn full_teleport_channel_defers_refusals_but_not_ready_destinations() {
        let mut slot = super::TeleportSlot::default();
        let request = TeleportRequest::from_info(42, &json!([])).unwrap();
        slot.replace(request.clone());
        slot.publish(slot.generation, Err("refused".into()));
        assert!(!slot.can_step(false));
        assert!(slot.can_step(true));
        assert!(matches!(slot.take(), Some((_, Some(Err(_))))));
        slot.replace(request);
        slot.publish(slot.generation, Ok(crate::join_coordinator::JoinOutcome::Ready {
            allocation: crate::allocation::test_issued_allocation(), attempts: 1,
        }));
        assert!(slot.can_step(false));
    }

    #[test]
    fn teleport_timeout_is_consumed_once_and_does_not_end_a_retry() {
        use std::time::{Duration, Instant};
        let mut slot = super::TeleportSlot::default();
        let request = TeleportRequest::from_info(42, &json!([])).unwrap();
        slot.replace(request.clone());
        let first = slot.generation;
        let deadline = slot.deadline.unwrap();
        assert!(slot.expire(deadline - Duration::from_nanos(1)).is_none());
        let failure = slot.expire(deadline).unwrap();
        assert_eq!(failure.place, 42);
        assert_eq!(failure.result, "Failure");
        assert!(slot.expire(deadline).is_none());
        assert!(slot.take().is_none());
        slot.replace(request);
        slot.publish(first, Err("late".into()));
        assert!(slot.unresolved().is_some());
        let second = slot.generation;
        slot.publish(second, Err("received in time".into()));
        // An answer accepted before expiry survives a delayed consumer.
        assert!(slot.expire(Instant::now() + Duration::from_secs(120)).is_none());
        assert!(matches!(slot.take(), Some((_, Some(Err(message)))) if message == "received in time"));
    }

    #[test]
    fn late_teleport_reply_before_next_tick_cannot_win_the_timeout_race() {
        let mut slot = super::TeleportSlot::default();
        slot.replace(TeleportRequest::from_info(9, &json!([])).unwrap());
        slot.deadline = Some(std::time::Instant::now());
        slot.publish(slot.generation, Err("late".into()));
        assert!(slot.answer.is_none());
        assert_eq!(slot.expire(std::time::Instant::now()).unwrap().place, 9);
    }

    #[test]
    fn idle_resolver_wakes_for_request_and_shutdown() {
        let _session = SESSION.lock().unwrap();
        use std::sync::{atomic::AtomicBool, Arc};
        let stop = Arc::new(AtomicBool::new(false));
        let watching = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            while let Some((generation, request, _)) = super::wait_for_teleport(&watching) {
                super::set_teleport_outcome(generation, Err("fixture".into()));
                tx.send(request.place_id).unwrap();
            }
        });
        for place in [7, 7, 9] {
            super::request_teleport(TeleportRequest::from_info(place, &json!([])).unwrap());
            assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap(), place);
            assert!(matches!(super::take_teleport_pair(), Some((_, Some(Err(_))))));
        }
        super::stop_teleport_wait(&stop);
        worker.join().unwrap();
        assert!(!super::teleport_pending());
    }

    #[test]
    fn same_place_retry_between_polls_is_a_new_request() {
        let mut slot = super::TeleportSlot::default();
        let request = TeleportRequest::from_info(42, &json!([])).unwrap();
        slot.replace(request.clone());
        let (first, _) = slot.unresolved().unwrap();
        slot.publish(first, Err("refused".into()));
        assert!(slot.unresolved().is_none());
        assert!(matches!(slot.take(), Some((_, Some(Err(_))))));
        slot.replace(request);
        let (second, _) = slot.unresolved().unwrap();
        assert_ne!(first, second);
        slot.publish(first, Err("late".into()));
        assert!(slot.unresolved().is_some());
        slot.publish(second, Err("current".into()));
        slot.publish(second, Err("duplicate".into()));
        assert!(matches!(slot.take(), Some((_, Some(Err(s)))) if s == "current"));
        assert!(slot.take().is_none());
    }

    #[test]
    fn replaced_and_withdrawn_teleports_discard_delayed_answers() {
        let mut slot = super::TeleportSlot::default();
        slot.replace(TeleportRequest::from_info(1, &json!([])).unwrap());
        let (first, _) = slot.unresolved().unwrap();
        slot.replace(TeleportRequest::from_info(2, &json!([])).unwrap());
        slot.publish(first, Err("stale".into()));
        let (second, request) = slot.unresolved().unwrap();
        assert_eq!(request.place_id, 2);
        assert!(matches!(slot.take(), Some((_, None))));
        slot.publish(second, Err("withdrawn".into()));
        assert!(slot.answer.is_none());
    }

    #[test]
    fn a_server_teleport_request_keeps_its_credentials_out_of_reports() {
        // Player.OnTeleportInternal(RequestedFromServer, info), as a lobby's
        // TeleportToPrivateServer sends it (values made up).
        let info = json!([
            ["joinData", "{\"internalData\":{\"teleportType\":\"TeleportToPrivateServer\"}}"],
            ["auth", "{\"mac\":\"m\",\"ver\":5}"],
            ["reservedServerAccessCode", "11111111-2222-4333-8444-555555555555"],
            ["teleportToken", "secret.token.sig"],
            ["placeId", 89509567818589u64]
        ]);
        let request = TeleportRequest::from_info(14787381917, &info).unwrap();
        assert_eq!(request.place_id, 89509567818589);
        assert_eq!(request.access_code(), Some("11111111-2222-4333-8444-555555555555"));
        assert_eq!(request.teleport_token(), Some("secret.token.sig"));
        assert_eq!(request.teleport_type.as_deref(), Some("TeleportToPrivateServer"));
        let shown = format!("{} {:?}", request.summary(), request);
        for secret in ["11111111-2222", "secret.token", "\"m\""] {
            assert!(!shown.contains(secret), "{shown}");
        }
        assert!(TeleportRequest::from_info(0, &json!([])).is_none());
    }

    // The info a lobby's TeleportAsync/TeleportToPrivateServer sends, shaped
    // as the live Anime Crusaders X lobby sent it (values made up).
    fn private_server_info() -> serde_json::Value {
        let join = json!({"accountAge": 26, "internalData": {"teleportType": "TeleportToPrivateServer"},
            "userId": 7, "teleportStartMsSinceEpoch": 1,
            "userData": {"Members": [7], "SourceGameId": 11, "SourcePlaceId": 12,
                "TeleportData": {"level_data": {"Level": "namek_level_1", "levelData": {"map": "namek_cartoon"}},
                    "playersJoining": [7], "pairs": [["a", 1], ["b", 2]], "serverAccessCode": "code-secret-1"}}});
        json!([
            ["auth", "{\"mac\":\"mac-secret\",\"ver\":5}"],
            ["teleportFailedGuid", "guid"],
            ["joinData", join.to_string()],
            ["reservedServerAccessCode", "11111111-2222-4333-8444-555555555555"],
            ["teleportToken", "secret.token.sig"],
            ["teleportType", {"$enum": {"type": "TeleportType", "value": 2}}],
            ["UniverseId", 11],
            ["spawnName", ""],
            ["teleportData", [["level_data", [["Level", "namek_level_1"], ["levelData", [["map", "namek_cartoon"]]]]],
                ["playersJoining", [7.0]], ["serverAccessCode", "code-secret-1"]]],
            ["placeId", 72115712027203u64]
        ])
    }

    #[test]
    fn a_server_teleport_carries_the_signed_join_data_and_teleport_data() {
        let request = TeleportRequest::from_info(72115712027203, &private_server_info()).unwrap();
        // RawJoinData as the real client saves it: auth, joinData, start time.
        let raw: serde_json::Value = serde_json::from_str(request.raw_join_data().unwrap()).unwrap();
        let mut keys: Vec<&str> = raw.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["auth", "joinData", "teleportClientStartMsSinceEpoch"]);
        assert_eq!(raw["auth"], "{\"mac\":\"mac-secret\",\"ver\":5}");
        let join: serde_json::Value = serde_json::from_str(raw["joinData"].as_str().unwrap()).unwrap();
        assert_eq!(join["userData"]["SourcePlaceId"], 12);
        assert!(raw["teleportClientStartMsSinceEpoch"].as_u64().unwrap() > 1_700_000_000_000);
        // The destination client's data is the table the server passed; the
        // signed copy keeps a list of pairs a list.
        let data = &request.arrival().unwrap()["data"];
        assert_eq!(data["level_data"]["levelData"]["map"], "namek_cartoon");
        assert_eq!(data["pairs"], json!([["a", 1], ["b", 2]]));
        assert_eq!(data["playersJoining"], json!([7]));
        let shown = format!("{} {:?}", request.summary(), request);
        for secret in ["mac-secret", "code-secret", "11111111-2222", "secret.token", "namek"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        assert_eq!(request.summary()["join_data"], true);
        assert_eq!(request.summary()["teleport_data"], true);
    }

    #[test]
    fn teleport_data_without_signed_join_data_comes_from_the_variant_dictionary() {
        let info = json!([
            ["teleportData", [["level", 3.0], ["list", [1.0, 2.0]], ["nested", [["k", "v"]]]]],
            ["partyData", "party"],
            ["isTrustedTeleport", true],
            ["trustedDataTable", [["trusted", "yes"]]]
        ]);
        let request = TeleportRequest::from_info(5, &info).unwrap();
        assert_eq!(request.arrival().unwrap()["data"], json!({"level": 3.0, "list": [1.0, 2.0], "nested": {"k": "v"}}));
        let raw: serde_json::Value = serde_json::from_str(request.raw_join_data().unwrap()).unwrap();
        let mut keys: Vec<&str> = raw.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["partyData", "teleportClientStartMsSinceEpoch", "trusted"]);
        // An untrusted teleport never copies the table.
        let info = json!([["trustedDataTable", [["trusted", "yes"]]]]);
        let raw = TeleportRequest::from_info(5, &info).unwrap().raw_join_data().unwrap().to_owned();
        assert!(!raw.contains("trusted"), "{raw}");
        // Nothing passed: the destination still arrived by teleport, with nil data.
        assert_eq!(TeleportRequest::from_info(5, &json!([])).unwrap().arrival().unwrap()["data"], serde_json::Value::Null);
        // A server teleport to a named server joins that server.
        let job = "11111111-2222-4333-8444-555555555555";
        let to_server = TeleportRequest::from_info(5, &json!([["instanceId", job]])).unwrap();
        assert_eq!(to_server.instance(), Some(job));
        assert!(!format!("{:?} {}", to_server, to_server.summary()).contains(job));
        assert_eq!(TeleportRequest::from_info(5, &json!([["instanceId", ""]])).unwrap().instance(), None);
    }

    #[test]
    fn a_script_teleport_names_its_server_and_hands_over_its_arrival() {
        let job = "11111111-2222-4333-8444-555555555555";
        let request = TeleportRequest::local(107573139811370, Some(job.into()), 4,
            Some(json!({"data": {"loading_rejoin": 1}}))).unwrap();
        assert_eq!(request.instance(), Some(job));
        assert_eq!(request.local_request, Some(4));
        assert_eq!(request.teleport_type.as_deref(), Some("TeleportToPlaceInstance"));
        assert_eq!(request.arrival().unwrap()["data"]["loading_rejoin"], 1);
        let raw: serde_json::Value = serde_json::from_str(request.raw_join_data().unwrap()).unwrap();
        assert_eq!(raw.as_object().unwrap().keys().collect::<Vec<_>>(), ["teleportClientStartMsSinceEpoch"]);
        let plain = TeleportRequest::local(5, Some("not-a-job".into()), 1, None).unwrap();
        assert_eq!((plain.instance(), plain.teleport_type.as_deref()), (None, Some("Teleport")));
        assert_eq!(plain.arrival().unwrap(), &json!({"data": null}));
        assert!(TeleportRequest::local(0, None, 1, None).is_none());
        assert_eq!(plain.from_universe(9).source_universe, 9);
    }
}
