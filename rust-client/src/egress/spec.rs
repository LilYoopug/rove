//! The account's proxy as it was given: a URL, read once and kept only here.
//! Its user name and password stay in `Secret`s (redacted when printed,
//! wiped when dropped), and no error repeats any part of the URL.
use std::fmt;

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
}

/// The first line of a proxy file that isn't blank or a `#` comment.
pub fn from_file_text(text: &str) -> Result<ProxySpec, String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or("The proxy file is empty")?;
    ProxySpec::parse(line)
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
        Ok(Self { scheme, scheme_name, host, port, user, password })
    }

    /// `scheme://host:port`: what may be shown or logged about the proxy.
    pub fn label(&self) -> String {
        format!("{}://{}:{}", self.scheme_name, self.host, self.port)
    }

    pub fn has_auth(&self) -> bool {
        self.user.is_some()
    }

    /// The setting for ureq's `Proxy::new`, credentials decoded (ureq takes
    /// them as written). A secret itself: wipe it after use.
    pub fn ureq_url(&self) -> String {
        let scheme = match self.scheme {
            Scheme::Socks5 => "socks5",
            Scheme::Http | Scheme::Https => "http",
        };
        let credentials = match (&self.user, &self.password) {
            (Some(user), Some(password)) => format!("{}:{}@", user.expose(), password.expose()),
            _ => String::new(),
        };
        format!("{scheme}://{credentials}{}:{}", self.host, self.port)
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
    fn secrets_print_redacted_and_are_wiped() {
        let spec = ProxySpec::parse("socks5://alice:hunter2@h:1080").unwrap();
        let shown = format!("{spec:?}");
        assert!(!shown.contains("hunter2") && !shown.contains("alice"), "{shown}");
        let mut text = String::from("hunter2");
        wipe(&mut text);
        assert!(text.is_empty());
    }
}
