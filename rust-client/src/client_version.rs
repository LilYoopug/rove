//! Live Roblox client version.
//!
//! The gamejoin endpoint validates the `User-Agent`, so the version in it has
//! to track the real deployment instead of a pinned constant. The version is
//! read once from Roblox's own client-settings service, cached for the process
//! and refreshed if a join is rejected.
//!
//! Everything here is best-effort: a failed read keeps the version read before
//! it, else the compiled-in default, so a join never depends on this
//! succeeding.
//!
//! The version Rove presents is always a build baked into it
//! (`roblox_builds`): Roblox's live version when that build is baked, else the
//! newest baked one, and the login keys and git hash come from the same build
//! (`current_build`/`known_build`). The cache keeps what clientsettings said
//! (`fetched_version`), the presented version is derived from it.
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
pub use roblox_user_agent::roblox_builds::{self, LoginKeys, RobloxBuild};
pub use roblox_user_agent::{app_user_agent, valid_version, FALLBACK_VERSION};
use roblox_user_agent::{VERSION_RETRY as FAILURE_TTL, VERSION_TIMEOUT, VERSION_TTL as TTL};

/// The platform prefix the UA claims. The login packets and the native
/// protocol constants come from the same macOS client, so the HTTP identity
/// must agree with them. Named here for the check that a script's
/// game:HttpGet agent (network.rs) is never the join's.
#[cfg_attr(not(test), allow(dead_code))]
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

/// The account session's `User-Agent` (gamejoin, auth and every other call
/// `RobloxSession` makes): the real client's, which it sends on all its own
/// requests, gamejoin included.
pub fn user_agent() -> String {
    current_app_user_agent()
}

/// The real client's User-Agent with the current version: what Rove's own
/// requests to Roblox carry (the account session's, the engine's web lookups,
/// CDN downloads, the terminal's search and artwork). Like `current_version`,
/// it may fetch the version first, so call it off the Luau thread.
pub fn current_app_user_agent() -> String {
    app_user_agent(&current_version())
}

/// The real client's User-Agent with the version already known, without
/// touching the network: what the login packet's UserAgentStr carries, the
/// same string the join was just requested with.
pub fn known_app_user_agent() -> String {
    app_user_agent(&known_version())
}

/// One clientsettings read at a time. The account session, the engine's web
/// lookups and the CDN downloads read the version on many threads at once;
/// when it has gone stale they wait for one read and take its answer instead
/// of each asking clientsettings again.
static READING: Mutex<()> = Mutex::new(());

/// The version Rove presents now: Roblox's live one if fetched and baked in,
/// else the newest baked build's (see `current_build`).
pub fn current_version() -> String {
    current_build().version.to_owned()
}

/// The whole build Rove presents now (version, git hash, login keys), after
/// reading Roblox's live version if it has gone stale.
pub fn current_build() -> &'static RobloxBuild {
    if let Some(build) = pinned() {
        return build;
    }
    // Refreshing here keeps `user_agent()` synchronous at the call site.
    let live = version_in(cache(), &READING, fetch);
    presented_for(&live)
}

/// The build this process logged in as, once it has (`login_build`).
static PINNED: Mutex<Option<&'static RobloxBuild>> = Mutex::new(None);

fn pinned() -> Option<&'static RobloxBuild> {
    *PINNED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The build a game login is sent as, the same for every login of this
/// process: the first one takes the build presented now (`known_build`, the
/// one the join's User-Agent just named) and pins it, so from then on the
/// User-Agent, `version()`, RunService:GetRobloxVersion, ClientGitHash, the
/// session report and any later login (a teleport, a rejoin) all present that
/// build even when Roblox's live version moves under the session (a refresh
/// after the TTL, the 60 s retry after a failed first read, or Roblox rolling
/// the Mac client forward and back as on 29 Dec). A real client is one binary
/// for its whole run; a session worker is one process per session.
pub fn login_build() -> &'static RobloxBuild {
    let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(build) = *pinned {
        return build;
    }
    let build = known_build_unpinned();
    *pinned = Some(build);
    build
}

/// The build presented while the cache holds `live` (Roblox's version, or the
/// fallback when none was read), saying once per version on stderr when it
/// isn't baked in.
fn presented_for(live: &str) -> &'static RobloxBuild {
    let build = roblox_builds::presented(Some(live));
    if build.version != live {
        static WARNED: Mutex<Option<String>> = Mutex::new(None);
        let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
        if warned.as_deref() != Some(live) {
            *warned = Some(live.to_owned());
            match roblox_builds::not_baked_warning(Some(live)) {
                Some(warning) if roblox_builds::forced().is_none() => eprintln!("warning: {warning}"),
                _ => {}
            }
        }
    }
    build
}

/// `current_version` on `cache`: its version while that is good, else the
/// answer of one `read` made under `reading` (see `version_after_read` for a
/// failed one).
fn version_in(cache: &Mutex<Option<Cached>>, reading: &Mutex<()>, read: impl FnOnce() -> Option<String>) -> String {
    let fresh = || {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|entry| entry.fetched.elapsed() < if entry.ok { TTL } else { FAILURE_TTL })
            .map(|entry| entry.version.clone())
    };
    if let Some(version) = fresh() {
        return version;
    }
    let _reading = reading.lock().unwrap_or_else(|e| e.into_inner());
    // Another thread may have read it while this one waited.
    if let Some(version) = fresh() {
        return version;
    }
    let fetched = read();
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let version =
        roblox_user_agent::version_after_read(fetched.as_deref(), guard.as_ref().map(|entry| entry.version.as_str()));
    *guard = Some(Cached {
        version: version.clone(),
        fetched: Instant::now(),
        ok: fetched.is_some(),
    });
    version
}

/// The presented version without touching the network: from the last fetched
/// value, even a stale one, else the fallback. For callers that must not
/// block, such as the script-facing `version()`.
pub fn known_version() -> String {
    known_build().version.to_owned()
}

/// The whole build Rove presents (version, git hash, login keys) without
/// touching the network. The login packets take every build value from one
/// call of this, the same build the User-Agent named.
pub fn known_build() -> &'static RobloxBuild {
    pinned().unwrap_or_else(known_build_unpinned)
}

fn known_build_unpinned() -> &'static RobloxBuild {
    let live = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|entry| entry.version.clone())
        .unwrap_or_else(|| FALLBACK_VERSION.to_owned());
    presented_for(&live)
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
/// rejected, in case the deployment moved; a failed refetch then has only the
/// fallback.
pub fn invalidate() {
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Seed the cache directly (tests, or a version learned elsewhere). Also
/// drops a login's pin (`login_build`): only tests seed after logging in.
pub fn seed(version: &str) {
    if !valid_version(version) {
        return;
    }
    *PINNED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    // After a read already under way, which would otherwise land on top.
    let _reading = READING.lock().unwrap_or_else(|e| e.into_inner());
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(Cached {
        version: version.to_owned(),
        fetched: Instant::now(),
        ok: true,
    });
}

fn fetch() -> Option<String> {
    // The build presented so far names itself, as the real client's own
    // requests do (no clientsettings read: that would recurse).
    fetch_from(roblox_user_agent::VERSION_URL, &known_app_user_agent())
}

/// How this program's clientsettings reads leave the machine: through the
/// account's proxy when the session worker's egress module set one (before
/// anything connected), else directly. A hook rather than a call into egress,
/// since the terminal also compiles this file on its own.
static AGENT_BUILDER: OnceLock<fn() -> ureq::AgentBuilder> = OnceLock::new();

/// Sends every clientsettings read from now on through agents `builder` makes.
pub fn route_through(builder: fn() -> ureq::AgentBuilder) {
    let _ = AGENT_BUILDER.set(builder);
}

fn fetch_from(url: &str, user_agent: &str) -> Option<String> {
    let agent = AGENT_BUILDER.get().map_or_else(ureq::AgentBuilder::new, |builder| builder())
        .timeout(VERSION_TIMEOUT)
        .user_agent(user_agent)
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

    /// Roblox's live version picks the whole build presented: a baked build
    /// as itself, anything else (or nothing read) as the newest baked build,
    /// never one build's version with another's keys or git hash.
    #[test]
    fn the_live_version_picks_one_whole_baked_build() {
        let _turn = seeding_turn();
        for (live, presented) in [
            ("0.751.0.7511608", "0.751.0.7511608"),
            ("0.753.0.7530000", "0.753.0.7530000"),
            ("0.754.0.7540001", FALLBACK_VERSION),
            ("0.750.0.7502041", FALLBACK_VERSION),
        ] {
            seed(live);
            let build = known_build();
            assert_eq!(build.version, presented, "{live}");
            assert_eq!(build, roblox_builds::baked(presented).unwrap());
            assert_eq!(current_build(), build);
            assert_eq!(known_version(), presented);
            assert_eq!(current_version(), presented);
            assert_eq!(known_app_user_agent(), app_user_agent(presented));
            assert_eq!(user_agent(), app_user_agent(presented));
            // What Roblox said stays readable for the warnings.
            assert_eq!(fetched_version().as_deref(), Some(live));
        }
        // Nothing read: the newest baked build.
        *cache().lock().unwrap() = None;
        *PINNED.lock().unwrap() = None;
        assert_eq!(known_build(), roblox_builds::NEWEST);
        assert_eq!(fetched_version(), None);
    }

    /// Once a login has been sent, the process keeps presenting that build
    /// whatever Roblox's live version does afterwards (a refresh, a roll
    /// forward or back): the User-Agent, version() and a later login (a
    /// teleport) all stay on the build the first login used.
    #[test]
    fn a_login_pins_its_build_for_the_rest_of_the_process() {
        let _turn = seeding_turn();
        seed("0.751.0.7511608");
        let first = login_build();
        assert_eq!(first.version, "0.751.0.7511608");
        for moved in ["0.753.0.7530000", "0.754.0.7540001", "0.751.0.7511605"] {
            // Roblox's version moves under the session (what a refresh writes).
            *cache().lock().unwrap() = Some(Cached { version: moved.to_owned(), fetched: Instant::now(), ok: true });
            assert_eq!(fetched_version().as_deref(), Some(moved));
            assert_eq!(known_build(), first, "{moved}");
            assert_eq!(current_build(), first, "{moved}");
            assert_eq!(login_build(), first, "{moved}");
            assert_eq!(known_version(), "0.751.0.7511608");
            assert_eq!(current_version(), "0.751.0.7511608");
            assert_eq!(user_agent(), app_user_agent("0.751.0.7511608"));
            assert_eq!(known_app_user_agent(), app_user_agent("0.751.0.7511608"));
        }
        // An unbaked live version before any login: the newest, pinned whole.
        seed("0.754.0.7540001");
        assert_eq!(login_build(), roblox_builds::NEWEST);
        seed("0.751.0.7511608");
        assert_eq!(known_build().version, "0.751.0.7511608");
        *PINNED.lock().unwrap() = None;
    }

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

    /// The account session claims the real 0.751 macOS client: the same value
    /// its HTTP layer sends on every request, gamejoin included, and copies
    /// into the login packet.
    #[test]
    fn http_identity_matches_the_native_macos_login_platform() {
        let _turn = seeding_turn();
        seed("0.751.0.7511587");
        assert_eq!(
            user_agent(),
            "Roblox/DarwinRobloxApp/0.751.0.7511587 (GlobalDist; RobloxDirectDownload)"
        );
        assert_eq!(known_app_user_agent(), user_agent());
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

    /// The version check names the build presented so far in its own
    /// User-Agent (without asking clientsettings again); the rest of the
    /// request is ureq's, as before.
    #[test]
    fn the_version_check_sends_the_real_client_user_agent_of_the_presented_build() {
        let (base, read) = wire::serve_one(
            "200 OK",
            r#"{"version":"0.752.0.7520001","clientVersionUpload":"version-0000000000000000"}"#,
        );
        assert_eq!(
            fetch_from(&format!("{base}/v2/client-version/MacPlayer"), &app_user_agent("0.751.0.7511608")).as_deref(),
            Some("0.752.0.7520001")
        );
        let request = read.join().unwrap();
        assert_eq!(request.line, "GET /v2/client-version/MacPlayer HTTP/1.1");
        assert_eq!(
            wire::lines(&request),
            [
                format!("Host: {}", base.trim_start_matches("http://")),
                "User-Agent: Roblox/DarwinRobloxApp/0.751.0.7511608 (GlobalDist; RobloxDirectDownload)".to_owned(),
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
        assert_eq!(fetch_from(&base, &app_user_agent(FALLBACK_VERSION)), None);
        read.join().unwrap();
    }

    #[test]
    fn seed_overrides_and_invalidate_restores_fallback() {
        let _turn = seeding_turn();
        seed("0.753.0.7530000");
        assert_eq!(current_version(), "0.753.0.7530000");
        assert!(user_agent().contains("0.753.0.7530000"));
        seed("0.751.0.7511608");
        assert_eq!(current_version(), "0.751.0.7511608");
        assert!(user_agent().contains("0.751.0.7511608"));
        invalidate();
        // Whatever the network did, we get a valid version back.
        assert!(valid_version(&current_version()));
    }

    /// Threads that need the version while it is stale (lookups, downloads
    /// and account calls at once) wait for one clientsettings read and all
    /// take its answer, instead of each sending its own.
    #[test]
    fn one_read_at_a_time_and_every_waiting_thread_takes_its_answer() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = Mutex::new(None);
        let reading = Mutex::new(());
        let reads = AtomicUsize::new(0);
        let read = || {
            reads.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(200));
            Some("0.752.0.7520001".to_owned())
        };
        let versions: Vec<String> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(|| version_in(&cache, &reading, read))).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(versions.iter().all(|version| version == "0.752.0.7520001"), "{versions:?}");
    }

    /// A refresh that fails keeps the version read before it, so the
    /// User-Agent stays on Roblox's live version (with the other programs)
    /// instead of dropping to the compiled-in fallback, and it is read again
    /// after FAILURE_TTL. After `invalidate` (a join refused) a failed read
    /// has only the fallback.
    #[test]
    fn a_failed_refresh_keeps_the_version_read_before_it() {
        let reading = Mutex::new(());
        let earlier = |ok: bool, age: std::time::Duration| {
            Instant::now().checked_sub(age).map(|fetched| Cached { version: "0.752.0.7520001".into(), fetched, ok })
        };
        let second = std::time::Duration::from_secs(1);
        // Gone stale after a good read (skipped on a machine up less than
        // TTL), or after a failed one.
        for stale in [earlier(true, TTL + second), earlier(false, FAILURE_TTL + second)].into_iter().flatten() {
            let cache = Mutex::new(Some(stale));
            assert_eq!(version_in(&cache, &reading, || None), "0.752.0.7520001");
            assert_eq!(confirmed(cache.lock().unwrap().as_ref()), None);
            // Not read again before FAILURE_TTL.
            assert_eq!(version_in(&cache, &reading, || Some("0.753.0.7530001".into())), "0.752.0.7520001");
        }
        let cache = Mutex::new(None);
        assert_eq!(version_in(&cache, &reading, || None), FALLBACK_VERSION);
    }
}
