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
}

pub fn pending_text(p: Pending) -> (String, u64) {
    let comment = super::literal::comment_text(&p.comment, 400);
    let text = if p.n <= 1 {
        if comment.is_empty() { p.code } else { format!("{} -- {comment}", p.code) }
    } else if comment.is_empty() {
        format!("for _ = 1, {} do {} end -- x{}", p.n, p.code, p.n)
    } else {
        format!("for _ = 1, {} do {} end -- x{}, {comment}", p.n, p.code, p.n)
    };
    (text, p.seq)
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
