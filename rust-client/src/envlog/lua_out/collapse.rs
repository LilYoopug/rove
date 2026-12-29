//! Collapsing: identical statements in a row become one `for` loop, and a
//! `Repeat` event (a site over its event budget) becomes a loop or a
//! "xN, last shown" statement.

use super::blocks::Stmt;
use crate::envlog::model::{EventKind, Value};

/// A simple statement waiting to see whether the next one repeats it.
pub struct Pending {
    pub code: String,
    pub comment: String,
    pub seq: u64,
    pub n: u64,
    /// The statements differ in one integer literal that steps by a fixed
    /// amount: (byte range of it in `code`, first, step, last).
    pub step: Option<(std::ops::Range<usize>, i64, i64, i64)>,
}

/// Integer literals of `code` outside strings and names: (range, value).
fn int_literals(code: &str) -> Vec<(std::ops::Range<usize>, i64)> {
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != c {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else if c == b'[' && i + 1 < b.len() && (b[i + 1] == b'[' || b[i + 1] == b'=') {
            // A long string or comment: skip to its end.
            let mut j = i + 1;
            while j < b.len() && b[j] == b'=' {
                j += 1;
            }
            if j < b.len() && b[j] == b'[' {
                let close = format!("]{}]", "=".repeat(j - i - 1));
                i = code[j..].find(&close).map(|k| j + k + close.len()).unwrap_or(b.len());
            } else {
                i += 1;
            }
        } else if c == b'-' && i + 1 < b.len() && b[i + 1] == b'-' {
            break;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
        } else if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = code[start..i].parse::<i64>() {
                if v.abs() < 1 << 40 {
                    out.push((start..i, v));
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Whether `next` continues `p` as a counted loop (one integer literal
/// stepping by a fixed amount, everything else equal). Updates `p`.
pub fn extend_step(p: &mut Pending, next: &str, next_comment: &str) -> bool {
    if p.comment != next_comment || p.code.len().abs_diff(next.len()) > 20 {
        return false;
    }
    let a = int_literals(&p.code);
    let b = int_literals(next);
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    // The one literal that differs, with the text around it equal.
    let mut diff = None;
    for (k, ((ra, va), (rb, vb))) in a.iter().zip(b.iter()).enumerate() {
        if va != vb {
            if diff.is_some() {
                return false;
            }
            diff = Some((k, ra.clone(), *va, rb.clone(), *vb));
        }
    }
    let Some((_, ra, va, rb, vb)) = diff else { return false };
    if p.code[..ra.start] != next[..rb.start] || p.code[ra.end..] != next[rb.end..] {
        return false;
    }
    match &mut p.step {
        None if p.n == 1 && vb != va => {
            p.step = Some((ra, va, vb - va, vb));
        }
        Some((r, _, step, last)) if *r == ra && vb == *last + *step => {
            *last = vb;
        }
        _ => return false,
    }
    // `code` keeps the first statement's text; only the range matters.
    p.n += 1;
    true
}

pub fn pending_text(p: Pending) -> (String, u64) {
    let comment = super::literal::comment_text(&p.comment, 400);
    if let Some((r, first, step, last)) = &p.step {
        let var = if !has_name(&p.code, "i") { "i" } else if !has_name(&p.code, "_i") { "_i" } else { "_step" };
        let body = format!("{}{var}{}", &p.code[..r.start], &p.code[r.end..]);
        let range = if *step == 1 { format!("{first}, {last}") } else { format!("{first}, {last}, {step}") };
        let text = if comment.is_empty() {
            format!("for {var} = {range} do {body} end -- x{}", p.n)
        } else {
            format!("for {var} = {range} do {body} end -- x{}, {comment}", p.n)
        };
        return (text, p.seq);
    }
    let text = if p.n <= 1 {
        if comment.is_empty() { p.code } else { format!("{} -- {comment}", p.code) }
    } else if comment.is_empty() {
        format!("for _ = 1, {} do {} end -- x{}", p.n, p.code, p.n)
    } else {
        format!("for _ = 1, {} do {} end -- x{}, {comment}", p.n, p.code, p.n)
    };
    (text, p.seq)
}

/// Whether `code` uses the name `n` (outside strings).
fn has_name(code: &str, n: &str) -> bool {
    let b = code.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != c {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            if &code[start..i] == n && (start == 0 || b[start - 1] != b'.') {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn is_literal(v: &Value) -> bool {
    match v {
        Value::Nil | Value::Bool { .. } | Value::Num { .. } | Value::Enum { .. } => true,
        Value::Str { cut, taint, .. } => !cut && taint.is_none(),
        Value::Dt { parts, .. } => parts.is_empty(),
        _ => false,
    }
}

/// The statement for `Repeat { of, n }`, built from the rendered `of`.
pub fn repeat_stmt(mut inner: Stmt, n: u64, line: i32, _first_seq: u64, of: &EventKind) -> Stmt {
    let at = if line > 0 { format!(", L{line}") } else { String::new() };
    if inner.code.is_empty() {
        inner.comment = format!("{} (x{n}{at})", inner.comment);
        return inner;
    }
    let literal_call = match of {
        EventKind::Call { args, .. } => args.iter().all(is_literal),
        _ => false,
    };
    if literal_call && inner.simple && inner.bodies.is_empty() {
        inner.code = format!("for _ = 1, {n} do {} end", inner.code);
        inner.comment = if inner.comment.is_empty() { format!("x{n}{at}") } else { format!("x{n}, {}", inner.comment) };
    } else {
        let what = match of {
            EventKind::NewIndex { .. } => "last value shown",
            EventKind::Call { .. } => "args varied; last shown",
            _ => "last shown",
        };
        inner.comment = if inner.comment.is_empty() { format!("x{n} ({what})") } else { format!("{} x{n} ({what})", inner.comment) };
    }
    inner.simple = false;
    inner
}
