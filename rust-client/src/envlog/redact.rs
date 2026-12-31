//! The secret matcher (DESIGN §7.1). Pure.
//!
//! Skeleton version: correct but simple (a substring scan per pattern). The
//! reconstructor builder (#2) owns this file and may replace the search
//! (Aho-Corasick); the signatures stay.
use super::model::Redaction;
use base64::Engine as _;
use std::ops::Range;

const MARKERS: [&[u8]; 2] = [b"_|WARNING:-DO-NOT-SHARE-THIS", b".ROBLOSECURITY"];
const PREFIX: usize = 40;

/// The alphabet a pattern's encoding is written in: a match is widened to
/// the whole run of it, so only a prefix pattern is needed to redact a token
/// of any length (a real .ROBLOSECURITY is hundreds of characters).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Exact,
    Token,
    Hex,
    Base64,
    Url,
    /// `_|WARNING:-DO-NOT-SHARE-THIS...|_<token>`: through `|_` and the token.
    Warning,
}

impl Run {
    fn takes(self, b: u8) -> bool {
        match self {
            Run::Exact | Run::Warning => false,
            Run::Token => b.is_ascii_alphanumeric() || b"-_".contains(&b),
            Run::Hex => b.is_ascii_hexdigit(),
            Run::Base64 => b.is_ascii_alphanumeric() || b"+/=_-".contains(&b),
            Run::Url => b.is_ascii_alphanumeric() || b"%-_.~".contains(&b),
        }
    }
}

/// Patterns are zeroed on drop; no Debug.
pub struct SecretMatcher {
    patterns: Vec<(Vec<u8>, Redaction, Run)>,
}

impl Drop for SecretMatcher {
    fn drop(&mut self) {
        for (p, _, _) in &mut self.patterns {
            for b in p.iter_mut() {
                // Volatile so the zeroing is not optimised away.
                unsafe { std::ptr::write_volatile(b, 0) };
            }
        }
    }
}

fn url_encode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() * 3);
    for b in bytes {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(b) {
            out.push(*b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    out
}

fn hex(bytes: &[u8], upper: bool) -> Vec<u8> {
    bytes
        .iter()
        .flat_map(|b| if upper { format!("{b:02X}") } else { format!("{b:02x}") }.into_bytes())
        .collect()
}

impl SecretMatcher {
    pub fn new(cookie: Option<&[u8]>, extra_secrets: &[&[u8]]) -> Self {
        let mut patterns: Vec<(Vec<u8>, Redaction, Run)> = Vec::new();
        if let Some(cookie) = cookie.filter(|c| c.len() >= 16) {
            patterns.push((cookie.to_vec(), Redaction::Cookie, Run::Token));
            // The token after `_|WARNING:...|_`, if the value has the warning.
            let token = match cookie.windows(2).rposition(|w| w == b"|_") {
                Some(at) => &cookie[at + 2..],
                None => cookie,
            };
            if token.len() >= 16 {
                let prefix = &token[..token.len().min(PREFIX)];
                patterns.push((prefix.to_vec(), Redaction::Cookie, Run::Token));
                // Any 24-byte window of the token, raw: a slice of it is still it.
                if token.len() > PREFIX {
                    let tail = &token[token.len() - 24..];
                    patterns.push((tail.to_vec(), Redaction::Cookie, Run::Token));
                }
                let encoded = url_encode(prefix);
                if encoded != prefix {
                    patterns.push((encoded, Redaction::Cookie, Run::Url));
                }
                patterns.push((hex(prefix, false), Redaction::Cookie, Run::Hex));
                patterns.push((hex(prefix, true), Redaction::Cookie, Run::Hex));
                // base64 (standard and URL-safe) at the 3 byte alignments:
                // the stable middle of each.
                for engine in [&base64::engine::general_purpose::STANDARD, &base64::engine::general_purpose::URL_SAFE] {
                    for shift in 0..3 {
                        let mut padded = vec![0u8; shift];
                        padded.extend_from_slice(prefix);
                        let b64 = engine.encode(&padded).into_bytes();
                        // Skip the chars touched by the padding and the tail.
                        let start = 4;
                        let end = b64.len().saturating_sub(4);
                        if end > start + 16 && !patterns.iter().any(|(p, _, _)| *p == b64[start..end]) {
                            patterns.push((b64[start..end].to_vec(), Redaction::Cookie, Run::Base64));
                        }
                    }
                }
            }
        }
        for secret in extra_secrets.iter().filter(|s| s.len() >= 8) {
            patterns.push((secret.to_vec(), Redaction::Secret, Run::Exact));
        }
        patterns.push((MARKERS[0].to_vec(), Redaction::Cookie, Run::Warning));
        patterns.push((MARKERS[1].to_vec(), Redaction::Cookie, Run::Exact));
        Self { patterns }
    }

    /// Adds the hardware id (shown as `<rove:hwid>`, DESIGN §7.4). Not used: the owner decided
    /// the HWID isn't a secret (29 Dec), so logs show it.
    #[allow(dead_code)]
    pub fn with_hwid(mut self, hwid: &[u8]) -> Self {
        if hwid.len() >= 8 {
            self.patterns.push((hwid.to_vec(), Redaction::Hwid, Run::Exact));
        }
        self
    }

    /// Whether `s` (6 bytes or more) is a piece of a secret: the data trace
    /// hides a string.sub of a cookie as well as the cookie.
    pub fn holds_piece(&self, s: &[u8]) -> bool {
        s.len() >= 6 && self.patterns.iter().any(|(p, _, _)| p.len() >= 16 && p.windows(s.len()).any(|w| w == s))
    }

    /// The shortest pattern: a shorter string cannot hold a secret.
    pub fn min_len(&self) -> usize {
        self.patterns.iter().map(|(p, _, _)| p.len()).filter(|n| *n > 0).min().unwrap_or(usize::MAX >> 1)
    }

    /// Whether the matcher has the session cookie (not only the markers).
    pub fn has_cookie(&self) -> bool {
        self.patterns.iter().any(|(_, k, r)| *k == Redaction::Cookie && *r != Run::Exact && *r != Run::Warning)
    }

    /// Matches, sorted by start, overlapping ones merged.
    pub fn scan(&self, s: &[u8]) -> Vec<(Range<usize>, Redaction)> {
        let mut hits: Vec<(Range<usize>, Redaction)> = Vec::new();
        for (p, kind, run) in &self.patterns {
            if p.is_empty() || p.len() > s.len() {
                continue;
            }
            let first = p[0];
            let mut i = 0;
            while i + p.len() <= s.len() {
                let Some(off) = s[i..=s.len() - p.len()].iter().position(|b| *b == first) else { break };
                i += off;
                if &s[i..i + p.len()] == p.as_slice() {
                    let (mut start, mut end) = (i, i + p.len());
                    match run {
                        Run::Exact => {}
                        Run::Warning => {
                            // Through the `|_` that ends the warning, then the token.
                            let limit = (end + 400).min(s.len());
                            if let Some(at) = s[end..limit].windows(2).position(|w| w == b"|_") {
                                end += at + 2;
                            } else {
                                end = limit;
                            }
                            while end < s.len() && Run::Token.takes(s[end]) {
                                end += 1;
                            }
                        }
                        run => {
                            // '=' is base64 padding: it only ends a run.
                            while start > 0 && run.takes(s[start - 1]) && s[start - 1] != b'=' {
                                start -= 1;
                            }
                            while end < s.len() && run.takes(s[end]) {
                                end += 1;
                            }
                            // %XX escapes around a URL-encoded run.
                            if *run == Run::Url {
                                while start >= 3 && s[start - 3] == b'%' {
                                    start -= 3;
                                }
                            }
                        }
                    }
                    hits.push((start..end, *kind));
                    i = end.max(i + 1);
                } else {
                    i += 1;
                }
            }
        }
        // `Bearer <token>` anywhere (an Authorization value copied into a
        // string, an attribute, a body): the token is a secret (§7.1).
        let mut i = 0;
        while i + 7 < s.len() {
            if s[i..i + 7].eq_ignore_ascii_case(b"bearer ") {
                let start = i + 7;
                let end = start + s[start..].iter().take_while(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(b)).count();
                if end - start >= 8 {
                    hits.push((start..end, Redaction::Secret));
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
        hits.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
        let mut merged: Vec<(Range<usize>, Redaction)> = Vec::new();
        for (r, k) in hits {
            if let Some((last, lk)) = merged.last_mut() {
                if r.start <= last.end {
                    last.end = last.end.max(r.end);
                    if k == Redaction::Cookie || (k == Redaction::Secret && *lk == Redaction::Hwid) {
                        *lk = k;
                    }
                    continue;
                }
            }
            merged.push((r, k));
        }
        merged
    }
}

/// The replacement text for a redaction.
pub fn placeholder(kind: Redaction) -> &'static str {
    match kind {
        Redaction::Cookie => "<rove:redacted cookie>",
        Redaction::Secret => "<rove:redacted secret>",
        Redaction::Hwid => "<rove:hwid>",
    }
}

/// `s` with every match replaced, and the strongest redaction applied.
pub fn redact_str(m: &SecretMatcher, s: &[u8]) -> (Vec<u8>, Option<Redaction>) {
    let hits = m.scan(s);
    if hits.is_empty() {
        return (s.to_vec(), None);
    }
    let mut out = Vec::with_capacity(s.len());
    let mut at = 0;
    let mut strongest = None;
    for (r, k) in hits {
        out.extend_from_slice(&s[at..r.start]);
        // A cookie is shown as it is and only flagged: the owner wants the log to show what the
        // script really handled (29 Dec). Rove never gives a script its cookie, so one in the log
        // was put there by the script or its user, and the `cookie` flag says so.
        if k == Redaction::Cookie {
            out.extend_from_slice(&s[r.clone()]);
        } else {
            out.extend_from_slice(placeholder(k).as_bytes());
        }
        at = r.end;
        strongest = match (strongest, k) {
            (Some(Redaction::Cookie), _) | (_, Redaction::Cookie) => Some(Redaction::Cookie),
            _ => Some(k),
        };
    }
    out.extend_from_slice(&s[at..]);
    (out, strongest)
}

/// Header names whose values are always secret (by key, §7.1).
pub fn secret_header(name: &str) -> Option<Redaction> {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "cookie" => Some(Redaction::Cookie),
        "authorization" | "x-api-key" | "proxy-authorization" => Some(Redaction::Secret),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COOKIE: &[u8] = b"_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_ABCDEF0123456789abcdef0123456789ABCDEF0123456789zzzz";

    #[test]
    fn a_long_token_is_flagged_in_every_encoding_and_shown() {
        let token: Vec<u8> = (0..800).map(|i| b"0123456789ABCDEF"[(i * 7 + i / 16) % 16]).collect();
        let cookie = [b"_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_".as_slice(), &token].concat();
        let m = SecretMatcher::new(Some(&cookie), &[]);
        let tail = String::from_utf8(token[token.len() - 30..].to_vec()).unwrap();
        let b64 = |e: &base64::engine::GeneralPurpose, x: &[u8]| e.encode(x).into_bytes();
        let std = &base64::engine::general_purpose::STANDARD;
        let url = &base64::engine::general_purpose::URL_SAFE;
        let forms: Vec<Vec<u8>> = vec![
            cookie.clone(),
            token.clone(),
            hex(&token, false),
            hex(&token, true),
            hex(&cookie, false),
            b64(std, &token),
            b64(std, &cookie),
            b64(std, &[b"x".as_slice(), &token].concat()),
            b64(std, &[b"xy".as_slice(), &token].concat()),
            b64(url, &cookie),
            b64(url, &[b"x".as_slice(), &cookie].concat()),
            url_encode(&cookie),
            // Only the marker and the token, with the warning text changed.
            [b"_|WARNING:-DO-NOT-SHARE-THIS.--x|_".as_slice(), &token].concat(),
        ];
        for form in forms {
            let text = [b"body=".as_slice(), &form, b"&end"].concat();
            let (out, r) = redact_str(&m, &text);
            assert_eq!(r, Some(Redaction::Cookie), "{}", String::from_utf8_lossy(&form[..60]));
            let _ = &tail;
            assert_eq!(out, text, "a cookie is shown as it is, only flagged");
        }
    }

    #[test]
    fn the_hwid_shows_as_its_placeholder() {
        let m = SecretMatcher::new(None, &[]).with_hwid(b"0123456789abcdef0123456789abcdef");
        let (out, r) = redact_str(&m, b"id=0123456789abcdef0123456789abcdef!");
        assert_eq!(r, Some(Redaction::Hwid));
        assert_eq!(out, b"id=<rove:hwid>!");
    }

    #[test]
    fn every_encoding_of_the_cookie_is_flagged_and_shown() {
        let m = SecretMatcher::new(Some(COOKIE), &[]);
        let token = &COOKIE[COOKIE.windows(2).rposition(|w| w == b"|_").unwrap() + 2..];
        let prefix = &token[..40];
        let forms: Vec<Vec<u8>> = vec![
            COOKIE.to_vec(),
            token.to_vec(),
            prefix.to_vec(),
            hex(prefix, false),
            hex(prefix, true),
            base64::engine::general_purpose::STANDARD.encode(token).into_bytes(),
            base64::engine::general_purpose::STANDARD.encode([b"x".as_slice(), token].concat()).into_bytes(),
            base64::engine::general_purpose::STANDARD.encode([b"xy".as_slice(), token].concat()).into_bytes(),
        ];
        for form in forms {
            let text = [b"body=".as_slice(), &form, b"&end"].concat();
            let (out, r) = redact_str(&m, &text);
            assert_eq!(r, Some(Redaction::Cookie), "{}", String::from_utf8_lossy(&form));
            assert_eq!(out, text, "a cookie is shown as it is, only flagged");
        }
        assert_eq!(redact_str(&m, b"hello").1, None);
        assert_eq!(redact_str(&SecretMatcher::new(None, &[]), b"x .ROBLOSECURITY y").1, Some(Redaction::Cookie));
    }
}
