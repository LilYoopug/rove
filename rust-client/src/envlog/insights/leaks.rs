//! Which of your data went where (envmore). Your data is learned from what the run read
//! (account values, the cookie in a value it got back, gethwid, identifyexecutor, JobId, the
//! clipboard, a file's text, the reply of an IP lookup); every sink's payload (the URL, the
//! headers and body of a request, a WebSocket message, the clipboard, a file write, a remote's
//! arguments) is decoded layer by layer (JSON escapes, URL escapes, base64, hex, reversed) and
//! searched for it. Only the kind of data and the encoding go in the report.
use super::{strings_in, Leak, LeakData, Verdict};
use crate::envlog::model::*;
use base64::Engine as _;

const DATA_MAX: usize = 64;
const SINK_SCANS: u64 = 8192;
const SINK_BYTES: usize = 256 * 1024;
const VARIANTS: usize = 24;
const MARKER: &[u8] = b"_|WARNING:-DO-NOT-SHARE-THIS";

#[derive(Default)]
pub struct Leaks {
    /// (kind, needle): at most DATA_MAX.
    data: Vec<(&'static str, Vec<u8>)>,
    found: Vec<Leak>,
    more: u64,
    scans: u64,
}

fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    host.chars().take(200).collect()
}

fn ret_strs(ret: &Option<Vec<Value>>) -> Vec<&Value> {
    let mut out = Vec::new();
    let mut budget = 400;
    for v in ret.iter().flatten() {
        strings_in(v, &mut out, &mut budget);
    }
    out
}

fn str_of(v: &Value) -> Option<&str> {
    match v {
        Value::Str { s, .. } => Some(s.as_str()),
        _ => None,
    }
}

/// The cookie token in a text that holds the warning, or a `.ROBLOSECURITY=` value.
fn cookie_token(s: &[u8]) -> Option<Vec<u8>> {
    let take = |from: usize| -> Option<Vec<u8>> {
        let tok: Vec<u8> = s[from..].iter().take_while(|b| b.is_ascii_alphanumeric() || b"-_".contains(b)).copied().collect();
        (tok.len() >= 16).then(|| tok[..tok.len().min(32)].to_vec())
    };
    if let Some(at) = find(s, MARKER) {
        let after = &s[at..];
        let end = after.windows(2).position(|w| w == b"|_").map(|p| at + p + 2)?;
        return take(end);
    }
    let key = b".ROBLOSECURITY=";
    find(s, key).and_then(|at| take(at + key.len()))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `needle` in `hay`; a short one only on word boundaries (a name inside another word is no match).
fn holds(hay: &[u8], needle: &[u8]) -> bool {
    if needle.len() >= 8 {
        return find(hay, needle).is_some();
    }
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut from = 0;
    while from + needle.len() <= hay.len() {
        let Some(at) = find(&hay[from..], needle) else { return false };
        let start = from + at;
        let end = start + needle.len();
        if (start == 0 || !word(hay[start - 1])) && (end == hay.len() || !word(hay[end])) {
            return true;
        }
        from = start + 1;
    }
    false
}

fn json_unescape(s: &[u8]) -> Option<Vec<u8>> {
    if !s.contains(&b'\\') {
        return None;
    }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'\\' && i + 1 < s.len() {
            match s[i + 1] {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'b' | b'f' => {}
                b'u' if i + 5 < s.len() => {
                    if let Some(c) = std::str::from_utf8(&s[i + 2..i + 6]).ok().and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
                        let mut b = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                        i += 6;
                        continue;
                    }
                    out.push(b'u');
                }
                c => out.push(c),
            }
            i += 2;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    Some(out)
}

fn url_decode(s: &[u8]) -> Option<Vec<u8>> {
    if !s.contains(&b'%') {
        return None;
    }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    let mut any = false;
    while i < s.len() {
        if s[i] == b'%' && i + 2 < s.len() {
            if let Some(b) = std::str::from_utf8(&s[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                any = true;
                continue;
            }
        }
        out.push(if s[i] == b'+' { b' ' } else { s[i] });
        i += 1;
    }
    any.then_some(out)
}

/// Runs of an alphabet at least `min` long.
fn runs(s: &[u8], min: usize, takes: impl Fn(u8) -> bool) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, b) in s.iter().enumerate() {
        match (takes(*b), start) {
            (true, None) => start = Some(i),
            (false, Some(a)) => {
                if i - a >= min {
                    out.push(&s[a..i]);
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        if s.len() - a >= min {
            out.push(&s[a..]);
        }
    }
    out
}

fn base64_decode(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for r in runs(s, 12, |b| b.is_ascii_alphanumeric() || b"+/=-_".contains(&b)).into_iter().take(16) {
        let t: Vec<u8> = r.iter().copied().filter(|b| *b != b'=').collect();
        let t = if t.len() % 4 == 1 { &t[..t.len() - 1] } else { &t[..] };
        let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(t)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(t))
            .ok();
        if let Some(d) = decoded {
            out.extend_from_slice(&d);
            out.push(0);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn hex_decode(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for r in runs(s, 16, |b| b.is_ascii_hexdigit()).into_iter().take(16) {
        let r = &r[..r.len() & !1];
        for pair in r.chunks(2) {
            if let Some(b) = std::str::from_utf8(pair).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
            }
        }
        out.push(0);
    }
    (!out.is_empty()).then_some(out)
}

/// The text and every decoding of it (outermost layer first), at most VARIANTS.
fn variants(s: &[u8]) -> Vec<(Vec<u8>, Vec<&'static str>)> {
    let mut out: Vec<(Vec<u8>, Vec<&'static str>)> = vec![(s[..s.len().min(SINK_BYTES)].to_vec(), Vec::new())];
    let mut i = 0;
    while i < out.len() && out.len() < VARIANTS {
        let (text, chain) = (out[i].0.clone(), out[i].1.clone());
        i += 1;
        if chain.len() >= 3 || text.len() < 4 {
            continue;
        }
        let mut push = |t: Option<Vec<u8>>, how: &'static str| {
            if let Some(t) = t.filter(|t| t.len() >= 4) {
                if out.len() < VARIANTS && !out.iter().any(|(x, _)| *x == t) {
                    let mut c = chain.clone();
                    c.push(how);
                    out.push((t, c));
                }
            }
        };
        push(json_unescape(&text), "json");
        push(url_decode(&text), "url");
        push(hex_decode(&text), "hex");
        push(base64_decode(&text), "base64");
        if chain.is_empty() || chain.last() != Some(&"reversed") {
            push(Some(text.iter().rev().copied().collect()), "reversed");
        }
    }
    out
}

impl Leaks {
    fn learn(&mut self, kind: &'static str, v: &[u8]) {
        let min = match kind {
            "userid" => 6,
            "account_age" => 3,
            "name" | "executor" => 3,
            _ => 6,
        };
        if v.len() < min || self.data.len() >= DATA_MAX {
            return;
        }
        let v = v[..v.len().min(64)].to_vec();
        if !self.data.iter().any(|(k, x)| *k == kind && *x == v) {
            self.data.push((kind, v));
        }
    }

    fn learn_cookies(&mut self, vals: &[&Value]) {
        for v in vals {
            if let Some(s) = str_of(v) {
                if let Some(tok) = cookie_token(s.as_bytes()) {
                    self.learn("cookie", &tok);
                }
            }
        }
    }

    pub fn add(&mut self, ev: &Event) {
        let kind = match &ev.kind {
            EventKind::Repeat { of, .. } => of.as_ref(),
            k => k,
        };
        // What it read: your data.
        match kind {
            EventKind::Index { target: Value::Instance { class, .. }, key, value } => {
                let k = match (class.as_str(), key.as_str()) {
                    ("Player", "Name" | "DisplayName") => Some("name"),
                    ("Player", "UserId") => Some("userid"),
                    ("Player", "AccountAge") => Some("account_age"),
                    ("DataModel", "JobId") => Some("jobid"),
                    _ => None,
                };
                if let Some(k) = k {
                    match value {
                        Value::Str { s, .. } => self.learn(k, s.as_bytes()),
                        Value::Num { v } if v.fract() == 0.0 && *v >= 0.0 => self.learn(k, format!("{}", *v as i64).as_bytes()),
                        _ => {}
                    }
                }
                self.learn_cookies(&[value]);
            }
            EventKind::Call { callee, ret, api, .. } => {
                let name = match callee {
                    Callee::Executor { name, .. } | Callee::Builtin { name } => Some(name.rsplit('.').next().unwrap_or(name)),
                    _ => None,
                };
                let rets = ret_strs(ret);
                match name {
                    Some("gethwid" | "get_hwid" | "getdeviceid") => rets.iter().filter_map(|v| str_of(v)).for_each(|s| self.learn("hwid", s.as_bytes())),
                    Some("identifyexecutor" | "getexecutorname" | "whatexecutor") => {
                        rets.iter().take(1).filter_map(|v| str_of(v)).for_each(|s| self.learn("executor", s.as_bytes()))
                    }
                    Some("getclipboard" | "fromclipboard" | "get_clipboard") => rets.iter().filter_map(|v| str_of(v)).for_each(|s| self.learn("clipboard", s.as_bytes())),
                    _ => {}
                }
                match api {
                    Some(ApiDetail::File { op, .. }) if op == "read" => {
                        for s in rets.iter().filter_map(|v| str_of(v)) {
                            if s.len() >= 12 {
                                // A piece from the start: enough to know it, short enough to search.
                                let piece: String = s.chars().take(32).collect();
                                if cookie_token(s.as_bytes()).is_none() {
                                    self.learn("file", piece.as_bytes());
                                }
                            }
                        }
                    }
                    Some(ApiDetail::Http { url_class: Some(UrlClass::IpGrab), .. }) => {
                        for v in ret.iter().flatten() {
                            let text = match v {
                                Value::Body { text: Some(t), .. } => Some(t.as_str()),
                                Value::Str { s, .. } => Some(s.as_str()),
                                Value::Table { hash, .. } => hash.iter().find_map(|(k, x)| matches!(k, Value::Str { s, .. } if s == "Body").then(|| match x {
                                    Value::Str { s, .. } => Some(s.as_str()),
                                    Value::Body { text: Some(t), .. } => Some(t.as_str()),
                                    _ => None,
                                }).flatten()),
                                _ => None,
                            };
                            for ip in text.into_iter().flat_map(ips) {
                                self.learn("ip_reply", ip.as_bytes());
                            }
                        }
                    }
                    _ => {}
                }
                self.learn_cookies(&rets);
            }
            _ => {}
        }
        if self.scans >= SINK_SCANS {
            return;
        }
        // Where it went.
        let EventKind::Call { callee, self_, args, api, .. } = kind else { return };
        let mut payload: Vec<&Value> = Vec::new();
        let mut budget = 4000;
        let mut extra: Vec<&str> = Vec::new();
        let (sink, dest, method) = match api {
            Some(ApiDetail::Http { op, url, method, headers, body, .. }) => {
                extra.push(url.as_str());
                for (_, v) in headers {
                    strings_in(v, &mut payload, &mut budget);
                }
                if let Some(b) = body {
                    strings_in(b, &mut payload, &mut budget);
                }
                for a in args {
                    strings_in(a, &mut payload, &mut budget);
                }
                let ws = op == "connect" || op == "send";
                (if ws { "ws" } else { "http" }, host_of(url), (!ws).then(|| method.clone()))
            }
            Some(ApiDetail::Clipboard { text, .. }) => {
                strings_in(text, &mut payload, &mut budget);
                ("clipboard", "clipboard".to_owned(), None)
            }
            Some(ApiDetail::File { op, path, .. }) if matches!(op.as_str(), "write" | "append") => {
                for a in args.iter().skip(1) {
                    strings_in(a, &mut payload, &mut budget);
                }
                ("file", path.clone(), None)
            }
            Some(ApiDetail::Remote { path, .. }) => {
                for a in args {
                    strings_in(a, &mut payload, &mut budget);
                }
                ("remote", path.clone(), None)
            }
            None if matches!(callee, Callee::Method { method, .. } if method == "Send")
                && matches!(self_, Some(Value::Userdata { ty, .. }) if ty.contains("WebSocket")) =>
            {
                for a in args {
                    strings_in(a, &mut payload, &mut budget);
                }
                ("ws", "WebSocket".to_owned(), None)
            }
            _ => return,
        };
        // A value Rove's own redaction took a cookie out of (its text holds the placeholder: Rove
        // knew the real cookie, the linked account's or a test one, in some encoding, inside what
        // this sink was handed). The `redacted` mark alone is not enough: the sandbox sets it
        // for any text with the cookie's warning in it, the script's own planted fakes too.
        let hidden = crate::envlog::redact::placeholder(Redaction::Cookie);
        let replaced = extra.iter().copied().chain(payload.iter().filter_map(|v| str_of(v))).any(|t| t.contains(hidden));
        let mut data: Vec<LeakData> = Vec::new();
        if self.data.is_empty() && !replaced {
            return;
        }
        self.scans += 1;
        let mut texts: Vec<&[u8]> = extra.iter().map(|s| s.as_bytes()).collect();
        texts.extend(payload.iter().filter_map(|v| str_of(v)).map(str::as_bytes));
        let mut bytes = 0usize;
        for t in texts {
            if bytes > SINK_BYTES * 2 {
                break;
            }
            bytes += t.len();
            if t.len() < 3 {
                continue;
            }
            let vars = variants(t);
            for (kind, needle) in &self.data {
                if data.iter().any(|d| d.kind == *kind) {
                    continue;
                }
                // The shortest chain that holds it.
                if let Some((_, chain)) = vars.iter().filter(|(x, _)| holds(x, needle)).min_by_key(|(_, c)| c.len()) {
                    let meaningful: Vec<&str> = chain.iter().copied().filter(|c| *c != "json").collect();
                    let encoding = meaningful.first().copied().unwrap_or(if chain.is_empty() { "plain" } else { "json" });
                    data.push(LeakData {
                        kind: (*kind).to_owned(),
                        encoding: encoding.to_owned(),
                        via: (chain.len() > 1).then(|| chain.join(" > ")),
                    });
                }
            }
        }
        if replaced && !data.iter().any(|d| d.kind == "cookie") {
            data.push(LeakData { kind: "cookie".to_owned(), encoding: "plain".to_owned(), via: Some("hidden by Rove's redaction".to_owned()) });
        }
        if data.is_empty() {
            return;
        }
        data.sort_by_key(|d| kind_rank(&d.kind));
        if self.found.len() >= super::LEAKS_MAX {
            self.more += 1;
            return;
        }
        self.found.push(Leak { sink: sink.to_owned(), dest, method, seq: ev.seq, line: ev.caller.line, data });
    }

    pub fn report(&self) -> (Vec<Leak>, u64) {
        (self.found.clone(), self.more)
    }
}

fn kind_rank(k: &str) -> u8 {
    match k {
        "cookie" => 0,
        "hwid" => 1,
        "ip_reply" => 2,
        "userid" => 3,
        "name" => 4,
        "account_age" => 5,
        "clipboard" => 6,
        "file" => 7,
        "jobid" => 8,
        _ => 9,
    }
}

/// IPv4 addresses (and IPv6-looking tokens) in a text.
fn ips(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in t.split(|c: char| !(c.is_ascii_hexdigit() || c == '.' || c == ':')) {
        let parts: Vec<&str> = tok.split('.').collect();
        let v4 = parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n <= 255));
        let v6 = tok.matches(':').count() >= 2 && tok.len() >= 7;
        if (v4 || v6) && out.len() < 4 {
            out.push(tok.to_owned());
        }
    }
    out
}

fn kind_text(k: &str) -> &'static str {
    match k {
        "cookie" => "your cookie",
        "name" => "your name",
        "userid" => "your user id",
        "account_age" => "your account age",
        "hwid" => "your hardware id",
        "executor" => "your executor's name",
        "jobid" => "the server's job id",
        "clipboard" => "your clipboard",
        "file" => "a file's text",
        "ip_reply" => "your IP address",
        _ => "your data",
    }
}

fn is_roblox(dest: &str) -> bool {
    let d = dest.to_ascii_lowercase();
    d == "roblox.com" || d.ends_with(".roblox.com") || d == "rbxcdn.com" || d.ends_with(".rbxcdn.com")
}

/// One sentence: what left, to where.
pub fn verdict(leaks: &[Leak], log: &EnvLog) -> Verdict {
    let network: Vec<&Leak> = leaks.iter().filter(|l| matches!(l.sink.as_str(), "http" | "ws")).collect();
    let off_roblox: Vec<&Leak> = network.iter().copied().filter(|l| !is_roblox(&l.dest)).collect();
    let describe = |ls: &[&Leak]| -> String {
        let mut kinds: Vec<(String, String)> = Vec::new();
        let mut dests: Vec<String> = Vec::new();
        for l in ls {
            for d in &l.data {
                if !kinds.iter().any(|(k, _)| *k == d.kind) {
                    kinds.push((d.kind.clone(), d.encoding.clone()));
                }
            }
            if !dests.contains(&l.dest) {
                dests.push(l.dest.clone());
            }
        }
        kinds.sort_by_key(|(k, _)| kind_rank(k));
        let what: Vec<String> = kinds
            .iter()
            .take(6)
            .map(|(k, e)| if e == "plain" || e == "json" { kind_text(k).to_owned() } else { format!("{} ({e})", kind_text(k)) })
            .collect();
        let more = if dests.len() > 3 { format!(" and {} more", dests.len() - 3) } else { String::new() };
        let to: Vec<String> = dests.into_iter().take(3).collect();
        format!("{} to {}{}", join_and(&what), join_and(&to), more)
    };
    let flagged = |f: Flag| log.flags.iter().any(|x| x.flag == f);
    if !off_roblox.is_empty() {
        return Verdict { level: "dangerous".into(), sentence: format!("It sent {}.", describe(&off_roblox)) };
    }
    if network.iter().any(|l| l.data.iter().any(|d| d.kind == "cookie")) {
        return Verdict { level: "dangerous".into(), sentence: format!("It used your cookie on Roblox's own site: it sent {}.", describe(&network)) };
    }
    if !leaks.is_empty() {
        let local: Vec<&Leak> = leaks.iter().collect();
        return Verdict { level: "caution".into(), sentence: format!("Nothing of yours went to a web address, but it handed on {}.", describe(&local)) };
    }
    if flagged(Flag::Exfil) || flagged(Flag::Webhook) || flagged(Flag::Cookie) || flagged(Flag::IpGrab) {
        let mut what = Vec::new();
        if flagged(Flag::Webhook) {
            what.push("sent to a webhook");
        }
        if flagged(Flag::Cookie) {
            what.push("touched your cookie");
        }
        if flagged(Flag::IpGrab) {
            what.push("looked up your IP address");
        }
        if flagged(Flag::Exfil) && !flagged(Flag::Webhook) {
            what.push("sent data out");
        }
        return Verdict {
            level: "caution".into(),
            sentence: format!("No value of yours was found in what it sent, but it {}: check those rows.", join_and(&what.iter().map(|s| s.to_string()).collect::<Vec<_>>())),
        };
    }
    Verdict { level: "plain".into(), sentence: "Nothing of yours was seen leaving: no account value, cookie, hardware id, clipboard or file text went to a web address, a socket, a remote, the clipboard or a file.".into() }
}

fn join_and(v: &[String]) -> String {
    match v.len() {
        0 => String::new(),
        1 => v[0].clone(),
        n => format!("{} and {}", v[..n - 1].join(", "), v[n - 1]),
    }
}
