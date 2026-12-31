//! Ordinary authenticated HTTPS session and join allocation.
//!
//! This module only carries server-issued values. It does not implement game
//! protocol authentication challenges or synthesize transport credentials.

use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fmt,
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

const MAX_COOKIE: usize = 32 * 1024;
const MAX_REQUEST: usize = 1024 * 1024;
const MAX_BINARY_REQUEST: usize = 64 * 1024 * 1024;
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_CSRF_TOKEN: usize = 8 * 1024;
const MAX_CERT_PINS: usize = 16;
const ALLOWED_HOSTS: &[&str] = &[
    "assetdelivery.roblox.com",
    "users.roblox.com",
    "games.roblox.com",
    "gamejoin.roblox.com",
    "apis.roblox.com",
    "friends.roblox.com",
    "presence.roblox.com",
    "thumbnails.roblox.com",
    "avatar.roblox.com",
    "inventory.roblox.com",
    "privatemessages.roblox.com",
    "trades.roblox.com",
    "groups.roblox.com",
    "catalog.roblox.com",
    "economy.roblox.com",
    // VoiceChatService's settings reads (`rust_host::voice_chat`).
    "voice.roblox.com",
];

#[derive(Clone, PartialEq, Eq)]
struct Secret(String);

impl Secret {
    fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionError(&'static str);
impl SessionError {
    pub(crate) fn new(message: &'static str) -> Self {
        Self(message)
    }
}
impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for SessionError {}

#[derive(Clone)]
pub(crate) struct WireResponse {
    status: u16,
    csrf: Option<String>,
    challenge: bool,
    /// The whole challenge (403 and all three headers), for the person.
    challenge_details: Option<crate::generic_challenge::RobloxChallenge>,
    content_type: String,
    body: Vec<u8>,
}

trait HttpTransport: Send + Sync {
    fn send(
        &self,
        host: &str,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<WireResponse, SessionError>;
}

struct UreqTransport(ureq::Agent);
const HTTPS_BUDGET: Duration = Duration::from_secs(20);
const CONNECT_LIMIT: Duration = Duration::from_secs(8);
const RESET: &str = "Roblox HTTPS connection was interrupted";
const TIMEOUT: &str = "Roblox HTTPS request timed out";
const DNS: &str = "Roblox address lookup failed (DNS)";
const TLS: &str = "Roblox HTTPS security check failed (TLS); check the clock and network";
const REFUSED: &str = "Roblox HTTPS connection was refused";

fn https_failure(error: &ureq::Transport) -> SessionError {
    use std::io::ErrorKind as Io;
    let io = std::error::Error::source(error)
        .and_then(|e| e.downcast_ref::<std::io::Error>()).map(|e| e.kind());
    // Do not expose the URL, response, or underlying error text.
    SessionError::new(match (error.kind(), io) {
        (ureq::ErrorKind::Dns, _) => DNS,
        (_, Some(Io::TimedOut | Io::WouldBlock)) => TIMEOUT,
        (_, Some(Io::ConnectionRefused)) => REFUSED,
        (_, Some(Io::ConnectionReset | Io::ConnectionAborted | Io::BrokenPipe | Io::UnexpectedEof)) => RESET,
        _ if error.message() == Some("tls connection init failed") => TLS,
        (ureq::ErrorKind::ConnectionFailed, _) => "Could not connect to Roblox over HTTPS",
        _ => "HTTPS request failed",
    })
}

impl SessionError {
    /// Only temporary failures may start a new worker. A timed-out join
    /// submission itself must not be replayed automatically.
    pub fn retryable_lookup(&self) -> bool {
        matches!(self.0, RESET | TIMEOUT | DNS | "Roblox lookup temporarily unavailable")
    }

    pub(crate) fn network_message(&self) -> Option<&'static str> {
        matches!(self.0, DNS | TLS | REFUSED | RESET | TIMEOUT).then_some(self.0)
    }
}

fn read_retry<T>(read_only: bool, mut send: impl FnMut(Duration) -> Result<T, SessionError>) -> Result<T, SessionError> {
    let start = std::time::Instant::now();
    let first = send(HTTPS_BUDGET);
    if read_only && matches!(&first, Err(SessionError(RESET | TIMEOUT))) {
        let remaining = HTTPS_BUDGET.saturating_sub(start.elapsed());
        if remaining >= CONNECT_LIMIT {
            return send(remaining);
        }
    }
    first
}

impl UreqTransport {
    fn new() -> Self {
        Self(
            crate::egress::agent_builder()
                .timeout_connect(CONNECT_LIMIT)
                .timeout(HTTPS_BUDGET)
                .redirects(0)
                .build(),
        )
    }
}
impl HttpTransport for UreqTransport {
    fn send(
        &self,
        host: &str,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<WireResponse, SessionError> {
        let url = url::Url::parse(&format!("https://{host}{path}"))
            .map_err(|_| SessionError::new("Request destination is not allowed"))?;
        if url.scheme() != "https"
            || url.host_str() != Some(host)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(SessionError::new("Request destination is not allowed"));
        }
        self.send_url(&url, host, method, headers, body)
    }
}

impl UreqTransport {
    /// `send` once the destination is checked; tests point it at a local
    /// listener to read what goes on the wire.
    fn send_url(
        &self,
        url: &url::Url,
        host: &str,
        method: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<WireResponse, SessionError> {
        let mut request = match method {
            "GET" => self.0.get(url.as_str()),
            "POST" => self.0.post(url.as_str()),
            "PUT" => self.0.put(url.as_str()),
            "DELETE" => self.0.delete(url.as_str()),
            _ => return Err(SessionError::new("Unsupported method")),
        };
        for (key, value) in headers {
            request = request.set(key, value);
        }
        // Only retry the read-only account and game lookups used during join.
        let lookup = method == "GET" && body.is_none()
            && matches!(host, "users.roblox.com" | "games.roblox.com");
        let send = |req: ureq::Request| {
            let result = match body {
                Some(bytes) => req.send_bytes(bytes),
                None => req.call(),
            };
            match result {
                Ok(r) | Err(ureq::Error::Status(_, r)) => Self::read_response(r),
                Err(ureq::Error::Transport(e)) => Err(https_failure(&e)),
            }
        };
        if lookup {
            read_retry(true, |remaining| send(request.clone().timeout(remaining)))
        } else {
            send(request)
        }
    }
}

impl UreqTransport {
    fn read_response(response: ureq::Response) -> Result<WireResponse, SessionError> {
        let status = response.status();
        let csrf = response.header("x-csrf-token").map(str::to_owned);
        let challenge = response.header("rblx-challenge-id").is_some();
        let challenge_details = crate::generic_challenge::RobloxChallenge::from_headers(
            status,
            response.header("rblx-challenge-id"),
            response.header("rblx-challenge-type"),
            response.header("rblx-challenge-metadata"),
        );
        let content_type = response
            .header("content-type")
            .unwrap_or("")
            .chars()
            .take(256)
            .collect();
        let mut body = Vec::new();
        response
            .into_reader()
            .take((MAX_RESPONSE + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|e| {
                use std::io::ErrorKind::*;
                SessionError::new(match (status, challenge, e.kind()) {
                    (200, false, UnexpectedEof | ConnectionReset | ConnectionAborted) => RESET,
                    (200, false, TimedOut | WouldBlock) => TIMEOUT,
                    _ => "HTTPS response could not be read",
                })
            })?;
        Ok(WireResponse {
            status,
            csrf,
            challenge,
            challenge_details,
            content_type,
            body,
        })
    }
}

/// An authenticated session. Its cookie and cached anti-CSRF tokens are never
/// included in Debug output; callers should construct it from a secret store.
pub struct RobloxSession {
    cookie: Secret,
    csrf: std::sync::Mutex<HashMap<String, Secret>>,
    transport: Box<dyn HttpTransport>,
    /// The place this session plays: asset delivery checks a game's private
    /// assets (its own animations ...) against the place, like Roblox's client.
    asset_place_id: Option<u64>,
}
impl fmt::Debug for RobloxSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RobloxSession")
            .field("cookie", &"[REDACTED]")
            .field("csrf_hosts", &self.csrf.lock().map(|m| m.len()).unwrap_or_default())
            .finish_non_exhaustive()
    }
}
impl RobloxSession {
    pub fn new(cookie: &str) -> Result<Self, SessionError> {
        Self::with_transport(cookie, Box::new(UreqTransport::new()))
    }
    /// A second session for the same account with its own connection pool
    /// (one for asset delivery while this one keeps joining, after a teleport).
    /// It keeps the place asset delivery is asked from: a fork used to drop
    /// it, so Save game's lookups went out without the game and the game's
    /// private animations, sounds and meshes came back 403.
    pub fn fork(&self) -> Result<Self, SessionError> {
        let mut fork = Self::new(self.cookie.expose())?;
        fork.asset_place_id = self.asset_place_id;
        Ok(fork)
    }
    fn with_transport(
        cookie: &str,
        transport: Box<dyn HttpTransport>,
    ) -> Result<Self, SessionError> {
        if cookie.len() > MAX_COOKIE {
            return Err(SessionError::new("Invalid account session"));
        }
        let mut cookie = cookie.trim();
        if let Some(value) = cookie.strip_prefix(".ROBLOSECURITY=") {
            cookie = value.trim_end_matches(';');
        }
        if cookie.is_empty() || !cookie.bytes().all(|b| (33..=126).contains(&b) && b != b';') {
            return Err(SessionError::new(
                "Cookie must contain only the cookie value",
            ));
        }
        Ok(Self {
            cookie: Secret(cookie.to_owned()),
            csrf: std::sync::Mutex::default(),
            transport,
            asset_place_id: None,
        })
    }
    /// Send `Roblox-Place-Id` with asset delivery requests.
    pub fn with_asset_place(mut self, place_id: u64) -> Self {
        self.asset_place_id = Some(place_id).filter(|id| *id > 0);
        self
    }

    /// Whether this session's cookie is the one saved in `path` (the
    /// owner's own account files), compared without exposing either.
    pub fn cookie_matches_file(&self, path: &std::path::Path) -> bool {
        let Ok(text) = std::fs::read_to_string(path) else { return false };
        let mut saved = text.trim();
        if let Some(value) = saved.strip_prefix(".ROBLOSECURITY=") {
            saved = value.trim_end_matches(';');
        }
        !saved.is_empty() && saved == self.cookie.expose()
    }

    pub fn request(
        &mut self,
        host: &str,
        path: &str,
        method: &str,
        payload: Option<&Value>,
        csrf_retry: bool,
    ) -> Result<HttpReply, SessionError> {
        self.request_with_headers(host, path, method, payload, csrf_retry, &[])
    }

    fn headers(&self, host: &str, has_body: bool, extra: &[(&str, String)], redact: bool) -> Vec<(String, String)> {
        let mut headers = vec![
            (
                "Cookie".into(),
                if redact { ".ROBLOSECURITY=[redacted]".into() } else { format!(".ROBLOSECURITY={}", self.cookie.expose()) },
            ),
            ("Accept".into(), "application/json".into()),
            // The three headers the 0.751 macOS client's request constructor
            // (sub_10221E87C) gives every request, gamejoin included, in its
            // order. It sends no Origin, Referer, Accept-Language or
            // Roblox-Browser-Asset-Request. gamejoin rejects unknown agents
            // with status 12 ("Game 211"), so the User-Agent is the client's
            // own with the live version.
            ("Cache-Control".into(), "no-cache".into()),
            ("Connection".into(), "keep-alive".into()),
            ("User-Agent".into(), crate::client_version::user_agent()),
        ];
        if has_body {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        if let Some(place) = self.asset_place_id.filter(|_| host == "assetdelivery.roblox.com") {
            headers.push(("Roblox-Place-Id".into(), place.to_string()));
        }
        for (key, value) in extra {
            headers.push(((*key).to_owned(), value.clone()));
        }
        let csrf = self.csrf.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = csrf.get(host) {
            headers.push(("X-CSRF-TOKEN".into(), if redact { "[redacted]".into() } else { token.expose().to_owned() }));
        } else if redact && host == "apis.roblox.com" {
            headers.push(("X-CSRF-TOKEN".into(), "[redacted: taken from Roblox's 403 answer to the first try]".into()));
        }
        headers
    }

    /// The request `request_with_headers` would send, with the cookie and
    /// anti-CSRF token redacted (a purchase's dry run).
    pub fn preview_request(&self, host: &str, path: &str, method: &str, payload: Option<&Value>, extra: &[(&str, String)]) -> Value {
        let headers: Vec<Value> = self
            .headers(host, payload.is_some(), extra, true)
            .into_iter()
            .map(|(k, v)| json!([k, v]))
            .collect();
        json!({"method": method, "url": format!("https://{host}{path}"), "headers": headers, "body": payload})
    }

    /// `request` with extra headers the Roblox client sends on some calls
    /// (`Roblox-Place-Id` on a purchase made in a game).
    pub fn request_with_headers(
        &mut self,
        host: &str,
        path: &str,
        method: &str,
        payload: Option<&Value>,
        csrf_retry: bool,
        extra: &[(&str, String)],
    ) -> Result<HttpReply, SessionError> {
        self.send_request(host, path, method, payload, csrf_retry, extra)
    }

    // The asset backend serializes delivery POSTs, but read-only badge
    // calls need not wait for them. Never hold the token lock over I/O.
    pub(crate) fn send_request(
        &self, host: &str, path: &str, method: &str, payload: Option<&Value>,
        csrf_retry: bool, extra: &[(&str, String)],
    ) -> Result<HttpReply, SessionError> {
        // Roblox- headers the client sends on some calls, and the three a
        // held join carries again once a person completed its challenge.
        if extra.iter().any(|(key, value)| {
            let limit = match *key {
                "rblx-challenge-id" | "rblx-challenge-type" => 128,
                "rblx-challenge-metadata" => crate::generic_challenge::MAX_METADATA,
                _ if key.starts_with("Roblox-") => 256,
                _ => 0,
            };
            value.is_empty() || value.len() > limit || !value.bytes().all(|b| (33..=126).contains(&b))
        }) {
            return Err(SessionError::new("Request header is not allowed"));
        }
        let badge_read = host == "badges.roblox.com" && method == "GET" && payload.is_none()
            && path.strip_prefix("/v1/users/")
                .and_then(|s| s.split_once("/badges/awarded-dates?badgeIds="))
                .is_some_and(|(user, ids)| {
                    let decimal = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
                    decimal(user) && ids.split(',').all(decimal)
                });
        if !(badge_read || ALLOWED_HOSTS.contains(&host)) || !valid_path(path) {
            return Err(SessionError::new("Request destination is not allowed"));
        }
        if method != "GET"
            && method != "POST"
            && !(method == "DELETE" && host == "groups.roblox.com")
        {
            return Err(SessionError::new("Unsupported method"));
        }
        let body = payload
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|_| SessionError::new("Request payload could not be encoded"))?;
        if body.as_ref().is_some_and(|body| body.len() > MAX_REQUEST) {
            return Err(SessionError::new("Request payload exceeded the size limit"));
        }
        for attempt in 0..if csrf_retry { 2 } else { 1 } {
            let headers = self.headers(host, body.is_some(), extra, false);
            let wire = self
                .transport
                .send(host, method, path, &headers, body.as_deref())?;
            if wire.body.len() > MAX_RESPONSE {
                return Err(SessionError::new("Response exceeded the size limit"));
            }
            if wire.status == 403 && attempt == 0 && csrf_retry && !wire.challenge {
                if let Some(token) = wire.csrf.as_ref().filter(|v| valid_csrf_token(v)) {
                    self.csrf.lock().unwrap_or_else(|e| e.into_inner())
                        .insert(host.to_owned(), Secret(token.clone()));
                    continue;
                }
            }
            let data = serde_json::from_slice(&wire.body).ok();
            return Ok(HttpReply {
                http_status: wire.status,
                challenge_present: wire.challenge,
                challenge: wire.challenge_details,
                content_type: wire.content_type,
                data,
            });
        }
        Err(SessionError::new("Request retry was exhausted"))
    }

    pub(crate) fn request_bytes(
        &mut self,
        host: &str,
        path: &str,
        method: &str,
        content_type: &str,
        body: &[u8],
    ) -> Result<HttpReply, SessionError> {
        if !ALLOWED_HOSTS.contains(&host)
            || !matches!(method, "POST" | "PUT")
            || !valid_path(path)
            || body.len() > MAX_BINARY_REQUEST
            || content_type.is_empty()
            || content_type.len() > 256
            || content_type.contains(['\r', '\n'])
        {
            return Err(SessionError::new("Asset upload request is not allowed"));
        }
        for attempt in 0..2 {
            let mut headers = vec![
                ("Cookie".into(), format!(".ROBLOSECURITY={}", self.cookie.expose())),
                ("Accept".into(), "application/json".into()),
                // The real client's defaults, as in `headers`.
                ("Cache-Control".into(), "no-cache".into()),
                ("Connection".into(), "keep-alive".into()),
                ("User-Agent".into(), crate::client_version::user_agent()),
                ("Content-Type".into(), content_type.to_owned()),
            ];
            if let Some(token) = self.csrf.get_mut().unwrap_or_else(|e| e.into_inner()).get(host) {
                headers.push(("X-CSRF-TOKEN".into(), token.expose().to_owned()));
            }
            let wire = self.transport.send(host, method, path, &headers, Some(body))?;
            if wire.body.len() > MAX_RESPONSE {
                return Err(SessionError::new("Response exceeded the size limit"));
            }
            if wire.status == 403 && attempt == 0 && !wire.challenge {
                if let Some(token) = wire.csrf.as_ref().filter(|value| valid_csrf_token(value)) {
                    self.csrf.get_mut().unwrap_or_else(|e| e.into_inner()).insert(host.to_owned(), Secret(token.clone()));
                    continue;
                }
            }
            let data = serde_json::from_slice(&wire.body).ok();
            return Ok(HttpReply {
                http_status: wire.status,
                challenge_present: wire.challenge,
                challenge: wire.challenge_details,
                content_type: wire.content_type,
                data,
            });
        }
        Err(SessionError::new("Request retry was exhausted"))
    }
}

/// A session with scripted replies for other modules' tests: each request
/// gets the next (status, JSON body); requests are recorded as (method, path,
/// headers, body).
#[cfg(test)]
pub(crate) fn scripted_session(
    replies: Vec<(u16, String)>,
) -> (RobloxSession, std::sync::Arc<std::sync::Mutex<Vec<(String, String, Vec<(String, String)>, Option<Vec<u8>>)>>>) {
    use std::sync::{Arc, Mutex};
    type Log = Arc<Mutex<Vec<(String, String, Vec<(String, String)>, Option<Vec<u8>>)>>>;
    struct Scripted(Mutex<Vec<(u16, String)>>, Log);
    impl HttpTransport for Scripted {
        fn send(&self, _host: &str, method: &str, path: &str, headers: &[(String, String)], body: Option<&[u8]>) -> Result<WireResponse, SessionError> {
            self.1.lock().unwrap().push((method.into(), path.into(), headers.to_vec(), body.map(<[u8]>::to_vec)));
            let mut replies = self.0.lock().unwrap();
            if replies.is_empty() {
                return Err(SessionError::new("no scripted reply"));
            }
            let (status, body) = replies.remove(0);
            Ok(WireResponse { status, csrf: None, challenge: false, challenge_details: None, content_type: "application/json".into(), body: body.into_bytes() })
        }
    }
    let log: Log = Arc::default();
    let session = RobloxSession::with_transport("scripted-cookie", Box::new(Scripted(Mutex::new(replies), log.clone()))).unwrap();
    (session, log)
}

/// One request a `scripted_web_session` saw: host, method, path, headers, body.
#[cfg(test)]
pub(crate) type ScriptedCall = (String, String, String, Vec<(String, String)>, Option<Vec<u8>>);

/// Like `scripted_session`, for tests that check the host and Roblox's
/// anti-CSRF handshake: each reply is (status, x-csrf-token header, body).
#[cfg(test)]
pub(crate) fn scripted_web_session(
    replies: Vec<(u16, Option<String>, String)>,
) -> (RobloxSession, std::sync::Arc<std::sync::Mutex<Vec<ScriptedCall>>>) {
    use std::sync::{Arc, Mutex};
    type Log = Arc<Mutex<Vec<ScriptedCall>>>;
    struct Scripted(Mutex<Vec<(u16, Option<String>, String)>>, Log);
    impl HttpTransport for Scripted {
        fn send(&self, host: &str, method: &str, path: &str, headers: &[(String, String)], body: Option<&[u8]>) -> Result<WireResponse, SessionError> {
            // The voice settings reads every joined client sends (`rust_host::voice_chat`)
            // go out on their own thread at no fixed moment; they take no scripted reply.
            if host == "voice.roblox.com" {
                return Err(SessionError::new("no scripted voice reply"));
            }
            self.1.lock().unwrap().push((host.into(), method.into(), path.into(), headers.to_vec(), body.map(<[u8]>::to_vec)));
            let mut replies = self.0.lock().unwrap();
            if replies.is_empty() {
                return Err(SessionError::new("no scripted reply"));
            }
            let (status, csrf, body) = replies.remove(0);
            Ok(WireResponse { status, csrf, challenge: false, challenge_details: None, content_type: "application/json".into(), body: body.into_bytes() })
        }
    }
    let log: Log = Arc::default();
    let session = RobloxSession::with_transport("scripted-cookie", Box::new(Scripted(Mutex::new(replies), log.clone()))).unwrap();
    (session, log)
}

fn valid_path(path: &str) -> bool {
    if !path.starts_with('/')
        || path.contains('\\')
        || path.contains('#')
        || path.bytes().any(|b| b < 32 || b == 127 || b == b' ')
    {
        return false;
    }
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    let (raw_path, raw_query) = path
        .split_once('?')
        .map(|(p, q)| (p, Some(q)))
        .unwrap_or((path, None));
    let Ok(url) = url::Url::parse(&format!("https://gamejoin.roblox.com{path}")) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("gamejoin.roblox.com")
        && url.path() == raw_path
        && url.query() == raw_query
        && url.fragment().is_none()
}

fn valid_csrf_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_CSRF_TOKEN
        && token.bytes().all(|b| (33..=126).contains(&b))
}

pub struct HttpReply {
    pub http_status: u16,
    pub challenge_present: bool,
    /// The challenge a person can complete, when the reply is one.
    pub challenge: Option<crate::generic_challenge::RobloxChallenge>,
    pub content_type: String,
    pub data: Option<Value>,
}
impl fmt::Debug for HttpReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpReply")
            .field("http_status", &self.http_status)
            .field("challenge_present", &self.challenge_present)
            .field("challenge", &self.challenge)
            .field("content_type_length", &self.content_type.len())
            .field(
                "data",
                &self.data.as_ref().map(|_| "[REDACTED RESPONSE BODY]"),
            )
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    AltOwnedPublicPlace,
    UserSelectedPlace,
    UserSelectedPrivateServer,
}
#[derive(Clone, Debug)]
pub struct JoinTarget {
    pub place_id: u64,
    pub is_playable: bool,
    pub selection: Selection,
    pub job_id: Option<String>,
}
#[derive(Clone)]
pub struct PrivateInvite {
    pub place_id: u64,
    pub owner_user_id: u64,
    pub private_server_id: u64,
    credential: Secret,
    credential_kind: PrivateInviteKind,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrivateInviteKind {
    LinkCode,
    OwnedAccessCode,
}
impl PrivateInvite {
    pub fn new(
        place_id: u64,
        owner_user_id: u64,
        private_server_id: u64,
        link_code: &str,
    ) -> Result<Self, SessionError> {
        if link_code.is_empty()
            || link_code.len() > 4096
            || link_code.bytes().any(|b| b <= 32 || b == 127)
        {
            return Err(SessionError::new("Invalid private invite"));
        }
        Ok(Self {
            place_id,
            owner_user_id,
            private_server_id,
            credential: Secret(link_code.to_owned()),
            credential_kind: PrivateInviteKind::LinkCode,
        })
    }

    pub fn new_owned_access_code(
        place_id: u64,
        owner_user_id: u64,
        private_server_id: u64,
        access_code: &str,
    ) -> Result<Self, SessionError> {
        let mut invite = Self::new(place_id, owner_user_id, private_server_id, access_code)?;
        invite.credential_kind = PrivateInviteKind::OwnedAccessCode;
        Ok(invite)
    }
}
impl fmt::Debug for PrivateInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateInvite")
            .field("place_id", &self.place_id)
            .field("owner_user_id", &self.owner_user_id)
            .field("private_server_id", &self.private_server_id)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SessionTicketMetadata {
    client_ticket: Option<Secret>,
    join_ticket: Option<Secret>,
}
impl fmt::Debug for SessionTicketMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionTicketMetadata")
            .field(
                "client_ticket",
                &self.client_ticket.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "join_ticket",
                &self.join_ticket.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}
impl SessionTicketMetadata {
    pub fn client_ticket(&self) -> Option<&str> {
        self.client_ticket.as_ref().map(Secret::expose)
    }
    pub fn join_ticket(&self) -> Option<&str> {
        self.join_ticket.as_ref().map(Secret::expose)
    }
}

/// The teleport arrival record kept with a teleport's join (never a
/// packet-144 field: `login::player_join_info` copies named fields only).
pub(crate) const TELEPORT_ARRIVAL_FIELD: &str = "$teleportArrival";

/// Explicit allocation fields parsed only from the HTTPS server's issued
/// `joinScript`. Fields required for native transport can be handed to the
/// transport constructor once all validation succeeds.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedJoinAllocation {
    pub place_id: u64,
    /// User identity and session id issued by the allocation response.
    /// `user_id` is checked against the authenticated account before return.
    pub user_id: u64,
    pub user_name: String,
    pub display_name: String,
    pub has_verified_badge: bool,
    session_id: Secret,
    pub endpoint: Option<SocketAddr>,
    pub backend: Option<Ipv4Addr>,
    token: Option<[u8; 16]>,
    pub certificate_sha256: Vec<[u8; 32]>,
    /// Local feature offer; the allocation-only path enables no optional bits.
    pub capabilities: u64,
    pub game_id: Option<String>,
    /// Numeric VIP-management id selected from the authenticated account list.
    pub requested_vip_server_id: Option<u64>,
    /// Routing id actually issued in the join response; it may be a UUID and
    /// is deliberately distinct from the numeric VIP-management id.
    private_server_routing_id: Option<Secret>,
    pub private_server_owner_id: Option<u64>,
    pub tickets: SessionTicketMetadata,
    // Kept private and omitted from Debug. These exact fields belong to this
    // allocation; a live owner must not reconstruct them from another join.
    pub(crate) game_join_fields: Value,
    game_join_ticket: Option<Value>,
}
impl IssuedJoinAllocation {
    /// The join's plain numbers and flags (place version, universe, data
    /// center ...), with every field that could hold a secret left out.
    pub fn public_join_fields(&self) -> Value {
        let secrets = self.secret_values();
        let mut out = serde_json::Map::new();
        if let Value::Object(map) = &self.game_join_fields {
            for (key, value) in map {
                let lower = key.to_ascii_lowercase();
                if ["ticket", "session", "token", "signature", "secret", "cookie", "key", "auth", "address", "ip", "port", "url"]
                    .iter()
                    .any(|word| lower.contains(word))
                {
                    continue;
                }
                match value {
                    Value::Number(_) | Value::Bool(_) => {
                        out.insert(key.clone(), value.clone());
                    }
                    Value::String(text) if text.len() <= 64 && !secrets.iter().any(|s| text.contains(s.as_str())) => {
                        out.insert(key.clone(), value.clone());
                    }
                    _ => {}
                }
            }
        }
        Value::Object(out)
    }

    /// Every secret this join carries (tickets, session id, private server
    /// routing id, and the join fields that hold tickets or signatures), for
    /// logs that must never contain them.
    pub fn secret_values(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |text: &str| {
            if text.len() >= 8 && !out.iter().any(|s: &String| s == text) {
                out.push(text.to_owned());
            }
        };
        push(self.session_id.expose());
        if let Some(ticket) = self.tickets.client_ticket() {
            push(ticket);
        }
        if let Some(ticket) = self.tickets.join_ticket() {
            push(ticket);
        }
        if let Some(id) = &self.private_server_routing_id {
            push(id.expose());
        }
        fn walk(value: &Value, key: &str, push: &mut dyn FnMut(&str)) {
            match value {
                Value::Object(map) => {
                    for (k, v) in map {
                        walk(v, k, push);
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        walk(item, key, push);
                    }
                }
                Value::String(text) => {
                    let lower = key.to_ascii_lowercase();
                    if ["ticket", "session", "token", "signature", "secret", "cookie", "key", "auth"]
                        .iter()
                        .any(|word| lower.contains(word))
                    {
                        push(text);
                    }
                }
                _ => {}
            }
        }
        walk(&self.game_join_fields, "", &mut push);
        // The signed teleport join data (auth, joinData) and the teleport
        // data, which games fill with server ids and access codes.
        if let Some(raw) = self.game_join_fields.get("RawJoinData").and_then(Value::as_str) {
            push(raw);
            if let Ok(Value::Object(parts)) = serde_json::from_str::<Value>(raw) {
                for value in parts.values() {
                    if let Some(text) = value.as_str() { push(text); }
                }
            }
        }
        fn walk_arrival(value: &Value, key: &str, depth: usize, push: &mut dyn FnMut(&str)) {
            match value {
                Value::Object(map) if depth < 32 => map.iter().for_each(|(k, v)| walk_arrival(v, k, depth + 1, push)),
                Value::Array(items) if depth < 32 => items.iter().for_each(|v| walk_arrival(v, key, depth + 1, push)),
                Value::String(text) => {
                    let lower = key.to_ascii_lowercase();
                    if ["code", "job", "token", "auth", "key", "secret", "server", "guid", "ticket", "session"]
                        .iter().any(|word| lower.contains(word))
                    {
                        push(text);
                    }
                }
                _ => {}
            }
        }
        if let Some(arrival) = self.game_join_fields.get(TELEPORT_ARRIVAL_FIELD) {
            walk_arrival(arrival, "", 0, &mut push);
        }
        if let Some(ticket) = &self.game_join_ticket {
            walk(ticket, "ticket", &mut push);
        }
        out
    }
    pub fn session_id(&self) -> &str {
        self.session_id.expose()
    }
    /// This join is the destination of a teleport: the handshake says so as
    /// the real client's does (IsTeleportedIn, PreviousUniverseId and the
    /// RawJoinData its TeleportService saved), and the destination VM gets
    /// the teleport data. Only the teleport's own fields replace gamejoin's.
    pub(crate) fn arrive_by_teleport(&mut self, request: &crate::session_control::TeleportRequest) {
        let Some(fields) = self.game_join_fields.as_object_mut() else { return };
        fields.insert("IsTeleportedIn".into(), Value::Bool(true));
        fields.insert("PreviousUniverseId".into(), json!(request.source_universe));
        if let Some(raw) = request.raw_join_data() {
            fields.insert("RawJoinData".into(), json!(raw));
        }
        if let Some(arrival) = request.arrival() {
            fields.insert(TELEPORT_ARRIVAL_FIELD.into(), arrival.clone());
        }
    }
    pub fn token(&self) -> Option<&[u8; 16]> {
        self.token.as_ref()
    }
    pub fn private_server_routing_id(&self) -> Option<&str> {
        self.private_server_routing_id.as_ref().map(Secret::expose)
    }
    pub fn is_transport_ready(&self) -> bool {
        self.endpoint.is_some()
            && self.backend.is_some()
            && self.token.is_some()
            && !self.certificate_sha256.is_empty()
    }
    /// Prepare ordered login messages from this allocation only. Wire bytes
    /// contain credentials and intentionally have no logging/Debug wrapper.
    pub fn game_login_packets(
        &self,
        range: Option<(u8, u8)>,
    ) -> Result<Vec<Vec<u8>>, SessionError> {
        let ticket = self
            .tickets
            .client_ticket()
            .ok_or_else(|| SessionError::new("Issued client ticket missing"))?;
        // One build for the whole login: the one the User-Agent gamejoin
        // just got names (its version in UserAgentStr, its keys and words),
        // read without touching the network on the way into the game, and
        // pinned for the rest of this process (`login_build`).
        let build = crate::client_version::login_build();
        let encode = || -> Result<Vec<Vec<u8>>, crate::login::LoginCodecError> {
            Ok(vec![
                crate::login::issued_early_auth(ticket)?,
                crate::login::protocol_sync(
                    &self.game_join_fields,
                    self.game_join_ticket.as_ref(),
                    range,
                    build,
                )?,
                crate::login::verification_packet(build)?,
                crate::login::ticket_packet(&self.game_join_fields, build)?,
                crate::login::server_id_packet(),
            ])
        };
        encode().map_err(|_| SessionError::new("Issued game login fields could not be encoded"))
    }
}
impl fmt::Debug for IssuedJoinAllocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedJoinAllocation")
            .field("place_id", &self.place_id)
            .field("user_id", &"[VERIFIED]")
            .field("user_name", &"[REDACTED]")
            .field("display_name", &"[REDACTED]")
            .field("has_verified_badge", &self.has_verified_badge)
            .field("session_id", &"[REDACTED]")
            .field("endpoint", &self.endpoint)
            .field("backend", &self.backend)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("certificate_pin_count", &self.certificate_sha256.len())
            .field("capabilities", &self.capabilities)
            .field("game_id", &self.game_id)
            .field("requested_vip_server_id", &self.requested_vip_server_id)
            .field(
                "private_server_routing_id",
                &self
                    .private_server_routing_id
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field("private_server_owner_id", &self.private_server_owner_id)
            .field("tickets", &self.tickets)
            .finish()
    }
}

#[derive(Debug)]
pub enum AllocationResult {
    Pending {
        status: i64,
        http_status: u16,
    },
    Challenge {
        http_status: u16,
        /// None when Roblox's reply lacked a header the page needs.
        challenge: Option<crate::generic_challenge::RobloxChallenge>,
    },
    Rejected {
        http_status: u16,
        status: Option<i64>,
        /// Roblox's own explanation from the reply, when it sent one; for a
        /// creator ban, the words the client builds from the ban's details.
        message: Option<String>,
    },
    Ready(IssuedJoinAllocation),
}

/// gamejoin statuses the official client keeps polling (from its join
/// handler): 0/1 waiting for a server, 13 "Flooded" (rate-limited, retried
/// with backoff) and 22 "Queued" (waiting for a slot in the chosen server).
pub const JOIN_STATUS_FLOODED: i64 = 13;
pub const JOIN_STATUS_QUEUED: i64 = 22;
/// gamejoin status for a creator ban (Players:BanAsync). Its `message` starts
/// with an internal note ("<This text is not reviewed by UX because it is not
/// displayed to users. ...>"): the client never shows it and builds its own
/// text from `statusData.creatorExperienceBan`.
pub const JOIN_STATUS_CREATOR_BAN: i64 = 23;

/// What the Roblox client says when a creator ban stops a join (GameJoinUtil
/// in 0.751, error 600): "You were banned from this experience." or, while a
/// timed ban runs, "You were banned from this experience for 2 days, 3 hours,
/// 5 minutes.", then " Moderation message:" and the reason the creator gave,
/// when there is one. The client puts the reason in its own paragraph; here it
/// stays on one line, like every reason Rove shows. (The client can also name
/// the ban list, behind a flag that is off.) `now` is UTC microseconds.
pub fn creator_ban_message(status_data: Option<&Value>, now: i64) -> String {
    // A missing or unreadable ban reads as fields with no value, as it does
    // in the client: the plain sentence and no reason.
    let ban = &status_data.unwrap_or(&Value::Null)["creatorExperienceBan"];
    let mut text = match creator_ban_seconds_left(ban, now) {
        Some(left) => format!("You were banned from this experience for {}.", ban_time_words(left)),
        None => "You were banned from this experience.".to_owned(),
    };
    let reason = ban["displayReason"].as_str().unwrap_or("")
        .chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>();
    // BanAsync takes a DisplayReason of up to 400 characters.
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect::<String>();
    if !reason.is_empty() {
        text.push_str(" Moderation message: ");
        text.push_str(&reason);
    }
    text
}

/// Whole seconds left on a timed ban, counted as the client counts them, or
/// none: a permanent ban (`durationSeconds` 0 or less), one that has run out,
/// or a start time the client's ISO 8601 parse can't read.
fn creator_ban_seconds_left(ban: &Value, now: i64) -> Option<i64> {
    let duration = &ban["durationSeconds"];
    // The client takes an integer, or a number cut to one, and 0 otherwise.
    let seconds = duration.as_i64().or_else(|| duration.as_f64().map(|s| s as i64)).unwrap_or(0);
    if seconds <= 0 {
        return None;
    }
    let start = crate::rust_host::temporal::iso_micros(ban["startTime"].as_str()?)?;
    // It multiplies the seconds as a 32-bit int, so they wrap: from 2^31 they
    // turn negative and the ban reads as over.
    let end = start.saturating_add(i64::from(seconds as i32) * 1_000_000);
    (now < end).then(|| end / 1_000_000 - now / 1_000_000)
}

/// The client's words for the time left: "2 days, 3 hours, 5 minutes",
/// "1 hour, 0 minutes", and "1 minute" for anything under two minutes.
fn ban_time_words(seconds: i64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds % 86_400 / 3_600, seconds % 3_600 / 60);
    let mut words = if seconds < 60 || minutes == 1 { "1 minute".to_owned() } else { format!("{minutes} minutes") };
    if hours > 0 {
        words = format!("{hours} {}, {words}", if hours == 1 { "hour" } else { "hours" });
    }
    if days > 0 {
        words = format!("{days} {}, {words}", if days == 1 { "day" } else { "days" });
    }
    words
}

fn unix_micros_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_micros()).unwrap_or(i64::MAX))
}

/// Performs the normal join-allocation exchange; caller owns any retry delay.
pub fn request_allocation(
    session: &mut RobloxSession,
    target: &JoinTarget,
    invite: Option<&PrivateInvite>,
    attempt_id: &str,
    expected_user_id: u64,
) -> Result<AllocationResult, SessionError> {
    request_allocation_answering(session, target, invite, attempt_id, expected_user_id, None)
}

/// `request_allocation`, resending the held join with a completed
/// challenge's three headers when there is one (the same body, the same
/// attempt id, as the client resends its held request).
pub fn request_allocation_answering(
    session: &mut RobloxSession,
    target: &JoinTarget,
    invite: Option<&PrivateInvite>,
    attempt_id: &str,
    expected_user_id: u64,
    answered: Option<(&crate::generic_challenge::RobloxChallenge, &crate::generic_challenge::ChallengeAnswer)>,
) -> Result<AllocationResult, SessionError> {
    if !target.is_playable {
        return Err(SessionError::new("Target is not verified playable"));
    }
    if attempt_id.len() != 36 || !canonical_uuid(attempt_id) {
        return Err(SessionError::new("Invalid join attempt identifier"));
    }
    let private = target.selection == Selection::UserSelectedPrivateServer;
    if private && invite.map(|i| i.place_id) != Some(target.place_id) {
        return Err(SessionError::new(
            "Private invite does not match selected place",
        ));
    }
    if !private && invite.is_some() {
        return Err(SessionError::new("Unexpected private invite"));
    }
    let mut payload =
        json!({"placeId":target.place_id,"gameJoinAttemptId":attempt_id,"isTeleport":false});
    let endpoint = if private {
        "/v1/join-private-game"
    } else {
        "/v1/join-game"
    };
    if private {
        let invite = invite.expect("validated");
        match invite.credential_kind {
            PrivateInviteKind::LinkCode => payload["linkCode"] = json!(invite.credential.expose()),
            PrivateInviteKind::OwnedAccessCode => {
                payload["accessCode"] = json!(invite.credential.expose())
            }
        }
    }
    let endpoint = if let Some(job) = target.job_id.as_deref() {
        if private || !canonical_uuid(job) {
            return Err(SessionError::new("Invalid public server selection"));
        }
        payload["gameId"] = json!(job);
        "/v1/join-game-instance"
    } else {
        endpoint
    };
    let headers = answered.map(|(challenge, answer)| challenge.resend_headers(answer));
    let reply = session.request_with_headers(
        "gamejoin.roblox.com",
        endpoint,
        "POST",
        Some(&payload),
        true,
        headers.as_ref().map_or(&[][..], |h| &h[..]),
    )?;
    allocation_from_reply(reply, target, invite, expected_user_id)
}

/// A teleport to a place (or one of its servers) that is not a reserved
/// server, requested the way the real 0.751 client does (sub_104CD3E98 for
/// /v1/join-game, sub_104CD501C for /v1/join-game-instance; both add the
/// server's teleportToken through sub_104CD274C): `isTeleport` true. A
/// non-root place that allows only teleports refuses the same join without
/// it (status 12, "Cannot join this non-root place due to join restrictions").
pub fn request_teleport_allocation(
    session: &mut RobloxSession,
    place_id: u64,
    instance: Option<&str>,
    teleport_token: Option<&str>,
    attempt_id: &str,
    expected_user_id: u64,
) -> Result<AllocationResult, SessionError> {
    if place_id == 0 || place_id > 9_007_199_254_740_991 {
        return Err(SessionError::new("Teleport place id is invalid"));
    }
    if attempt_id.len() != 36 || !canonical_uuid(attempt_id) {
        return Err(SessionError::new("Invalid join attempt identifier"));
    }
    let mut payload = json!({"placeId":place_id,"isTeleport":true,"gameJoinAttemptId":attempt_id});
    let endpoint = match instance {
        Some(job) if canonical_uuid(job) => {
            payload["gameId"] = json!(job);
            "/v1/join-game-instance"
        }
        Some(_) => return Err(SessionError::new("Invalid public server selection")),
        None => "/v1/join-game",
    };
    if let Some(token) = teleport_token {
        payload["teleportToken"] = json!(token);
    }
    let reply = session.request("gamejoin.roblox.com", endpoint, "POST", Some(&payload), true)?;
    let target = JoinTarget {
        place_id,
        is_playable: true,
        selection: Selection::UserSelectedPlace,
        job_id: instance.map(str::to_owned),
    };
    allocation_from_reply(reply, &target, None, expected_user_id)
}

/// A server-initiated teleport into a reserved server, requested the way the
/// Roblox client does (GameJoinUtil::initiateTeleportToReservedServer):
/// POST /v1/join-reserved-game with the place, `isTeleport` true, the
/// server's `reservedServerAccessCode` as `accessCode`, the server's
/// `teleportToken` when it sent one, and the attempt id.
pub fn request_reserved_teleport_allocation(
    session: &mut RobloxSession,
    place_id: u64,
    access_code: &str,
    teleport_token: Option<&str>,
    attempt_id: &str,
    expected_user_id: u64,
) -> Result<AllocationResult, SessionError> {
    if place_id == 0 || place_id > 9_007_199_254_740_991 {
        return Err(SessionError::new("Teleport place id is invalid"));
    }
    if attempt_id.len() != 36 || !canonical_uuid(attempt_id) {
        return Err(SessionError::new("Invalid join attempt identifier"));
    }
    if !canonical_uuid(access_code) {
        return Err(SessionError::new("Teleport access code has an unsupported format"));
    }
    let mut payload = json!({"placeId":place_id,"isTeleport":true,"accessCode":access_code,
        "isImmersiveAdsTeleport":false,"gameJoinAttemptId":attempt_id});
    if let Some(token) = teleport_token {
        payload["teleportToken"] = json!(token);
    }
    let reply = session.request(
        "gamejoin.roblox.com",
        "/v1/join-reserved-game",
        "POST",
        Some(&payload),
        true,
    )?;
    let target = JoinTarget {
        place_id,
        is_playable: true,
        selection: Selection::UserSelectedPlace,
        job_id: None,
    };
    allocation_from_reply(reply, &target, None, expected_user_id)
}

fn allocation_from_reply(
    reply: HttpReply,
    target: &JoinTarget,
    invite: Option<&PrivateInvite>,
    expected_user_id: u64,
) -> Result<AllocationResult, SessionError> {
    if reply.challenge_present {
        return Ok(AllocationResult::Challenge {
            http_status: reply.http_status,
            challenge: reply.challenge,
        });
    }
    let data = reply.data.as_ref().and_then(Value::as_object);
    let status = data.and_then(|v| v.get("status")).and_then(Value::as_i64);
    if reply.http_status == 200
        && matches!(status, Some(0 | 1 | JOIN_STATUS_FLOODED | JOIN_STATUS_QUEUED))
        && data
            .and_then(|d| d.get("joinScript"))
            .map_or(true, Value::is_null)
        && data
            .and_then(|d| d.get("joinScriptUrl"))
            .map_or(true, Value::is_null)
    {
        return Ok(AllocationResult::Pending {
            status: status.unwrap(),
            http_status: reply.http_status,
        });
    }
    if reply.http_status != 200 || status != Some(2) {
        let message = if status == Some(JOIN_STATUS_CREATOR_BAN) {
            Some(creator_ban_message(data.and_then(|d| d.get("statusData")), unix_micros_now()))
        } else {
            data.and_then(|d| d.get("message"))
                .and_then(Value::as_str)
                .map(|m| m.chars().filter(|c| !c.is_control()).take(300).collect::<String>())
                .filter(|m| !m.trim().is_empty())
        };
        return Ok(AllocationResult::Rejected {
            http_status: reply.http_status,
            status,
            message,
        });
    }
    let join = data
        .and_then(|d| d.get("joinScript"))
        .and_then(Value::as_object)
        .ok_or(SessionError::new("Ready allocation omitted join script"))?;
    let user_id = join
        .get("UserId")
        .and_then(value_u64)
        .ok_or(SessionError::new(
            "Issued allocation omitted account identity",
        ))?;
    if expected_user_id == 0 || user_id != expected_user_id {
        return Err(SessionError::new(
            "Issued allocation did not match authenticated account",
        ));
    }
    let session_id = secret_field(join, "SessionId").ok_or(SessionError::new(
        "Issued allocation omitted session identity",
    ))?;
    let user_name = bounded_issued_text(join, "UserName")
        .ok_or(SessionError::new("Issued allocation omitted player name"))?;
    let display_name =
        bounded_issued_text(join, "DisplayName").unwrap_or_else(|| user_name.clone());
    if join.get("PlaceId").and_then(value_u64) != Some(target.place_id) {
        return Err(SessionError::new(
            "Issued allocation did not match requested place",
        ));
    }
    if let Some(job) = target.job_id.as_deref() {
        let actual = join
            .get("GameId")
            .and_then(Value::as_str)
            .ok_or(SessionError::new(
                "Issued allocation did not match requested server",
            ))?;
        if !canonical_uuid(actual) || !actual.eq_ignore_ascii_case(job) {
            return Err(SessionError::new(
                "Issued allocation did not match requested server",
            ));
        }
    }
    let routing_id = join.get("PrivateServerID");
    let (private_server_routing_id, requested_vip_server_id) =
        parse_private_routing_id(routing_id, invite)?;
    let owner_id = join.get("PrivateServerOwnerID").and_then(value_u64);
    if let Some(invite) = invite {
        if owner_id != Some(invite.owner_user_id)
            || join.get("PlaceId").and_then(value_u64) != Some(target.place_id)
        {
            return Err(SessionError::new(
                "Issued allocation did not match requested private server",
            ));
        }
    }
    let endpoint_value = parse_endpoint(join);
    let backend = join
        .get("MachineAddress")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Ipv4Addr>().ok());
    // Current allocations omit the routing token entirely; the header falls
    // back to zeros when it is missing.
    // Current allocations omit the routing token entirely; only an absent
    // field falls back to zeros, an explicit malformed value still fails.
    let token = match join.get("NetStackTokenValue").and_then(Value::as_str) {
        None | Some("") => Some([0u8; 16]),
        Some(text) => base64::engine::general_purpose::STANDARD
            .decode(text)
            .ok()
            .and_then(|v| v.try_into().ok()),
    };
    let (pins, netstack_port) = parse_net_stack(join);
    let direct_port = join
        .get("NetStackPort")
        .and_then(value_u64)
        .and_then(|p| u16::try_from(p).ok())
        .or_else(|| {
            join.get("ServerPort")
                .and_then(value_u64)
                .and_then(|p| u16::try_from(p).ok())
        });
    let endpoint = endpoint_value
        .and_then(|ip| {
            netstack_port
                .or(direct_port)
                .map(|port| SocketAddr::new(IpAddr::V4(ip), port))
        });
    let tickets = SessionTicketMetadata {
        client_ticket: secret_field(join, "ClientTicket"),
        join_ticket: data
            .and_then(|d| d.get("joinTicket"))
            .and_then(Value::as_str)
            .map(|v| Secret(v.to_owned())),
    };
    let issued = IssuedJoinAllocation {
        place_id: target.place_id,
        user_id,
        user_name,
        display_name,
        has_verified_badge: join
            .get("HasVerifiedBadge")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        session_id,
        endpoint,
        backend,
        token,
        certificate_sha256: pins,
        capabilities: 0,
        game_id: join
            .get("GameId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        requested_vip_server_id,
        private_server_routing_id,
        private_server_owner_id: owner_id,
        tickets,
        game_join_fields: crate::login::retain_issued_game_fields(join),
        game_join_ticket: data.and_then(|d| d.get("joinTicket")).cloned(),
    };
    Ok(AllocationResult::Ready(issued))
}

fn parse_private_routing_id(
    wire_value: Option<&Value>,
    invite: Option<&PrivateInvite>,
) -> Result<(Option<Secret>, Option<u64>), SessionError> {
    let Some(value) = wire_value.filter(|value| !value.is_null()) else {
        if invite.is_some() {
            return Err(SessionError::new(
                "Issued allocation omitted private server routing id",
            ));
        }
        return Ok((None, None));
    };
    if let Some(text) = value.as_str() {
        if text.is_empty() && invite.is_none() {
            return Ok((None, None));
        }
        if !canonical_non_nil_uuid(text) {
            return Err(SessionError::new(
                "Issued private server routing id had an unsupported format",
            ));
        }
        return Ok((
            Some(Secret(text.to_owned())),
            invite.map(|i| i.private_server_id),
        ));
    }
    if value.as_u64() == Some(0) && invite.is_none() {
        return Ok((None, None));
    }
    if let Some(numeric_id) = value.as_u64().filter(|id| *id > 0) {
        match invite {
            Some(invite)
                if invite.credential_kind == PrivateInviteKind::LinkCode
                    && numeric_id == invite.private_server_id =>
            {
                return Ok((Some(Secret(numeric_id.to_string())), Some(numeric_id)));
            }
            Some(_) => {
                return Err(SessionError::new(
                    "Issued private server routing id did not match the selected server",
                ));
            }
            None => return Ok((Some(Secret(numeric_id.to_string())), None)),
        }
    }
    Err(SessionError::new(
        "Issued private server routing id had an unsupported format",
    ))
}

fn canonical_non_nil_uuid(value: &str) -> bool {
    if value.len() != 36 {
        return false;
    }
    let mut nonzero = false;
    for (index, byte) in value.bytes().enumerate() {
        if [8, 13, 18, 23].contains(&index) {
            if byte != b'-' {
                return false;
            }
        } else if byte.is_ascii_hexdigit() {
            nonzero |= byte != b'0';
            if index == 14 && !matches!(byte.to_ascii_lowercase(), b'1'..=b'8') {
                return false;
            }
            if index == 19 && !matches!(byte.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b') {
                return false;
            }
        } else {
            return false;
        }
    }
    nonzero
}

/// Matches the existing pending-allocation policy: at most eight POSTs, three
/// seconds apart, and only while the server explicitly returns status 0/1
/// without a join script. Challenges and all other replies stop immediately.
pub fn request_allocation_until_ready(
    session: &mut RobloxSession,
    target: &JoinTarget,
    invite: Option<&PrivateInvite>,
    attempt_id: &str,
    expected_user_id: u64,
) -> Result<AllocationResult, SessionError> {
    let mut refreshed_version = false;
    for attempt in 0..8 {
        let result = request_allocation(session, target, invite, attempt_id, expected_user_id)?;
        if matches!(result, AllocationResult::Pending { .. }) && attempt < 7 {
            std::thread::sleep(Duration::from_secs(3));
            continue;
        }
        // Status 12 without a message is gamejoin's "unknown agent" refusal.
        // A stale version is the common cause, so refetch once and retry.
        if !refreshed_version
            && matches!(result, AllocationResult::Rejected { status: Some(12), .. })
            && attempt < 7
        {
            refreshed_version = true;
            crate::client_version::invalidate();
            continue;
        }
        return Ok(result);
    }
    Err(SessionError::new("Allocation retry was exhausted"))
}

fn value_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
fn secret_field(obj: &serde_json::Map<String, Value>, key: &str) -> Option<Secret> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| Secret(s.to_owned()))
}

fn bounded_issued_text(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let value = obj.get(key).and_then(Value::as_str)?;
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return None;
    }
    Some(value.to_owned())
}

#[cfg(test)]
pub(crate) fn test_issued_allocation() -> IssuedJoinAllocation {
    IssuedJoinAllocation {
        place_id: 123,
        user_id: 7,
        user_name: "tester".into(),
        display_name: "Tester".into(),
        has_verified_badge: false,
        session_id: Secret("sensitive-session".into()),
        endpoint: Some("192.0.2.1:443".parse().unwrap()),
        backend: Some("10.0.0.1".parse().unwrap()),
        token: Some([7; 16]),
        certificate_sha256: vec![[3; 32]],
        capabilities: 0,
        game_id: None,
        requested_vip_server_id: None,
        private_server_routing_id: None,
        private_server_owner_id: None,
        tickets: SessionTicketMetadata {
            client_ticket: None,
            join_ticket: None,
        },
        game_join_fields: json!({}),
        game_join_ticket: None,
    }
}
fn parse_endpoint(join: &serde_json::Map<String, Value>) -> Option<Ipv4Addr> {
    if let Some(endpoints) = join.get("UdmuxEndpoints").and_then(Value::as_array) {
        if let Some(addr) = endpoints
            .first()
            .and_then(Value::as_object)
            .and_then(|first| first.get("Address").or_else(|| first.get("address")))
            .and_then(Value::as_str)
            .and_then(|text| text.parse::<Ipv4Addr>().ok())
            .filter(|addr| is_global_ipv4(*addr))
        {
            return Some(addr);
        }
    }
    // Servers without udmux fronting expose the game host directly; the join
    // is reachable at that address on NetStackPort/ServerPort.
    join.get("MachineAddress")
        .and_then(Value::as_str)
        .and_then(|text| text.parse::<Ipv4Addr>().ok())
        .filter(|addr| is_global_ipv4(*addr))
}
fn parse_net_stack(join: &serde_json::Map<String, Value>) -> (Vec<[u8; 32]>, Option<u16>) {
    let Some(encoded) = join.get("NetStackConfig").and_then(Value::as_str) else {
        return (vec![], None);
    };
    let Some(decoded) = percent_decode(encoded) else {
        return (vec![], None);
    };
    let Ok(config) = serde_json::from_str::<Value>(&decoded) else {
        return (vec![], None);
    };
    let port = config
        .get("port")
        .and_then(value_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0);
    if port
        != join
            .get("NetStackPort")
            .and_then(value_u64)
            .and_then(|p| u16::try_from(p).ok())
    {
        return (vec![], None);
    }
    let Some(values) = config.get("certHashes").and_then(Value::as_array) else {
        return (vec![], port);
    };
    if values.is_empty() || values.len() > MAX_CERT_PINS {
        return (vec![], port);
    }
    let pins: Option<Vec<[u8; 32]>> = values
        .iter()
        .map(|v| {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(v.as_str()?)
                .ok()?;
            decoded.try_into().ok()
        })
        .collect();
    (pins.unwrap_or_default(), port)
}

fn is_global_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip == Ipv4Addr::BROADCAST
        || a == 0
        || a == 100 && (64..=127).contains(&b) // shared address space
        || a == 192 && b == 0 && c == 0
        || a == 192 && b == 0 && c == 2
        || a == 192 && b == 88 && c == 99
        || a == 198 && (b == 18 || b == 19 || b == 51 && c == 100)
        || a == 203 && b == 0 && c == 113
        || a >= 240
        || d == 255 && a == 255 && b == 255 && c == 255)
}
fn percent_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() {
                return None;
            }
            let hi = (b[i + 1] as char).to_digit(16)? as u8;
            let lo = (b[i + 2] as char).to_digit(16)? as u8;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}
fn canonical_uuid(value: &str) -> bool {
    let mut nonzero = false;
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => {
                let valid = b.is_ascii_hexdigit();
                nonzero |= valid && b != b'0';
                valid
            }
        })
        && nonzero
}

pub fn new_join_attempt_id() -> Result<String, SessionError> {
    let mut bytes = [0u8; 16];
    rove_client_core::entropy::fill(&mut bytes)
        .map_err(|_| SessionError::new("Could not generate join attempt identifier"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!("{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", bytes[0],bytes[1],bytes[2],bytes[3],bytes[4],bytes[5],bytes[6],bytes[7],bytes[8],bytes[9],bytes[10],bytes[11],bytes[12],bytes[13],bytes[14],bytes[15]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;
    pub(crate) struct Mock {
        replies: Mutex<Vec<WireResponse>>,
        requests: Mutex<Vec<(String, String, String, Vec<(String, String)>)>>,
        bodies: Mutex<Vec<Option<Vec<u8>>>>,
    }
    #[test]
    fn interrupted_reads_recover_once_but_denials_and_writes_never_repeat() {
        for (read, cause, expected) in [
            (true, RESET, 2), (true, TIMEOUT, 2), (false, RESET, 1),
            (true, TLS, 1), (true, DNS, 1), (true, REFUSED, 1),
        ] {
            let mut calls = 0;
            let result = read_retry(read, |budget| {
                calls += 1;
                assert!((CONNECT_LIMIT..=HTTPS_BUDGET).contains(&budget));
                if calls == 1 { Err(SessionError(cause)) } else { Ok(42) }
            });
            assert_eq!(calls, expected);
            assert_eq!(result.is_ok(), expected == 2);
        }
        let mut calls = 0;
        let _ = read_retry::<()>(true, |_| { calls += 1; Err(SessionError(RESET)) });
        assert_eq!(calls, 2);
        assert_eq!(SessionError("private").network_message(), None);
    }

    #[test]
    fn truncated_lookup_recovers_but_does_not_retry_denials() {
        for status in [200, 403] {
            let mut calls = 0;
            let result = read_retry(true, |_| {
                calls += 1;
                let body = if calls == 1 { "a" } else { "abc" };
                let raw = format!("HTTP/1.1 {status} Test\r\nContent-Length: 3\r\n\r\n{body}");
                UreqTransport::read_response(raw.parse().unwrap())
            });
            if status == 200 {
                assert_eq!(result.unwrap().body, b"abc");
                assert_eq!(calls, 2);
            } else {
                assert_eq!(calls, 1);
                assert!(result.is_err());
            }
        }
    }

    /// Sends what `UreqTransport` would send Roblox to a local listener.
    struct Local(String);
    impl HttpTransport for Local {
        fn send(&self, host: &str, method: &str, path: &str, headers: &[(String, String)], body: Option<&[u8]>) -> Result<WireResponse, SessionError> {
            let url = url::Url::parse(&format!("{}{path}", self.0)).unwrap();
            UreqTransport::new().send_url(&url, host, method, headers, body)
        }
    }

    /// An account call carries the three headers the real client's request
    /// constructor sets (Cache-Control, Connection, and its User-Agent with
    /// the live version) next to the cookie and Accept, and none of a
    /// browser's: no Origin, Referer, Accept-Language or
    /// Roblox-Browser-Asset-Request.
    #[test]
    fn account_calls_send_the_real_clients_headers() {
        use crate::client_version::wire;
        let _turn = crate::client_version::seeding_turn();
        crate::client_version::seed("0.751.0.7511587");
        let agent = "User-Agent: Roblox/DarwinRobloxApp/0.751.0.7511587 (GlobalDist; RobloxDirectDownload)";

        // A gamejoin POST with Roblox's anti-CSRF token.
        let (base, read) = wire::serve_one("200 OK", r#"{"status":2}"#);
        let host = format!("Host: {}", base.trim_start_matches("http://"));
        let mut session = RobloxSession::with_transport("test-cookie", Box::new(Local(base))).unwrap();
        session.csrf.lock().unwrap().insert("gamejoin.roblox.com".into(), Secret("test-token".into()));
        let payload = json!({"placeId": 1818});
        let reply = session.request("gamejoin.roblox.com", "/v1/join-game", "POST", Some(&payload), true).unwrap();
        assert_eq!(reply.http_status, 200);
        let request = read.join().unwrap();
        assert_eq!(request.line, "POST /v1/join-game HTTP/1.1");
        assert_eq!(
            wire::lines(&request),
            [
                host.as_str(),
                "Cookie: .ROBLOSECURITY=test-cookie",
                "Accept: application/json",
                "Cache-Control: no-cache",
                "Connection: keep-alive",
                agent,
                "Content-Type: application/json",
                "X-CSRF-TOKEN: test-token",
                "accept-encoding: gzip",
                &format!("Content-Length: {}", payload.to_string().len()),
            ]
        );

        // A GET, with the place asset delivery is asked for.
        let (base, read) = wire::serve_one("200 OK", "{}");
        let host = format!("Host: {}", base.trim_start_matches("http://"));
        let mut session = RobloxSession::with_transport("test-cookie", Box::new(Local(base))).unwrap().with_asset_place(1818);
        session.request("assetdelivery.roblox.com", "/v1/assetId/1818", "GET", None, false).unwrap();
        assert_eq!(
            wire::lines(&read.join().unwrap()),
            [
                host.as_str(),
                "Cookie: .ROBLOSECURITY=test-cookie",
                "Accept: application/json",
                "Cache-Control: no-cache",
                "Connection: keep-alive",
                agent,
                "Roblox-Place-Id: 1818",
                "accept-encoding: gzip",
            ]
        );

        // An asset upload's body.
        let (base, read) = wire::serve_one("200 OK", "{}");
        let host = format!("Host: {}", base.trim_start_matches("http://"));
        let mut session = RobloxSession::with_transport("test-cookie", Box::new(Local(base))).unwrap();
        session.request_bytes("apis.roblox.com", "/assets/v1/assets", "POST", "multipart/form-data; boundary=b", b"--b--").unwrap();
        assert_eq!(
            wire::lines(&read.join().unwrap()),
            [
                host.as_str(),
                "Cookie: .ROBLOSECURITY=test-cookie",
                "Accept: application/json",
                "Cache-Control: no-cache",
                "Connection: keep-alive",
                agent,
                "Content-Type: multipart/form-data; boundary=b",
                "accept-encoding: gzip",
                "Content-Length: 5",
            ]
        );
    }

    #[test]
    fn https_transport_diagnostics_drop_private_io_details() {
        use std::io::{Error, ErrorKind};
        for (kind, expected) in [(ErrorKind::ConnectionReset, RESET),
            (ErrorKind::TimedOut, TIMEOUT), (ErrorKind::ConnectionRefused, REFUSED)] {
            let ureq::Error::Transport(e) = ureq::Error::from(Error::new(kind, "private")) else { panic!() };
            assert_eq!(https_failure(&e).network_message(), Some(expected));
        }
    }
    impl HttpTransport for Mock {
        fn send(
            &self,
            h: &str,
            m: &str,
            p: &str,
            headers: &[(String, String)],
            body: Option<&[u8]>,
        ) -> Result<WireResponse, SessionError> {
            self.requests
                .lock()
                .unwrap()
                .push((h.into(), m.into(), p.into(), headers.to_vec()));
            self.bodies.lock().unwrap().push(body.map(<[u8]>::to_vec));
            if self.replies.lock().unwrap().is_empty() {
                return Err(SessionError::new("no fixture response"));
            }
            Ok(self.replies.lock().unwrap().remove(0))
        }
    }
    pub(crate) fn wire(status: u16, csrf: Option<&str>, challenge: bool, body: &str) -> WireResponse {
        WireResponse {
            status,
            csrf: csrf.map(str::to_owned),
            challenge,
            challenge_details: None,
            content_type: "application/json".into(),
            body: body.as_bytes().to_vec(),
        }
    }
    fn ready_body(place_id: u64) -> Value {
        json!({"status":2,"joinScript":{"PlaceId":place_id,"UserId":42,"UserName":"tester","DisplayName":"Tester","HasVerifiedBadge":false,"SessionId":"session-secret","GameId":"00000000-0000-4000-8000-000000000002","ClientTicket":"ticket-secret","PrivateServerID":77,"PrivateServerOwnerID":88,"MachineAddress":"10.0.0.5","UdmuxEndpoints":[{"Address":"8.8.8.8"}],"NetStackPort":443,"NetStackTokenValue":base64::engine::general_purpose::STANDARD.encode([7u8;16]),"NetStackConfig":format!("%7B%22port%22%3A443%2C%22certHashes%22%3A[%22{}%22]%7D",base64::engine::general_purpose::STANDARD.encode([9u8;32]))}})
    }
    fn target(place_id: u64) -> JoinTarget {
        JoinTarget {
            place_id,
            is_playable: true,
            selection: Selection::UserSelectedPlace,
            job_id: None,
        }
    }
    pub(crate) fn mock_session(responses: Vec<WireResponse>) -> (RobloxSession, std::sync::Arc<Mock>) {
        let m = std::sync::Arc::new(Mock {
            replies: Mutex::new(responses),
            requests: Mutex::new(vec![]),
            bodies: Mutex::new(vec![]),
        });
        let boxed: Box<dyn HttpTransport> = Box::new(ArcMock(m.clone()));
        (
            RobloxSession::with_transport("secret-cookie", boxed).unwrap(),
            m,
        )
    }
    struct ArcMock(std::sync::Arc<Mock>);
    impl HttpTransport for ArcMock {
        fn send(
            &self,
            h: &str,
            m: &str,
            p: &str,
            heads: &[(String, String)],
            b: Option<&[u8]>,
        ) -> Result<WireResponse, SessionError> {
            self.0.send(h, m, p, heads, b)
        }
    }
    pub(crate) fn captured_request(mock: &Mock, index: usize) -> (String, String, String, Vec<(String, String)>, Option<Vec<u8>>) {
        let request = mock.requests.lock().unwrap()[index].clone();
        let body = mock.bodies.lock().unwrap()[index].clone();
        (request.0, request.1, request.2, request.3, body)
    }

    #[test]
    fn asset_place_is_sent_to_asset_delivery_only_and_survives_a_fork() {
        let (session, mock) = mock_session(vec![wire(200, None, false, "{}"), wire(200, None, false, "{}")]);
        let mut session = session.with_asset_place(1818);
        session.request("assetdelivery.roblox.com", "/v1/assets/batch", "POST", Some(&json!([])), true).unwrap();
        session.request("games.roblox.com", "/v1/games/multiget-place-details?placeIds=1818", "GET", None, false).unwrap();
        let requests = mock.requests.lock().unwrap();
        let place = |i: usize| requests[i].3.iter().find(|(k, _)| k == "Roblox-Place-Id").map(|(_, v)| v.clone());
        assert_eq!(place(0).as_deref(), Some("1818"));
        assert_eq!(place(1), None);
        assert_eq!(session.fork().unwrap().asset_place_id, Some(1818));
        assert_eq!(session.with_asset_place(0).fork().unwrap().asset_place_id, None);
    }

    #[test]
    fn place_metadata_uses_only_matching_allocated_universe_ids() {
        use crate::session_control::resolve_place;
        let mut body = ready_body(123);
        body["joinScript"]["UniverseId"] = json!("9000000001");
        let (mut session, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        let AllocationResult::Ready(issued) = request_allocation(
            &mut session, &target(123), None, "00000000-0000-4000-8000-000000000001", 42,
        ).unwrap() else { panic!("expected fixture allocation") };
        let fields = &issued.game_join_fields;
        for universe in [0, 9000000001_i64] {
            let nested = json!({"PlaceId":123,"UniverseId":universe});
            assert_eq!(resolve_place(Some(&nested), Some((123, fields))), Ok(Some((123,9000000001))));
        }
        assert_eq!(resolve_place(None, Some((124, fields))), Ok(Some((124,0))));
        let conflict = json!({"PlaceId":123,"UniverseId":99});
        assert!(resolve_place(Some(&conflict), Some((123, fields))).is_err());
        for raw in [json!("+12"), json!(" 12"), json!(0), json!("9007199254740992"), json!(1.2)] {
            assert!(crate::login::public_place_id(&raw).is_none());
        }
    }

    #[test]
    fn fresh_allocation_preserves_object_join_ticket_for_rust_login() {
        let _turn = crate::client_version::seeding_turn();
        crate::client_version::seed("0.751.0.7511587");
        let ticket = format!(
            "a;b;{};{};1",
            base64::engine::general_purpose::STANDARD.encode([1; 32]),
            base64::engine::general_purpose::STANDARD.encode([2; 16])
        );
        let mut body = ready_body(123);
        body["joinScript"]["ClientTicket"] = json!(ticket);
        body["joinTicket"] = json!({"owned_fixture":"issued-join-ticket"});
        let (mut session, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        let result = request_allocation(
            &mut session,
            &target(123),
            None,
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap();
        let AllocationResult::Ready(issued) = result else {
            panic!("expected fixture allocation")
        };
        let packets = issued.game_login_packets(Some((13, 14))).unwrap();
        assert_eq!(
            packets.iter().map(|p| p[0]).collect::<Vec<_>>(),
            vec![168, 144, 146, 138, 143]
        );
        let real = crate::client_version::roblox_builds::baked("0.751.0.7511587").unwrap();
        assert_eq!(
            packets[1],
            crate::login::protocol_sync(&body["joinScript"], Some(&body["joinTicket"]), Some((13, 14)), real)
                .unwrap()
        );
        assert_eq!(
            packets[3],
            crate::login::ticket_packet(&body["joinScript"], real).unwrap()
        );
        // Roblox's live version picks the build the whole login is sent as:
        // a baked one as itself, any other as the newest baked build.
        for (live, presented) in [
            ("0.751.0.7511608", "0.751.0.7511608"),
            ("0.753.0.7530000", "0.753.0.7530000"),
            ("0.754.0.7540001", crate::client_version::roblox_builds::NEWEST.version),
        ] {
            crate::client_version::seed(live);
            let build = crate::client_version::roblox_builds::baked(presented).unwrap();
            let packets = issued.game_login_packets(Some((13, 14))).unwrap();
            assert_eq!(
                packets[1],
                crate::login::protocol_sync(&body["joinScript"], Some(&body["joinTicket"]), Some((13, 14)), build)
                    .unwrap(),
                "{live}"
            );
            assert_eq!(packets[3], crate::login::ticket_packet(&body["joinScript"], build).unwrap(), "{live}");
            // Packet 146: the nonce over itself xor the build's constant.
            let keys = &build.login;
            let constant = ((keys.a << 16) | (keys.mix_seed & 0xffff)) ^ keys.mix_both_second;
            let mut wire = &packets[2][1..];
            let mut zigzag = 0u64;
            let mut shift = 0;
            while let Some((&byte, rest)) = wire.split_first() {
                zigzag |= u64::from(byte & 0x7f) << shift;
                shift += 7;
                wire = rest;
                if byte & 0x80 == 0 {
                    break;
                }
            }
            let value = ((zigzag >> 1) as i64 ^ -((zigzag & 1) as i64)) as u64;
            assert_eq!(((value >> 32) as u32) ^ constant, value as u32, "{live}");
        }
        let debug = format!("{issued:?}");
        for secret in [ticket.as_str(), "issued-join-ticket", "session-secret"] {
            assert!(!debug.contains(secret));
        }
        assert!(test_issued_allocation().game_login_packets(None).is_err());
    }

    #[test]
    fn reserved_teleport_joins_like_the_roblox_client() {
        // GameJoinUtil::initiateTeleportToReservedServer: placeId, isTeleport,
        // the reserved server's access code, the server's teleportToken.
        let (mut session, mock) = mock_session(vec![wire(200, None, false, &ready_body(555).to_string())]);
        let result = request_reserved_teleport_allocation(
            &mut session,
            555,
            "11111111-2222-4333-8444-555555555555",
            Some("token.value.sig"),
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap();
        assert!(matches!(result, AllocationResult::Ready(ref issued) if issued.place_id == 555));
        let requests = mock.requests.lock().unwrap();
        assert_eq!((requests[0].0.as_str(), requests[0].1.as_str(), requests[0].2.as_str()),
            ("gamejoin.roblox.com", "POST", "/v1/join-reserved-game"));
        let body: Value = serde_json::from_slice(mock.bodies.lock().unwrap()[0].as_ref().unwrap()).unwrap();
        assert_eq!(body, json!({"placeId":555,"isTeleport":true,"accessCode":"11111111-2222-4333-8444-555555555555",
            "isImmersiveAdsTeleport":false,"teleportToken":"token.value.sig",
            "gameJoinAttemptId":"00000000-0000-4000-8000-000000000001"}));
        drop(requests);
        // A malformed access code never leaves the process.
        let (mut session, mock) = mock_session(vec![]);
        assert!(request_reserved_teleport_allocation(&mut session, 555, "not a code", None,
            "00000000-0000-4000-8000-000000000001", 42).is_err());
        assert!(mock.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn place_teleport_joins_with_is_teleport_and_the_named_server() {
        // A non-root place refuses this join without isTeleport (status 12).
        let job = "00000000-0000-4000-8000-000000000002";
        let (mut session, mock) = mock_session(vec![
            wire(200, None, false, &ready_body(555).to_string()),
            wire(200, None, false, &ready_body(555).to_string()),
        ]);
        let attempt = "00000000-0000-4000-8000-000000000001";
        assert!(matches!(request_teleport_allocation(&mut session, 555, None, Some("t.o.k"), attempt, 42).unwrap(),
            AllocationResult::Ready(_)));
        assert!(matches!(request_teleport_allocation(&mut session, 555, Some(job), None, attempt, 42).unwrap(),
            AllocationResult::Ready(_)));
        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests[0].2, "/v1/join-game");
        assert_eq!(requests[1].2, "/v1/join-game-instance");
        let bodies = mock.bodies.lock().unwrap();
        let body = |i: usize| serde_json::from_slice::<Value>(bodies[i].as_ref().unwrap()).unwrap();
        assert_eq!(body(0), json!({"placeId":555,"isTeleport":true,"gameJoinAttemptId":attempt,"teleportToken":"t.o.k"}));
        assert_eq!(body(1), json!({"placeId":555,"isTeleport":true,"gameJoinAttemptId":attempt,"gameId":job}));
        drop((requests, bodies));
        let (mut session, mock) = mock_session(vec![]);
        assert!(request_teleport_allocation(&mut session, 555, Some("job"), None, attempt, 42).is_err());
        assert!(mock.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn a_teleport_join_hands_the_destination_its_join_data() {
        let info = json!([
            ["auth", "{\"mac\":\"mac-secret-value\",\"ver\":5}"],
            ["joinData", "{\"userData\":{\"TeleportData\":{\"level\":\"namek_level_1\",\"jobId\":\"job-secret-value\"}}}"],
            ["placeId", 555]
        ]);
        let request = crate::session_control::TeleportRequest::from_info(555, &info).unwrap().from_universe(7660436108);
        let mut issued = test_issued_allocation();
        issued.game_join_fields = json!({"UserId": 7, "RawJoinData": "", "UniverseId": 99});
        issued.arrive_by_teleport(&request);
        let fields = crate::login::player_join_info(&issued.game_join_fields, None, "agent").unwrap();
        let find = |key: &str| fields.iter().find(|(name, _)| name == key).map(|(_, v)| v.clone());
        assert_eq!(find("IsTeleportedIn"), Some(json!(true)));
        assert_eq!(find("PreviousUniverseId"), Some(json!(7660436108u64)));
        let raw: Value = serde_json::from_str(find("RawJoinData").unwrap().as_str().unwrap()).unwrap();
        assert!(raw["joinData"].as_str().unwrap().contains("namek_level_1"));
        // The arrival record is for this client's VM, never the server.
        assert!(fields.iter().all(|(name, _)| !name.starts_with('$')));
        assert_eq!(issued.game_join_fields[TELEPORT_ARRIVAL_FIELD]["data"]["level"], "namek_level_1");
        // None of it reaches a report, and logs redact it.
        let public = issued.public_join_fields().to_string();
        assert!(!public.contains("namek") && !public.contains("secret"), "{public}");
        let secrets = issued.secret_values();
        for secret in ["mac-secret-value", "job-secret-value"] {
            assert!(secrets.iter().any(|s| s.contains(secret)), "{secret}");
        }
        assert!(!secrets.iter().any(|s| s == "namek_level_1"));
        // A plain join says it was not teleported, as the real client does.
        let plain = crate::login::player_join_info(&json!({"UserId": 7}), None, "agent").unwrap();
        let find = |key: &str| plain.iter().find(|(name, _)| name == key).map(|(_, v)| v.clone());
        assert_eq!((find("IsTeleportedIn"), find("PreviousUniverseId")), (Some(json!(false)), Some(json!(0))));
        assert_eq!(find("RawJoinData"), Some(json!("")));
    }

    #[test]
    fn csrf_retries_once_and_caches_server_token() {
        let (mut s, m) = mock_session(vec![
            wire(403, Some("server-csrf"), false, "{}"),
            wire(200, None, false, "{\"ok\":true}"),
        ]);
        let r = s
            .request(
                "gamejoin.roblox.com",
                "/v1/join-game",
                "POST",
                Some(&json!({})),
                true,
            )
            .unwrap();
        assert_eq!(r.http_status, 200);
        let req = m.requests.lock().unwrap();
        assert_eq!(req.len(), 2);
        assert!(req[0]
            .3
            .iter()
            .any(|(k, v)| k == "Cookie" && v.contains("secret-cookie")));
        assert!(req[1]
            .3
            .iter()
            .any(|(k, v)| k == "X-CSRF-TOKEN" && v == "server-csrf"));
        assert!(!format!("{:?}", s).contains("secret-cookie"));
    }
    #[test]
    fn challenge_prevents_csrf_retry() {
        let (mut s, m) = mock_session(vec![wire(403, Some("token"), true, "{}")]);
        let r = s
            .request("gamejoin.roblox.com", "/v1/join-game", "POST", None, true)
            .unwrap();
        assert!(r.challenge_present);
        assert_eq!(m.requests.lock().unwrap().len(), 1);
    }
    #[test]
    fn csrf_tokens_are_host_scoped_and_invalid_tokens_are_ignored() {
        let (mut s, mock) = mock_session(vec![
            wire(403, Some("gamejoin-token"), false, "{}"),
            wire(200, None, false, "{}"),
            wire(200, None, false, "{}"),
            wire(403, Some("bad\nheader"), false, "{}"),
        ]);
        assert_eq!(
            s.request("gamejoin.roblox.com", "/v1/x", "GET", None, true)
                .unwrap()
                .http_status,
            200
        );
        assert_eq!(
            s.request("games.roblox.com", "/v1/x", "GET", None, false)
                .unwrap()
                .http_status,
            200
        );
        let _ = s
            .request("games.roblox.com", "/v1/y", "GET", None, true)
            .unwrap();
        let requests = mock.requests.lock().unwrap();
        assert!(requests[2].3.iter().all(|(k, _)| k != "X-CSRF-TOKEN"));
        assert_eq!(requests.len(), 4);
        assert!(requests[3].3.iter().all(|(k, _)| k != "X-CSRF-TOKEN"));
    }
    #[test]
    fn voice_settings_paths_pass_as_the_client_writes_them() {
        // The client's overlay read starts with two slashes (seen on a real 0.751 client).
        for path in ["/v1/settings", "//v1/settings/verify/show-age-verification-overlay/13058?placeId=1818"] {
            assert!(valid_path(path), "{path}");
        }
        assert!(ALLOWED_HOSTS.contains(&"voice.roblox.com"));
    }
    #[test]
    fn blocks_unlisted_hosts_paths_and_methods() {
        let (mut s, _) = mock_session(vec![wire(200, None, false, "{}")]);
        assert!(s.request("evil.example", "/", "GET", None, false).is_err());
        assert!(s
            .request("gamejoin.roblox.com", "/x\ny", "GET", None, false)
            .is_err());
        assert!(s
            .request("groups.roblox.com", "/", "DELETE", None, false)
            .is_ok());
        assert!(s
            .request("gamejoin.roblox.com", "/", "DELETE", None, false)
            .is_err());
        for path in ["/x\\evil", "/x#fragment", "/x%Q0", "/x?a=%Q0", "/x\u{7f}"] {
            assert!(
                s.request("gamejoin.roblox.com", path, "GET", None, false)
                    .is_err(),
                "{path:?}"
            );
        }
    }
    #[test]
    fn request_and_response_sizes_are_bounded_before_decode_or_send() {
        let (mut s, mock) = mock_session(vec![wire(200, None, false, "{}")]);
        let huge = json!({"body":"x".repeat(MAX_REQUEST)});
        assert!(s
            .request("gamejoin.roblox.com", "/v1/x", "POST", Some(&huge), false)
            .is_err());
        assert!(mock.requests.lock().unwrap().is_empty());

        let oversized = WireResponse {
            status: 200,
            csrf: None,
            challenge: false,
            challenge_details: None,
            content_type: "application/json".into(),
            body: vec![b'x'; MAX_RESPONSE + 1],
        };
        let (mut s, _) = mock_session(vec![oversized]);
        assert_eq!(
            s.request("gamejoin.roblox.com", "/v1/x", "GET", None, false)
                .unwrap_err()
                .to_string(),
            "Response exceeded the size limit"
        );
    }
    #[test]
    fn pending_and_rejected_join_statuses_are_not_ready() {
        let (mut s, _) = mock_session(vec![wire(200, None, false, r#"{"status":1}"#)]);
        assert!(matches!(
            request_allocation(
                &mut s,
                &target(12),
                None,
                "00000000-0000-4000-8000-000000000001",
                42
            )
            .unwrap(),
            AllocationResult::Pending { status: 1, .. }
        ));
        let (mut s, _) = mock_session(vec![wire(401, None, false, r#"{"status":0}"#)]);
        assert!(matches!(
            request_allocation(
                &mut s,
                &target(12),
                None,
                "00000000-0000-4000-8000-000000000001",
                42
            )
            .unwrap(),
            AllocationResult::Rejected {
                http_status: 401,
                ..
            }
        ));
    }
    #[test]
    fn queued_and_flooded_statuses_keep_polling_and_rejections_keep_robloxs_reason() {
        for (body, expected) in [(r#"{"status":22}"#, 22), (r#"{"status":13,"message":""}"#, 13), (r#"{"status":0}"#, 0)] {
            let (mut s, _) = mock_session(vec![wire(200, None, false, body)]);
            let result = request_allocation(&mut s, &target(12), None, "00000000-0000-4000-8000-000000000001", 42).unwrap();
            assert!(matches!(result, AllocationResult::Pending { status, .. } if status == expected), "{body}");
        }
        let (mut s, _) = mock_session(vec![wire(200, None, false, r#"{"status":12,"message":"You don't have permission to join this experience."}"#)]);
        let result = request_allocation(&mut s, &target(12), None, "00000000-0000-4000-8000-000000000001", 42).unwrap();
        match result {
            AllocationResult::Rejected { status: Some(12), message: Some(m), .. } => {
                assert_eq!(m, "You don't have permission to join this experience.")
            }
            _ => panic!("expected a rejection with Roblox's message"),
        }
    }
    /// A creator ban (Players:BanAsync), as gamejoin answers it: status 23,
    /// the ban in `statusData.creatorExperienceBan`, and a `message` that
    /// starts with Roblox's internal note. The ticket showed that note.
    const CREATOR_BAN_NOTE: &str = "<This text is not reviewed by UX because it is not displayed to users. \
        The client renders a message chosen by the creator when they banned the user.> \
        You have been banned from this experience by its creators.";
    fn creator_ban_reply(ban: Value) -> String {
        json!({"jobId":null,"status":23,"statusData":{"creatorExperienceBan":ban},
            "joinScriptUrl":null,"authenticationUrl":null,"authenticationTicket":null,
            "message":CREATOR_BAN_NOTE,"joinScript":null,"queuePosition":0}).to_string()
    }
    #[test]
    fn a_creator_ban_says_what_the_client_says_not_roblox_s_translator_note() {
        for (ban, said) in [
            (json!({"startTime":"2026-12-17T15:40:12.345Z","durationSeconds":0,
                "displayReason":"Exploiting","displayReasonTextFilterStatus":1}),
                "You were banned from this experience. Moderation message: Exploiting"),
            (json!({"startTime":"2026-12-17T15:40:12Z","durationSeconds":-1,"displayReason":""}),
                "You were banned from this experience."),
        ] {
            let (mut s, _) = mock_session(vec![wire(200, None, false, &creator_ban_reply(ban))]);
            let result = request_allocation(&mut s, &target(12), None, "00000000-0000-4000-8000-000000000001", 42).unwrap();
            match result {
                AllocationResult::Rejected { http_status: 200, status: Some(23), message: Some(m) } => assert_eq!(m, said),
                other => panic!("expected a creator-ban rejection, got {other:?}"),
            }
        }
    }
    #[test]
    fn a_timed_creator_ban_counts_what_is_left_like_the_client() {
        // 2026-12-17T15:40:12Z in UTC microseconds.
        let start = 1_797_522_012_000_000_i64;
        let at = |seconds: i64| start + seconds * 1_000_000;
        let said = |duration: Value, now: i64| creator_ban_message(Some(&json!({"creatorExperienceBan":{
            "startTime":"2026-12-17T15:40:12.000Z","durationSeconds":duration,"displayReason":"Exploiting"}})), now);
        for (duration, now, left) in [
            // Three days, an hour and a half second in: the client cuts both
            // times to whole seconds before subtracting, so the half second
            // does not take a minute off.
            (json!(259_200), at(3_600) + 500_000, "2 days, 23 hours, 0 minutes"),
            (json!(90_061), at(0), "1 day, 1 hour, 1 minute"),
            (json!(7_200), at(3_600), "1 hour, 0 minutes"),
            (json!(172_800), at(0), "2 days, 0 minutes"),
            (json!(600), at(0), "10 minutes"),
            (json!(119), at(0), "1 minute"),
            (json!(60), at(59), "1 minute"),
            // A fraction is cut, as the client reads a number as an integer.
            (json!(7_260.9), at(0), "2 hours, 1 minute"),
        ] {
            assert_eq!(said(duration.clone(), now),
                format!("You were banned from this experience for {left}. Moderation message: Exploiting"), "{duration} at {now}");
        }
        // Over, permanent, or more seconds than a 32-bit int: no time left to show.
        for (duration, now) in [(json!(60), at(60)), (json!(60), at(61)), (json!(0), at(0)),
            (json!(-1), at(0)), (json!(2_147_483_648_i64), at(0)), (json!("3600"), at(0)), (Value::Null, at(0))] {
            assert_eq!(said(duration.clone(), now), "You were banned from this experience. Moderation message: Exploiting", "{duration}");
        }
        // A start time the client's ISO 8601 parse can't read.
        let unreadable = json!({"creatorExperienceBan":{"startTime":"yesterday","durationSeconds":600}});
        assert_eq!(creator_ban_message(Some(&unreadable), at(0)), "You were banned from this experience.");
    }
    #[test]
    fn a_creator_ban_without_its_details_still_says_it_is_a_ban() {
        for status_data in [None, Some(json!(null)), Some(json!("x")), Some(json!({})),
            Some(json!({"creatorExperienceBan":null})), Some(json!({"creatorExperienceBan":{"displayReason":"  "}}))] {
            assert_eq!(creator_ban_message(status_data.as_ref(), 0), "You were banned from this experience.", "{status_data:?}");
        }
        // The creator's reason stays on one line, at most BanAsync's 400 characters.
        let ban = json!({"creatorExperienceBan":{"displayReason":"No exploits.\n\nAppeal:\tin our\u{0}group "}});
        assert_eq!(creator_ban_message(Some(&ban), 0),
            "You were banned from this experience. Moderation message: No exploits. Appeal: in our group");
        let long = json!({"creatorExperienceBan":{"displayReason":"é".repeat(500)}});
        assert_eq!(creator_ban_message(Some(&long), 0),
            format!("You were banned from this experience. Moderation message: {}", "é".repeat(400)));
    }
    #[test]
    fn explicit_null_join_script_fields_are_pending() {
        for body in [
            r#"{"status":1}"#,
            r#"{"status":1,"joinScript":null}"#,
            r#"{"status":1,"joinScriptUrl":null}"#,
            r#"{"status":1,"joinScript":null,"joinScriptUrl":null}"#,
        ] {
            let (mut session, _) = mock_session(vec![wire(200, None, false, body)]);
            assert!(matches!(
                request_allocation(
                    &mut session,
                    &target(12),
                    None,
                    "00000000-0000-4000-8000-000000000001",
                    42,
                )
                .unwrap(),
                AllocationResult::Pending { status: 1, .. }
            ));
        }
        let (mut session, _) = mock_session(vec![wire(
            200,
            None,
            false,
            r#"{"status":1,"joinScript":{},"joinScriptUrl":null}"#,
        )]);
        assert!(matches!(
            request_allocation(
                &mut session,
                &target(12),
                None,
                "00000000-0000-4000-8000-000000000001",
                42,
            )
            .unwrap(),
            AllocationResult::Rejected { .. }
        ));
    }

    #[test]
    fn owned_private_server_uses_issued_access_code_instead_of_link_code() {
        let (mut session, mock) = mock_session(vec![wire(
            200,
            None,
            false,
            r#"{"status":1,"joinScript":null,"joinScriptUrl":null}"#,
        )]);
        let target = JoinTarget {
            place_id: 12,
            is_playable: true,
            selection: Selection::UserSelectedPrivateServer,
            job_id: None,
        };
        let invite =
            PrivateInvite::new_owned_access_code(12, 88, 77, "issued-access-secret").unwrap();
        let result = request_allocation(
            &mut session,
            &target,
            Some(&invite),
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap();
        assert!(matches!(result, AllocationResult::Pending { .. }));
        let bodies = mock.bodies.lock().unwrap();
        let json: Value = serde_json::from_slice(bodies[0].as_ref().unwrap()).unwrap();
        assert_eq!(json["accessCode"], "issued-access-secret");
        assert!(json.get("linkCode").is_none());
        assert!(!format!("{:?}", invite).contains("issued-access-secret"));

        let (mut session, mock) = mock_session(vec![wire(200, None, false, r#"{"status":1}"#)]);
        let link_invite = PrivateInvite::new(12, 88, 77, "issued-link-secret").unwrap();
        request_allocation(
            &mut session,
            &target,
            Some(&link_invite),
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap();
        let bodies = mock.bodies.lock().unwrap();
        let json: Value = serde_json::from_slice(bodies[0].as_ref().unwrap()).unwrap();
        assert_eq!(json["linkCode"], "issued-link-secret");
        assert!(json.get("accessCode").is_none());
        assert!(!format!("{:?}", link_invite).contains("issued-link-secret"));
    }

    #[test]
    fn owned_allocation_keeps_issued_uuid_routing_id_distinct_from_vip_id() {
        let issued_uuid = "550e8400-e29b-41d4-a716-446655440000";
        let mut body = ready_body(12);
        body["joinScript"]["PrivateServerID"] = json!(issued_uuid);
        let (mut session, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        let mut private_target = target(12);
        private_target.selection = Selection::UserSelectedPrivateServer;
        let invite = PrivateInvite::new_owned_access_code(12, 88, 77, "fresh-access-code").unwrap();
        let AllocationResult::Ready(allocation) = request_allocation(
            &mut session,
            &private_target,
            Some(&invite),
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap() else {
            panic!("expected ready allocation")
        };
        assert_eq!(allocation.requested_vip_server_id, Some(77));
        assert_eq!(allocation.private_server_routing_id(), Some(issued_uuid));
        assert!(!format!("{allocation:?}").contains(issued_uuid));

        let mut numeric = ready_body(12);
        numeric["joinScript"]["PrivateServerID"] = json!(77);
        let (mut session, _) = mock_session(vec![wire(200, None, false, &numeric.to_string())]);
        assert!(request_allocation(
            &mut session,
            &private_target,
            Some(&invite),
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .is_err());

        let mut nil_uuid = ready_body(12);
        nil_uuid["joinScript"]["PrivateServerID"] = json!("00000000-0000-0000-0000-000000000000");
        let (mut session, _) = mock_session(vec![wire(200, None, false, &nil_uuid.to_string())]);
        assert!(request_allocation(
            &mut session,
            &private_target,
            Some(&invite),
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .is_err());
    }
    #[test]
    fn mismatched_place_private_server_and_public_job_are_rejected() {
        let (mut s, _) = mock_session(vec![wire(200, None, false, &ready_body(13).to_string())]);
        assert!(request_allocation(
            &mut s,
            &target(12),
            None,
            "00000000-0000-4000-8000-000000000001",
            42
        )
        .is_err());

        let invite = PrivateInvite::new(12, 88, 77, "invite-secret").unwrap();
        let private_target = JoinTarget {
            place_id: 12,
            is_playable: true,
            selection: Selection::UserSelectedPrivateServer,
            job_id: None,
        };
        let wrong_private = json!({"status":2,"joinScript":{"PlaceId":12,"PrivateServerID":78,"PrivateServerOwnerID":88}});
        let (mut s, _) = mock_session(vec![wire(200, None, false, &wrong_private.to_string())]);
        assert!(request_allocation(
            &mut s,
            &private_target,
            Some(&invite),
            "00000000-0000-4000-8000-000000000001",
            42
        )
        .is_err());

        let mut public_job = target(12);
        public_job.job_id = Some("00000000-0000-4000-8000-000000000003".into());
        let (mut s, _) = mock_session(vec![wire(200, None, false, &ready_body(12).to_string())]);
        assert!(request_allocation(
            &mut s,
            &public_job,
            None,
            "00000000-0000-4000-8000-000000000001",
            42
        )
        .is_err());

        let mut public_body = ready_body(12);
        public_body["joinScript"]["PrivateServerID"] = json!("");
        let (mut session, _) = mock_session(vec![wire(200, None, false, &public_body.to_string())]);
        let AllocationResult::Ready(public_allocation) = request_allocation(
            &mut session,
            &target(12),
            None,
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap() else {
            panic!("expected public allocation")
        };
        assert_eq!(public_allocation.private_server_routing_id(), None);
    }
    #[test]
    fn issued_account_identity_must_match_validated_account() {
        let body = ready_body(12);
        let (mut session, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        assert!(request_allocation(
            &mut session,
            &target(12),
            None,
            "00000000-0000-4000-8000-000000000001",
            43,
        )
        .is_err());
    }

    #[test]
    fn public_server_ids_reject_nil_but_preserve_other_non_nil_uuid_shapes() {
        let nil = "00000000-0000-0000-0000-000000000000";
        let mut nil_target = target(12);
        nil_target.job_id = Some(nil.into());
        let (mut session, mock) = mock_session(vec![]);
        assert!(request_allocation(
            &mut session,
            &nil_target,
            None,
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .is_err());
        assert!(mock.requests.lock().unwrap().is_empty());

        let unusual_non_nil = "ffffffff-ffff-ffff-ffff-ffffffffffff";
        let mut public_target = target(12);
        public_target.job_id = Some(unusual_non_nil.into());
        let mut body = ready_body(12);
        body["joinScript"]["GameId"] = json!(unusual_non_nil);
        let (mut session, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        assert!(matches!(
            request_allocation(
                &mut session,
                &public_target,
                None,
                "00000000-0000-4000-8000-000000000001",
                42,
            )
            .unwrap(),
            AllocationResult::Ready(_)
        ));

        body["joinScript"]["GameId"] = json!(nil);
        let (mut session, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        assert!(request_allocation(
            &mut session,
            &public_target,
            None,
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .is_err());
    }
    #[test]
    fn malformed_transport_credentials_prevent_transport_readiness_and_debug_redacts() {
        for (bad_token, bad_pin) in [(true, false), (false, true)] {
            let mut body = ready_body(12);
            let join = body["joinScript"].as_object_mut().unwrap();
            if bad_token {
                join.insert("NetStackTokenValue".into(), json!("not-base64!"));
            }
            if bad_pin {
                join.insert(
                    "NetStackConfig".into(),
                    json!("%7B%22port%22%3A443%2C%22certHashes%22%3A[%22bad%22]%7D"),
                );
            }
            let (mut s, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
            let AllocationResult::Ready(a) = request_allocation(
                &mut s,
                &target(12),
                None,
                "00000000-0000-4000-8000-000000000001",
                42,
            )
            .unwrap() else {
                panic!("expected HTTP-ready allocation")
            };
            assert!(!a.is_transport_ready());
            let debug = format!("{a:?} {:?}", a.tickets);
            assert!(!debug.contains("ticket-secret"));
            assert!(!debug.contains("not-base64"));
        }
        let secret_body = json!({"ClientTicket":"do-not-print"});
        let (mut s, _) = mock_session(vec![wire(200, None, false, &secret_body.to_string())]);
        let reply = s
            .request("gamejoin.roblox.com", "/v1/x", "GET", None, false)
            .unwrap();
        assert!(!format!("{reply:?}").contains("do-not-print"));
    }
    #[test]
    fn csrf_and_pin_inputs_are_capped() {
        let giant_csrf = "c".repeat(MAX_CSRF_TOKEN + 1);
        let (mut s, mock) = mock_session(vec![wire(403, Some(&giant_csrf), false, "{}")]);
        let reply = s
            .request("gamejoin.roblox.com", "/v1/x", "GET", None, true)
            .unwrap();
        assert_eq!(reply.http_status, 403);
        assert_eq!(mock.requests.lock().unwrap().len(), 1);

        let pin = base64::engine::general_purpose::STANDARD.encode([3u8; 32]);
        let config = json!({"port":443,"certHashes":vec![pin; MAX_CERT_PINS + 1]});
        let encoded: String = config
            .to_string()
            .bytes()
            .map(|b| format!("%{b:02X}"))
            .collect();
        let join = serde_json::Map::from_iter([
            ("NetStackConfig".into(), json!(encoded)),
            ("NetStackPort".into(), json!(443)),
        ]);
        let (pins, port) = parse_net_stack(&join);
        assert!(pins.is_empty());
        assert_eq!(port, Some(443));
    }
    #[test]
    fn allocation_fields_only_come_from_returned_join() {
        let body = json!({"status":2,"joinTicket":"issued-ticket","joinScript":{"PlaceId":12,"UserId":42,"UserName":"tester","DisplayName":"Tester","SessionId":"session-secret","GameId":"job","ClientTicket":"client-secret","MachineAddress":"10.0.0.5","UdmuxEndpoints":[{"Address":"8.8.8.8"}],"NetStackPort":443,"NetStackTokenValue":base64::engine::general_purpose::STANDARD.encode([7u8;16]),"NetStackConfig":format!("%7B%22port%22%3A443%2C%22certHashes%22%3A[%22{}%22]%7D",base64::engine::general_purpose::STANDARD.encode([9u8;32]))}});
        let (mut s, _) = mock_session(vec![wire(200, None, false, &body.to_string())]);
        let target = JoinTarget {
            place_id: 12,
            is_playable: true,
            selection: Selection::UserSelectedPlace,
            job_id: None,
        };
        let result = request_allocation(
            &mut s,
            &target,
            None,
            "00000000-0000-4000-8000-000000000001",
            42,
        )
        .unwrap();
        let AllocationResult::Ready(a) = result else {
            panic!("not ready")
        };
        assert!(a.is_transport_ready());
        assert_eq!(a.token(), Some(&[7u8; 16]));
        assert_eq!(a.tickets.client_ticket(), Some("client-secret"));
        assert_eq!(a.user_id, 42);
        assert_eq!(a.session_id(), "session-secret");
        assert!(!format!("{a:?}").contains("client-secret"));
    }
}
