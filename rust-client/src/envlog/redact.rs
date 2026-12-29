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

/// Patterns are zeroed on drop; no Debug.
pub struct SecretMatcher {
    patterns: Vec<(Vec<u8>, Redaction)>,
}

impl Drop for SecretMatcher {
    fn drop(&mut self) {
        for (p, _) in &mut self.patterns {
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
        let mut patterns: Vec<(Vec<u8>, Redaction)> = Vec::new();
        if let Some(cookie) = cookie.filter(|c| c.len() >= 16) {
            patterns.push((cookie.to_vec(), Redaction::Cookie));
            // The token after `_|WARNING:...|_`, if the value has the warning.
            let token = match cookie.windows(2).rposition(|w| w == b"|_") {
                Some(at) => &cookie[at + 2..],
                None => cookie,
            };
            if token.len() >= 16 {
                patterns.push((token.to_vec(), Redaction::Cookie));
                let prefix = &token[..token.len().min(PREFIX)];
                patterns.push((prefix.to_vec(), Redaction::Cookie));
                let encoded = url_encode(prefix);
                if encoded != prefix {
                    patterns.push((encoded, Redaction::Cookie));
                }
                patterns.push((hex(prefix, false), Redaction::Cookie));
                patterns.push((hex(prefix, true), Redaction::Cookie));
                // base64 at the 3 byte alignments: the stable middle of each.
                for shift in 0..3 {
                    let mut padded = vec![0u8; shift];
                    padded.extend_from_slice(prefix);
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&padded).into_bytes();
                    // Skip the chars touched by the padding and the tail.
                    let start = 4;
                    let end = b64.len().saturating_sub(4);
                    if end > start + 16 {
                        patterns.push((b64[start..end].to_vec(), Redaction::Cookie));
                    }
                }
            }
        }
        for secret in extra_secrets.iter().filter(|s| s.len() >= 8) {
            patterns.push((secret.to_vec(), Redaction::Secret));
        }
        for marker in MARKERS {
            patterns.push((marker.to_vec(), Redaction::Cookie));
        }
        Self { patterns }
    }

    /// Whether the matcher has the session cookie (not only the markers).
    pub fn has_cookie(&self) -> bool {
        self.patterns.len() > MARKERS.len()
    }

    /// Matches, sorted by start, overlapping ones merged.
    pub fn scan(&self, s: &[u8]) -> Vec<(Range<usize>, Redaction)> {
        let mut hits: Vec<(Range<usize>, Redaction)> = Vec::new();
        for (p, kind) in &self.patterns {
            if p.is_empty() || p.len() > s.len() {
                continue;
            }
            let mut i = 0;
            while i + p.len() <= s.len() {
                if &s[i..i + p.len()] == p.as_slice() {
                    hits.push((i..i + p.len(), *kind));
                    i += p.len();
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
                    if k == Redaction::Cookie {
                        *lk = Redaction::Cookie;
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
        out.extend_from_slice(placeholder(k).as_bytes());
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
    fn every_encoding_of_the_cookie_is_redacted() {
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
            let out = String::from_utf8(out).unwrap();
            assert!(!out.contains("ABCDEF0123456789abcdef"), "{out}");
        }
        assert_eq!(redact_str(&m, b"hello").1, None);
        assert_eq!(redact_str(&SecretMatcher::new(None, &[]), b"x .ROBLOSECURITY y").1, Some(Redaction::Cookie));
    }
}
