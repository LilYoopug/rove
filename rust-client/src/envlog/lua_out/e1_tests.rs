//! Owner items of 31 Dec (envteam E1): string values by value where no
//! binding is set (a kick reason above all), no R field used where nothing
//! set it, the real-internet header, loops whose numbers move by their own
//! steps (`"k" .. i, i * 2`), and `Workspace` without a `_2`.

use super::tests::*;
use super::*;
use crate::envlog::model::*;

fn o() -> LuaOptions {
    LuaOptions { date_utc: "2026-12-31 05:00 UTC".into(), ..Default::default() }
}

fn body(size: u64, sha: &str, url: &str, text: Option<&str>) -> Value {
    Value::Body { size, sha256: sha.into(), url: Some(url.into()), text: text.map(Into::into) }
}

fn local_player() -> Value {
    child(&svc("Players"), "iref:lp", "LocalPlayer", "Player", SegVia::Index)
}

/// The owner's Luarmor log: a reply body was the kick reason, and the log
/// wrote `R.LocalPlayer:Kick(R.body_3)` with nothing setting either. The
/// reason is the string itself, bound local or not.
#[test]
fn kick_reason_is_always_the_literal_string() {
    let mut b = B::new("auth.lua");
    let url = "https://api.example.com/auth?key=1";
    let reason = "Auth Error: Can't parse JSON (key invalid)";
    let rb = body(reason.len() as u64, "c0ffee00c0ffee00", url, Some(reason));
    let game = inst("iref:game", "DataModel", vec![]);
    b.ev(1, 3, call(method("DataModel", "HttpGet"), Some(game), vec![s(url)], Some(vec![rb.clone()])));
    b.ev(1, 4, call(builtin("print"), None, vec![rb.clone()], None));
    let lp = local_player();
    b.ev(1, 5, call(method("Player", "Kick"), Some(lp), vec![rb.clone()], None)).flags.push(Flag::Kick);
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains(&format!(":Kick(\"{reason}\"")), "{t}");
    assert!(!t.contains("R.body"), "{t}");
    assert!(super::unset_r_fields(t).is_empty(), "{t}");
}

/// A short body handed on with no binding in reach is its text, not the
/// `<rove:body …>` placeholder; a long one (no text) keeps the placeholder.
#[test]
fn short_body_without_binding_shows_its_text() {
    let mut b = B::new("msg.lua");
    let short = body(17, "aa11aa11aa11aa11", "https://x.test/a", Some("Invalid key given"));
    let long = body(4096, "bb22bb22bb22bb22", "https://x.test/b", None);
    b.ev(1, 2, call(builtin("warn"), None, vec![short], None));
    b.ev(1, 3, call(builtin("warn"), None, vec![long], None));
    let t = render_ok(&b.log).text;
    assert!(t.contains("warn(\"Invalid key given\" --[[ from the body of https://x.test/a ]])"), "{t}");
    assert!(t.contains("<rove:body 4.0 KB sha256:"), "{t}");
}

#[test]
fn unset_r_fields_finds_unset_and_late_uses() {
    let text = "\
-- R.inComment()
print(\"R.inString\")
R.never(1)
R.late()
R.late = function() end
R.ok = 1
R.ok()
local f = function()
\tR.fwd()
end
R.fwd = function() end
R.runs_1 = (R.runs_1 or 0) + 1
local x; x, R.pair = f()
R.pair()
_, R.two = f()
print(R.two, R.never2) --[[ R.c2 ]] -- R.c3
t[R.ok] = 2
s = [[ R.ls ]]";
    let got = super::unset_r_fields(text);
    let mut v: Vec<&str> = got.iter().map(String::as_str).collect();
    v.sort();
    assert_eq!(v, vec!["late", "never", "never2"]);
}

/// No rendered log uses an R field nothing set (structured fuzz: spawn
/// trees, handlers with several runs, values shared between threads).
#[test]
fn no_unset_r_fields_in_fuzzed_logs() {
    let n: u64 = std::env::var("ENVLOG_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(600);
    for seed in 0..n {
        for log in [fuzz_structured(seed), fuzz_log(seed)] {
            let out = render(&log, &o());
            let unset = super::unset_r_fields(&out.text);
            assert!(unset.is_empty(), "seed {seed}: unset {unset:?}\n{}", out.text);
        }
    }
}

#[test]
fn real_internet_runs_say_so_in_the_header() {
    let mut b = B::new("net.lua");
    b.log.mode = ModeInfo::Sandbox { allow_network: true, fake_status: 200 };
    b.ev(1, 1, call(builtin("print"), None, vec![s("hi")], None));
    let t = render_ok(&b.log).text;
    let first = t.lines().next().unwrap();
    assert_eq!(first, "-- Rove env log: net.lua, sandbox, real internet, 2026-12-29 05:00 UTC");
    let mut b2 = B::new("off.lua");
    b2.ev(1, 1, call(builtin("print"), None, vec![s("hi")], None));
    assert!(render_ok(&b2.log).text.starts_with("-- Rove env log: off.lua, sandbox, offline, network off (answered 200)"));
}

/// `for i = 1, 50 do rawset(t, "k" .. i, i * 2) end`: slots that move by
/// different steps are each written from the loop variable.
#[test]
fn loops_fold_affine_expressions_of_the_counter() {
    let mut b = B::new("loop.lua");
    let t = table(7, vec![], vec![]);
    b.ev(1, 1, call(builtin("print"), None, vec![t.clone()], None));
    for i in 1..=50 {
        b.ev(1, 3, call(builtin("rawset"), None, vec![Value::Ref { vid: 7 }, s(&format!("k{i}")), n(f64::from(i * 2))], None));
    }
    for i in 1..=10 {
        b.ev(1, 5, call(builtin("print"), None, vec![n(f64::from(i)), n(f64::from(3 * i + 1)), s(&format!("P{}", 10 - i))], None));
    }
    // Two turns with their own steps are not a loop (they could be anything).
    b.ev(1, 7, call(builtin("warn"), None, vec![n(1.0), n(5.0)], None));
    b.ev(1, 7, call(builtin("warn"), None, vec![n(2.0), n(9.0)], None));
    let out = render_ok(&b.log);
    let txt = &out.text;
    assert!(txt.contains("for i = 1, 50 do rawset(") && txt.contains(", \"k\" .. i, i * 2) end -- x50"), "{txt}");
    assert!(txt.contains("for i = 1, 10 do print(i, i * 3 + 1, \"P\" .. (10 - i)) end -- x10"), "{txt}");
    assert!(txt.contains("warn(1, 5)") && txt.contains("warn(2, 9)"), "{txt}");
    // Plain counted loops read as before.
    let mut b = B::new("plain.lua");
    for i in 1..=5 {
        b.ev(1, 2, call(builtin("print"), None, vec![s(&format!("P{i}")), n(f64::from(i + 1))], None));
    }
    let txt = render_ok(&b.log).text;
    assert!(txt.contains("for i = 1, 5 do print(\"P\" .. i, i + 1) end -- x5"), "{txt}");
}

/// The env test: `local Workspace = game:GetService("Workspace")`, not
/// `Workspace_2`; an instance merely named Workspace still gets a suffix.
#[test]
fn workspace_service_takes_its_own_name() {
    let mut b = B::new("ws.lua");
    let game = inst("iref:game", "DataModel", vec![]);
    let ws = svc("Workspace");
    b.ev(1, 1, call(method("DataModel", "GetService"), Some(game), vec![s("Workspace")], Some(vec![ws.clone()])));
    b.ev(1, 2, call(builtin("print"), None, vec![ws.clone()], None));
    let part = child(&ws, "iref:p", "Workspace", "Part", SegVia::Index);
    b.ev(1, 3, EventKind::Index { target: ws.clone(), key: "Workspace".into(), value: part.clone() });
    b.ev(1, 4, call(method("Part", "Destroy"), Some(part.clone()), vec![], None));
    b.ev(1, 5, call(method("Part", "Destroy"), Some(part), vec![], None));
    let t = render_ok(&b.log).text;
    assert!(t.contains("local Workspace = game:GetService(\"Workspace\")"), "{t}");
    assert!(!t.contains("local Workspace_2 = game:GetService"), "{t}");
}

/// Past 150 locals the values used most keep theirs: a folder used many
/// times after 200 single-use values is a local, not an R field.
#[test]
fn local_budget_goes_to_the_most_used_values() {
    let mut b = B::new("budget.lua");
    let ws = svc("Workspace");
    let mut parts = Vec::new();
    for i in 0..200 {
        let v = child(&ws, &format!("iref:p{i}"), &format!("Part{i}"), "Part", SegVia::Index);
        b.ev(1, 1, EventKind::Index { target: ws.clone(), key: format!("Part{i}"), value: v.clone() });
        parts.push(v);
    }
    let hot = child(&ws, "iref:hot", "Hot", "Folder", SegVia::Index);
    b.ev(1, 2, EventKind::Index { target: ws.clone(), key: "Hot".into(), value: hot.clone() });
    for v in &parts {
        b.ev(1, 3, EventKind::NewIndex { target: v.clone(), key: "Transparency".into(), value: n(1.0), old: None });
    }
    for k in 0..10 {
        b.ev(1, 4, EventKind::NewIndex { target: hot.clone(), key: format!("A{k}"), value: n(1.0), old: None });
    }
    let t = render_ok(&b.log).text;
    assert!(t.contains("local Hot = "), "{}", &t[..t.len().min(4000)]);
    assert!(super::unset_r_fields(&t).is_empty());
}

/// E2 #19: a Repeat whose instances had different receivers is written
/// once with "xN (objects or args varied; last shown)", never as a loop.
#[test]
fn varied_repeat_is_not_a_loop_of_the_last_call() {
    let mut b = B::new("rep.lua");
    let ws = svc("Workspace");
    let p = child(&ws, "iref:p3000", "P3000", "Part", SegVia::Index);
    b.ev(1, 4, EventKind::Repeat { site: Site { chunk: 0, line: 4, pc: 3 }, of: Box::new(call(method("Part", "Destroy"), Some(p.clone()), vec![], None)), n: 2744, first_seq: 1, last_seq: 9, first: None, varied: true });
    b.ev(1, 5, EventKind::Repeat { site: Site { chunk: 0, line: 5, pc: 3 }, of: Box::new(call(method("Part", "Destroy"), Some(p), vec![], None)), n: 3, first_seq: 1, last_seq: 9, first: None, varied: false });
    let t = render_ok(&b.log).text;
    assert!(t.contains("x2744 (objects or args varied; last shown)"), "{t}");
    assert!(!t.contains("for _ = 1, 2744"), "{t}");
    assert!(t.contains("for _ = 1, 3 do "), "{t}");
}

/// Writes a fuzz log as JSON (ENVLOG_FUZZ_DUMP=path, ENVLOG_FUZZ_SEED=n,
/// ENVLOG_FUZZ_KIND=structured|random), for render_exported_log.
#[test]
#[ignore]
fn dump_fuzz_log() {
    let Ok(path) = std::env::var("ENVLOG_FUZZ_DUMP") else { return };
    let seed: u64 = std::env::var("ENVLOG_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let log = if std::env::var("ENVLOG_FUZZ_KIND").as_deref() == Ok("random") { fuzz_log(seed) } else { fuzz_structured(seed) };
    std::fs::write(path, crate::envlog::json_out::render(&log)).unwrap();
}
