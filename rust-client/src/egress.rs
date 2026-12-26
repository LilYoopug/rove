//! Where a worker's network traffic leaves this machine: directly, or through
//! the one proxy its account was given (features wave A, per-account proxies).
//!
//! With a proxy configured, every connection the worker makes for Roblox
//! (account and game-join HTTPS, clientsettings, CDN downloads, the UDP game
//! connection, script HTTP and script WebSockets) goes through it, host names
//! are resolved by the proxy, and nothing leaves directly. A proxy that can't
//! carry the game connection (UDP) is refused before anything connects.
//! Errors and descriptions never contain the proxy's URL or credentials.
//!
//! How each kind of traffic gets here:
//! - HTTP: every ureq agent starts from [`agent_builder`] (SOCKS5 with host
//!   names sent to the proxy, or an HTTP proxy's CONNECT tunnels);
//!   clientsettings through the hook it registers in `client_version`.
//! - script WebSockets: [`tcp_connect`] (a SOCKS5 CONNECT by name).
//! - the game connection: client-core's `RuppUdpSocket` asks the relay
//!   opener registered here for a SOCKS5 UDP ASSOCIATE (RFC 1928 section 7)
//!   and sends only to that relay; it gets none (and makes no socket) for a
//!   proxy without UDP.
//! - nothing else connects: the proxy's own host name is the only one this
//!   machine looks up (when it is a name, and only from a person's own proxy
//!   file). Everything else, the checks' STUN servers included, is looked up
//!   by the proxy.
//!
//! A worker gets its proxy from rove-web in a handoff file
//! ([`configure_from_handoff`]) that names the address rove-web checked for
//! the proxy's host: every connection to the proxy goes to that address,
//! which must be out on the internet, and the name is never looked up again
//! (a name that points inside Rove's network by launch time changes nothing).
mod check;
mod socks5;
mod spec;

pub use spec::{ProxySpec, Scheme};

use rove_client_core::transport::UdpRelay;
use serde_json::{json, Value};
use std::{
    net::{IpAddr, SocketAddr, TcpStream},
    path::Path,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// Why a join won't go through the proxy: the report's stage
/// (`proxy_unreachable`, `proxy_auth_failed`, `proxy_udp_unsupported`,
/// `proxy_two_exits`) and the sentence the app shows.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub stage: &'static str,
    pub error: String,
}

impl From<socks5::Failure> for Refusal {
    fn from(failure: socks5::Failure) -> Self {
        Self { stage: failure.stage, error: failure.message }
    }
}

/// The sentence for an HTTP(S) proxy at a join.
pub const HTTP_PROXY: &str = "This is an HTTP proxy: it can't carry Roblox's game connection (UDP). Use a SOCKS5 proxy with UDP support.";
/// The sentence for a proxy whose TCP and UDP leave from different addresses.
pub const TWO_EXITS: &str = "Your proxy sends TCP and UDP from different addresses; Roblox would see two. Use a proxy (or a sticky session) with one exit.";
/// A relay that accepted the association but passed nothing.
const SILENT_RELAY: &str = "This proxy can't carry UDP, which Roblox's game connection needs: it opened a UDP relay but passed no traffic through it (a STUN test got no answer). Rove won't join through it (and won't fall back to your real address).";

/// How long the checks before a join may take (they run in parallel).
const HANDSHAKE: Duration = Duration::from_secs(10);
const STUN_WAIT: Duration = Duration::from_secs(4);
const LOOKUP_WAIT: Duration = Duration::from_secs(6);

struct Egress {
    spec: ProxySpec,
    /// ureq's setting for every agent; None for an HTTPS proxy, which
    /// ureq can't use (its agents then fail instead of going direct).
    http: Option<ureq::Proxy>,
    /// The association `prepare_join` opened and tested, for the first
    /// game connection (so it uses the mapping the STUN check saw).
    ready: Mutex<Option<UdpRelay>>,
    exits: Mutex<Exits>,
}

#[derive(Clone, Copy, Default)]
struct Exits {
    tcp: Option<IpAddr>,
    udp: Option<SocketAddr>,
}

static EGRESS: OnceLock<Egress> = OnceLock::new();

/// The worker's `--proxy-file`: rove-web's one-launch handoff, holding the
/// proxy URL and the address rove-web checked for its host (`addr`, see
/// `spec::from_file_text`). Makes that proxy, at that address only, the
/// only way out; a handoff without the address, or with one in a private
/// network or on this machine, is refused (ROVE_PROXY_ALLOW_PRIVATE=1 lifts
/// that, for local tests and a person's own terminal). Reads nothing from
/// the network: [`prepare_join`] tests the proxy.
pub fn configure_from_handoff(path: &Path) -> Result<(), String> {
    configure(handoff_spec(path, allow_private())?)
}

fn handoff_spec(path: &Path, allow_private: bool) -> Result<ProxySpec, String> {
    let spec = read_spec(path)?;
    spec::require_checked_public_address(&spec, allow_private)?;
    Ok(spec)
}

/// `rove auth` / `rove join` (`ROVE_PROXY_FILE`): a person's own proxy file
/// (its first non-comment line is the proxy URL), whose host is looked up
/// here when it names no `addr`. Makes it the only way out. Reads nothing
/// from the network: [`prepare_join`] tests the proxy.
pub fn configure_from_file(path: &Path) -> Result<(), String> {
    configure(read_spec(path)?)
}

fn read_spec(path: &Path) -> Result<ProxySpec, String> {
    let mut text = read_private(path)?;
    let parsed = spec::from_file_text(&text);
    spec::wipe(&mut text);
    parsed
}

/// ROVE_PROXY_ALLOW_PRIVATE=1: a proxy on this machine or its network, and
/// a handoff without a checked address. For local tests and a person's own
/// terminal only; never set on a real server (rove-web reads the same
/// variable for its own check).
fn allow_private() -> bool {
    std::env::var("ROVE_PROXY_ALLOW_PRIVATE").as_deref() == Ok("1")
}

fn read_private(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let unreadable = || "Rove couldn't read the account's proxy setting".to_owned();
    let mut file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let mut text = String::new();
    file.by_ref().take(8 * 1024).read_to_string(&mut text).map_err(|_| unreadable())?;
    Ok(text)
}

fn configure(spec: ProxySpec) -> Result<(), String> {
    let http = match spec.scheme {
        Scheme::Https => None,
        Scheme::Socks5 | Scheme::Http => {
            let mut url = spec.ureq_url();
            let proxy = ureq::Proxy::new(&url);
            spec::wipe(&mut url);
            Some(proxy.map_err(|_| "Rove can't use that proxy setting".to_owned())?)
        }
    };
    let egress = Egress { spec, http, ready: Mutex::new(None), exits: Mutex::new(Exits::default()) };
    EGRESS.set(egress).map_err(|_| "This client already has a proxy".to_owned())?;
    crate::client_version::route_through(agent_builder);
    rove_client_core::transport::route_udp_through(open_relay);
    Ok(())
}

/// Whether a proxy carries this process's traffic.
pub fn active() -> bool {
    EGRESS.get().is_some()
}

/// What the app may show about the proxy in use: never its credentials.
pub fn describe() -> Value {
    let Some(egress) = EGRESS.get() else {
        return json!({"active": false});
    };
    let exits = *egress.exits.lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "active": true,
        "scheme": egress.spec.scheme_name,
        "host": egress.spec.host,
        "port": egress.spec.port,
        "udp": egress.spec.scheme == Scheme::Socks5,
        "exit_ip": exits.tcp.map(|ip| ip.to_string()),
        "udp_exit_ip": exits.udp.map(|address| address.ip().to_string()),
    })
}

/// Every ureq agent's start: through the account's proxy when there is
/// one (SOCKS5 gets host names, so the proxy resolves them), else direct.
pub fn agent_builder() -> ureq::AgentBuilder {
    agent_builder_for(EGRESS.get())
}

fn agent_builder_for(egress: Option<&Egress>) -> ureq::AgentBuilder {
    let builder = ureq::AgentBuilder::new();
    match egress {
        None => builder,
        Some(Egress { http: Some(proxy), .. }) => builder.proxy(proxy.clone()),
        // An HTTPS proxy: ureq can't reach one, so its requests fail on a
        // loopback port nothing serves rather than leave directly.
        Some(_) => builder.proxy(ureq::Proxy::new("socks5://127.0.0.1:1").expect("a fixed proxy setting")),
    }
}

/// A TCP connection to `host:port` (a name or an IP literal) through the
/// account's proxy, for script WebSockets. The proxy looks names up.
pub fn tcp_connect(host: &str, port: u16, deadline: Instant) -> std::io::Result<TcpStream> {
    let egress = EGRESS.get().ok_or_else(|| std::io::Error::other("no proxy is set"))?;
    match egress.spec.scheme {
        Scheme::Socks5 => socks5::connect(&egress.spec, socks5::Target::of(host, port), deadline)
            .map_err(|failure| std::io::Error::other(failure.message)),
        Scheme::Http => http_connect(&egress.spec, host, port, deadline),
        Scheme::Https => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "an HTTPS proxy can't carry this connection",
        )),
    }
}

/// An HTTP proxy's CONNECT tunnel to `host:port`.
fn http_connect(spec: &ProxySpec, host: &str, port: u16, deadline: Instant) -> std::io::Result<TcpStream> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::io::{Read, Write};
    let left = || {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "proxy deadline passed"))
        } else {
            Ok(left)
        }
    };
    // The checked address when the handoff names one (no lookup at all).
    let address = socks5::proxy_addresses(spec)
        .map_err(|failure| std::io::Error::other(failure.message))?
        .into_iter()
        .next()
        .ok_or_else(|| std::io::Error::other("the proxy has no address"))?;
    let mut stream = TcpStream::connect_timeout(&address, left()?)?;
    stream.set_read_timeout(Some(left()?))?;
    stream.set_write_timeout(Some(left()?))?;
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let (Some(user), Some(password)) = (&spec.user, &spec.password) {
        let mut pair = format!("{}:{}", user.expose(), password.expose());
        request.push_str(&format!("Proxy-Authorization: Basic {}\r\n", STANDARD.encode(pair.as_bytes())));
        spec::wipe(&mut pair);
    }
    request.push_str("\r\n");
    let sent = stream.write_all(request.as_bytes());
    spec::wipe(&mut request);
    sent?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 || stream.read(&mut byte)? == 0 {
            return Err(std::io::Error::other("the proxy's answer to CONNECT was cut off"));
        }
        head.push(byte[0]);
    }
    let status = String::from_utf8_lossy(&head).split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(200..=299) => {
            stream.set_read_timeout(None)?;
            stream.set_write_timeout(None)?;
            Ok(stream)
        }
        Some(407) => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the proxy refused its user name and password",
        )),
        Some(status) => Err(std::io::Error::other(format!("the proxy refused the tunnel (HTTP {status})"))),
        None => Err(std::io::Error::other("the proxy didn't answer CONNECT as an HTTP proxy")),
    }
}

/// client-core's relay opener (`RuppUdpSocket::bind`): the association the
/// checks opened, while it is still open, else a new one. Never a socket
/// without a relay.
fn open_relay() -> Result<UdpRelay, String> {
    let egress = EGRESS.get().ok_or("no proxy is set")?;
    if egress.spec.scheme != Scheme::Socks5 {
        return Err(HTTP_PROXY.into());
    }
    let ready = egress.ready.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(relay) = ready.filter(|relay| socks5::still_open(&relay.control)) {
        return Ok(relay);
    }
    socks5::associate(&egress.spec, Instant::now() + HANDSHAKE).map_err(|failure| failure.message)
}

/// A worker about to join: tests the proxy before anything goes to Roblox.
/// It must sign Rove in, open a UDP relay that really carries traffic (a
/// STUN answer through it) and send TCP and UDP out from one address. Keeps
/// that relay for the game connection. Ok without a proxy.
pub fn prepare_join() -> Result<(), Refusal> {
    let Some(egress) = EGRESS.get() else {
        return Ok(());
    };
    if egress.spec.scheme != Scheme::Socks5 {
        return Err(Refusal { stage: socks5::UDP_UNSUPPORTED, error: HTTP_PROXY.into() });
    }
    let relay = socks5::associate(&egress.spec, Instant::now() + HANDSHAKE)?;
    let tcp = std::thread::spawn(|| check::tcp_exit(&agent_builder().timeout(LOOKUP_WAIT).build()));
    let udp = check::udp_exit(&egress.spec, &relay, Instant::now() + STUN_WAIT);
    let tcp = tcp.join().unwrap_or_else(|_| Err("the address lookup stopped".into()));
    let (udp_exit, _) = udp.map_err(|_| Refusal { stage: socks5::UDP_UNSUPPORTED, error: SILENT_RELAY.into() })?;
    // TCP's address is best effort here: a lookup service being down
    // isn't the proxy's fault, and Roblox's own HTTPS shows soon enough.
    let tcp_exit = tcp.ok().map(|(ip, _)| ip);
    if tcp_exit.is_some_and(|ip| same_exit(ip, udp_exit.ip()) == Some(false)) {
        return Err(Refusal { stage: "proxy_two_exits", error: TWO_EXITS.into() });
    }
    *egress.exits.lock().unwrap_or_else(|e| e.into_inner()) = Exits { tcp: tcp_exit, udp: Some(udp_exit) };
    *egress.ready.lock().unwrap_or_else(|e| e.into_inner()) = Some(relay);
    Ok(())
}

/// Whether TCP and UDP leave from one address. Only addresses of one family
/// compare (a lookup may answer over IPv6 while the game's UDP is IPv4).
fn same_exit(tcp: IpAddr, udp: IpAddr) -> Option<bool> {
    match (tcp, udp) {
        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => Some(tcp == udp),
        _ => None,
    }
}

/// `rove auth` / `rove join` from the command line: the proxy in the file
/// `ROVE_PROXY_FILE` names, configured (and for a join, tested) before
/// anything connects. None when there is none or it is ready; otherwise the
/// report to print instead of running.
pub fn configure_from_env(join: bool) -> Option<Value> {
    let path = std::env::var_os("ROVE_PROXY_FILE").filter(|path| !path.is_empty())?;
    if let Err(error) = configure_from_file(Path::new(&path)) {
        return Some(json!({"ok": false, "stage": "proxy_unusable", "error": error}));
    }
    if join {
        if let Err(refusal) = prepare_join() {
            return Some(json!({"ok": false, "stage": refusal.stage, "error": refusal.error}));
        }
    }
    None
}

/// `--proxy-check`: tests the configured proxy (TCP, UDP, exit address) and
/// says how it went, as one JSON object:
/// `{ok, scheme, host, port, auth, tcp: {ok, ms, error?}, udp: {ok, ms, error?},
/// exit_ip, udp_exit_ip, same_exit, stage?, error?}`. `stage` and `error` are
/// what a join through it would end with. Never the credentials.
pub fn check() -> Value {
    match EGRESS.get() {
        Some(egress) => check_with(egress),
        None => json!({"ok": false, "error": "No proxy is set"}),
    }
}

fn check_with(egress: &Egress) -> Value {
    let spec = &egress.spec;
    let lookup = || check::tcp_exit(&agent_builder_for(Some(egress)).timeout(LOOKUP_WAIT).build());
    let mut report = json!({
        "scheme": spec.scheme_name, "host": spec.host, "port": spec.port, "auth": spec.has_auth(),
        "exit_ip": null, "udp_exit_ip": null, "same_exit": null,
    });
    let failed = |error: &str| json!({"ok": false, "error": error});
    let passed = |took: Duration| json!({"ok": true, "ms": took.as_millis() as u64});
    match spec.scheme {
        Scheme::Https => {
            report["tcp"] = failed("Rove's client can't open tunnels through an HTTPS proxy (one reached over TLS)");
            report["udp"] = failed("HTTP proxies can't carry UDP");
            report["stage"] = json!(socks5::UDP_UNSUPPORTED);
            report["error"] = json!(HTTP_PROXY);
        }
        Scheme::Http => {
            match lookup() {
                Ok((ip, took)) => {
                    report["tcp"] = passed(took);
                    report["exit_ip"] = json!(ip.to_string());
                }
                Err(error) => report["tcp"] = failed(&error),
            }
            report["udp"] = failed("HTTP proxies can't carry UDP");
            report["stage"] = json!(socks5::UDP_UNSUPPORTED);
            report["error"] = json!(HTTP_PROXY);
        }
        Scheme::Socks5 => std::thread::scope(|scope| {
            let tcp = scope.spawn(lookup);
            let mut refusal: Option<Refusal> = None;
            match socks5::associate(spec, Instant::now() + HANDSHAKE) {
                Ok(relay) => match check::udp_exit(spec, &relay, Instant::now() + STUN_WAIT) {
                    Ok((mapped, took)) => {
                        report["udp"] = passed(took);
                        report["udp_exit_ip"] = json!(mapped.ip().to_string());
                    }
                    Err(error) => {
                        report["udp"] = failed(&error);
                        refusal = Some(Refusal { stage: socks5::UDP_UNSUPPORTED, error: SILENT_RELAY.into() });
                    }
                },
                Err(failure) => {
                    report["udp"] = failed(&failure.message);
                    refusal = Some(failure.into());
                }
            }
            match tcp.join().unwrap_or_else(|_| Err("the address lookup stopped".into())) {
                Ok((ip, took)) => {
                    report["tcp"] = passed(took);
                    report["exit_ip"] = json!(ip.to_string());
                }
                // A sign-in or reachability problem is the same for both;
                // say it in the proxy's words rather than ureq's.
                Err(error) => {
                    let words = match &refusal {
                        Some(refusal) if refusal.stage != socks5::UDP_UNSUPPORTED => refusal.error.clone(),
                        _ => error,
                    };
                    report["tcp"] = failed(&words);
                }
            }
            let exits = (report["exit_ip"].as_str(), report["udp_exit_ip"].as_str());
            let compared = match exits {
                (Some(tcp), Some(udp)) => tcp.parse().ok().zip(udp.parse().ok()).and_then(|(tcp, udp)| same_exit(tcp, udp)),
                _ => None,
            };
            if let Some(same) = compared {
                report["same_exit"] = json!(same);
                if !same && refusal.is_none() {
                    refusal = Some(Refusal { stage: "proxy_two_exits", error: TWO_EXITS.into() });
                }
            }
            if let Some(refusal) = refusal {
                report["stage"] = json!(refusal.stage);
                report["error"] = json!(refusal.error);
            } else if report["tcp"]["ok"] != true {
                report["error"] = report["tcp"]["error"].clone();
            }
        }),
    }
    report["ok"] = json!(report["tcp"]["ok"] == true && report["udp"]["ok"] == true && report["same_exit"] != false);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn egress(text: &str) -> Egress {
        let spec = ProxySpec::parse(text).unwrap();
        let mut url = spec.ureq_url();
        let http = (spec.scheme != Scheme::Https).then(|| ureq::Proxy::new(&url).unwrap());
        spec::wipe(&mut url);
        Egress { spec, http, ready: Mutex::new(None), exits: Mutex::new(Exits::default()) }
    }

    #[test]
    fn a_check_through_a_socks5_proxy_reports_udp_and_never_the_credentials() {
        let (address, seen, relay) =
            socks5::fake::serve(socks5::fake::Behaviour { method: 2, password: "hunter2", associate: 0 }, 8);
        // The fake relay answers STUN; its CONNECT goes nowhere, so the
        // HTTPS address lookup fails (no internet in unit tests).
        let stun = std::thread::spawn(move || {
            let mut buffer = [0u8; 2048];
            relay.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
            let (length, client) = relay.recv_from(&mut buffer).unwrap();
            let name_length = buffer[4] as usize;
            let request = &buffer[5 + name_length + 2..length];
            let mut reply = rove_client_core::transport::socks5_udp_header("74.125.250.129:19302".parse().unwrap());
            reply.extend_from_slice(&[0x01, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xa4, 0x42]);
            reply.extend_from_slice(&request[8..20]);
            reply.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01]);
            reply.extend_from_slice(&(40000u16 ^ 0x2112).to_be_bytes());
            reply.extend_from_slice(&[127 ^ 0x21, 0 ^ 0x12, 0 ^ 0xa4, 1 ^ 0x42]);
            relay.send_to(&reply, client).unwrap();
        });
        let report = check_with(&egress(&format!("socks5h://alice:hunter2@{address}")));
        stun.join().unwrap();
        assert_eq!(report["scheme"], "socks5h");
        assert_eq!(report["auth"], true);
        assert_eq!(report["udp"]["ok"], true, "{report}");
        assert_eq!(report["udp_exit_ip"], "127.0.0.1");
        assert_eq!(report["tcp"]["ok"], false);
        assert_eq!(report["ok"], false);
        let text = report.to_string();
        assert!(!text.contains("hunter2") && !text.contains("alice"), "{text}");
        // The address lookups went to the proxy by name.
        assert!(seen.lock().unwrap().names.iter().any(|name| name == "api.ipify.org"));
    }

    /// A handoff file in a folder of its own, removed when dropped.
    struct Handoff(std::path::PathBuf);

    impl Handoff {
        fn new(text: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("rove-egress-handoff-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("handoff.proxy"), text).unwrap();
            Self(dir)
        }

        fn path(&self) -> std::path::PathBuf {
            self.0.join("handoff.proxy")
        }
    }

    impl Drop for Handoff {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_workers_handoff_must_name_a_checked_address_out_on_the_internet() {
        // rove-web's handoff: the URL and the address it checked.
        let file = Handoff::new("socks5://alice:hunter2@proxy.example.com:1080\naddr 8.8.4.4:1080\n");
        let spec = handoff_spec(&file.path(), false).unwrap();
        assert_eq!(spec.addr, Some("8.8.4.4:1080".parse().unwrap()));
        // ureq (HTTP through the proxy) is handed the address, not the name.
        let mut url = spec.ureq_url();
        assert!(url.ends_with("@8.8.4.4:1080") && !url.contains("proxy.example.com"));
        spec::wipe(&mut url);
        // No checked address: refused, whatever the host.
        for text in ["socks5://alice:hunter2@proxy.example.com:1080", "socks5://alice:hunter2@8.8.4.4:1080"] {
            let file = Handoff::new(text);
            let error = handoff_spec(&file.path(), false).unwrap_err();
            assert!(error.contains("without the address Rove checked"), "{error}");
            assert!(!error.contains("hunter2") && !error.contains("alice"), "{error}");
        }
        // A checked address on this machine or inside a private network
        // (what a name rebound after the check would give): refused.
        for addr in ["127.0.0.1", "10.0.0.5", "169.254.169.254", "192.168.1.20", "100.64.0.1", "0.0.0.0", "[::ffff:127.0.0.1]"] {
            let file = Handoff::new(&format!("socks5://alice:hunter2@proxy.example.com:1080\naddr {addr}:1080\n"));
            let error = handoff_spec(&file.path(), false).unwrap_err();
            assert_eq!(
                error,
                "The proxy (socks5://proxy.example.com:1080) is at a private or local address; Rove on the web uses proxies on the internet only",
                "{addr}"
            );
        }
        // ROVE_PROXY_ALLOW_PRIVATE=1 (local tests): both are allowed, and a
        // handoff without an address looks its host up as before.
        let file = Handoff::new("socks5://alice:hunter2@127.0.0.1:19192\naddr 127.0.0.1:19192\n");
        assert_eq!(handoff_spec(&file.path(), true).unwrap().addr, Some("127.0.0.1:19192".parse().unwrap()));
        let file = Handoff::new("socks5://alice:hunter2@localhost:19192\n");
        assert_eq!(handoff_spec(&file.path(), true).unwrap().addr, None);
        // A person's own file (`rove join`, ROVE_PROXY_FILE) needs none either.
        assert_eq!(read_spec(&file.path()).unwrap().addr, None);
    }

    #[test]
    fn an_http_proxy_is_reached_at_the_checked_address_without_a_lookup() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let proxy = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                head.push(byte[0]);
            }
            stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
            String::from_utf8(head).unwrap()
        });
        // proxy.invalid can't be looked up (RFC 6761): only the address leads there.
        let spec = spec::from_file_text(&format!("http://proxy.invalid:{}\naddr {address}", address.port())).unwrap();
        http_connect(&spec, "example.com", 443, Instant::now() + Duration::from_secs(5)).unwrap();
        assert!(proxy.join().unwrap().starts_with("CONNECT example.com:443 HTTP/1.1\r\n"));
    }

    #[test]
    fn exits_compare_only_within_one_address_family() {
        let v4 = |text: &str| text.parse::<IpAddr>().unwrap();
        assert_eq!(same_exit(v4("203.0.113.7"), v4("203.0.113.7")), Some(true));
        assert_eq!(same_exit(v4("203.0.113.7"), v4("198.51.100.1")), Some(false));
        assert_eq!(same_exit(v4("2001:db8::1"), v4("203.0.113.7")), None);
    }

    #[test]
    fn http_proxies_are_refused_for_udp_in_the_reports_words() {
        let report = check_with(&egress("https://user:hunter2@127.0.0.1:1"));
        assert_eq!(report["ok"], false);
        assert_eq!(report["stage"], "proxy_udp_unsupported");
        assert_eq!(report["error"], HTTP_PROXY);
        assert!(!report.to_string().contains("hunter2"));
    }
}
