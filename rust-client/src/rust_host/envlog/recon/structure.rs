//! Names for what was rebuilt: the structure (Feistel network, rounds,
//! carried state, key schedule, S-box) and known algorithms (RC4, TEA, XTEA,
//! LCG, base64, AES), read off the lifted statements, the rolled loops and
//! the written code.
use super::emit::FnText;
use super::graph::{Graph, Val, T_NUM, T_STR};
use super::lift::{Ex, Lifted, SK};
use super::roll::{Gx, Rolled};

fn nums(lf: &Lifted, rl: &Rolled) -> Vec<f64> {
    let mut v = Vec::new();
    for (t, ops) in rl.gen.iter().enumerate() {
        if rl.dead[t] {
            continue;
        }
        for g in ops {
            match g {
                Gx::Lin { c0, terms } if terms.is_empty() => v.push(*c0),
                Gx::Seq { vals, .. } => v.extend(vals.iter().filter_map(|x| x.as_num())),
                _ => {}
            }
        }
    }
    for s in &lf.stmts {
        for a in &s.args {
            if let Ex::Lit(x) = a {
                if let Some(d) = x.as_num() {
                    v.push(d);
                }
            }
        }
    }
    v
}

fn strings(g: &Graph, lf: &Lifted) -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    for s in &lf.stmts {
        for a in &s.args {
            if let Ex::Lit(x) = a {
                if x.tt == T_STR {
                    if let Some(b) = g.str_bytes(x.bits as u32) {
                        v.push(b.to_vec());
                    }
                }
            }
        }
    }
    v
}

/// The text of the first call of `name(` in `text`, balanced.
fn call_text(text: &str, name: &str) -> Option<String> {
    let pat = format!("{name}(");
    let mut from = 0;
    while let Some(p) = text[from..].find(&pat) {
        let at = from + p;
        let ok_before = at == 0 || !text.as_bytes()[at - 1].is_ascii_alphanumeric() && text.as_bytes()[at - 1] != b'_' && text.as_bytes()[at - 1] != b'.';
        if ok_before {
            let mut depth = 0;
            for (i, c) in text[at..].char_indices() {
                match c {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(text[at..at + i + 1].to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        from = at + pat.len();
    }
    None
}

fn index_text(text: &str, name: &str) -> Option<String> {
    let pat = format!("{name}[");
    let at = text.find(&pat)?;
    let mut depth = 0;
    for (i, c) in text[at..].char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(text[at..at + i + 1].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn bits_of(maxv: f64) -> &'static str {
    if maxv < 256.0 {
        "8-bit"
    } else if maxv < 65536.0 {
        "16-bit"
    } else {
        "32-bit"
    }
}

fn hex(d: f64) -> String {
    format!("0x{:X}", d as u64)
}

pub fn describe(g: &Graph, fns_lf: &[(String, Lifted, Rolled)], _loops: &[(String, Vec<(u32, String)>)], texts: &[FnText], captured: &[String], tables: &[(String, Vec<f64>)], consts: &[Vec<f64>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let all_text: Vec<String> = texts.iter().map(|t| t.lines.join("\n")).collect();
    let joined = all_text.join("\n");
    let mut allnums: Vec<f64> = Vec::new();
    for (_, lf, rl) in fns_lf {
        allnums.extend(nums(lf, rl));
    }
    let has = |x: f64| allnums.iter().any(|v| *v == x);
    let mut named = false;

    // Feistel: a value carried two iterations back, combined with a function of the last one.
    for (fi, (fname, lf, rl)) in fns_lf.iter().enumerate() {
        for li in &rl.loops {
            for (t, c) in &li.carried {
                if c.depth != 2 {
                    continue;
                }
                let s = &lf.stmts[*t as usize];
                let comb = match s.k {
                    SK::Builtin if g.name(s.name) == "bit32.bxor" => "XOR",
                    SK::Arith(0) => "addition",
                    _ => continue,
                };
                let ops = &rl.gen[*t as usize];
                let has2 = ops.iter().any(|o| *o == Gx::Carry(*t, 2, li_id(rl, li)));
                if !has2 || ops.len() != 2 {
                    continue;
                }
                // The other operand: a function of the depth-1 value.
                let maxv = lf.stmts.iter().filter(|x| x.proto == s.proto && x.pc == s.pc).filter_map(|x| x.vals.first().and_then(|v| v.as_num())).fold(0.0f64, f64::max);
                // A last round written out after the loop (its result went straight to the output).
                let peeled = peeled_after(lf, li) > (*t - li.s0) as usize;
                let rounds = li.c + peeled as u32;
                let mut line = format!("Feistel network, {} rounds, {} halves", rounds, bits_of(maxv));
                if peeled {
                    line.push_str(&format!(" (the loop runs {}; the last round is written out after it)", li.c));
                }
                let ftext = &all_text[fi];
                let mut round_fn = None;
                for (hname, _, _) in fns_lf.iter().take(fns_lf.len().saturating_sub(1)) {
                    if let Some(ct) = call_text(ftext, hname) {
                        round_fn = Some((hname.clone(), ct));
                        break;
                    }
                }
                if let Some((hname, ct)) = &round_fn {
                    line.push_str(&format!(", round function {ct}"));
                    // Its key schedule: a captured table indexed by the round.
                    if let Some(hi) = fns_lf.iter().position(|x| &x.0 == hname) {
                        let ht = &all_text[hi];
                        for (tid, o) in &fns_lf[hi].1.tables {
                            if *o == super::lift::TabOrigin::Captured {
                                if let Some(tn) = fns_lf[hi].1.table_names.get(tid).cloned().or_else(|| texts[hi].tables.first().map(|_| String::new())) {
                                    if let Some(ix) = index_text(ht, &tn).filter(|_| !tn.is_empty()) {
                                        line.push_str(&format!(", key schedule {ix}"));
                                    }
                                }
                            }
                        }
                    }
                } else {
                    line.push_str(&format!(", combined by {comb}"));
                }
                line.push_str(&format!(" (in {fname}: the halves swap each round, the new one is the old left {comb} f(right))"));
                out.push(line);
                named = true;
                break;
            }
        }
    }

    // TEA / XTEA.
    if has(2654435769.0) || joined.contains("2654435769") {
        let xtea = joined.contains("bit32.band(sum, 3)") || (joined.contains(", 11)") && joined.contains("bit32.band("));
        let rounds = fns_lf.iter().flat_map(|(_, lf, rl)| rl.loops.iter().map(move |l| rounds_of(lf, l))).filter(|c| *c >= 8 && *c <= 64).max().unwrap_or(32);
        if xtea {
            // Every key index (bit32.band(sum, 3), bit32.band(bit32.rshift(sum, 11), 3)).
            let mut kxs: Vec<String> = Vec::new();
            let mut rest = joined.as_str();
            while let Some(p) = rest.find("bit32.band(") {
                if let Some(ct) = call_text(&rest[p..], "bit32.band") {
                    if ct.ends_with(", 3)") && !kxs.contains(&ct) && !kxs.iter().any(|k| k.contains(&ct)) {
                        kxs.push(ct.clone());
                    }
                }
                rest = &rest[p + 11..];
            }
            let keys: Vec<String> = kxs.iter().map(|k| format!("k[{k} + 1]")).collect();
            out.push(format!("algorithm: XTEA, {rounds} rounds, delta 0x9E3779B9, key words {} (64-bit block as two 32-bit words)", if keys.is_empty() { "k[bit32.band(sum, 3) + 1]".to_string() } else { keys.join(" and ") }));
        } else {
            out.push(format!("algorithm: TEA, {rounds} rounds, delta 0x9E3779B9 (64-bit block as two 32-bit words, 128-bit key)"));
        }
        named = true;
    }

    // RC4: a 256-iteration loop swapping entries of a 256-entry table, then keystream bytes XORed in.
    let swaps = |lf: &Lifted, rl: &Rolled| -> bool {
        rl.loops.iter().any(|li| {
            rounds_of(lf, li) == 256 && (li.s0..li.s0 + li.p).filter(|t| lf.stmts[*t as usize].k == SK::TWrite).count() >= 2
        })
    };
    for (fname, lf, rl) in fns_lf {
        if swaps(lf, rl) && joined.contains("bit32.bxor") && has(256.0) {
            let prga = rl.loops.iter().filter(|l| l.c < 255).count();
            let headers: Vec<String> = texts.iter().flat_map(|t| t.loops.iter()).filter(|(c, _)| *c < 255).map(|(_, h)| h.trim_end_matches(" do").to_string()).collect();
            out.push(format!(
                "algorithm: RC4 in {fname}: KSA (a 256-entry state table permuted by the key, entries swapped) then PRGA (each output byte = data byte XOR the keystream byte){}",
                if prga > 0 && !headers.is_empty() { format!("; PRGA loop: {}", headers.join("; ")) } else { String::new() }
            ));
            out.push("stream cipher (the same keystream XOR encrypts and decrypts)".into());
            named = true;
            break;
        }
    }

    // LCG: state = (state * a + c) % m.
    // (X * A + C) % M, X a name or a field (self.state).
    let re_lcg = |text: &str| -> Option<(String, f64, f64, f64)> {
        let num = |t: &str| -> (String, usize) {
            let d: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
            let n = d.len();
            (d, n)
        };
        let mut from = 0;
        while let Some(p) = text[from..].find(" * ") {
            let at = from + p;
            from = at + 3;
            let rest = &text[at + 3..];
            let (a, na) = num(rest);
            if na == 0 {
                continue;
            }
            let Some(rest) = rest[na..].strip_prefix(" + ") else { continue };
            let (c, nc) = num(rest);
            if nc == 0 {
                continue;
            }
            let Some(rest) = rest[nc..].strip_prefix(") % ") else { continue };
            let (m, nm) = num(rest);
            if nm == 0 {
                continue;
            }
            let before = &text[..at];
            let Some(open) = before.rfind('(') else { continue };
            let var = before[open + 1..].to_string();
            if var.is_empty() || !var.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == '[' || ch == ']') {
                continue;
            }
            if let (Ok(a), Ok(c), Ok(m)) = (a.parse::<f64>(), c.parse::<f64>(), m.parse::<f64>()) {
                if a > 1.0 && m >= 256.0 {
                    return Some((var, a, c, m));
                }
            }
        }
        None
    };
    if let Some((var, a, c, m)) = re_lcg(&joined) {
        let known = match (a as u64, c as u64) {
            (214013, 2531011) => " (MSVC rand constants)",
            (1664525, 1013904223) => " (Numerical Recipes constants)",
            (1103515245, 12345) => " (glibc / ANSI C constants)",
            _ => "",
        };
        out.push(format!("algorithm: LCG {var} = ({var} * {} + {}) % {}{known}", a as u64, c as u64, m as u64));
        if joined.contains("bit32.bxor") {
            out.push("keystream XOR: each data byte XOR a byte taken from the LCG state (a stream cipher)".into());
        } else {
            out.push(format!("state: the generator's state lives in {var}, one step per output byte"));
        }
        named = true;
    }

    // Repeating-key XOR.
    if !named && joined.contains("bit32.bxor(") && joined.contains("string.byte(") && joined.contains("% #") && !captured.iter().any(|c| c.contains("(256 entries)")) {
        out.push("algorithm: repeating-key XOR: out[i] = in[i] XOR key[(i - 1) % #key + 1]".into());
        out.push("stream (byte by byte; the same call decrypts)".into());
        named = true;
    }

    // xorshift: x ^= x << a; x ^= x >> b; x ^= x << c on one variable, three lines in a row.
    if !named {
        for (fi, (fname, _, rl)) in fns_lf.iter().enumerate() {
            let Some(t) = texts.get(fi) else { continue };
            let sh: Vec<(usize, char, u32)> = t.lines.iter().enumerate().flat_map(|(i, l)| self_shifts(l).into_iter().map(move |(d, n)| (i, d, n))).collect();
            let hit = sh.windows(3).find(|w| w[0].1 == 'L' && w[1].1 == 'R' && w[2].1 == 'L' && w[1].0 == w[0].0 + 1 && w[2].0 == w[1].0 + 1);
            if let Some(w) = hit {
                let (a, b, c) = (w[0].2, w[1].2, w[2].2);
                let known = if (a, b, c) == (13, 17, 5) { " (Marsaglia's xorshift32 triple 13, 17, 5)" } else { "" };
                out.push(format!("algorithm: xorshift PRNG in {fname}: x ^= x << {a}; x ^= x >> {b}; x ^= x << {c}{known}"));
                if t.lines.join("\n").contains("string.byte(") && t.lines.join("\n").matches("bit32.bxor(").count() >= 4 {
                    out.push("keystream XOR: each data byte XOR a byte of the generator's state (a stream cipher; the same call decrypts)".into());
                }
                let _ = rl;
                named = true;
                break;
            }
        }
    }

    // ARX: modular addition, rotation and XOR in a round loop.
    if !named {
        for (fi, (fname, lf, rl)) in fns_lf.iter().enumerate() {
            let Some(t) = texts.get(fi) else { continue };
            let ft = t.lines.join("\n");
            let rot = ft.contains("bit32.lrotate(") || ft.contains("bit32.rrotate(");
            if !(rot && ft.contains("% 4294967296") && ft.contains("bit32.bxor(")) {
                continue;
            }
            let mut rounds = None;
            for (k, l) in rl.loops.iter().enumerate() {
                if !t.loops.get(k).is_some_and(|h| h.1.contains('#')) {
                    rounds = rounds.max(Some(rounds_of(lf, l)));
                }
            }
            let Some(r) = rounds else { continue };
            let speck = (ft.contains("bit32.rrotate(") && ft.contains(", 8)") && ft.contains("bit32.lrotate(") && ft.contains(", 3)")) || (ft.contains("bit32.lrotate(") && ft.contains(", 24)") && ft.contains(", 3)"));
            out.push(format!(
                "ARX (add-rotate-XOR) in {fname}, {r} rounds: modular addition (mod 2^32), rotations and XOR{}",
                if speck { " (Speck-style rotations by 8 and 3)" } else { "" }
            ));
            named = true;
            break;
        }
    }

    // base64-style alphabets.
    for (_, lf, _) in fns_lf {
        for s in strings(g, lf) {
            if s.len() == 64 && s.iter().collect::<std::collections::HashSet<_>>().len() == 64 {
                let a = String::from_utf8_lossy(&s).into_owned();
                let std = a == "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                out.push(format!("algorithm: base64 encoding, {} alphabet {a}", if std { "the standard" } else { "a custom" }));
                named = true;
                break;
            }
        }
    }

    // AES: its S-box (63 7C 77 7B ...) or its round constants as a table / per-round constants.
    let rcon = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 27.0, 54.0];
    let has_sbox = tables.iter().any(|(_, v)| v.len() >= 256 && v.windows(4).any(|w| w == [99.0, 124.0, 119.0, 123.0]));
    let has_rcon = tables.iter().any(|(_, v)| v.windows(10).any(|w| w == rcon)) || consts.iter().any(|v| v.windows(10).any(|w| w == rcon));
    if has_sbox || has_rcon {
        let rounds = fns_lf.iter().flat_map(|(_, lf, rl)| rl.loops.iter().map(move |l| rounds_of(lf, l))).filter(|c| *c == 9 || *c == 10 || *c == 13 || *c == 14).max();
        let (name, r) = match rounds {
            Some(13) | Some(14) => ("AES-256", 14),
            _ => ("AES-128", 10),
        };
        out.push(format!(
            "algorithm: {name} ({r} rounds{}{}; key expansion with the round constants 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1B, 0x36)",
            if has_sbox { "; the AES S-box 63 7C 77 7B ..." } else { "" },
            if has_rcon { "; round constants found in a table" } else { "" }
        ));
        named = true;
    }

    // S-box: a captured 256-entry table indexed by data, in a round loop.
    for (fi, (fname, lf, rl)) in fns_lf.iter().enumerate() {
        let sbox = lf.stmts.iter().any(|s| s.k == SK::TRead && matches!(lf.tables.get(&s.table), Some(super::lift::TabOrigin::Captured)) && !matches!(s.args.first(), Some(Ex::Lit(_))));
        if sbox && captured.iter().any(|c| c.contains("(256 entries)")) {
            let sb = captured.iter().find(|c| c.contains("(256 entries)")).cloned().unwrap_or_default();
            let sb_name = sb.split(' ').next().unwrap_or("").to_string();
            // Rounds: loops whose end is not a length (a loop over the data's
            // bytes is not a round loop).
            let ft = texts.get(fi).map(|t| t.lines.join("\n")).unwrap_or_default();
            let headers: Vec<&String> = texts.get(fi).map(|t| t.loops.iter().map(|l| &l.1).collect()).unwrap_or_default();
            let mut rounds = None;
            for (k, l) in rl.loops.iter().enumerate() {
                let by_len = headers.get(k).is_some_and(|h| h.contains('#'));
                let r = rounds_of(lf, l);
                if r < 64 && !by_len {
                    rounds = rounds.max(Some(r));
                }
            }
            let keyed = !sb_name.is_empty() && (joined.contains(&format!("{sb_name}[bit32.bxor(")) || joined.contains(&format!("{sb_name}[(bit32.bxor(")));
            if !out.iter().any(|o| o.contains("AES")) && (!keyed || rounds.is_none()) && ft.contains(&format!("{sb_name}[")) && !keyed {
                // No key mixed into the lookup and no round loop: a plain substitution.
                let perm = tables.iter().find(|(n, _)| *n == sb_name).is_some_and(|(_, v)| {
                    let mut seen = [false; 256];
                    v.len() == 256 && v.iter().all(|x| *x >= 0.0 && *x < 256.0 && *x == x.trunc() && !std::mem::replace(&mut seen[*x as usize], true))
                });
                out.push(format!(
                    "substitution cipher in {fname}: each byte replaced by {sb_name}[byte] ({sb}{}); no key mixing and no rounds (a monoalphabetic substitution)",
                    if perm { ", a permutation of 0-255, so it inverts" } else { "" }
                ));
                named = true;
            } else if !out.iter().any(|o| o.contains("AES")) {
                out.push(format!(
                    "substitution-permutation network in {fname}{}: round key mixing (XOR), an S-box ({sb}: a table of 256 entries looked up by data bytes), then a permutation / linear mixing",
                    rounds.map(|r| format!(", {r} rounds")).unwrap_or_default(),
                ));
                named = true;
            }
            break;
        }
    }

    // State between calls.
    for (fname, lf, _) in fns_lf {
        if !lf.states.is_empty() {
            let names: Vec<String> = texts.iter().flat_map(|t| t.states.iter()).filter_map(|l| g.loc_names.get(l).cloned()).collect();
            out.push(format!(
                "state: {} keeps {} between calls ({}), so the recorded calls are replayed in order",
                fname,
                if names.is_empty() { "a value".into() } else { names.join(", ") },
                if names.iter().any(|n| n.to_lowercase().contains("nonce") || n.to_lowercase().contains("counter")) { "a nonce / counter" } else { "an upvalue it writes" }
            ));
        }
        if !lf.inplace.is_empty() {
            out.push(format!("state: {fname} changes the table it is given (in place)"));
        }
    }

    // Loops (rounds).
    for t in texts {
        for (c, h) in &t.loops {
            if out.len() < 12 {
                out.push(format!("loop: {} ({} iterations recorded)", h.trim_end_matches(" do"), c));
            }
        }
    }
    if !named {
        let mut ops: Vec<&str> = Vec::new();
        for k in ["bit32.bxor", "bit32.band", "bit32.lrotate", "bit32.rrotate", "bit32.lshift", "bit32.rshift", "string.byte", "string.char", " % ", " * "] {
            if joined.contains(k) {
                ops.push(k.trim());
            }
        }
        if !ops.is_empty() {
            out.insert(0, format!("no known algorithm named; it is built from {}", ops.join(", ")));
        }
    }
    let _ = (T_NUM, Val::NIL);
    out
}

/// How many statements after the loop repeat the start of its body (a last round written out
/// after it: what only fed the next round is missing there).
pub fn peeled_after(lf: &Lifted, li: &super::roll::LoopInfo) -> usize {
    let end = (li.s0 + li.p * li.c + li.exit.is_some() as u32) as usize;
    let mut same = 0usize;
    while same < li.p as usize && end + same < lf.stmts.len() && lf.stmts[end + same].shape() == lf.stmts[li.s0 as usize + same].shape() {
        same += 1;
    }
    same
}

/// Rounds: the loop's count, plus a last round written out after it (most of a body).
pub fn rounds_of(lf: &Lifted, li: &super::roll::LoopInfo) -> u32 {
    let p = peeled_after(lf, li);
    li.c + (p * 2 >= li.p as usize && p >= 2) as u32
}

fn li_id(rl: &Rolled, li: &super::roll::LoopInfo) -> u32 {
    rl.loops.iter().position(|l| std::ptr::eq(l, li)).unwrap_or(0) as u32
}

/// `bit32.bxor(x, bit32.lshift(x, n))` / rshift occurrences in a line: ('L' or 'R', n).
fn self_shifts(l: &str) -> Vec<(char, u32)> {
    let mut out = Vec::new();
    let mut rest = l;
    while let Some(i) = rest.find("bit32.bxor(") {
        rest = &rest[i + 11..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if id.is_empty() {
            continue;
        }
        let after = &rest[id.len()..];
        for (pre, d) in [(", bit32.lshift(", 'L'), (", bit32.rshift(", 'R')] {
            if let Some(tail) = after.strip_prefix(pre) {
                if let Some(t2) = tail.strip_prefix(id.as_str()).and_then(|t| t.strip_prefix(", ")) {
                    let n: String = t2.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(n) = n.parse::<u32>() {
                        if t2[n.to_string().len()..].starts_with("))") {
                            out.push((d, n));
                        }
                    }
                }
            }
        }
    }
    out
}
