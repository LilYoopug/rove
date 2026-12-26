//! The account's proxy as it was given: a URL, read once and kept only here.
//! Its user name and password stay in `Secret`s (redacted when printed,
//! wiped when dropped), and no error repeats any part of the URL.
//!
//! A worker's proxy comes from rove-web in a handoff file that also names the
//! address rove-web checked for the proxy's host (`addr`): the worker
//! connects to that address only and never looks the name up again, so a
//! name that points somewhere else by launch (DNS rebinding) changes nothing.
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

/// How Rove talks to the proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// SOCKS5 (RFC 1928): TCP CONNECT and UDP ASSOCIATE, host names
    /// resolved by the proxy. The only kind a game can join through.
    Socks5,
    /// An HTTP proxy (CONNECT tunnels): TCP only.
    Http,
    /// An HTTP proxy reached over TLS: TCP only, and Rove's client can't
    /// open those tunnels (rove-web can, for its own account calls).
    Https,
}

/// A user name or password: never printed, wiped from memory on drop.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites a string's bytes before its memory is freed.
pub(crate) fn wipe(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    bytes.iter_mut().for_each(|byte| *byte = 0);
    std::hint::black_box(&bytes);
}

#[derive(Clone, Debug)]
pub struct ProxySpec {
    pub scheme: Scheme,
    /// The scheme as written (`socks5`, `socks5h`, `http`, `https`;
    /// `socks://` reads as `socks5`). socks5 and socks5h mean the same to
    /// Rove: it never looks a Roblox name up itself when proxied.
    pub scheme_name: &'static str,
    /// Lowercase host name or IPv4 address.
    pub host: String,
    pub port: u16,
    pub user: Option<Secret>,
    pub password: Option<Secret>,
    /// The proxy's address as the server that wrote the handoff checked it
    /// (`addr`): every connection to the proxy goes there, and its host name
    /// is never looked up. None in a person's own proxy file, whose host is
    /// looked up as usual.
    pub addr: Option<SocketAddr>,
}

/// A proxy file: the proxy URL, on its first line that isn't blank, a `#`
/// comment or an `addr` line, and in a handoff from rove-web the address it
/// checked for the proxy's host, as `addr IP:port` on a line of its own.
pub fn from_file_text(text: &str) -> Result<ProxySpec, String> {
    let mut url = None;
    let mut addr = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = addr_value(line) {
            if addr.replace(value).is_some() {
                return Err("The proxy file names more than one checked address".into());
            }
        } else if url.is_none() {
            url = Some(line);
        }
    }
    let url = url.ok_or("The proxy file is empty")?;
    with_checked_address(ProxySpec::parse(url)?, addr)
}

/// What an `addr IP:port` line names, or None for any other line.
fn addr_value(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("addr")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// `spec` with the address its handoff names: an IPv4 address on the
/// proxy's own port, the very address when the proxy's host is one.
fn with_checked_address(mut spec: ProxySpec, value: Option<&str>) -> Result<ProxySpec, String> {
    let Some(value) = value else {
        return Ok(spec);
    };
    let mut addr = value
        .parse::<SocketAddr>()
        .map_err(|_| "The proxy file's checked address isn't an IP address and port")?;
    if let IpAddr::V6(v6) = addr.ip() {
        // [::ffff:a.b.c.d] is the IPv4 address a.b.c.d.
        let v4 = v6
            .to_ipv4_mapped()
            .ok_or("Rove can't use a proxy at an IPv6 address yet; use its IPv4 address or host name")?;
        addr.set_ip(IpAddr::V4(v4));
    }
    if addr.port() != spec.port {
        return Err("The proxy file's checked address is for another port than the proxy's".into());
    }
    if spec.host.parse::<IpAddr>().is_ok_and(|ip| ip != addr.ip()) {
        return Err("The proxy file's checked address isn't the proxy's own address".into());
    }
    spec.addr = Some(addr);
    Ok(spec)
}

/// Is this an address out on the internet? The rule rove-web applies when a
/// visitor sets or checks a proxy (`check_public`, api_hooks.rs `public_ip`):
/// not loopback (this machine's other addresses: `on_this_machine`), a
/// private, shared or link-local network (the cloud's
/// metadata address), multicast, documentation, benchmarking or reserved
/// space, nor an IPv6 form that reaches one of those.
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_v4(v4);
            }
            let s = v6.segments();
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (s[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || (s[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x0064 && s[1] == 0xff9b) // NAT64 (reaches IPv4 inside)
                || (s[0] == 0x2002) // 6to4 (embeds IPv4)
                || (s[0] == 0x2001 && s[1] == 0) // Teredo
                || s[..6] == [0, 0, 0, 0, 0, 0]) // IPv4-compatible and the like
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || o[0] == 0 // this network
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // carrier-grade NAT 100.64/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking 198.18/15
        || o[0] >= 240) // reserved
}

/// Is this one of this machine's own addresses, its public one included? A
/// connection there reaches this machine's own services, the ones its
/// firewall keeps from the internet too, as 127.0.0.1 would (rove-web's
/// `check_public` asks the same). Only an address of this machine can be
/// bound; on a system set to let any address be bound (a documentation
/// address that no machine has binds too), no address counts.
pub fn on_this_machine(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    let binds = |ip: IpAddr| std::net::UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok();
    let nobodys: IpAddr = match ip {
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
    };
    binds(ip) && !binds(nobodys)
}

/// Out on the internet and not this machine: where a visitor's proxy, and
/// the relay a proxy out there names, may be.
pub fn outside(ip: IpAddr) -> bool {
    public_ip(ip) && !on_this_machine(ip)
}

/// The address this machine goes out from (a server's public one; no packet
/// is sent), for tests.
#[cfg(test)]
pub(crate) fn own_address_for_tests() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|address| address.ip()).filter(|ip| !ip.is_unspecified())
}

/// A worker's proxy from rove-web must come with the address rove-web
/// checked, and that address must be out on the internet, not this machine
/// (its own public address reaches its own services): otherwise Rove
/// connects to nothing. `allow_private` (ROVE_PROXY_ALLOW_PRIVATE=1: local
/// tests, a person's own terminal) lifts both, and a file without an `addr`
/// then has its host looked up as before.
pub fn require_checked_public_address(spec: &ProxySpec, allow_private: bool) -> Result<(), String> {
    if allow_private {
        return Ok(());
    }
    match spec.addr {
        None => Err(format!(
            "The proxy ({}) came without the address Rove checked for it, so Rove won't connect to it",
            spec.label()
        )),
        Some(addr) if !outside(addr.ip()) => Err(format!(
            "The proxy ({}) is at a private or local address; Rove on the web uses proxies on the internet only",
            spec.label()
        )),
        Some(_) => Ok(()),
    }
}

impl ProxySpec {
    /// Reads `scheme://[user[:password]@]host:port` (user and password
    /// %-encoded, as in any URL). Errors say what is wrong in words and
    /// never quote the setting.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.len() > 2048 || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("The proxy setting has spaces or control characters in it".into());
        }
        let (scheme, rest) = text
            .split_once("://")
            .ok_or("A proxy setting starts with socks5://, socks5h://, http:// or https://")?;
        let (scheme, scheme_name) = match scheme.to_ascii_lowercase().as_str() {
            "socks5" | "socks" => (Scheme::Socks5, "socks5"),
            "socks5h" => (Scheme::Socks5, "socks5h"),
            "http" => (Scheme::Http, "http"),
            "https" => (Scheme::Https, "https"),
            _ => return Err("Rove can use socks5://, socks5h://, http:// and https:// proxies".into()),
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains(['/', '?', '#']) {
            return Err(
                "A proxy setting is scheme://user:password@host:port, with nothing after the port".into(),
            );
        }
        let (userinfo, address) = match rest.rsplit_once('@') {
            Some((userinfo, address)) => (Some(userinfo), address),
            None => (None, rest),
        };
        if address.starts_with('[') {
            return Err(
                "Rove can't use a proxy at an IPv6 address yet; use its IPv4 address or host name".into(),
            );
        }
        let (host, port) = address
            .rsplit_once(':')
            .ok_or("The proxy setting needs a port, like socks5://host:1080")?;
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or("The proxy's port must be a number from 1 to 65535")?;
        let host = host.to_ascii_lowercase();
        if host.is_empty()
            || host.len() > 253
            || host.starts_with(['.', '-'])
            || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err("The proxy's host isn't a host name or IPv4 address".into());
        }
        let (user, password) = match userinfo {
            None => (None, None),
            Some(userinfo) => {
                let (user, password) = match userinfo.split_once(':') {
                    Some((user, password)) => (user, Some(password)),
                    None => (userinfo, None),
                };
                let user = percent_decode(user)?;
                let password = password.map(percent_decode).transpose()?;
                if user.is_empty() {
                    return Err("The proxy's user name is missing (the part before the password)".into());
                }
                // RFC 1929 caps each at 255 bytes. ureq also splits the
                // user name off at its first ':', so it can't hold one.
                if user.len() > 255 || password.as_ref().is_some_and(|p| p.len() > 255) {
                    return Err("The proxy's user name and password can be 255 bytes each at most".into());
                }
                if user.contains(':') {
                    return Err("Rove can't use a proxy user name with ':' in it".into());
                }
                (Some(Secret(user)), Some(Secret(password.unwrap_or_default())))
            }
        };
        Ok(Self { scheme, scheme_name, host, port, user, password, addr: None })
    }

    /// `scheme://host:port`: what may be shown or logged about the proxy.
    pub fn label(&self) -> String {
        format!("{}://{}:{}", self.scheme_name, self.host, self.port)
    }

    pub fn has_auth(&self) -> bool {
        self.user.is_some()
    }

    /// The setting for ureq's `Proxy::new`, credentials decoded (ureq takes
    /// them as written), and the checked address in place of the host when
    /// there is one (ureq would look the name up). A secret itself: wipe it
    /// after use.
    pub fn ureq_url(&self) -> String {
        let scheme = match self.scheme {
            Scheme::Socks5 => "socks5",
            Scheme::Http | Scheme::Https => "http",
        };
        let credentials = match (&self.user, &self.password) {
            (Some(user), Some(password)) => format!("{}:{}@", user.expose(), password.expose()),
            _ => String::new(),
        };
        match self.addr {
            Some(addr) => format!("{scheme}://{credentials}{}:{}", addr.ip(), addr.port()),
            None => format!("{scheme}://{credentials}{}:{}", self.host, self.port),
        }
    }
}

fn percent_decode(text: &str) -> Result<String, String> {
    let broken = || "The proxy's user name or password has a broken %-escape".to_owned();
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).ok_or_else(broken)?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| broken())?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "The proxy's user name and password must be text (UTF-8)".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_four_schemes_with_and_without_credentials() {
        let spec = ProxySpec::parse("socks5://us%40er:p%3Ass@word@Proxy.Example.com:1080").unwrap();
        assert_eq!(spec.scheme, Scheme::Socks5);
        assert_eq!(spec.label(), "socks5://proxy.example.com:1080");
        assert_eq!(spec.user.as_ref().unwrap().expose(), "us@er");
        // The last '@' ends the credentials; a password may hold ':' and '@'.
        assert_eq!(spec.password.as_ref().unwrap().expose(), "p:ss@word");
        assert!(spec.has_auth());
        assert_eq!(spec.ureq_url(), "socks5://us@er:p:ss@word@proxy.example.com:1080");
        let socks5h = ProxySpec::parse("socks5h://10.0.0.2:9050/").unwrap();
        assert_eq!((socks5h.scheme, socks5h.scheme_name, socks5h.port), (Scheme::Socks5, "socks5h", 9050));
        assert!(!socks5h.has_auth());
        assert_eq!(ProxySpec::parse("socks://h:1").unwrap().scheme_name, "socks5");
        assert_eq!(ProxySpec::parse("HTTP://u:p@h:8080").unwrap().scheme, Scheme::Http);
        assert_eq!(ProxySpec::parse("https://h:443").unwrap().scheme, Scheme::Https);
        // A user name alone has an empty password (RFC 1929 still sends one).
        assert_eq!(ProxySpec::parse("socks5://only@h:1").unwrap().password.unwrap().expose(), "");
    }

    #[test]
    fn refuses_bad_settings_without_quoting_them() {
        for bad in [
            "",
            "hunter2",
            "ftp://user:hunter2@h:21",
            "socks5://user:hunter2@h",
            "socks5://user:hunter2@h:0",
            "socks5://user:hunter2@h:99999",
            "socks5://user:hunter2@[::1]:1080",
            "socks5://user:hunter2@h:1080/path",
            "socks5://user:hunter2@h:1080?x=1",
            "socks5://:hunter2@h:1080",
            "socks5://us%zzer:hunter2@h:1080",
            "socks5://a%3Ab:hunter2@h:1080",
            "socks5://user:hunter2@bad host:1080",
            "socks5://user:hunter2@-h:1080",
        ] {
            let error = ProxySpec::parse(bad).unwrap_err();
            assert!(!error.contains("hunter2"), "{bad}: {error}");
        }
        let long = format!("socks5://{}:x@h:1", "u".repeat(256));
        assert!(ProxySpec::parse(&long).is_err());
    }

    #[test]
    fn a_file_gives_its_first_line_that_isnt_a_comment() {
        let spec = from_file_text("# the account's proxy\n\n  socks5://a:b@h:1080  \nhttp://x:1\n").unwrap();
        assert_eq!(spec.label(), "socks5://h:1080");
        assert!(from_file_text("# nothing\n\n").is_err());
    }

    #[test]
    fn a_handoff_names_the_address_its_server_checked() {
        let checked = |text: &str| from_file_text(text).map(|spec| spec.addr);
        let addr: SocketAddr = "8.8.4.4:1080".parse().unwrap();
        let url = "socks5://alice:hunter2@proxy.example.com:1080";
        // What rove-web writes (proxy_spec.rs `Handoff::file_text`), and the
        // same with comments, blank lines or the address first.
        for text in [
            format!("{url}\naddr 8.8.4.4:1080\n"),
            format!("# rove-web\n\n  {url}  \naddr\t8.8.4.4:1080"),
            format!("addr 8.8.4.4:1080\n{url}\n"),
            format!("{url}\naddr [::ffff:8.8.4.4]:1080\n"),
        ] {
            assert_eq!(checked(&text), Ok(Some(addr)), "{text}");
            let spec = from_file_text(&text).unwrap();
            assert_eq!(spec.label(), "socks5://proxy.example.com:1080");
            assert_eq!(spec.user.as_ref().unwrap().expose(), "alice");
        }
        // A person's own file names none: its host is looked up as before.
        assert_eq!(checked(url), Ok(None));
        // An IP host's checked address is that address.
        assert_eq!(checked("socks5://8.8.4.4:1080\naddr 8.8.4.4:1080"), Ok(Some(addr)));
    }

    #[test]
    fn a_checked_address_that_doesnt_fit_its_proxy_is_refused_without_quoting_the_setting() {
        let url = "socks5://alice:hunter2@proxy.example.com:1080";
        for (text, why) in [
            (format!("{url}\naddr 8.8.4.4:1080\naddr 8.8.8.8:1080"), "more than one checked address"),
            (format!("{url}\naddr 8.8.4.4:1081"), "another port"),
            ("socks5://alice:hunter2@8.8.4.4:1080\naddr 8.8.8.8:1080".to_owned(), "isn't the proxy's own address"),
            (format!("{url}\naddr [2001:4860:4860::8844]:1080"), "IPv6"),
            (format!("{url}\naddr proxy.example.com:1080"), "isn't an IP address and port"),
            (format!("{url}\naddr 8.8.4.4"), "isn't an IP address and port"),
            (format!("{url}\naddr"), "isn't an IP address and port"),
            ("addr 8.8.4.4:1080\n".to_owned(), "empty"),
        ] {
            let error = from_file_text(&text).unwrap_err();
            assert!(error.contains(why), "{text}: {error}");
            assert!(!error.contains("hunter2") && !error.contains("alice"), "{text}: {error}");
        }
        // Only `addr` and a space start an addr line; `address=` would be the URL.
        assert!(from_file_text("address=8.8.4.4:1080\n").is_err());
        assert_eq!(from_file_text(&format!("{url}\naddress=8.8.4.4:1080")).unwrap().addr, None);
    }

    #[test]
    fn public_addresses_are_the_ones_rove_web_lets_a_visitor_use() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        for public in ["8.8.4.4", "1.1.1.1", "104.16.0.1", "2606:4700::1111", "::ffff:8.8.4.4"] {
            assert!(public_ip(ip(public)), "{public}");
        }
        for inside in [
            "127.0.0.1", "10.0.0.5", "172.16.0.1", "192.168.1.20", "169.254.169.254", "100.64.0.1", "0.0.0.0",
            "0.1.2.3", "192.0.0.8", "198.18.0.1", "203.0.113.7", "224.0.0.1", "255.255.255.255", "240.0.0.1",
            "::", "::1", "fd00::1", "fe80::1", "2001:db8::1", "64:ff9b::a00:1", "2002:a00:1::", "2001:0:1::",
            "::127.0.0.1", "::ffff:127.0.0.1",
        ] {
            assert!(!public_ip(ip(inside)), "{inside}");
        }
    }

    #[test]
    fn this_machines_own_addresses_are_never_outside() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        for local in ["127.0.0.1", "::ffff:127.0.0.1"] {
            assert!(on_this_machine(ip(local)) && !outside(ip(local)), "{local}");
        }
        for elsewhere in ["8.8.4.4", "1.1.1.1", "192.0.2.1", "2606:4700::1111"] {
            assert!(!on_this_machine(ip(elsewhere)), "{elsewhere}");
        }
        assert!(outside(ip("8.8.4.4")) && !outside(ip("::1")));
        // The address this machine goes out from (a server's public one) is
        // its own, and a handoff naming it is refused as 127.0.0.1 is.
        if let Some(own) = own_address_for_tests() {
            assert!(on_this_machine(own) && !outside(own), "{own}");
            let spec = from_file_text(&format!("socks5://alice:hunter2@proxy.example.com:1080\naddr {own}:1080")).unwrap();
            let error = require_checked_public_address(&spec, false).unwrap_err();
            assert!(error.contains("private or local address") && !error.contains("hunter2"), "{error}");
            assert!(require_checked_public_address(&spec, true).is_ok());
        }
    }

    #[test]
    fn secrets_print_redacted_and_are_wiped() {
        let spec = ProxySpec::parse("socks5://alice:hunter2@h:1080").unwrap();
        let shown = format!("{spec:?}");
        assert!(!shown.contains("hunter2") && !shown.contains("alice"), "{shown}");
        let mut text = String::from("hunter2");
        wipe(&mut text);
        assert!(text.is_empty());
    }
}
