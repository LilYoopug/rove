//! envbig: a run past its first window keeps every event (on disk), its outputs read in pages.
use crate::envlog::doc::Doc;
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

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// A script that makes about `loads * lines` logged calls: each loadstring is a new chunk, so
/// each of its lines has its own fold budget and every call is an event.
fn many_calls(lines: usize, loads: usize, tag: &str) -> String {
    let mut chunk = String::new();
    for i in 0..lines {
        chunk.push_str(&format!("game:FindFirstChild(\"{tag}_{i}\")\n"));
    }
    format!("local src = [==[\n{chunk}]==]\nfor k = 1, {loads} do loadstring(src)() end\nwarn(\"{tag}-last-line\")\n")
}

fn dir_of(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("envbig-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn start(session: &mut Session, source: &str, extra: Json) -> String {
    let id = format!("tb{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let mut options = json!({"run": id, "script_name": "big.lua", "mode": "sandbox", "idle_seconds": 1800, "max_seconds": 1800});
    if let (Json::Object(o), Json::Object(e)) = (&mut options, extra) {
        o.extend(e);
    }
    let reply = command(session, json!({"op":"execute","source":source,"timeout_ms":2000,"resume_across_frames":true,"envlog":options}));
    assert_eq!(reply["ok"], true, "{reply}");
    id
}

/// Polls until the run has made `want` events and then made no more for 20 frames (up to 15
/// minutes: a loaded machine runs a debug build slowly).
fn run_until(session: &mut Session, id: &str, want: u64) {
    let (mut last, mut same) = (0, 0);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(900);
    while std::time::Instant::now() < until {
        command(session, json!({"op":"poll"}));
        let lua = session.test_lua().unwrap();
        let runs = super::live_request(lua, "runs", &json!({})).unwrap();
        let n = runs.as_array().unwrap().iter().find(|r| r["run"] == id).map_or(0, |r| r["events"].as_u64().unwrap_or(0));
        same = if n == last { same + 1 } else { 0 };
        last = n;
        if n >= want && same >= 20 {
            return;
        }
    }
    panic!("the run never got to {want} events (it had {last})");
}

fn whole(d: &Doc) -> String {
    let mut out = Vec::new();
    d.stream(|b| {
        out.extend_from_slice(&b);
        Ok(())
    })
    .unwrap();
    String::from_utf8(out).unwrap()
}

fn dir_doc(dir: &std::path::Path, kind: &str) -> Doc {
    let frames = crate::envlog::doc::read_index(dir, kind);
    Doc {
        head: std::fs::read_to_string(dir.join(format!("head.{kind}"))).unwrap(),
        parts: crate::envlog::doc::disk_parts(dir, kind, &frames),
        foot: std::fs::read_to_string(dir.join(format!("foot.{kind}"))).unwrap(),
        complete: true,
        live: false,
        truncated: false,
    }
}

#[test]
fn a_big_run_keeps_every_event_and_reads_in_pages() {
    let mut s = session();
    let dir = dir_of("big");
    // First window 20,000 events, then windows of 50,000: about 160,000 events.
    let id = start(&mut s, &many_calls(1000, 160, "BIG"), json!({"caps": {"events": 20000}, "spill": {"dir": dir.to_string_lossy()}}));
    // While it runs: the live .lua pages and the timeline from disk.
    run_until(&mut s, &id, 160_001);
    let lua = s.test_lua().unwrap();
    let live = super::live_request(lua, "lua_page", &json!({"run": id})).unwrap();
    assert_eq!(live["live"], true, "{}", live["live"]);
    // envmore: the running run's summary has its insights so far (every event, spilled or not).
    let live_summary = super::live_request(lua, "summary", &json!({"run": id})).unwrap();
    assert!(live_summary["insights"]["functions"].as_array().is_some_and(|f| !f.is_empty()), "{}", live_summary["insights"]);
    super::stop(lua, "stopped");
    assert!(dir.join("done").exists());
    // ... and the ended one (summary.json and the plain view's), with the run's end.
    for f in ["summary.json", "summary.plain.json"] {
        let Ok(raw) = std::fs::read(dir.join(f)) else { continue };
        let sum: Json = serde_json::from_slice(&raw).unwrap();
        assert_eq!(sum["insights"]["end"]["cause"], "stopped", "{f}: {}", sum["insights"]);
        assert!(sum["insights"]["verdict"]["level"].is_string(), "{f}");
    }
    assert!(std::fs::read_to_string(dir.join("foot.lua")).unwrap().contains("===== leaks / checks / executor api ====="));
    let meta: Json = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).unwrap()).unwrap();
    let total = meta["total"].as_u64().unwrap();
    assert!(total >= 160_000, "{meta}");
    assert_eq!(meta["events"].as_u64().unwrap(), total, "every event on disk: {meta}");
    assert_eq!(meta["truncated"], false);
    assert!(meta["sections"].as_u64().unwrap() >= 3, "{meta}");

    // The export is one JSON document with every event, in order, none missing.
    let ex = Doc { head: std::fs::read_to_string(dir.join("head.ev")).unwrap(), parts: crate::envlog::doc::disk_parts(&dir, "ev", &crate::envlog::doc::read_index(&dir, "ev")), foot: std::fs::read_to_string(dir.join("foot.ev")).unwrap(), ..Default::default() };
    let log: EnvLog = serde_json::from_str(&whole(&ex)).expect("export parses");
    assert_eq!(log.events.len() as u64, total);
    for (i, e) in log.events.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 1);
    }
    assert!(log.cut.is_none());

    // The .lua: no cut, one valid Luau file, the last print in it, every window's section.
    let d = dir_doc(&dir, "lua");
    let text = whole(&d);
    assert!(text.starts_with("-- Rove env log: big.lua"), "{}", &text[..200]);
    assert!(!text.contains(".lua cut:"));
    assert!(text.contains("BIG-last-line"));
    assert!(text.contains("===== events 20,001-"), "section titles");
    assert!(crate::envlog::lua_out::compiles(&text), "the whole .lua compiles");
    let header_total = format!("{} events", crate::envlog::spill::thousands(total));
    assert!(text.lines().nth(2).unwrap().contains(&header_total), "{}", text.lines().nth(2).unwrap());

    // Pages through the RPC (after the end: from the files).
    let p0 = super::live_request(lua, "lua_page", &json!({"run": id})).unwrap();
    let pages = p0["pages"].as_array().unwrap().len();
    assert!(p0["total_bytes"].as_u64().unwrap() == text.len() as u64);
    let last = super::live_request(lua, "lua_page", &json!({"run": id, "page": pages - 1})).unwrap();
    use base64::Engine as _;
    let raw = zstd::decode_all(&base64::engine::general_purpose::STANDARD.decode(last["data"].as_str().unwrap()).unwrap()[..]).unwrap();
    assert!(String::from_utf8(raw).unwrap().contains("BIG-last-line"));
    assert!(!last["line_map"].as_array().unwrap().is_empty());
    let found = super::live_request(lua, "search", &json!({"run": id, "q": "big-last-LINE"})).unwrap();
    assert_eq!(found["hits"].as_array().unwrap().len(), 1, "{found}");
    // Events from disk: a page past the first window, and one event.
    let page = super::live_request(lua, "page", &json!({"run": id, "after": 100_000, "limit": 50})).unwrap();
    assert_eq!(page["events"][0]["seq"], 100_001);
    assert_eq!(page["events"].as_array().unwrap().len(), 50);
    let got = super::live_request(lua, "get", &json!({"run": id, "seq": 150_000})).unwrap();
    assert_eq!(got["value"]["seq"], 150_000);
    let sum = super::live_request(lua, "summary", &json!({"run": id})).unwrap();
    assert_eq!(sum["total"].as_u64().unwrap(), total, "{sum}");
    assert!(sum["counts"].is_object() && sum["repeats_top"].is_array());
    // The old offset read still gives the whole file, in order.
    let mut all = String::new();
    loop {
        let r = super::live_request(lua, "lua", &json!({"run": id, "offset": all.len()})).unwrap();
        all.push_str(r["text"].as_str().unwrap());
        if r["complete"] == true {
            break;
        }
    }
    assert_eq!(all, text);
    // The text view has a line per event.
    let t = whole(&dir_doc(&dir, "txt"));
    assert!(t.lines().filter(|l| l.starts_with('#')).count() as u64 >= total);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_small_run_with_a_spill_is_written_as_it_always_was() {
    let mut s = session();
    let dir = dir_of("small");
    let id = start(&mut s, "print('hi') local p = game:GetService('Players') warn(p.Name)", json!({"spill": {"dir": dir.to_string_lossy()}}));
    run_until(&mut s, &id, 2);
    let lua = s.test_lua().unwrap();
    super::stop(lua, "stopped");
    let log = super::finished_log(&id).unwrap();
    assert!(!log.events.is_empty());
    let classic = crate::envlog::render(&log, &super::spill_lua_options());
    let d = dir_doc(&dir, "lua");
    assert_eq!(whole(&d), classic.text);
    let p0 = super::live_request(lua, "lua_page", &json!({"run": id})).unwrap();
    assert_eq!(p0["pages"].as_array().unwrap().len(), 1);
    let txt = whole(&dir_doc(&dir, "txt"));
    assert_eq!(txt, crate::envlog::text_out::render(&log));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_a_spill_the_old_cap_stays() {
    let mut s = session();
    let id = start(&mut s, &many_calls(1000, 30, "CAP"), json!({"caps": {"events": 5000}}));
    run_until(&mut s, &id, 5000);
    let lua = s.test_lua().unwrap();
    super::stop(lua, "stopped");
    let log = super::finished_log(&id).unwrap();
    assert_eq!(log.events.len(), 5000);
    assert!(log.cut.as_ref().unwrap().reason.contains("event cap"));
}

#[test]
fn past_the_ceiling_the_log_says_it_was_truncated() {
    let mut s = session();
    let dir = dir_of("ceil");
    let id = start(&mut s, &many_calls(1000, 200, "CEIL"), json!({"caps": {"events": 20000}, "spill": {"dir": dir.to_string_lossy(), "max_bytes": 1}}));
    run_until(&mut s, &id, 200_001);
    let lua = s.test_lua().unwrap();
    super::stop(lua, "stopped");
    let log = super::finished_log(&id).unwrap();
    let cut = log.cut.as_ref().expect("cut");
    assert!(cut.reason.starts_with("log truncated at"), "{}", cut.reason);
    assert!(cut.total >= 200_000);
    let text = whole(&dir_doc(&dir, "lua"));
    assert!(text.contains("log truncated at"));
    assert!(crate::envlog::lua_out::compiles(&text));
    let _ = std::fs::remove_dir_all(&dir);
}

fn page_text(r: &Json) -> String {
    use base64::Engine as _;
    String::from_utf8(zstd::decode_all(&base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap()).unwrap()[..]).unwrap()).unwrap()
}

fn traced(text: &str) -> bool {
    text.contains("-- data trace") || text.contains("===== crypto =====") || text.contains("Data trace (calls with values")
}

/// envtoggle on a spilled run: pages, search, offset reads and the summary with `trace: "off"`
/// leave the data trace out (a run written whole keeps a second .lua; a big run only a second foot).
#[test]
fn trace_off_reads_of_a_spilled_run() {
    let xor = "local k = 0 for i = 1, 40 do k = bit32.bxor(k, i * 7) end print('XOR', k)\n";
    for (name, src, caps) in [("small", xor.to_owned(), json!({})), ("bigtr", format!("{xor}{}", many_calls(1000, 40, "TR")), json!({"events": 20000}))] {
        let mut s = session();
        let dir = dir_of(name);
        let id = start(&mut s, &src, json!({"caps": caps, "spill": {"dir": dir.to_string_lossy()}}));
        run_until(&mut s, &id, if name == "small" { 2 } else { 40_001 });
        let lua = s.test_lua().unwrap();
        super::stop(lua, "stopped");
        assert!(dir.join("foot.plain.txt").exists() && dir.join("summary.plain.json").exists(), "{name}");
        assert_eq!(dir.join("lua-plain.ix").exists(), name == "small", "{name}");
        for kind in ["lua", "txt"] {
            let all = |trace: &str| {
                let p0 = super::live_request(lua, "lua_page", &json!({"run": id, "kind": kind, "trace": trace})).unwrap();
                let n = p0["pages"].as_array().unwrap().len();
                (0..n).map(|i| page_text(&super::live_request(lua, "lua_page", &json!({"run": id, "kind": kind, "page": i, "trace": trace})).unwrap())).collect::<String>()
            };
            let (on, off) = (all("normal"), all("off"));
            assert!(traced(&on), "{name} {kind}: no data trace:\n{}", &on[on.len().saturating_sub(3000)..]);
            assert!(!traced(&off), "{name} {kind}: view off has the data trace");
            assert!(off.contains("XOR"), "{name} {kind}");
            let hit = super::live_request(lua, "search", &json!({"run": id, "kind": kind, "q": "===== crypto", "trace": "off"})).unwrap();
            assert_eq!(hit["hits"].as_array().unwrap().len(), 0, "{name} {kind}: {hit}");
            let verb = if kind == "lua" { "lua" } else { "text" };
            let mut read = String::new();
            loop {
                let r = super::live_request(lua, verb, &json!({"run": id, "offset": read.len(), "trace": "off"})).unwrap();
                read.push_str(r["text"].as_str().unwrap());
                if r["complete"] == true {
                    break;
                }
            }
            assert!(!traced(&read), "{name} {verb} offset read off");
        }
        let on = super::live_request(lua, "summary", &json!({"run": id})).unwrap();
        let off = super::live_request(lua, "summary", &json!({"run": id, "trace": "off"})).unwrap();
        assert!(on.get("crypto").is_some() && off.get("crypto").is_none(), "{name}: {on}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
