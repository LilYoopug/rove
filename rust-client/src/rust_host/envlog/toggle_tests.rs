//! envtoggle: `trace: "off"` gives the log of before envcrypto (no data
//! trace lines, no crypto section, light builtins counted as quiet calls),
//! and a read with `trace: "off"` leaves the data trace out of a traced run.
//!
//! The expected files in tools/fixtures/envlog/toggle/expected/ were made by
//! the same run (`run`, `norm`, run id `el_toggle_<name>`) on 45ced6920
//! (envfix4, the worker just before envcrypto); `norm` takes out the times.
use crate::envlog::model::*;
use crate::rust_host::session::Session;
use serde_json::{json, Value as Json};

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(&session.request(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

fn session() -> Session {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"}
        ]}}));
    session
}

fn fixture(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/fixtures/envlog/toggle/");
    std::fs::read_to_string(format!("{dir}{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Runs `source` in a sandbox env log; returns the session (the run stays
/// readable through live requests) and the finished log.
fn run(id: &str, source: &str, extra: Json) -> (Session, EnvLog) {
    let mut s = session();
    let mut options = json!({"run": id, "script_name": "test.lua", "mode": "sandbox", "idle_seconds": 600});
    if let (Json::Object(o), Json::Object(e)) = (&mut options, extra) {
        o.extend(e);
    }
    let reply = command(&mut s, json!({"op":"execute","source":source,"timeout_ms":2000,"resume_across_frames":true,"envlog":options}));
    assert_eq!(reply["ok"], true, "{reply}");
    for _ in 0..3 {
        command(&mut s, json!({"op":"poll"}));
    }
    let lua = s.test_lua().expect("vm");
    super::stop(lua, "stopped");
    let log = super::finished_log(id).expect("finished log");
    (s, log)
}

/// Times, run ids and dates differ run to run.
fn norm(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let mut l = String::new();
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i].is_ascii_digit() {
                let start = i;
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                    i += 1;
                }
                let rest = &line[i..];
                let unit = ["\u{b5}s", "us", "ms", " ms", " s", "s", " min", "m "].iter().find(|u| rest.starts_with(**u) && !rest[u.len()..].starts_with(|c: char| c.is_ascii_alphabetic()));
                if unit.is_some() {
                    l.push('#');
                } else {
                    l.push_str(&line[start..i]);
                }
            } else {
                let c = line[i..].chars().next().unwrap();
                l.push(c);
                i += c.len_utf8();
            }
        }
        // "waited 3 ms" goes with the statement the scheduler happened to resume at (load).
        for unit in ["ms", "s", "\u{b5}s", "us", "min"] {
            l = l.replace(&format!("; waited # {unit}"), "").replace(&format!(" waited # {unit}"), "").replace(&format!("; waited #{unit}"), "").replace(&format!(" waited #{unit}"), "");
        }
        // The date of the header line, and the padding that follows the times.
        if let Some(at) = l.find(" UTC") {
            if at >= 16 && l.is_char_boundary(at - 16) && l[at - 16..at].bytes().filter(u8::is_ascii_digit).count() == 12 {
                l.replace_range(at - 16..at, "DATE");
            }
        }
        out.push_str(&l.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
        out.push('\n');
    }
    out
}

fn lua_text(log: &EnvLog, data_trace: bool) -> String {
    crate::envlog::render(log, &crate::envlog::LuaOptions { data_trace, ..Default::default() }).text
}

fn live(s: &mut Session, verb: &str, args: Json) -> Json {
    let lua = s.test_lua().expect("vm");
    super::live_request(lua, verb, &args).expect(verb)
}

fn has_trace(text: &str) -> bool {
    text.contains("-- data trace") || text.contains("===== crypto =====") || text.contains("Data trace (calls with values")
}

fn check(name: &str, script: &str) {
    let source = fixture(script);
    let want_lua = norm(&fixture(&format!("expected/{name}.lua")));
    let want_txt = norm(&fixture(&format!("expected/{name}.txt")));
    let out_dir = std::env::var("ROVE_ENVTOGGLE_OUT").ok();
    let keep = |file: &str, text: &str| {
        if let Some(d) = &out_dir {
            let _ = std::fs::write(format!("{d}/{name}-{file}"), text);
        }
    };

    // trace "off": no data trace at all, the .lua / .txt of before envcrypto.
    let id = format!("el_toggle_{name}");
    let (mut s, log) = run(&id, &source, json!({"trace":"off"}));
    assert!(log.crypto.is_none(), "{name}: trace off made a crypto report");
    let lua = lua_text(&log, true);
    let txt = crate::envlog::text_out::render(&log);
    keep("off.lua", &lua);
    keep("off.txt", &txt);
    assert!(!has_trace(&lua) && !has_trace(&txt), "{name}:\n{lua}");
    assert_eq!(norm(&lua), want_lua, "{name}: trace off .lua is not the pre-envcrypto .lua");
    assert_eq!(norm(&txt), want_txt, "{name}: trace off .txt is not the pre-envcrypto .txt");
    let summary = live(&mut s, "summary", json!({"run": id}));
    assert!(summary.get("crypto").is_none(), "{summary}");

    // trace "normal" (the default): the data trace is there; a read with
    // trace "off" leaves it out (the event part is the same log).
    let id = format!("el_toggle_{name}_normal");
    let (mut s, log) = run(&id, &source, json!({}));
    let full = lua_text(&log, true);
    let plain = lua_text(&log, false);
    keep("normal.lua", &full);
    keep("normal-view-off.lua", &plain);
    assert!(has_trace(&full), "{name}: the default run has no data trace:\n{full}");
    assert!(!has_trace(&plain), "{name}: view off still shows the data trace:\n{plain}");
    assert!(!has_trace(&crate::envlog::text_out::render_with(&log, false)));
    let read = live(&mut s, "lua", json!({"run": id, "trace": "off"}));
    assert_eq!(read["text"].as_str().unwrap(), plain);
    assert!(read["line_map"].is_array());
    let read = live(&mut s, "lua", json!({"run": id}));
    assert_eq!(read["text"].as_str().unwrap(), full);
    let read = live(&mut s, "text", json!({"run": id, "trace": "off"}));
    assert!(!has_trace(read["text"].as_str().unwrap()));
    let read = live(&mut s, "text", json!({"run": id}));
    assert!(has_trace(read["text"].as_str().unwrap()));
    let summary = live(&mut s, "summary", json!({"run": id, "trace": "off"}));
    assert!(summary.get("crypto").is_none(), "{summary}");
    let summary = live(&mut s, "summary", json!({"run": id}));
    assert!(summary.get("crypto").is_some(), "{summary}");
}

#[test]
fn t1_owner_xor_visibility_trace_off_is_pre_envcrypto() {
    check("xor-visibility", "xor-visibility.lua");
}

#[test]
fn t2_owner_env_test_trace_off_is_pre_envcrypto() {
    check("env-test", "env-test.lua");
}

#[test]
fn t3_unknown_trace_value_is_normal_and_off_ignores_loud() {
    let src = "local t = {} for i = 1, 20 do t[#t + 1] = string.char(65 + bit32.bxor(i, 3) % 26) end print(table.concat(t))";
    let (_s, log) = run("el_toggle_t3a", src, json!({"trace":"loud please"}));
    assert_eq!(log.crypto.as_deref().map(|c| c.trace.as_str()), Some("normal"));
    let (_s, log) = run("el_toggle_t3b", src, json!({"trace":"off","loud":["string.char"]}));
    assert!(log.crypto.is_none());
    assert!(!has_trace(&lua_text(&log, true)));
}
