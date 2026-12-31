//! Luau literals and comment text: string and number escaping, the
//! sentinels, single-line comment sanitising and inline long comments.
//! Everything here returns text that is valid in its position whatever the
//! input holds (newlines, `]]`, `--[[`, CR, bidi controls, NUL, bad bytes).

use std::fmt::Write as _;

/// Luau reserved words (and the contextual ones we never use as names).
pub const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or",
    "repeat", "return", "then", "true", "until", "while", "continue", "export", "type", "typeof",
];

pub fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

/// A plain Luau identifier that is not a reserved word.
pub fn is_ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        && !matches!(s, "and" | "break" | "do" | "else" | "elseif" | "end" | "false" | "for" | "function" | "if" | "in" | "local" | "nil" | "not" | "or" | "repeat" | "return" | "then" | "true" | "until" | "while")
}

/// `a.b.c` where every segment is an identifier.
pub fn is_dotted(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(is_ident)
}

/// Characters that must never appear raw in the output: C0/C1 controls,
/// DEL, bidi overrides and isolates, zero-width marks, line/paragraph
/// separators and the BOM.
pub fn is_dangerous(c: char) -> bool {
    let u = c as u32;
    u < 0x20
        || u == 0x7f
        || (0x80..=0x9f).contains(&u)
        || (0x200b..=0x200f).contains(&u)
        || (0x202a..=0x202e).contains(&u)
        || (0x2066..=0x2069).contains(&u)
        || u == 0x2028
        || u == 0x2029
        || u == 0x061c
        || u == 0xfeff
}

/// A double-quoted Luau string for UTF-8 text.
pub fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x80 && is_dangerous(c) => {
                let _ = write!(out, "\\x{:02X}", c as u32);
            }
            c if is_dangerous(c) => {
                let _ = write!(out, "\\u{{{:X}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A double-quoted Luau string for arbitrary bytes: printable ASCII as is,
/// everything else as `\xHH`.
pub fn lua_bytes(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len() + 2);
    out.push('"');
    for &c in b {
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(c as char),
            _ => {
                let _ = write!(out, "\\x{c:02X}");
            }
        }
    }
    out.push('"');
    out
}

/// A Luau number expression that evaluates to exactly `v` (NaN, ±inf and
/// -0 included).
pub fn num(v: f64) -> String {
    if v.is_nan() {
        "0/0".into()
    } else if v.is_infinite() {
        if v > 0.0 { "math.huge".into() } else { "-math.huge".into() }
    } else if v == 0.0 {
        if v.is_sign_negative() { "-0".into() } else { "0".into() }
    } else if v.fract() == 0.0 && v.abs() < 9.007_199_254_740_992e15 {
        format!("{}", v as i64)
    } else {
        // `{:?}` is the shortest representation that round-trips, with an
        // exponent for very large or small values; Luau parses both forms.
        format!("{v:?}")
    }
}

/// Like [`num`], but prefers the shortest form that round-trips through
/// f32, for datatype components (Vector3, CFrame, Color3, …).
pub fn num32(v: f64) -> String {
    if v.is_finite() && v != 0.0 && v.fract() != 0.0 {
        let f = v as f32;
        if f as f64 == v {
            return format!("{f:?}");
        }
    }
    num(v)
}

/// Text for a `-- …` comment: one line, no controls, bounded length.
pub fn comment_text(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars * 4));
    let mut n = 0;
    for c in s.chars() {
        if n >= max_chars {
            out.push('…');
            break;
        }
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push(' '),
            c if is_dangerous(c) => out.push('?'),
            c => out.push(c),
        }
        n += 1;
    }
    out
}

/// An inline long comment `--[=[ text ]=]`, single line, with a bracket
/// level above any closing bracket the text contains. Safe in any
/// expression position.
pub fn long_comment(s: &str) -> String {
    let text = comment_text(s, 200);
    let mut level = 0usize;
    loop {
        let close = format!("]{}]", "=".repeat(level));
        if !text.contains(&close) {
            break;
        }
        level += 1;
    }
    let eq = "=".repeat(level);
    format!("--[{eq}[ {text} ]{eq}]")
}

/// `412 B`, `2.1 KB`, `11.2 KB`, `3.4 MB`.
pub fn human_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

/// The first 12 hex digits of a sha256, enough to tell bodies apart.
pub fn short_sha(s: &str) -> String {
    let t: String = s.chars().filter(|c| c.is_ascii_hexdigit()).take(12).collect();
    if t.is_empty() { "?".into() } else { t }
}

/// `1.2 s`, `350 ms`, `12 µs`.
pub fn human_us(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.1} s", us as f64 / 1e6)
    } else if us >= 1000 {
        format!("{} ms", us / 1000)
    } else {
        format!("{us} µs")
    }
}

/// The member access for `key`: `.key` when it is an identifier, else
/// `["key"]`.
pub fn member(key: &str) -> String {
    if is_ident(key) { format!(".{key}") } else { format!("[{}]", lua_string(key)) }
}

/// `member`, but a key ending in digits (`key12`) is written `["key12"]`:
/// a metamethod read in a loop then folds into `proxy["key" .. i]`.
pub fn mm_member(key: &str) -> String {
    if key.as_bytes().last().is_some_and(u8::is_ascii_digit) { format!("[{}]", lua_string(key)) } else { member(key) }
}

/// Decode the base64 of a `bin: true` string; `None` if it is not base64.
pub fn decode_bin(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(s.as_bytes()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_escape_everything_dangerous() {
        assert_eq!(lua_string("a\"b\\c\nd"), r#""a\"b\\c\nd""#);
        assert_eq!(lua_string("\u{202e}x\u{0}"), "\"\\u{202E}x\\x00\"");
        assert_eq!(lua_bytes(&[0, 255, b'a']), "\"\\x00\\xFFa\"");
    }

    #[test]
    fn numbers() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.0), "-0");
        assert_eq!(num(f64::NAN), "0/0");
        assert_eq!(num(f64::NEG_INFINITY), "-math.huge");
        assert_eq!(num(0.1), "0.1");
        assert_eq!(num(1e300), "1e300");
        assert_eq!(num32(0.1f32 as f64), "0.1");
    }

    #[test]
    fn long_comments_pick_a_level() {
        assert_eq!(long_comment("a]]b"), "--[=[ a]]b ]=]");
        assert_eq!(long_comment("x\ny"), "--[[ x\\ny ]]");
        assert!(long_comment("]=] ]] ]==]").starts_with("--[===["));
    }
}
