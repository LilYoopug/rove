//! Hook-layer tests (DESIGN envlog §11, H-series and I1): each runs a real
//! Session in the offline sandbox, executes a script with `envlog`, steps the
//! frames, stops the run and reads the finished log.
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
            {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game"},
            {"id":"remote","class_name":"RemoteEvent","name":"Buy","parent":"rs"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"}
        ]}}));
    session
}

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// Runs `source` logged; `frames` polls (with `sleep_ms` between) after it.
fn run_logged_with(session: &mut Session, source: &str, extra: Json, frames: usize, sleep_ms: u64) -> (Json, EnvLog) {
    let id = format!("t{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let mut options = json!({"run": id, "script_name": "test.lua", "mode": "sandbox", "idle_seconds": 600});
    if let (Json::Object(o), Json::Object(e)) = (&mut options, extra) {
        o.extend(e);
    }
    let reply = command(session, json!({"op":"execute","source":source,"timeout_ms":500,"resume_across_frames":true,"envlog":options}));
    for _ in 0..frames {
        if sleep_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
        command(session, json!({"op":"poll"}));
    }
    let lua = session.test_lua().expect("vm");
    super::stop(lua, "stopped");
    let log = super::finished_log(&id).expect("finished log");
    (reply, log)
}

fn run_logged(source: &str) -> (Json, EnvLog) {
    let mut s = session();
    run_logged_with(&mut s, source, json!({}), 3, 0)
}

fn calls<'a>(log: &'a EnvLog, name: &str) -> Vec<&'a Event> {
    log.events
        .iter()
        .filter(|e| match &e.kind {
            EventKind::Call { callee: Callee::Executor { name: n, .. } | Callee::Builtin { name: n }, .. } => n == name,
            EventKind::Call { callee: Callee::Method { method, .. }, .. } => method == name,
            _ => false,
        })
        .collect()
}

fn dump(log: &EnvLog) -> String {
    serde_json::to_string_pretty(&log.events).unwrap()
}

#[test]
fn h1_off_runs_leave_no_trace_and_need_no_state() {
    let mut s = session();
    let reply = command(&mut s, json!({"op":"execute","source":"local x = game:GetService('Workspace') return typeof(x)","timeout_ms":200}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(!super::active());
    let lua = s.test_lua().unwrap();
    let drained = unsafe {
        let mut n = usize::MAX;
        let _ = lua.exec_raw::<()>((), |state| {
            let mut d = super::raw::Drain { recs: std::ptr::null(), nrecs: 0, vals: std::ptr::null(), nvals: 0, reads_dropped: 0, overflow: 0, unpinned: 0, mm_dropped: 0 };
            super::raw::rove_envlog_drain(state, &mut d);
            n = d.nrecs;
        });
        n
    };
    assert_eq!(drained, 0);
}

#[test]
fn h2_globals_imports_and_executor_calls_are_logged_once() {
    let (reply, log) = run_logged("local a = identifyexecutor() local b = getgenv() myglobal = 5 local w = workspace return a");
    assert_eq!(reply["ok"], true, "{reply}");
    let ident = calls(&log, "identifyexecutor");
    assert_eq!(ident.len(), 1, "{}", dump(&log));
    assert!(matches!(&ident[0].kind, EventKind::Call { ret: Some(r), .. } if !r.is_empty()));
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::GlobalWrite { name, .. } if name == "myglobal")), "{}", dump(&log));
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::GlobalRead { name, .. } if name == "workspace") || matches!(&e.kind, EventKind::ImportRead { path, .. } if path.first().is_some_and(|p| p == "workspace"))), "{}", dump(&log));
    // Script-internal arithmetic and locals are no events.
    assert!(log.events.len() < 20, "{}", dump(&log));
}

#[test]
fn h3_namecalls_and_property_access_on_instances() {
    let source = "local rs = Instance.new('Model') local f = Instance.new('Folder') f.Name = 'Buy' f.Parent = rs local r = rs:FindFirstChild('Buy') local n = r.Name r.Name = 'Buy2' return n";
    let plain = command(&mut session(), json!({"op":"execute","source":source,"timeout_ms":500}));
    assert_eq!(plain["ok"], true, "unlogged: {}", plain["error"]);
    let (reply, log) = run_logged(source);
    assert_eq!(reply["ok"], true, "{reply}");
    let gs = calls(&log, "FindFirstChild");
    assert_eq!(gs.len(), 1, "{}", dump(&log));
    match &gs[0].kind {
        EventKind::Call { callee: Callee::Method { class, .. }, args, ret: Some(ret), .. } => {
            assert_eq!(class, "Model");
            assert!(matches!(&args[0], Value::Str { s, .. } if s == "Buy"));
            assert!(matches!(&ret[0], Value::Instance { class, .. } if class == "Folder"));
        }
        other => panic!("{other:?}"),
    }
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::Index { key, .. } if key == "Name")), "{}", dump(&log));
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::NewIndex { key, value: Value::Str { s, .. }, .. } if key == "Name" && s == "Buy2")), "{}", dump(&log));
}

#[test]
fn h4_env_table_reads_writes_and_iteration() {
    let (reply, log) = run_logged("getgenv().flag = 1 local v = getgenv().flag local n = 0 for k in pairs(getgenv()) do n += 1 end _G.x = 2 return v");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::EnvWrite { key: Value::Str { s, .. }, .. } if s == "flag")), "{}", dump(&log));
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::EnvRead { key: Value::Str { s, .. }, .. } if s == "flag")), "{}", dump(&log));
}

#[test]
fn h5_fastcall_builtins_on_env_tables() {
    let (reply, log) = run_logged("local t = getgenv() rawset(t, 'k', 1) local v = rawget(t, 'k') local mt = getmetatable(t) return v");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(!calls(&log, "rawset").is_empty(), "{}", dump(&log));
    assert!(!calls(&log, "rawget").is_empty(), "{}", dump(&log));
    // Local tables are not watched: no rawset event for them.
    let (_, log2) = run_logged("local t = {} rawset(t, 'k', 1) return rawget(t, 'k')");
    assert!(calls(&log2, "rawset").is_empty(), "{}", dump(&log2));
}

#[test]
fn h6_pcall_and_error_inside_are_not_errored_calls() {
    let (reply, log) = run_logged("local ok = pcall(function() error('boom') end) table.sort({3,1,2}, function(a, b) return a < b end) local s = ('aXb'):gsub('X', function() return 'y' end) return ok");
    assert_eq!(reply["ok"], true, "{reply}");
    // No uncaught error, and the root thread returned.
    assert!(!log.events.iter().any(|e| matches!(&e.kind, EventKind::Error { uncaught: true, .. })), "{}", dump(&log));
    assert!(log.threads.iter().any(|t| t.tid == 1 && matches!(t.ended, Some(ThreadResult::Returned { .. }))), "{:?}", log.threads);
}

#[test]
fn h7_uncaught_error_ends_the_thread_errored() {
    let (_reply, log) = run_logged("local x = identifyexecutor() error('stop here')");
    assert!(log.threads.iter().any(|t| t.tid == 1 && matches!(&t.ended, Some(ThreadResult::Errored { message }) if message.contains("stop here"))), "{:?}", log.threads);
}

#[test]
fn h8_spawned_threads_and_coroutines_are_in_scope() {
    let mut s = session();
    let (reply, log) = run_logged_with(&mut s, "task.spawn(function() identifyexecutor() end) local co = coroutine.create(function() getexecutorname() end) coroutine.resume(co) coroutine.wrap(function() getgenv() end)() task.defer(function() setclipboard('x') end) return 1", json!({}), 4, 20);
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(log.threads.len() >= 4, "{:?}", log.threads);
    // One function under two names: each call shows the name it used.
    assert!(!calls(&log, "identifyexecutor").is_empty(), "{}", dump(&log));
    assert!(!calls(&log, "getexecutorname").is_empty(), "{}", dump(&log));
    assert!(!calls(&log, "setclipboard").is_empty(), "{}", dump(&log));
    let tids: std::collections::HashSet<u32> = log.events.iter().map(|e| e.tid).collect();
    assert!(tids.len() >= 3, "{}", dump(&log));
}

#[test]
fn h9_game_threads_are_not_logged() {
    let mut s = session();
    // A thread the run did not create (a separate unlogged execute) is out of scope.
    command(&mut s, json!({"op":"execute","source":"task.spawn(function() while true do identifyexecutor() task.wait() end end)","timeout_ms":100,"resume_across_frames":true}));
    let (_, log) = run_logged_with(&mut s, "getgenv() task.wait() return 1", json!({}), 4, 20);
    assert!(log.events.iter().all(|e| e.tid != 0 || e.note.is_some()), "{}", dump(&log));
    // Only tids the run adopted.
    let tids: std::collections::HashSet<u32> = log.threads.iter().map(|t| t.tid).collect();
    assert!(calls(&log, "identifyexecutor").iter().all(|e| tids.contains(&e.tid)) && calls(&log, "identifyexecutor").is_empty(), "{}", dump(&log));
}

#[test]
fn h10_connections_callbacks_are_in_scope() {
    let mut s = session();
    let (reply, log) = run_logged_with(&mut s, "local be = Instance.new('BindableEvent') be.Event:Connect(function() identifyexecutor() end) be:Fire() task.wait() return 1", json!({}), 4, 20);
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::Connect { .. })) || !calls(&log, "Connect").is_empty(), "{}", dump(&log));
    assert!(!calls(&log, "identifyexecutor").is_empty(), "{}", dump(&log));
}

#[test]
fn h11_loadstring_chunks_are_marked_and_recorded() {
    let (reply, log) = run_logged("local f = loadstring('return identifyexecutor()') local r = f() return r");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::Load { chunk, ok: true, .. } if *chunk >= 1)), "{}", dump(&log));
    assert!(log.chunks.iter().any(|c| c.id >= 1), "{:?}", log.chunks);
    // The loaded chunk's own call is logged, attributed to the chunk.
    assert!(calls(&log, "identifyexecutor").iter().any(|e| e.caller.chunk >= 1), "{}", dump(&log));
}

#[test]
fn h12_hooks_are_logged_through() {
    let (reply, log) = run_logged("local old old = hookfunction(identifyexecutor, function(...) return old(...) end) local name = identifyexecutor() return name");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(!calls(&log, "hookfunction").is_empty(), "{}", dump(&log));
}

#[test]
fn h14_sandbox_network_is_answered_and_never_sent() {
    let before = super::network_calls();
    let mut s = session();
    let (reply, log) = run_logged_with(
        &mut s,
        "local body = game:HttpGet('https://example.com/x.lua') local r = request({Url='https://discord.com/api/webhooks/1/abc', Method='POST', Body='hi'}) return body, r and r.StatusCode",
        json!({"fake_http": {"status": 200, "body": "fake-body"}}),
        6,
        20,
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(super::network_calls(), before, "a sandbox run sent a request");
    let https: Vec<&Event> = log.events.iter().filter(|e| matches!(&e.kind, EventKind::Call { api: Some(ApiDetail::Http { .. }), .. })).collect();
    assert!(https.len() >= 2, "{}", dump(&log));
    for e in &https {
        if let EventKind::Call { api: Some(ApiDetail::Http { sent, fake, .. }), .. } = &e.kind {
            assert!(!sent && *fake, "{e:?}");
        }
    }
    assert!(log.flags.iter().any(|f| f.flag == Flag::Webhook), "{:?}", log.flags);
}

#[test]
fn h14b_real_network_sandbox_is_capped_and_flagged() {
    // env.rove.wtf: the network is real, so the guard caps it. Two a minute here: the third
    // request is refused before it is sent, the script gets an error and the run is flagged.
    let before = super::network_calls();
    let mut s = session();
    let (reply, log) = run_logged_with(
        &mut s,
        "for i = 1, 3 do task.spawn(function() pcall(function() return game:HttpGet('http://127.0.0.1:9/' .. i) end) end) end return 1",
        json!({"allow_network": true, "net": {"per_minute": 2, "requests": 0, "bytes": 0}}),
        8,
        20,
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(super::network_calls() - before, 2, "two requests go out, the third is refused: {}", dump(&log));
    assert_eq!(super::net_use().0, 2);
    assert!(log.flags.iter().any(|f| f.flag == Flag::NetworkCap), "{:?}", log.flags);
}

#[test]
fn h14c_run_limit_is_thirty_minutes() {
    let mut s = session();
    let id = "tlimit";
    let reply = command(&mut s, json!({"op":"execute","source":"task.wait(5) return 1","timeout_ms":100,"resume_across_frames":true,
        "envlog":{"run": id, "script_name": "t.lua", "mode": "sandbox", "idle_seconds": 600, "max_seconds": 1800}}));
    assert_eq!(reply["ok"], true, "{reply}");
    let max = super::RUN.with(|r| r.borrow().as_ref().map(|x| x.max_seconds));
    assert_eq!(max, Some(1800));
    let lua = s.test_lua().expect("vm");
    super::stop(lua, "stopped");
}

#[test]
fn h15_sandbox_files_stay_in_the_scratch_workspace() {
    let mut s = session();
    // A file in the real workspace before the run.
    let real = command(&mut s, json!({"op":"execute","source":"writefile('envlog_real.txt', 'mine') return isfile('envlog_real.txt')","timeout_ms":100}));
    assert_eq!(real["values"], json!([true]), "{real}");
    let (reply, log) = run_logged_with(&mut s, "writefile('envlog_probe.txt', 'hello') return isfile('envlog_real.txt'), readfile('envlog_probe.txt')", json!({}), 2, 0);
    assert_eq!(reply["ok"], true, "{reply}");
    // S2: the scratch workspace starts empty, so the person's files aren't readable.
    assert_eq!(reply["values"], json!([false, "hello"]), "{reply}");
    assert!(!calls(&log, "writefile").is_empty(), "{}", dump(&log));
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::Call { api: Some(ApiDetail::File { op, path, .. }), .. } if op == "write" && path == "envlog_probe.txt")), "{}", dump(&log));
    // S1: after the run this VM stays on its scratch copy (its leftover
    // threads must never reach the real workspace).
    let after = command(&mut s, json!({"op":"execute","source":"return isfile('envlog_probe.txt'), isfile('envlog_real.txt')","timeout_ms":100}));
    assert_eq!(after["values"], json!([true, false]), "{after}");
}

#[test]
fn h16_the_cookie_is_redacted_in_every_value() {
    let cookie = "_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";
    super::set_test_cookie(Some(cookie.as_bytes()));
    let source = format!("local c = '{cookie}' getgenv().stash = c setclipboard(c) return #c");
    let (_, log) = run_logged(&source);
    super::set_test_cookie(None);
    // Owner decision (29 Dec): a cookie is shown as it is and only flagged,
    // with `redacted: cookie` kept on every value that holds it.
    let text = serde_json::to_string(&log).unwrap();
    assert!(text.contains("ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789"), "{text}");
    assert!(text.matches(r#""redacted":"cookie""#).count() >= 3, "{text}");
    assert!(log.flags.iter().any(|f| f.flag == Flag::Cookie), "{:?}", log.flags);
}

#[test]
fn h17_quiet_builtins_are_counted_not_logged() {
    let (reply, log) = run_logged("local s = 0 for i = 1, 500 do s += math.floor(i / 2) .. '' == '' and 0 or 1 end local t = string.format('%d', s) return t");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(calls(&log, "math.floor").is_empty(), "{}", dump(&log));
    assert!(log.events.len() < 30, "{}", dump(&log));
}

#[test]
fn h18_hot_sites_collapse_to_a_repeat() {
    let (reply, log) = run_logged("for i = 1, 2000 do identifyexecutor() end return 1");
    assert_eq!(reply["ok"], true, "{reply}");
    let direct = calls(&log, "identifyexecutor").len();
    assert!(direct <= 256, "{direct}");
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::Repeat { n, .. } if *n >= 1000)), "{}", direct);
}

/// I1: what a script can see is the same with the log on and off.
#[test]
fn i1_invisible_to_the_logged_script() {
    let probe = r#"
        local out = {}
        local function f() return debug.info(1, 'sln') end
        out[#out + 1] = table.concat({f()}, '|')
        out[#out + 1] = debug.traceback('tb', 1)
        out[#out + 1] = tostring(getfenv(1) == getgenv())
        local ok, err = pcall(function() local t = nil; return t.x end)
        out[#out + 1] = tostring(err)
        local n = 0 for k in pairs(getgenv()) do n += 1 end
        out[#out + 1] = tostring(n)
        local reg = 0 pcall(function() for _ in pairs(getreg()) do reg += 1 end end)
        out[#out + 1] = tostring(reg > 0)
        out[#out + 1] = tostring(coroutine.running())
        local co = coroutine.create(function() return debug.info(1, 'sl') end)
        out[#out + 1] = tostring(select(2, coroutine.resume(co)))
        out[#out + 1] = tostring(getgenv().envlog) .. tostring(rawget(getgenv(), '__rove_envlog'))
        return table.concat(out, '\n')
    "#;
    let mut off = session();
    let plain = command(&mut off, json!({"op":"execute","source":probe,"timeout_ms":500}));
    let mut on = session();
    let (logged, _log) = run_logged_with(&mut on, probe, json!({}), 1, 0);
    let strip = |v: &Json| -> String {
        // Thread addresses differ run to run; compare everything else.
        v["values"][0].as_str().unwrap_or("").lines().map(|l| if l.starts_with("thread: ") { "thread" } else { l }).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(plain["ok"], true, "{plain}");
    assert_eq!(logged["ok"], true, "{logged}");
    assert_eq!(strip(&plain), strip(&logged));
}

#[test]
fn busy_rule_one_run_at_a_time() {
    let mut s = session();
    let first = command(&mut s, json!({"op":"execute","source":"task.wait(5)","timeout_ms":50,"resume_across_frames":true,"envlog":{"run":"busy1","idle_seconds":600}}));
    assert_eq!(first["ok"], true, "{first}");
    let second = command(&mut s, json!({"op":"execute","source":"return 1","timeout_ms":50,"envlog":{"run":"busy2"}}));
    assert_eq!(second["ok"], false, "{second}");
    assert!(second["error"].as_str().unwrap_or("").contains("busy"), "{second}");
    super::stop(s.test_lua().unwrap(), "stopped");
    assert!(!super::active());
}

#[test]
fn live_requests_page_summary_and_lua() {
    let mut s = session();
    let (_, log) = run_logged_with(&mut s, "identifyexecutor() return 1", json!({}), 1, 0);
    let lua = s.test_lua().unwrap();
    let page = super::live_request(lua, "page", &json!({"run": log.run, "after": 0, "limit": 50})).unwrap();
    assert!(page["events"].as_array().is_some_and(|e| !e.is_empty()), "{page}");
    let summary = super::live_request(lua, "summary", &json!({"run": log.run})).unwrap();
    assert!(summary["events"].as_u64().unwrap_or(0) > 0, "{summary}");
    let text = super::live_request(lua, "lua", &json!({"run": log.run})).unwrap();
    assert!(text["text"].as_str().is_some(), "{text}");
    let runs = super::live_request(lua, "runs", &json!({})).unwrap();
    assert!(runs.as_array().is_some_and(|r| r.iter().any(|x| x["run"] == json!(log.run))), "{runs}");
    assert!(super::live_request(lua, "page", &json!({"run": "nope"})).is_err());
}

#[test]
fn one_line_vm_keeps_a_print_after_thousands_of_other_calls() {
    // Luraph-style: the whole script on one line, thousands of calls from one
    // site, then a print. The print must still be its own event.
    let (_, log) = run_logged("local f = rawequal for i = 1, 3000 do f(i, i) end print('hi from vm') warn('w') return 1");
    let p = calls(&log, "print");
    assert_eq!(p.len(), 1, "{}", dump(&log));
    assert_eq!(calls(&log, "warn").len(), 1);
    let lua = crate::envlog::lua_out::render(&log, &Default::default()).text;
    assert!(lua.contains("print(\"hi from vm\")"), "{lua}");
}

/// The handler's print ran (as simulated input or the script's own).
fn printed(log: &EnvLog, text: &str) -> bool {
    calls(log, "print").iter().any(|e| match &e.kind {
        EventKind::Call { args, .. } => args.iter().any(|a| matches!(a, Value::Str { s, .. } if s == text)),
        _ => false,
    })
}

/// A button whose MouseButton1Click is connected through the function value
/// (`sig.Connect(sig, f)`, as Luraph's VM calls every method).
const FNVALUE_CLICK: &str = "local b = Instance.new('TextButton') local sig = b.MouseButton1Click local c = sig.Connect c(sig, function() print('clicked') end) ";

#[test]
fn connect_through_its_function_value_is_a_connect_event() {
    let (reply, log) = run_logged("local e = Instance.new('BindableEvent') local s = e.Event local once = s.Once s.Connect(s, function() end) once(s, function() end) return 1");
    assert_eq!(reply["ok"], true, "{reply}");
    let hows: Vec<ConnectHow> = log.events.iter().filter_map(|e| match &e.kind {
        EventKind::Connect { how, .. } => Some(how.clone()),
        _ => None,
    }).collect();
    assert_eq!(hows, vec![ConnectHow::Connect, ConnectHow::Once], "{}", dump(&log));
    let lua = crate::envlog::lua_out::render(&log, &Default::default()).text;
    assert!(lua.contains("handler never ran"), "{lua}");
}

#[test]
fn simulated_input_reaches_a_handler_connected_through_its_value() {
    let mut s = session();
    let (_, log) = run_logged_with(&mut s, &format!("{FNVALUE_CLICK} return 1"), json!({"idle_seconds": 1}), 40, 100);
    assert!(printed(&log, "clicked"), "{}", dump(&log));
    assert!(log.threads.iter().any(|t| t.simulated.is_some()), "{:?}", log.threads);
}

#[test]
fn simulated_input_without_stop_when_idle() {
    // idle_seconds 0: env.rove.wtf's "Stop when idle" off. The run never
    // ends idle, but the handlers still get simulated input.
    let mut s = session();
    let (_, log) = run_logged_with(&mut s, &format!("{FNVALUE_CLICK} return 1"), json!({"idle_seconds": 0}), 90, 100);
    assert!(printed(&log, "clicked"), "{}", dump(&log));
}

#[test]
fn simulated_input_while_a_loop_keeps_logging_and_the_main_thread_never_ends() {
    let mut s = session();
    let src = format!("{FNVALUE_CLICK} task.spawn(function() while true do b:SetAttribute('T', os.clock()) task.wait(0.2) end end) while true do task.wait(0.5) end");
    let (_, log) = run_logged_with(&mut s, &src, json!({"idle_seconds": 2}), 90, 100);
    assert!(printed(&log, "clicked"), "{}", dump(&log));
    // The run went on after the simulation (not ended by it).
    assert!(log.events.iter().filter(|e| matches!(&e.kind, EventKind::Call { callee: Callee::Method { method, .. }, .. } if method == "SetAttribute")).count() > 0);
}

/// Every closure of one proto (an obfuscator's VM wrapper): the hook
/// replacement is one of them; the functions made after it are not the hook.
#[test]
fn hookmetamethod_replacement_sharing_a_proto_owns_only_its_own_frames() {
    let src = "local function mk(tag) return function(self, ...) if tag == 'hook' then if getnamecallmethod() == 'GetFullName' then print('in hook') end return OLD(self, ...) end print(tag) end end \
               OLD = hookmetamethod(game, '__namecall', mk('hook')) \
               local later = mk('later') pcall(later) local w = game:GetService('Workspace') w:GetFullName() return 1";
    let (reply, log) = run_logged(src);
    assert_eq!(reply["ok"], true, "{reply}");
    let hook_vid = log.events.iter().find_map(|e| match &e.kind {
        EventKind::Call { callee: Callee::Executor { name, .. }, args, .. } if name == "hookmetamethod" => match args.get(2) {
            Some(Value::Func { vid, .. }) => Some(*vid),
            _ => None,
        },
        _ => None,
    }).expect("hookmetamethod call");
    let by = |text: &str| calls(&log, "print").into_iter().find(|e| matches!(&e.kind, EventKind::Call { args, .. } if args.iter().any(|a| matches!(a, Value::Str { s, .. } if s == text)))).map(|e| e.caller.closure);
    assert_eq!(by("in hook"), Some(Some(hook_vid)), "{}", dump(&log));
    let later = by("later").expect("later printed");
    assert_ne!(later, Some(hook_vid), "{}", dump(&log));
    // The script's main chunk is not the hook either.
    assert!(calls(&log, "GetService").iter().all(|e| e.caller.closure != Some(hook_vid)), "{}", dump(&log));
}

/// hookfunction runs a copy of a Luau replacement: the copy's frames are the
/// replacement's (matched by the copy's address), other closures of the
/// same proto are not.
#[test]
fn hookfunction_copy_is_the_replacement_and_its_siblings_are_not() {
    let src = "local function mk(tag) return function(...) print(tag) return 'x' end end \
               local old = hookfunction(identifyexecutor, mk('in hook')) \
               local sib = mk('sibling') sib() identifyexecutor() return 1";
    let (reply, log) = run_logged(src);
    assert_eq!(reply["ok"], true, "{reply}");
    let hook_vid = log.events.iter().find_map(|e| match &e.kind {
        EventKind::Call { callee: Callee::Executor { name, .. }, args, .. } if name == "hookfunction" => match args.get(1) {
            Some(Value::Func { vid, .. }) => Some(*vid),
            _ => None,
        },
        _ => None,
    }).expect("hookfunction call");
    let by = |text: &str| calls(&log, "print").into_iter().find(|e| matches!(&e.kind, EventKind::Call { args, .. } if args.iter().any(|a| matches!(a, Value::Str { s, .. } if s == text)))).map(|e| e.caller.closure);
    assert_eq!(by("in hook"), Some(Some(hook_vid)), "{}", dump(&log));
    assert_ne!(by("sibling").expect("sibling printed"), Some(hook_vid), "{}", dump(&log));
}

/// Calls of `name` in the log: kept ones plus the `n` of its Repeats.
fn total_calls(log: &EnvLog, name: &str, before_seq: u64) -> u64 {
    let is = |k: &EventKind| matches!(k, EventKind::Call { callee: Callee::Builtin { name: n } | Callee::Executor { name: n, .. }, .. } if n == name);
    log.events
        .iter()
        .filter(|e| e.seq < before_seq)
        .map(|e| match &e.kind {
            EventKind::Repeat { of, n, .. } if is(of) => *n,
            k if is(k) => 1,
            _ => 0,
        })
        .sum()
}

#[test]
fn vm_counted_calls_past_the_budget_keep_exact_totals_in_place() {
    // An interpreter loop (all calls through a table, one line): past a
    // site's budget the VM only counts them. Totals stay exact, and each
    // loop's Repeat lands before what came after it.
    let src = "local F = {pcall, rawset, rawget} local t = {} \
        local function h(st, i) F[2](st, 1, i) return F[3](st, 1) end \
        for i = 1, 5000 do local ok, v = F[1](h, t, i) end print('between') \
        for i = 1, 3000 do F[1](h, t, i) end warn('after') return 1";
    let (_, log) = run_logged(src);
    let print = calls(&log, "print");
    let warn = calls(&log, "warn");
    assert_eq!((print.len(), warn.len()), (1, 1), "{}", dump(&log));
    let (ps, ws) = (print[0].seq, warn[0].seq);
    assert!(ps < ws);
    for name in ["pcall", "rawset", "rawget"] {
        assert_eq!(total_calls(&log, name, ps), 5000, "{name} before the print\n{}", dump(&log));
        assert_eq!(total_calls(&log, name, ws) - total_calls(&log, name, ps), 3000, "{name} between print and warn");
        assert_eq!(total_calls(&log, name, u64::MAX), 8000, "{name} in all");
    }
    // Nothing the script printed got lost or moved.
    let lua = crate::envlog::lua_out::render(&log, &Default::default()).text;
    let (a, b) = (lua.find("print(\"between\")").expect("print"), lua.find("warn(\"after\")").expect("warn"));
    assert!(a < b, "{lua}");
}

#[test]
fn an_event_inside_a_counted_pcall_still_runs_inside_it() {
    // The print at i == 900 happens inside a pcall the VM only counted: the
    // pcall gets its record then, so the print is in the function's body.
    let src = "local p = pcall local function body(i) if i == 5 or i == 900 then print('inside', i) end return i end \
        for i = 1, 1000 do p(body, i) end return 1";
    let (_, log) = run_logged(src);
    let prints = calls(&log, "print");
    assert_eq!(prints.len(), 2, "{}", dump(&log));
    assert!(prints[0].caller.within.is_some(), "{}", dump(&log));
    assert_eq!(prints[0].caller.within, prints[1].caller.within, "{}", dump(&log));
    assert_eq!(total_calls(&log, "pcall", u64::MAX), 1000, "{}", dump(&log));
}

#[test]
fn a_run_cut_short_mid_loop_says_what_was_still_running() {
    let src = "local F = {pcall} local function step(i) return i + 1 end \
        local function run() local i = 0 while true do local ok, v = F[1](step, i) i = v end end \
        F[1](run) return 1";
    let mut s = session();
    let (_, log) = run_logged_with(&mut s, src, json!({}), 3, 30);
    let at_end = log.counters.running_at_end.clone().unwrap_or_default();
    assert!(at_end.contains("pcall"), "{at_end}\n{}", dump(&log));
    assert!(at_end.contains("never returned"), "{at_end}");
    // The outer pcall(run) never returned: it is shown as still running, not as returned.
    let outer: Vec<&Event> = calls(&log, "pcall").into_iter().filter(|e| e.note.as_deref().is_some_and(|n| n.contains("still running"))).collect();
    assert!(!outer.is_empty(), "{}", dump(&log));
    assert!(outer.iter().all(|e| matches!(&e.kind, EventKind::Call { ret: None, .. })));
    // The loop's Repeat says it was still going, with its count so far.
    let rep = log.events.iter().find(|e| matches!(&e.kind, EventKind::Repeat { .. }) && e.note.as_deref().is_some_and(|n| n.contains("so far")));
    assert!(rep.is_some(), "{}", dump(&log));
    let lua = crate::envlog::lua_out::render(&log, &Default::default()).text;
    assert!(lua.contains("Still running when the log ended"), "{lua}");
}

#[test]
fn summary_busiest_lines_have_the_shape_the_page_reads() {
    // env.rove.wtf's Summary reads repeats_top[i].site.line / .n / .seq; a
    // [site, n] pair there blanked the page.
    let mut s = session();
    let src = "local F = {pcall, rawset} local t = {} local function h(i) F[2](t, 1, i) end for i = 1, 3000 do F[1](h, i) end return 1";
    let (_, log) = run_logged_with(&mut s, src, json!({}), 5, 0);
    let lua = s.test_lua().unwrap();
    let summary = super::live_request(lua, "summary", &json!({"run": log.run})).unwrap();
    let top = summary["repeats_top"].as_array().expect("repeats_top");
    assert!(!top.is_empty(), "{summary}");
    for r in top {
        assert!(r["site"]["line"].as_i64().is_some(), "{r}");
        assert!(r["n"].as_u64().is_some_and(|n| n > 0), "{r}");
        assert!(r["seq"].as_u64().is_some(), "{r}");
    }
}

fn lua_of(log: &EnvLog) -> String {
    crate::envlog::lua_out::render(log, &Default::default()).text
}

#[test]
fn getfenv_is_the_scripts_own_env_and_clearing_a_key_is_no_persistence() {
    // The owner's env test: getfenv() is not getgenv(); env.X = nil after
    // setting it leaves nothing behind.
    let src = "local env = getfenv() env.ENV_LOGGER_TEST = 'Hello' print(env.ENV_LOGGER_TEST) env.ENV_LOGGER_TEST = nil \
        getgenv().MINE = 1 local _ = getgenv().MINE getgenv().MINE = nil return 1";
    let (_, log) = run_logged(src);
    let writes: Vec<&EnvTable> = log.events.iter().filter_map(|e| match &e.kind {
        EventKind::EnvWrite { table, .. } => Some(table),
        _ => None,
    }).collect();
    assert!(writes.len() >= 4, "{}", dump(&log));
    assert!(matches!(writes[0], EnvTable::Fenv { .. }) && matches!(writes[1], EnvTable::Fenv { .. }), "{}", dump(&log));
    assert!(matches!(writes[2], EnvTable::Genv), "{}", dump(&log));
    assert!(log.events.iter().all(|e| !e.flags.contains(&Flag::Persistence)), "{}", dump(&log));
    let lua = lua_of(&log);
    assert!(lua.contains("local env = getfenv()") && lua.contains("env.ENV_LOGGER_TEST = \"Hello\"") && lua.contains("env.ENV_LOGGER_TEST = nil"), "{lua}");
    assert!(!lua.contains("getgenv().ENV_LOGGER_TEST"), "{lua}");
}

#[test]
fn a_guard_read_before_the_first_write_still_flags_persistence() {
    let (_, log) = run_logged("if not getgenv().Loaded then getgenv().Loaded = true end return 1");
    assert!(log.events.iter().any(|e| e.flags.contains(&Flag::Persistence)), "{}", dump(&log));
}

#[test]
fn setmetatable_arguments_are_as_they_were_at_the_call() {
    // The table is filled and given its metatable after the call; the log
    // shows it as it was handed over, and the metatable as the second argument.
    let src = "local p = setmetatable({}, {__index = function(self, key) print('idx', key) return 'v' end, \
        __newindex = function(self, key, value) print('set', key, value) rawset(self, key, value) end}) \
        p.TestKey = 123 print(p.Unknown) return 1";
    let (_, log) = run_logged(src);
    let sm = calls(&log, "setmetatable");
    assert_eq!(sm.len(), 1, "{}", dump(&log));
    let EventKind::Call { args, .. } = &sm[0].kind else { unreachable!() };
    assert!(matches!(&args[0], Value::Table { array, hash, mt: None, .. } if array.is_empty() && hash.is_empty()), "{}", dump(&log));
    assert!(matches!(&args[1], Value::Table { hash, .. } if hash.len() == 2), "{}", dump(&log));
    // Metamethod runs: what ran inside them is theirs.
    let inside = |text: &str| calls(&log, "print").into_iter().find(|e| matches!(&e.kind, EventKind::Call { args, .. } if matches!(args.first(), Some(Value::Str { s, .. }) if s == text))).map(|e| e.caller.within);
    assert!(inside("idx").flatten().is_some() && inside("set").flatten().is_some(), "{}", dump(&log));
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::NewIndex { target: Value::Table { .. }, key, .. } if key == "TestKey")), "{}", dump(&log));
    let lua = lua_of(&log);
    assert!(lua.contains("\tprint(\"idx\", key)") && lua.contains("\treturn \"v\"") && lua.contains("\tprint(\"set\", key, value)"), "{lua}");
    assert!(lua.contains("\nprint(proxy.Unknown)") && lua.contains("\nproxy.TestKey = 123"), "{lua}");
    assert!(!lua.contains("(cycle)") && !lua.contains("setmetatable(setmetatable("), "{lua}");
}

#[test]
fn every_error_of_a_pcall_loop_past_the_budget_stays_inside_its_pcall() {
    // 400 > the 256 budget of each site: every pcall that ran something is
    // kept with its error inside, and the .lua folds them into one loop.
    let src = "for i = 2, 800, 2 do pcall(function() error(i) end) end return 1";
    let (_, log) = run_logged(src);
    let errs = calls(&log, "error");
    assert_eq!(errs.len(), 400, "{}", dump(&log));
    assert!(errs.iter().all(|e| e.caller.within.is_some()), "{}", dump(&log));
    assert_eq!(calls(&log, "pcall").len(), 400, "{}", dump(&log));
    let lua = lua_of(&log);
    assert!(lua.contains("for i = 2, 800, 2 do -- x400") && lua.contains("\t\terror(i) -- L1"), "{lua}");
}

#[test]
fn a_hooks_body_holds_what_ran_while_it_ran_in_other_functions() {
    let src = "local function helper(w) print('inside', w) end local target = function() return 'locked' end \
        local old old = hookfunction(target, function(...) helper(old(...)) return 'unlocked' end) \
        print('after', target()) return 1";
    let (_, log) = run_logged(src);
    let hook_vid = log.events.iter().find_map(|e| match &e.kind {
        EventKind::Call { callee: Callee::Executor { name, .. }, args, .. } if name == "hookfunction" => match args.get(1) {
            Some(Value::Func { vid, .. }) => Some(*vid),
            _ => None,
        },
        _ => None,
    }).expect("hookfunction call");
    let p = calls(&log, "print").into_iter().find(|e| matches!(&e.kind, EventKind::Call { args, .. } if matches!(args.first(), Some(Value::Str { s, .. }) if s == "inside"))).expect("print");
    assert_eq!(p.caller.hook, Some(hook_vid), "{}", dump(&log));
}

#[test]
fn a_method_called_through_its_value_is_that_method() {
    let src = "local hg = game.HttpGet local body = hg(game, 'https://example.com/') return 1";
    let (_, log) = run_logged(src);
    assert!(log.events.iter().any(|e| matches!(&e.kind, EventKind::Call { callee: Callee::Method { class, method, .. }, .. } if class == "DataModel" && method == "HttpGet")), "{}", dump(&log));
    assert!(lua_of(&log).contains("game:HttpGet(\"https://example.com/\")"), "{}", lua_of(&log));
}

#[test]
fn a_metamethod_run_a_hundred_times_keeps_every_trigger_and_one_run_per_call() {
    // Reads that give the same value are still each a run of __index (the
    // read dedupe and the per-metatable budget must not merge them), and a
    // body whose runs differ replays one run per call.
    let src = "local p = setmetatable({}, {__index = function(self, key) print('idx', key) return #key end, \
        __newindex = function(self, k, v) print('set', k, v) rawset(self, k, v) end}) \
        for i = 1, 100 do local v = p['key' .. i] end for i = 1, 40 do p['n' .. i] = i end return 1";
    let (_, log) = run_logged(src);
    let reads = log.events.iter().filter(|e| matches!(&e.kind, EventKind::Index { target: Value::Table { .. }, .. })).count();
    let writes = log.events.iter().filter(|e| matches!(&e.kind, EventKind::NewIndex { target: Value::Table { .. }, .. })).count();
    assert_eq!((reads, writes), (100, 40), "{}", dump(&log));
    let lua = lua_of(&log);
    assert!(lua.contains("for i = 1, 100 do local _ = proxy[\"key\" .. i] end"), "{lua}");
    assert!(lua.contains("for i = 1, 40 do proxy[\"n\" .. i] = i end"), "{lua}");
    // __newindex: every run the same, shown once.
    assert!(lua.contains("\tprint(\"set\", k, v)") && lua.contains("(ran 39 more times with the same calls)"), "{lua}");
    // __index: 4, 5 and 6 returned, one branch each.
    assert!(lua.contains("R.runs_") && lua.contains("<= 9 then") && lua.contains("return 4") && lua.contains("return 6"), "{lua}");
    assert!(crate::envlog::lua_out::check::compile(&lua).is_ok(), "{lua}");
}

#[test]
fn a_table_used_again_is_bound_where_it_is_first_used() {
    // Handed to two logged calls: bound at the first with what it held then;
    // changed in between by writes the log does not have, the second call
    // shows it as it was then.
    let src = "local hs = game:GetService('HttpService') local t = {a = 1} hs:JSONEncode(t) hs:JSONEncode(t) t.b = 2 hs:JSONEncode(t) \
        local f = function() print('in g', X) end setfenv(f, setmetatable({X = 5}, {__index = getfenv()})) f() return 1";
    let (_, log) = run_logged(src);
    let lua = lua_of(&log);
    assert!(lua.contains("local tbl = {a = 1}\n") && lua.contains("HttpService:JSONEncode(tbl)"), "{lua}");
    assert!(lua.contains("JSONEncode({a = 1, b = 2})") || lua.contains("JSONEncode({b = 2, a = 1})"), "{lua}");
    // setfenv never runs f: the .lua calls it where it was set.
    assert!(lua.contains(")()\n") && lua.contains("called here for replay"), "{lua}");
}

/// E2 #19 (31 Dec): one site destroying many different parts past its
/// budget is a Repeat whose instances varied: the .lua must not replay the
/// last part's Destroy N times (`for _ = 1, 2744 do R.P3000:Destroy() end`).
#[test]
fn repeat_over_different_objects_is_marked_varied() {
    let (reply, log) = run_logged(
        "local f = Instance.new('Folder') local ps = {} \
         for i = 1, 600 do local p = Instance.new('Part') p.Name = 'P' .. i p.Parent = f ps[i] = p end \
         for i = 1, 600 do ps[i]:Destroy() end \
         for i = 1, 600 do print('same') end \
         print('done')",
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let rep = |m: &str| {
        log.events.iter().find_map(|e| match &e.kind {
            EventKind::Repeat { of, varied, .. } if matches!(&**of, EventKind::Call { callee: Callee::Method { method, .. }, .. } if method == m) => Some(*varied),
            _ => None,
        })
    };
    assert_eq!(rep("Destroy"), Some(true), "{}", dump(&log));
    let same = log.events.iter().find_map(|e| match &e.kind {
        EventKind::Repeat { of, varied, .. } if matches!(&**of, EventKind::Call { callee: Callee::Builtin { name }, .. } if name == "print") => Some(*varied),
        _ => None,
    });
    assert_eq!(same, Some(false), "{}", dump(&log));
    let lua = crate::envlog::lua_out::render(&log, &Default::default()).text;
    assert!(!lua.contains("do R.P600:Destroy() end") && !lua.contains(":Destroy() end -- x"), "{lua}");
}
