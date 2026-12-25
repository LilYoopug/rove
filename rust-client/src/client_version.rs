//! Live Roblox client version.
//!
//! The gamejoin endpoint validates the `User-Agent`, so the version in it has
//! to track the real deployment instead of a pinned constant. The version is
//! read once from Roblox's own client-settings service, cached for the process
//! and refreshed if a join is rejected.
//!
//! Everything here is best-effort: any failure falls back to the compiled-in
//! default so a join never depends on this succeeding.
//!
//! The real client's User-Agent, the clientsettings address, the fallback and
//! the refresh times live in `roblox_user_agent.rs`, which the terminal, the
//! desktop app and rove-web include too, so every Rove program claims the same
//! client.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde_json::Value;

// A sibling file, by path, so it resolves the same when the terminal
// includes this file with `#[path]`.
#[path = "roblox_user_agent.rs"]
mod roblox_user_agent;
pub use roblox_user_agent::{app_user_agent, valid_version, FALLBACK_VERSION};
use roblox_user_agent::{VERSION_RETRY as FAILURE_TTL, VERSION_TIMEOUT, VERSION_TTL as TTL};

/// Platform the UA claims. The login packets and the native protocol constants
/// come from the same macOS client, so the HTTP identity must agree with them.
const PLATFORM: &str = "MacPlayer";
pub(crate) const AGENT_PREFIX: &str = roblox_user_agent::PLATFORM_PREFIX;

struct Cached {
    version: String,
    fetched: Instant,
    ok: bool,
}

fn cache() -> &'static Mutex<Option<Cached>> {
    static CACHE: OnceLock<Mutex<Option<Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Full `User-Agent` for a Roblox desktop client on this platform.
pub fn user_agent() -> String {
    format!(
        "{} RobloxApp/{} ({})",
        AGENT_PREFIX,
        current_version(),
        PLATFORM
    )
}

/// The real client's User-Agent with the current version: what Rove's own
/// requests to Roblox without an account carry (the engine's web lookups, CDN
/// downloads, the terminal's search and artwork). Like `current_version`, it
/// may fetch the version first, so call it off the Luau thread.
pub fn current_app_user_agent() -> String {
    app_user_agent(&current_version())
}

/// Current best-known version: live if fetched, else the fallback.
pub fn current_version() -> String {
    let fresh = {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|entry| entry.fetched.elapsed() < if entry.ok { TTL } else { FAILURE_TTL })
            .map(|entry| entry.version.clone())
    };
    if let Some(version) = fresh {
        return version;
    }
    // Refreshing here keeps `user_agent()` synchronous at the call site.
    let fetched = fetch();
    let version = fetched
        .clone()
        .unwrap_or_else(|| FALLBACK_VERSION.to_owned());
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Cached {
        version: version.clone(),
        fetched: Instant::now(),
        ok: fetched.is_some(),
    });
    version
}

/// Best-known version without touching the network: the last fetched value,
/// even a stale one, else the fallback. For callers that must not block, such
/// as the script-facing `version()`.
pub fn known_version() -> String {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|entry| entry.version.clone())
        .unwrap_or_else(|| FALLBACK_VERSION.to_owned())
}

/// The live version clientsettings last answered (even a stale one), never the
/// fallback; `None` when no fetch has succeeded or the latest one failed. No
/// network: it reads what `current_version()` already fetched.
pub fn fetched_version() -> Option<String> {
    confirmed(cache().lock().unwrap_or_else(|e| e.into_inner()).as_ref())
}

fn confirmed(entry: Option<&Cached>) -> Option<String> {
    entry.filter(|entry| entry.ok).map(|entry| entry.version.clone())
}

/// Drop the cached version so the next call refetches. Used when a join is
/// rejected, in case the deployment moved.
pub fn invalidate() {
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Seed the cache directly (tests, or a version learned elsewhere).
pub fn seed(version: &str) {
    if !valid_version(version) {
        return;
    }
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(Cached {
        version: version.to_owned(),
        fetched: Instant::now(),
        ok: true,
    });
}

fn fetch() -> Option<String> {
    fetch_from(roblox_user_agent::VERSION_URL)
}

fn fetch_from(url: &str) -> Option<String> {
    // The fallback version in its own User-Agent: asking for the current one
    // here would ask clientsettings again.
    let agent = ureq::AgentBuilder::new()
        .timeout(VERSION_TIMEOUT)
        .user_agent(&app_user_agent(FALLBACK_VERSION))
        .build();
    let response = agent.get(url).call().ok()?;
    let body: Value = serde_json::from_reader(response.into_reader()).ok()?;
    roblox_user_agent::version_from_reply(&body)
}

/// Tests that seed the process-wide cache take turns (this module's and the
/// request tests elsewhere): run in parallel, one test's seed could land
/// between another's seed and its reads.
#[cfg(test)]
pub(crate) fn seeding_turn() -> std::sync::MutexGuard<'static, ()> {
    static SEEDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SEEDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests: what one HTTP request carried, read on a local listener.
#[cfg(test)]
pub(crate) mod wire {
    use std::io::{BufRead, BufReader, Read, Write};

    pub(crate) struct Request {
        /// `GET /path HTTP/1.1`
        pub line: String,
        /// Every header in the order it came, its name as written.
        pub headers: Vec<(String, String)>,
    }

    impl Request {
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    /// A listener on 127.0.0.1 that answers one request with `status` and a
    /// JSON `body`, and returns `http://127.0.0.1:<port>` and what it read.
    pub(crate) fn serve_one(status: &str, body: &str) -> (String, std::thread::JoinHandle<Request>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let read = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut headers = Vec::new();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                    break;
                }
                let (name, value) = header.trim_end().split_once(':').unwrap();
                headers.push((name.to_owned(), value.trim().to_owned()));
            }
            let request = Request { line: line.trim_end().to_owned(), headers };
            let length = request.header("content-length").map_or(0, |n| n.parse().unwrap());
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut stream = stream;
            stream.write_all(reply.as_bytes()).unwrap();
            request
        });
        (base, read)
    }

    /// The headers as `name: value` lines, for comparing whole requests.
    pub(crate) fn lines(request: &Request) -> Vec<String> {
        request.headers.iter().map(|(name, value)| format!("{name}: {value}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_shape_is_strict() {
        assert!(valid_version("0.748.0.7481526"));
        assert!(!valid_version("0.748"));
        assert!(!valid_version("0.748.0."));
        assert!(!valid_version(""));
        assert!(!valid_version("0.748.0.7481526\n"));
        assert!(!valid_version(&"1".repeat(40)));
        assert!(!valid_version("0.748.x.1"));
    }

    #[test]
    fn http_identity_matches_the_native_macos_login_platform() {
        let _turn = seeding_turn();
        seed("0.751.0.7511587");
        assert_eq!(
            user_agent(),
            "Roblox/Darwin RobloxApp/0.751.0.7511587 (MacPlayer)"
        );
    }

    #[test]
    fn only_a_version_roblox_answered_counts_as_fetched() {
        let entry = |version: &str, ok| Cached { version: version.to_owned(), fetched: Instant::now(), ok };
        assert_eq!(confirmed(None), None);
        // A failed fetch caches the fallback; that isn't Roblox's live version.
        assert_eq!(confirmed(Some(&entry(FALLBACK_VERSION, false))), None);
        assert_eq!(
            confirmed(Some(&entry("0.751.0.7511605", true))).as_deref(),
            Some("0.751.0.7511605")
        );
        // Stale is still what Roblox said; current_version() decides when to refetch.
        let long_ago = Instant::now().checked_sub(2 * TTL).unwrap_or_else(Instant::now);
        let stale = Cached { fetched: long_ago, ..entry("0.751.0.7511605", true) };
        assert_eq!(confirmed(Some(&stale)).as_deref(), Some("0.751.0.7511605"));
    }

    /// The 0.751.0.7511605 macOS client joins "Roblox/Darwin" and
    /// "RobloxApp/<version> (GlobalDist; RobloxDirectDownload)" with "{}{}":
    /// no space after the platform.
    #[test]
    fn the_real_client_user_agent_has_no_space_after_the_platform() {
        assert_eq!(
            app_user_agent("0.751.0.7511605"),
            "Roblox/DarwinRobloxApp/0.751.0.7511605 (GlobalDist; RobloxDirectDownload)"
        );
        let _turn = seeding_turn();
        seed("0.751.0.7511587");
        assert_eq!(
            current_app_user_agent(),
            "Roblox/DarwinRobloxApp/0.751.0.7511587 (GlobalDist; RobloxDirectDownload)"
        );
    }

    /// The version check names the fallback version in its own User-Agent
    /// (asking for the current one would ask clientsettings again); the rest
    /// of the request is ureq's, as before.
    #[test]
    fn the_version_check_sends_the_real_client_user_agent_with_the_fallback() {
        let (base, read) = wire::serve_one(
            "200 OK",
            r#"{"version":"0.752.0.7520001","clientVersionUpload":"version-0000000000000000"}"#,
        );
        assert_eq!(
            fetch_from(&format!("{base}/v2/client-version/MacPlayer")).as_deref(),
            Some("0.752.0.7520001")
        );
        let request = read.join().unwrap();
        assert_eq!(request.line, "GET /v2/client-version/MacPlayer HTTP/1.1");
        assert_eq!(
            wire::lines(&request),
            [
                format!("Host: {}", base.trim_start_matches("http://")),
                "User-Agent: Roblox/DarwinRobloxApp/0.751.0.7511605 (GlobalDist; RobloxDirectDownload)".to_owned(),
                "Accept: */*".to_owned(),
                "accept-encoding: gzip".to_owned(),
            ]
        );
        assert_eq!(
            roblox_user_agent::VERSION_URL,
            "https://clientsettings.roblox.com/v2/client-version/MacPlayer"
        );
        // Not a version: nothing is taken from the reply.
        let (base, read) = wire::serve_one("200 OK", r#"{"version":"0.752"}"#);
        assert_eq!(fetch_from(&base), None);
        read.join().unwrap();
    }

    #[test]
    fn seed_overrides_and_invalidate_restores_fallback() {
        let _turn = seeding_turn();
        seed("0.999.0.9990001");
        assert_eq!(current_version(), "0.999.0.9990001");
        assert!(user_agent().contains("0.999.0.9990001"));
        invalidate();
        // Whatever the network did, we get a valid version back.
        assert!(valid_version(&current_version()));
    }
}
