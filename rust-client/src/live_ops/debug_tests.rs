//! The script debugger end to end in a sandbox VM (no Roblox account): the
//! execute op with `debug`, `debug.*` live requests and `debug` events, as
//! the app drives them (DESIGN ~/relcheck/debugger/DESIGN.md section 8).
use super::super::LiveOps;
use crate::runtime_owner::Runtime;
use crate::rust_host::debugger::probe;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Rig {
    vm: Runtime,
    live: Arc<LiveOps>,
    lines: Arc<Mutex<Vec<Value>>>,
    id: u64,
    seen: usize,
    events: Vec<Value>,
}

const RUN: &str = "rtest00000001";

impl Rig {
    fn new() -> Self {
        let fixture = serde_json::from_str(include_str!("../../../tools/fixtures/rust-rewrite/compact/snapshot.json")).unwrap();
        let vm = Runtime::new(fixture, 128).unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let out = lines.clone();
        let live = LiveOps::new(Box::new(move |line| out.lock().unwrap().push(serde_json::from_slice(line).unwrap())));
        let mut rig = Self { vm, live, lines, id: 0, seen: 0, events: Vec::new() };
        rig.frame();
        rig
    }

    fn start(&mut self, source: &str, mut debug: Value) -> Value {
        if debug.get("run").is_none() {
            debug["run"] = json!(RUN);
        }
        let reply = self
            .vm
            .call(json!({"op":"execute","source":source,"timeout_ms":50,"resume_across_frames":true,"debug":debug}))
            .unwrap();
        self.poll();
        reply
    }

    /// A plain console execute; its first value.
    fn exec(&mut self, source: &str) -> Value {
        let reply = self.vm.call(json!({"op":"execute","source":source,"timeout_ms":250,"resume_across_frames":true})).unwrap();
        self.poll();
        reply
    }

    fn poll(&mut self) {
        self.live.poll(&mut self.vm, true);
        self.collect();
    }

    fn frame(&mut self) {
        self.vm.step_frame().unwrap();
        self.poll();
    }

    fn collect(&mut self) {
        let lines = self.lines.lock().unwrap();
        for line in &lines[self.seen..] {
            if line["kind"] == "live_event" && line["event"] == "debug" {
                self.events.push(line["data"].clone());
            }
        }
        self.seen = lines.len();
    }

    fn cmd(&mut self, verb: &str, mut args: Value) -> Result<Value, String> {
        self.id += 1;
        if args.get("run").is_none() && verb != "runs" {
            args["run"] = json!(RUN);
        }
        self.live.submit(json!({"op":"live","id":self.id,"action":format!("debug.{verb}"),"args":args}), || true);
        self.live.poll(&mut self.vm, true);
        let lines = self.lines.lock().unwrap();
        let reply = lines.iter().rev().find(|l| l["kind"] == "live_reply" && l["id"] == self.id).cloned().expect("a reply");
        drop(lines);
        self.collect();
        if reply["ok"] == true {
            Ok(reply["data"].clone())
        } else {
            Err(reply["error"].as_str().unwrap_or("").to_owned())
        }
    }

    fn ok(&mut self, verb: &str, args: Value) -> Value {
        self.cmd(verb, args).unwrap_or_else(|e| panic!("debug.{verb}: {e}"))
    }

    /// Steps frames until an event matches (taking it and those before it).
    fn until(&mut self, frames: usize, pred: impl Fn(&Value) -> bool) -> Option<Value> {
        for _ in 0..=frames {
            if let Some(at) = self.events.iter().position(&pred) {
                let event = self.events[at].clone();
                self.events.drain(..=at);
                return Some(event);
            }
            self.frame();
        }
        None
    }

    /// Like `until`, stepping frames for up to `ms` of wall time (for waits).
    fn until_wall(&mut self, ms: u64, pred: impl Fn(&Value) -> bool) -> Option<Value> {
        let end = Instant::now() + Duration::from_millis(ms);
        loop {
            if let Some(at) = self.events.iter().position(&pred) {
                let event = self.events[at].clone();
                self.events.drain(..=at);
                return Some(event);
            }
            if Instant::now() > end {
                return None;
            }
            self.frame();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn stopped(&mut self, frames: usize) -> Value {
        self.until(frames, |e| e["type"] == "stopped").unwrap_or_else(|| panic!("no stop; events: {:?}", self.events))
    }

    fn locals(&mut self, stop: &Value) -> Vec<(String, String)> {
        let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":0});
        self.vars_of(frame, "Locals")
    }

    fn vars_of(&mut self, frame: Value, scope: &str) -> Vec<(String, String)> {
        let scopes = self.ok("scopes", json!({"frame":frame}));
        let r = scopes["scopes"].as_array().unwrap().iter().find(|s| s["name"] == scope).unwrap_or_else(|| panic!("{scopes}"))["ref"].clone();
        let kids = self.ok("children", json!({"ref":r}));
        kids["children"].as_array().unwrap().iter().map(|v| (v["name"].as_str().unwrap().to_owned(), v["value"].as_str().unwrap().to_owned())).collect()
    }

    fn resume(&mut self, stop: &Value, mode: &str) {
        self.ok("resume", json!({"thread":stop["thread"],"mode":mode}));
    }

    fn global(&mut self, name: &str) -> Value {
        self.exec(&format!("return getgenv().{name}"))["values"][0].clone()
    }

    /// Runs `source` as a game LocalScript's thread (owner `script:`), with
    /// a table it fills in; returns the table's rows after `frames`.
    fn game_script(&mut self, source: &str, extra: Option<&str>, frames: usize) -> Vec<String> {
        let source = source.to_owned();
        let extra = extra.map(str::to_owned);
        self.vm
            .with_host_world(move |lua, _| {
                let out = lua.create_table().map_err(|e| e.to_string())?;
                lua.set_named_registry_value("test.probe_out", out.clone()).map_err(|e| e.to_string())?;
                let f = lua.load(source.as_str()).set_name("=Workspace.Probe").into_function().map_err(|e| e.to_string())?;
                let mut args = mlua::MultiValue::new();
                args.push_back(mlua::Value::Table(out));
                if let Some(name) = extra {
                    let root = probe::root_function(lua).ok_or("no run")?;
                    let env = root.environment().ok_or("no env")?;
                    args.push_back(env.raw_get::<mlua::Value>(name.as_str()).map_err(|e| e.to_string())?);
                }
                crate::rust_host::scheduler::enqueue_owned(lua, f, args, "script:probe".into()).map_err(|e| e.to_string())?;
                Ok(())
            })
            .unwrap()
            .unwrap();
        for _ in 0..frames {
            self.frame();
        }
        self.vm
            .with_host_world(|lua, _| {
                let out: mlua::Table = lua.named_registry_value("test.probe_out").map_err(|e| e.to_string())?;
                Ok(out.sequence_values::<String>().map(|v| v.unwrap_or_default()).collect::<Vec<_>>())
            })
            .unwrap()
            .unwrap()
    }

    fn off_state(&mut self) {
        let installed = self.vm.with_host_world(|lua, _| Ok(probe::hooks_installed(lua))).unwrap().unwrap();
        assert!(!installed, "hooks left installed");
        assert!(!probe::is_active());
    }
}

fn bp(id: u64, line: u64) -> Value {
    json!({"bp":id,"line":line,"enabled":true})
}

fn stopped_line(stop: &Value) -> i64 {
    stop["line"].as_i64().unwrap()
}

#[test]
fn t1_off_state_invariants_before_and_after_a_run() {
    let mut rig = Rig::new();
    rig.off_state();
    rig.start("local a = 1\nlocal b = 2\nreturn a + b", json!({"breakpoints":[bp(1, 2)]}));
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 2);
    // Attached: hooks in, the root has a break instruction.
    let (installed, has_break) = rig
        .vm
        .with_host_world(|lua, _| Ok((probe::hooks_installed(lua), probe::has_break(&probe::root_function(lua).unwrap()))))
        .unwrap()
        .unwrap();
    assert!(installed && has_break);
    let root = rig.vm.with_host_world(|lua, _| Ok(probe::root_function(lua).unwrap())).unwrap().unwrap();
    rig.ok("pause", json!({}));
    rig.ok("detach", json!({}));
    let ended = rig.until(3, |e| e["type"] == "terminated").unwrap();
    assert_eq!(ended["reason"], "detached");
    rig.off_state();
    assert!(!probe::has_break(&root), "a break instruction stayed");
    // Every thread's single-step is off: a fresh run's threads and the main one.
    let steps = rig
        .vm
        .with_host_world(|lua, _| {
            let t = lua.create_thread(lua.load("return 1").into_function().unwrap()).unwrap();
            Ok(probe::singlestep(&t) || probe::singlestep(&lua.current_thread()))
        })
        .unwrap()
        .unwrap();
    assert!(!steps);
}

#[test]
fn t5_breakpoint_stops_with_the_right_locals_and_continue_finishes() {
    let mut rig = Rig::new();
    let source = "local first = 10\nlocal second = first + 1\nlocal third = second * 2\ngetgenv().t5 = third\nreturn third";
    let started = rig.start(source, json!({"breakpoints":[bp(7, 3)], "script_name":"T5"}));
    assert_ne!(started["ok"], false, "{started}");
    let s = rig.until(2, |e| e["type"] == "started").expect("started");
    assert_eq!(s["breakpoints"][0]["actual_line"], 3);
    assert_eq!(s["breakpoints"][0]["verified"], true);
    let stop = rig.stopped(5);
    assert_eq!((stop["reason"].as_str(), stopped_line(&stop), stop["hit"].clone()), (Some("breakpoint"), 3, json!([7])));
    let locals = rig.locals(&stop);
    assert!(locals.contains(&("first".into(), "10".into())), "{locals:?}");
    assert!(locals.contains(&("second".into(), "11".into())), "{locals:?}");
    assert!(!locals.iter().any(|(n, _)| n == "third"), "third is not yet visible: {locals:?}");
    // The script is held: nothing past line 3 ran.
    assert_eq!(rig.global("t5"), Value::Null);
    let threads = rig.ok("threads", json!({}));
    assert_eq!(threads["threads"][0]["state"], "paused");
    let stack = rig.ok("stack", json!({"thread":stop["thread"]}));
    assert_eq!(stack["frames"][0]["line"], 3);
    assert_eq!(stack["frames"][0]["source"], "script");
    rig.ok("resume", json!({"mode":"continue"}));
    for _ in 0..5 {
        rig.frame();
    }
    assert_eq!(rig.global("t5"), json!(22.0));
    let exited = rig.until(3, |e| e["type"] == "state" && e["state"] == "idle");
    assert!(exited.is_some(), "{:?}", rig.events);
    rig.ok("detach", json!({}));
    rig.off_state();
}

#[test]
fn t6_breakpoints_snap_to_code_and_past_the_end_are_unverified() {
    let mut rig = Rig::new();
    let source = "local a = 1\n\n-- a comment\nlocal b = a + 1\nreturn b\n";
    rig.start(source, json!({"breakpoints":[bp(1, 2), bp(2, 50)]}));
    let s = rig.until(2, |e| e["type"] == "started").unwrap();
    assert_eq!(s["breakpoints"][0]["actual_line"], 4);
    assert_eq!(s["breakpoints"][1]["actual_line"], Value::Null);
    assert_eq!(s["breakpoints"][1]["verified"], false);
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 4);
    // Moving breakpoints while the run is live.
    let set = rig.ok("set_breakpoints", json!({"breakpoints":[bp(3, 5)]}));
    assert_eq!(set["breakpoints"][0]["actual_line"], 5);
    rig.resume(&stop, "continue");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 5);
    rig.ok("detach", json!({}));
}

#[test]
fn t7_breakpoints_in_spawned_threads_and_handlers_stop_on_their_thread() {
    let mut rig = Rig::new();
    let source = r#"getgenv().t7 = {}
task.spawn(function()
  table.insert(getgenv().t7, "spawn")
end)
task.delay(0, function()
  table.insert(getgenv().t7, "delay")
end)
coroutine.wrap(function()
  table.insert(getgenv().t7, "wrap")
end)()
local conn
conn = game:GetService("RunService").Heartbeat:Connect(function()
  conn:Disconnect()
  table.insert(getgenv().t7, "heartbeat")
end)
local be = Instance.new("BindableEvent")
be.Event:Connect(function(v)
  table.insert(getgenv().t7, "bindable " .. v)
end)
be:Fire(5)
getgenv().t7done = true
"#;
    let lines = [3u64, 6, 9, 14, 18];
    let bps: Vec<Value> = lines.iter().enumerate().map(|(i, l)| bp(i as u64 + 1, *l)).collect();
    rig.start(source, json!({"breakpoints":bps}));
    let mut hit = Vec::new();
    let mut threads = std::collections::HashSet::new();
    for _ in 0..5 {
        let stop = rig.stopped(30);
        hit.push(stopped_line(&stop));
        threads.insert(stop["thread"].as_u64().unwrap());
        // A paused handler or coroutine never holds up the rest of the run.
        rig.resume(&stop, "continue");
    }
    hit.sort();
    assert_eq!(hit, vec![3, 6, 9, 14, 18]);
    for _ in 0..5 {
        rig.frame();
    }
    assert_eq!(rig.global("t7done"), json!(true));
    let got = rig.exec("local t = getgenv().t7 table.sort(t) return table.concat(t, ',')")["values"][0].clone();
    assert_eq!(got, json!("bindable 5,delay,heartbeat,spawn,wrap"));
    // Each stop was on its own thread, none on the main one's id 1 but the wrap (a coroutine of main).
    assert!(threads.len() >= 4, "{threads:?}");
    rig.ok("detach", json!({}));
    rig.off_state();
}

const STEP_SOURCE: &str = "local function add(a, b)
  local s = a + b
  return s
end
local x = 1
local y = add(x, 2)
local z = y * 2
task.wait(0.1)
local w = z + 1
getgenv().t8 = w
";

#[test]
fn t8_step_over_into_out_across_calls_and_waits() {
    let mut rig = Rig::new();
    rig.start(STEP_SOURCE, json!({"breakpoints":[bp(1, 6)]}));
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 6);
    rig.resume(&stop, "into");
    let stop = rig.stopped(5);
    assert_eq!((stop["reason"].as_str(), stopped_line(&stop)), (Some("step"), 2));
    let stack = rig.ok("stack", json!({"thread":stop["thread"]}));
    assert_eq!(stack["frames"][0]["name"], "add");
    assert_eq!(stack["frames"][1]["line"], 6);
    rig.resume(&stop, "over");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 3);
    rig.resume(&stop, "out");
    let mut stop = rig.stopped(5);
    let stack = rig.ok("stack", json!({"thread":stop["thread"]}));
    assert_eq!(stack["frames"].as_array().unwrap().iter().filter(|f| f["source"] == "script").count(), 1, "back in the caller: {stack}");
    // Out lands on the caller's next line hook: the rest of line 6 (storing
    // the result) when it has an instruction, else line 7.
    if stopped_line(&stop) == 6 {
        rig.resume(&stop, "over");
        stop = rig.stopped(5);
    }
    assert_eq!(stopped_line(&stop), 7);
    let locals = rig.locals(&stop);
    assert!(locals.contains(&("y".into(), "3".into())), "{locals:?}");
    rig.resume(&stop, "over");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 8);
    // Over a wait: the stop comes after it, on the next line.
    let before = Instant::now();
    rig.resume(&stop, "over");
    let stop = rig.until_wall(3000, |e| e["type"] == "stopped").expect("a stop after the wait");
    assert_eq!(stopped_line(&stop), 9);
    assert!(before.elapsed() >= Duration::from_millis(90), "{:?}", before.elapsed());
    rig.resume(&stop, "over");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 10);
    // Off the end: the thread exits, no stop.
    rig.resume(&stop, "over");
    let exited = rig.until(10, |e| e["type"] == "thread" && e["reason"] == "exited");
    assert!(exited.is_some_and(|e| e["thread"] == 1), "{:?}", rig.events);
    assert!(!rig.events.iter().any(|e| e["type"] == "stopped"));
    assert_eq!(rig.global("t8"), json!(7.0));
    rig.ok("detach", json!({}));
}

#[test]
fn t8b_step_into_a_coroutine_and_spawned_task() {
    let mut rig = Rig::new();
    let source = "local co = coroutine.wrap(function(v)
  local inside = v + 1
  return inside
end)
local r = co(41)
getgenv().t8b = r
";
    rig.start(source, json!({"breakpoints":[bp(1, 5)]}));
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 5);
    rig.resume(&stop, "into");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 2, "into the wrapped coroutine");
    assert_ne!(stop["thread"], 1, "on the coroutine's thread");
    rig.resume(&stop, "over");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 3);
    rig.ok("resume", json!({"mode":"continue"}));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t8b"), json!(42.0));
    rig.ok("detach", json!({}));
}

#[test]
fn t9_pause_a_busy_loop_without_a_timeout_and_detach_lets_it_run() {
    let mut rig = Rig::new();
    rig.start("getgenv().t9 = 0\nwhile true do\n  getgenv().t9 += 1\nend\n", json!({}));
    for _ in 0..3 {
        rig.frame();
    }
    let state = rig.ok("pause", json!({}));
    assert_eq!(state["state"], "pausing");
    let started = Instant::now();
    let stop = rig.stopped(10);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(stop["reason"], "pause");
    let at_pause = rig.global("t9");
    // Paused 2 s: the frame loop goes on, the loop does not.
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        rig.frame();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rig.global("t9"), at_pause);
    rig.resume(&stop, "continue");
    for _ in 0..10 {
        rig.frame();
    }
    let after = rig.global("t9").as_f64().unwrap();
    assert!(after > at_pause.as_f64().unwrap());
    rig.ok("detach", json!({}));
    for _ in 0..10 {
        rig.frame();
    }
    assert!(rig.global("t9").as_f64().unwrap() > after, "the loop runs on after detach");
    // No script timeout was raised against the paused run.
    let events = rig.vm.events(0).to_string();
    assert!(!events.contains("Script timeout"), "{events}");
}

#[test]
fn t10_the_instruction_a_stop_was_at_runs_exactly_once() {
    let mut rig = Rig::new();
    rig.start("getgenv().t10 = 0\nfor i = 1, 3 do\n  getgenv().t10 += 1\nend\n", json!({"breakpoints":[bp(1, 3)]}));
    for n in 0..3 {
        let stop = rig.stopped(5);
        assert_eq!(rig.global("t10"), json!(n as f64));
        rig.resume(&stop, "continue");
    }
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t10"), json!(3.0));
    rig.ok("detach", json!({}));
}

#[test]
fn t11_breakpoints_where_a_script_cannot_yield_are_skipped() {
    let mut rig = Rig::new();
    let source = "local t = {3, 1, 2}
table.sort(t, function(a, b)
  return a < b
end)
local m = setmetatable({}, {__index = function(_, k)
  return k .. '!'
end})
getgenv().t11 = table.concat(t, ',') .. m.x
";
    rig.start(source, json!({"breakpoints":[bp(1, 3), bp(2, 6)]}));
    for _ in 0..5 {
        rig.frame();
    }
    assert!(!rig.events.iter().any(|e| e["type"] == "stopped"), "{:?}", rig.events);
    let skipped: Vec<&Value> = rig.events.iter().filter(|e| e["type"] == "skipped").collect();
    assert!(skipped.iter().any(|e| e["why"] == "not_yieldable" && e["line"] == 3), "{skipped:?}");
    assert!(skipped.iter().any(|e| e["why"] == "not_yieldable" && e["line"] == 6), "{skipped:?}");
    assert_eq!(rig.global("t11"), json!("1,2,3x!"));
    rig.ok("detach", json!({}));
}

#[test]
fn t12_at_most_eight_paused_threads_and_the_client_still_steps() {
    let mut rig = Rig::new();
    let source = "getgenv().t12 = 0
game:GetService('RunService').Heartbeat:Connect(function()
  getgenv().t12 += 1
end)
";
    rig.start(source, json!({"breakpoints":[bp(1, 3)]}));
    let mut stops = 0;
    for _ in 0..40 {
        rig.frame();
    }
    stops += rig.events.iter().filter(|e| e["type"] == "stopped").count();
    assert_eq!(stops, 8, "{:?}", rig.events);
    assert!(rig.events.iter().any(|e| e["type"] == "skipped" && e["why"] == "paused_limit"), "{:?}", rig.events);
    // Skipped handlers ran on.
    assert!(rig.global("t12").as_f64().unwrap() > 10.0);
    // Other console work still completes.
    assert_eq!(rig.exec("return 6 * 7")["values"], json!([42.0]));
    rig.ok("stop", json!({}));
    rig.off_state();
}

#[test]
fn t13_an_uncaught_error_is_a_post_mortem_stop_with_unchanged_error_text() {
    let source = "local q = 5\nlocal function f()\n  local inner = q * 2\n  error('boom')\nend\nf()\n";
    let mut plain = Rig::new();
    let job = plain.exec(source)["job_id"].as_u64().unwrap();
    for _ in 0..3 {
        plain.frame();
    }
    let plain_error = plain.vm.status(job).unwrap()["error"].clone();

    let mut rig = Rig::new();
    let job = rig.start(source, json!({"pause_on":{"uncaught":true}}))["job_id"].as_u64().unwrap();
    let stop = rig.stopped(5);
    assert_eq!(stop["reason"], "exception");
    assert_eq!(stop["resumable"], false);
    assert_eq!(stopped_line(&stop), 4);
    assert!(stop["text"].as_str().unwrap().contains("boom"), "{stop}");
    // Frame 0 is error() itself; f is frame 1.
    let stack = rig.ok("stack", json!({"thread":stop["thread"]}));
    assert_eq!((stack["frames"][0]["source"].as_str(), stack["frames"][1]["name"].as_str()), (Some("C"), Some("f")));
    let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":1});
    let locals = rig.vars_of(frame.clone(), "Locals");
    assert!(locals.contains(&("inner".into(), "10".into())), "{locals:?}");
    let up = rig.vars_of(frame, "Upvalues");
    assert!(up.contains(&("q".into(), "5".into())), "{up:?}");
    assert_eq!(rig.cmd("resume", json!({"thread":stop["thread"],"mode":"over"})), Err("not paused".into()));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.vm.status(job).unwrap()["error"], plain_error);
    rig.ok("detach", json!({}));
}

#[test]
fn t14_caught_errors_give_a_snapshot_only_when_asked() {
    for caught in [true, false] {
        let mut rig = Rig::new();
        rig.start("local ok, e = pcall(error, 'x')\ngetgenv().t14 = tostring(ok) .. e\n", json!({"pause_on":{"uncaught":true,"caught":caught}}));
        for _ in 0..3 {
            rig.frame();
        }
        let snapshots: Vec<&Value> = rig.events.iter().filter(|e| e["type"] == "caught").collect();
        assert!(!rig.events.iter().any(|e| e["type"] == "stopped"));
        assert_eq!(snapshots.len(), usize::from(caught), "{:?}", rig.events);
        if caught {
            assert_eq!(snapshots[0]["line"], 1);
            assert!(snapshots[0]["snapshot"]["frames"].as_array().unwrap().iter().any(|f| f["source"] == "script"));
        }
        assert_eq!(rig.global("t14"), json!("falsex"));
        rig.ok("detach", json!({}));
    }
}

#[test]
fn t15_conditions_hit_counts_and_logpoints() {
    let source = "local total = 0\nfor i = 1, 10 do\n  total += i\nend\ngetgenv().t15 = total\n";
    // A condition.
    let mut rig = Rig::new();
    rig.start(source, json!({"breakpoints":[{"bp":1,"line":3,"enabled":true,"condition":"i == 5"}]}));
    let stop = rig.stopped(5);
    assert!(rig.locals(&stop).contains(&("i".into(), "5".into())));
    rig.resume(&stop, "continue");
    for _ in 0..3 {
        rig.frame();
    }
    assert!(!rig.events.iter().any(|e| e["type"] == "stopped"));
    assert_eq!(rig.global("t15"), json!(55.0));
    rig.ok("detach", json!({}));
    // Every third hit.
    let mut rig = Rig::new();
    rig.start(source, json!({"breakpoints":[{"bp":1,"line":3,"enabled":true,"hit":"%3"}]}));
    let mut seen = Vec::new();
    for _ in 0..3 {
        let stop = rig.stopped(5);
        let i = rig.locals(&stop).into_iter().find(|(n, _)| n == "i").unwrap().1;
        seen.push(i);
        rig.resume(&stop, "continue");
    }
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(seen, ["3", "6", "9"]);
    assert!(!rig.events.iter().any(|e| e["type"] == "stopped"));
    rig.ok("detach", json!({}));
    // A logpoint.
    let mut rig = Rig::new();
    rig.start(source, json!({"breakpoints":[{"bp":4,"line":3,"enabled":true,"log":"i is {i}, total {total}"}]}));
    for _ in 0..3 {
        rig.frame();
    }
    let logs: Vec<String> = rig.events.iter().filter(|e| e["type"] == "log").map(|e| e["text"].as_str().unwrap().to_owned()).collect();
    assert_eq!(logs.len(), 10, "{logs:?}");
    assert_eq!(logs[4], "i is 5, total 10");
    assert!(!rig.events.iter().any(|e| e["type"] == "stopped"));
    rig.ok("detach", json!({}));
    // A condition that fails to run stops and says why.
    let mut rig = Rig::new();
    rig.start(source, json!({"breakpoints":[{"bp":1,"line":3,"enabled":true,"condition":"nothing.here > 1"}]}));
    let stop = rig.stopped(5);
    assert!(stop["text"].as_str().unwrap().starts_with("condition error:"), "{stop}");
    rig.ok("stop", json!({}));
}

#[test]
fn t16_watch_expressions_see_the_frame_and_are_bounded() {
    let mut rig = Rig::new();
    let source = "getgenv().g16 = 'global'
local up = 7
local function f(a, ...)
  local loc = a * 2
  return loc + up
end
getgenv().t16 = f(3, 'x', 'y')
";
    rig.start(source, json!({"breakpoints":[bp(1, 5)]}));
    let stop = rig.stopped(5);
    let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":0});
    let eval = |rig: &mut Rig, expr: &str, context: &str| rig.ok("eval", json!({"frame":frame,"expr":expr,"context":context}));
    assert_eq!(eval(&mut rig, "loc + up + a", "watch")["result"]["value"], "16");
    assert_eq!(eval(&mut rig, "g16", "watch")["result"]["value"], "\"global\"");
    assert_eq!(eval(&mut rig, "#__varargs", "watch")["result"]["value"], "2");
    assert_eq!(eval(&mut rig, "task.wait()", "watch")["error"], "attempt to yield in a watch expression");
    let started = Instant::now();
    assert_eq!(eval(&mut rig, "(function() while true do end end)()", "watch")["error"], "watch expression took too long");
    assert!(started.elapsed() < Duration::from_millis(1000));
    assert_eq!(eval(&mut rig, "f()", "hover")["error"], "not a plain name");
    assert_eq!(eval(&mut rig, "loc", "hover")["result"]["value"], "6");
    // A REPL statement can set a global; the paused thread is unharmed.
    eval(&mut rig, "getgenv().set_by_repl = loc", "repl");
    assert_eq!(rig.global("set_by_repl"), json!(6.0));
    rig.resume(&stop, "continue");
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t16"), json!(13.0));
    rig.ok("detach", json!({}));
}

#[test]
fn t17_variables_pages_metatables_instances_and_long_strings() {
    let mut rig = Rig::new();
    let source = r#"local big = {}
for i = 1, 300 do big["k" .. string.format("%03d", i)] = i end
local trap = setmetatable({a = 1}, {__index = function() error("index ran") end, __tostring = function() error("tostring ran") end})
local part = Instance.new("Part")
part.Name = "Baseplate"
part.Parent = workspace
local child = Instance.new("Folder")
child.Parent = part
local long = string.rep("ab", 50000)
local arr = {10, 20, 30, x = 1}
getgenv().t17 = true
"#;
    rig.start(source, json!({"breakpoints":[bp(1, 11)]}));
    let stop = rig.stopped(5);
    let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":0});
    let scopes = rig.ok("scopes", json!({"frame":frame}));
    let r = scopes["scopes"][0]["ref"].clone();
    let locals = rig.ok("children", json!({"ref":r}))["children"].as_array().unwrap().clone();
    let find = |name: &str| locals.iter().find(|v| v["name"] == name).unwrap_or_else(|| panic!("{name}: {locals:?}")).clone();
    // 300 keys, 100 a page, in order.
    let big = find("big");
    assert_eq!(big["count"], 300);
    let mut names = Vec::new();
    for page in 0..3 {
        let kids = rig.ok("children", json!({"ref":big["ref"],"start":page * 100,"count":100}));
        assert_eq!(kids["total"], 300);
        names.extend(kids["children"].as_array().unwrap().iter().map(|v| v["name"].as_str().unwrap().to_owned()));
    }
    assert_eq!(names.len(), 300);
    assert_eq!(names[0], "k001");
    assert_eq!(names[299], "k300");
    // Metatables are shown, never run.
    let trap = find("trap");
    let kids = rig.ok("children", json!({"ref":trap["ref"]}))["children"].as_array().unwrap().clone();
    assert!(kids.iter().any(|v| v["name"] == "a"));
    assert!(kids.iter().any(|v| v["name"] == "[[metatable]]"), "{kids:?}");
    assert!(!trap["value"].as_str().unwrap().contains("ran"));
    // The array part comes first.
    let arr = find("arr");
    let kids = rig.ok("children", json!({"ref":arr["ref"]}))["children"].as_array().unwrap().clone();
    let order: Vec<&str> = kids.iter().map(|v| v["name"].as_str().unwrap()).collect();
    assert_eq!(order, ["[1]", "[2]", "[3]", "x"]);
    // An Instance.
    let part = find("part");
    assert_eq!(part["type"], "Instance");
    assert_eq!(part["value"], "Part \"Baseplate\"");
    assert_eq!(part["class"], "Part");
    assert_eq!(part["full_name"], "Workspace.Baseplate");
    let kids = rig.ok("children", json!({"ref":part["ref"]}))["children"].as_array().unwrap().clone();
    assert_eq!(kids[0]["value"], "\"Baseplate\"");
    assert_eq!(kids[2]["name"], "Parent");
    assert_eq!(kids[2]["class"], "Workspace");
    let children = kids.iter().find(|v| v["name"] == "[[children]]").unwrap();
    let list = rig.ok("children", json!({"ref":children["ref"]}));
    assert_eq!(list["children"][0]["value"], "Folder \"Folder\"");
    // A 100 KB string: its length, then all of it in two calls.
    let long = find("long");
    assert_eq!(long["len"], 100_000);
    let a = rig.ok("string", json!({"ref":long["ref"]}));
    let b = rig.ok("string", json!({"ref":long["ref"],"start":65536}));
    let text = format!("{}{}", a["text"].as_str().unwrap(), b["text"].as_str().unwrap());
    assert_eq!(text, "ab".repeat(50_000));
    rig.ok("detach", json!({}));
}

#[test]
fn t18_refs_go_stale_once_the_thread_runs_again() {
    let mut rig = Rig::new();
    rig.start("local t = {1, 2}\nlocal u = 1\nlocal v = 2\n", json!({"breakpoints":[bp(1, 2), bp(2, 3)]}));
    let stop = rig.stopped(5);
    let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":0});
    let scopes = rig.ok("scopes", json!({"frame":frame}));
    let r = scopes["scopes"][0]["ref"].clone();
    assert!(rig.cmd("children", json!({"ref":r})).is_ok());
    rig.resume(&stop, "continue");
    assert_eq!(rig.cmd("children", json!({"ref":r})), Err("stale ref".into()));
    let next = rig.stopped(5);
    assert!(next["stop"].as_u64() > stop["stop"].as_u64());
    rig.ok("detach", json!({}));
}

#[test]
fn t19_detach_resumes_stop_cancels_and_idle_detaches() {
    // detach: the script finishes.
    let mut rig = Rig::new();
    rig.start("local a = 1\ngetgenv().t19 = a + 1\n", json!({"breakpoints":[bp(1, 2)]}));
    rig.stopped(5);
    rig.ok("detach", json!({}));
    assert!(rig.events.iter().any(|e| e["type"] == "continued" && e["by"] == "detach"));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t19"), json!(2.0));
    rig.off_state();
    // stop: the paused root never reaches its next line.
    let mut rig = Rig::new();
    rig.start("local a = 1\ngetgenv().t19s = a + 1\n", json!({"breakpoints":[bp(1, 2)]}));
    rig.stopped(5);
    rig.ok("stop", json!({}));
    let ended = rig.until(2, |e| e["type"] == "terminated").unwrap();
    assert_eq!(ended["reason"], "stopped");
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t19s"), Value::Null);
    rig.off_state();
    // idle: no command for the limit.
    std::env::set_var("ROVE_DEBUG_IDLE_MS", "200");
    let mut rig = Rig::new();
    rig.start("local a = 1\ngetgenv().t19i = a + 1\n", json!({"breakpoints":[bp(1, 2)]}));
    rig.stopped(5);
    std::thread::sleep(Duration::from_millis(300));
    let ended = rig.until(3, |e| e["type"] == "terminated");
    std::env::remove_var("ROVE_DEBUG_IDLE_MS");
    assert_eq!(ended.unwrap()["reason"], "idle");
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t19i"), json!(2.0));
    rig.off_state();
}

#[test]
fn t20_the_session_ending_while_paused_ends_the_run() {
    let mut rig = Rig::new();
    rig.start("local a = 1\nlocal b = 2\n", json!({"breakpoints":[bp(1, 2)]}));
    rig.stopped(5);
    assert!(probe::is_active());
    rig.vm.close();
    rig.live.end_session();
    rig.collect();
    let ended = rig.events.iter().find(|e| e["type"] == "terminated").cloned().expect("terminated");
    assert_eq!(ended["reason"], "session_ended");
    assert!(!probe::is_active());
    // A new VM on this thread starts clean.
    let mut next = Rig::new();
    next.off_state();
    next.start("getgenv().t20 = 1\n", json!({}));
    let started = next.until(2, |e| e["type"] == "started");
    assert!(started.is_some());
    next.ok("detach", json!({}));
}

#[test]
fn t21_a_paused_coroutine_resumed_by_the_script_moves_on_once() {
    let mut rig = Rig::new();
    let source = "getgenv().t21 = {}
local co = coroutine.create(function()
  local a = 1
  a += 1
  coroutine.yield(a)
  return 'done'
end)
task.delay(0.05, function()
  table.insert(getgenv().t21, 'other ' .. tostring(select(2, coroutine.resume(co))))
end)
local ok, v = coroutine.resume(co)
table.insert(getgenv().t21, 'main ' .. tostring(ok) .. ' ' .. tostring(v))
";
    rig.start(source, json!({"breakpoints":[bp(1, 4)]}));
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 4);
    // The delayed thread resumes the paused coroutine itself.
    let moved = rig.until_wall(3000, |e| e["type"] == "continued" && e["by"] == "script").expect("continued by script");
    assert_eq!(moved["thread"], stop["thread"]);
    for _ in 0..5 {
        rig.frame();
    }
    let got = rig.exec("return table.concat(getgenv().t21, ';')")["values"][0].clone();
    // The coroutine ran once from its stop: the other thread got its yield,
    // and main's resume returned without resuming it again.
    assert_eq!(got, json!("other 2;main true nil"));
    assert_eq!(rig.cmd("resume", json!({"thread":stop["thread"],"mode":"continue"})), Err("not paused".into()));
    rig.ok("detach", json!({}));
}

/// What a game script sees of its own execution (DESIGN 5.3).
const PROBE: &str = r##"local out = ...
local function rec(k, v) out[#out + 1] = k .. "=" .. tostring(v) end
local function inner(depth)
  for lvl = 1, 3 do
    local s, l, n, a = debug.info(lvl, "sln" .. "a")
    rec("info" .. lvl, tostring(s) .. ":" .. tostring(l) .. ":" .. tostring(n) .. ":" .. tostring(a))
  end
  rec("tb", debug.traceback())
  rec("e1", select(2, pcall(error, {})) ~= nil)
  rec("e2", select(2, pcall(error, "x")))
  rec("e3", select(2, pcall(function() local z = nil; return z.y end)))
  rec("fenv", getfenv(1) == getfenv(0))
  rec("script", typeof(getfenv(1).script))
  local co = coroutine.create(function(...)
    rec("yieldable", coroutine.isyieldable())
    rec("sel", select("#", ...))
    rec("coinfo", debug.info(1, "sl"))
    coroutine.yield()
  end)
  coroutine.resume(co, 1, nil, 3)
  rec("costatus", coroutine.status(co))
  rec("wrap", select("#", coroutine.wrap(function(...) return ... end)(1, nil, nil)))
  local n = 0
  for _ in pairs(getfenv(0)) do n += 1 end
  rec("envkeys", n)
  rec("identity", typeof(getidentity) == "function")
  rec("mainyield", coroutine.isyieldable())
end
inner(1)
local beats = 0
local conn = game:GetService("RunService").Heartbeat:Connect(function() beats += 1 end)
for _ = 1, 5 do game:GetService("RunService").Heartbeat:Wait() end
conn:Disconnect()
out[#out + 1] = "beats>0=" .. tostring(beats > 0)
"##;

#[test]
fn t2_game_scripts_see_the_same_thing_off_attached_paused_and_after() {
    let mut rig = Rig::new();
    // An executor run first, as in a session (it gives globals a `script`).
    rig.exec("return 1");
    let off = rig.game_script(PROBE, None, 30);
    assert!(off.len() > 10, "{off:?}");
    assert!(off.iter().any(|r| r == "beats>0=true"), "{off:?}");
    // Executor-visible globals before.
    let keys = "local t = {} for k in pairs(getgenv()) do t[#t+1] = tostring(k) end for k in pairs(_G) do t[#t+1] = '_G.' .. tostring(k) end for k in pairs(shared) do t[#t+1] = 's.' .. tostring(k) end table.sort(t) return table.concat(t, ',')";
    let before = rig.exec(keys)["values"][0].clone();
    let registry = "local n = 0 for k in pairs(getreg()) do if type(k) ~= 'number' then n += 1 end end return #getreg() .. '/' .. n";
    let registry_before = rig.exec(registry)["values"][0].clone();
    rig.start("local a = 1\nlocal b = 2\n", json!({"breakpoints":[bp(1, 2)]}));
    rig.stopped(5);
    let paused = rig.game_script(PROBE, None, 30);
    assert_eq!(off, paused, "a game script saw the debugger");
    let during = rig.exec(keys)["values"][0].clone();
    assert_eq!(before, during, "the debugger added a global");
    rig.ok("detach", json!({}));
    let after = rig.game_script(PROBE, None, 30);
    assert_eq!(off, after);
    assert_eq!(rig.exec(keys)["values"][0], before);
    // The registry is as it was (no slot or key left behind).
    assert_eq!(rig.exec(registry)["values"][0], registry_before);
}

#[test]
fn t3_a_user_closure_called_from_a_game_thread_never_stops() {
    let mut rig = Rig::new();
    let source = "userfn = function(x)
  local y = x * 2
  return y
end
getgenv().t3 = userfn(1)
";
    rig.start(source, json!({"breakpoints":[bp(1, 3)]}));
    // The user's own call stops.
    let stop = rig.stopped(5);
    rig.resume(&stop, "continue");
    for _ in 0..3 {
        rig.frame();
    }
    rig.events.clear();
    let probe = r#"local out, f = ...
out[1] = tostring(f(21))
out[2] = tostring(select(2, debug.info(1, "sl")))
"#;
    let rows = rig.game_script(probe, Some("userfn"), 3);
    assert_eq!(rows, ["42", "3"]);
    assert!(!rig.events.iter().any(|e| e["type"] == "stopped"), "{:?}", rig.events);
    assert!(rig.events.iter().any(|e| e["type"] == "skipped" && e["why"] == "game_thread"), "{:?}", rig.events);
    rig.ok("detach", json!({}));
}

#[test]
fn t4_a_paused_script_holds_up_nothing_else() {
    let mut rig = Rig::new();
    rig.start("local a = 1\nlocal b = 2\n", json!({"breakpoints":[bp(1, 2)]}));
    rig.stopped(5);
    let probe = r#"local out = ...
local beats = 0
game:GetService("RunService").Heartbeat:Connect(function() beats += 1 out[1] = tostring(beats) end)
"#;
    let frames = 60;
    let rows = rig.game_script(probe, None, frames);
    let beats: usize = rows[0].parse().unwrap();
    assert!(beats as f64 >= 0.9 * frames as f64, "{beats} beats in {frames} frames");
    // Another executor job runs and finishes.
    assert_eq!(rig.exec("task.wait() return 'ran'")["values"], json!(["ran"]));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.exec("return 1 + 1")["values"], json!([2.0]));
    let threads = rig.ok("threads", json!({}));
    assert_eq!(threads["threads"][0]["state"], "paused");
    rig.ok("detach", json!({}));
}

#[test]
fn t22_a_plain_execute_is_unchanged_and_starts_nothing() {
    let mut rig = Rig::new();
    let source = "local s, l, n = debug.info(1, 'sln') return s .. ':' .. l .. ':' .. tostring(n), debug.traceback(), select(2, pcall(error, 'x'))";
    let first = rig.exec(source);
    rig.off_state();
    rig.start("local a = 1\n", json!({}));
    rig.until(3, |e| e["type"] == "started").unwrap();
    // A plain execute during a run is the same as without one.
    let during = rig.exec(source);
    rig.ok("detach", json!({}));
    let after = rig.exec(source);
    assert_eq!(first["values"], during["values"]);
    assert_eq!(first["values"], after["values"]);
    assert!(rig.events.iter().all(|e| e["run"] == RUN), "{:?}", rig.events);
}

#[test]
fn starting_refusals_and_compile_errors() {
    let mut rig = Rig::new();
    rig.start("local a = \n", json!({"run":"rbad000000001"}));
    let failed = rig.until(2, |e| e["type"] == "start_failed").expect("start_failed");
    assert_eq!(failed["error"], "compile");
    assert!(failed["line"] == 1 || failed["line"] == 2, "{failed}");
    rig.off_state();
    rig.start("task.wait(5)\n", json!({}));
    rig.until(2, |e| e["type"] == "started").unwrap();
    rig.start("return 1\n", json!({"run":"rsecond000001"}));
    let busy = rig.until(2, |e| e["type"] == "start_failed").unwrap();
    assert_eq!((busy["run"].as_str(), busy["message"].as_str()), (Some("rsecond000001"), Some("busy")));
    assert_eq!(rig.cmd("pause", json!({"run":"rnope"})), Err("run not found".into()));
    let runs = rig.ok("runs", json!({}));
    assert_eq!(runs["runs"][0]["run"], RUN);
    let status = rig.live.capabilities();
    assert_eq!(status["debug"], true);
    rig.ok("stop", json!({}));
    rig.off_state();
}

#[test]
fn stop_on_entry_pauses_before_the_first_line() {
    let mut rig = Rig::new();
    rig.start("getgenv().entry = 1\ngetgenv().entry = 2\n", json!({"stop_on_entry":true}));
    let stop = rig.stopped(5);
    assert_eq!((stop["reason"].as_str(), stopped_line(&stop)), (Some("entry"), 1));
    assert_eq!(rig.global("entry"), Value::Null);
    rig.resume(&stop, "over");
    let stop = rig.stopped(5);
    assert_eq!(stopped_line(&stop), 2);
    assert_eq!(rig.global("entry"), json!(1.0));
    rig.ok("detach", json!({}));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("entry"), json!(2.0));
}

#[test]
fn t4b_a_paused_frame_callback_does_not_hold_up_the_next_frames() {
    let mut rig = Rig::new();
    let source = "getgenv().t4b = 0
local conn
conn = game:GetService('RunService').Heartbeat:Connect(function()
  conn:Disconnect()
  getgenv().t4b += 1
end)
";
    rig.start(source, json!({"breakpoints":[bp(1, 5)]}));
    let stop = rig.stopped(5);
    let probe = r#"local out = ...
local beats = 0
game:GetService("RunService").Heartbeat:Connect(function() beats += 1 out[1] = tostring(beats) end)
"#;
    let frames = 30;
    let rows = rig.game_script(probe, None, frames);
    let beats: usize = rows.first().and_then(|r| r.parse().ok()).unwrap_or(0);
    assert!(beats as f64 >= 0.9 * frames as f64, "{beats} beats in {frames} frames");
    assert_eq!(rig.global("t4b"), json!(0.0));
    rig.resume(&stop, "continue");
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("t4b"), json!(1.0));
    rig.ok("detach", json!({}));
}

#[test]
fn review_r1_a_native_tostring_a_script_planted_never_runs() {
    let mut rig = Rig::new();
    let source = r#"local p = newproxy(true)
getmetatable(p).__tostring = coroutine.wrap(function() getgenv().r1ran = true end)
local holder = {p}
getgenv().r1 = true
"#;
    rig.start(source, json!({"breakpoints":[bp(1, 4)]}));
    let stop = rig.stopped(5);
    let locals = rig.locals(&stop);
    let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":0});
    let scopes = rig.ok("scopes", json!({"frame":frame}));
    let r = scopes["scopes"][0]["ref"].clone();
    let kids = rig.ok("children", json!({"ref":r}))["children"].as_array().unwrap().clone();
    let holder = kids.iter().find(|v| v["name"] == "holder").unwrap().clone();
    let _ = rig.ok("children", json!({"ref":holder["ref"]}));
    rig.resume(&stop, "continue");
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("r1"), json!(true));
    assert_eq!(rig.global("r1ran"), json!(null), "{locals:?}");
    rig.ok("detach", json!({}));
}

#[test]
fn review_r2_a_spawned_function_counts_one_hit_per_pass() {
    let source = "task.spawn(function()\n  getgenv().r2 = (getgenv().r2 or 0) + 1\nend)\ngetgenv().r2done = true\n";
    let mut rig = Rig::new();
    rig.start(source, json!({"breakpoints":[{"bp":1,"line":2,"enabled":true,"hit":"1"}]}));
    let stop = rig.until(10, |e| e["type"] == "stopped");
    let all = rig.events.clone();
    assert!(stop.is_some(), "no stop for hit 1; events {all:?}");
    let stop = stop.unwrap();
    rig.resume(&stop, "continue");
    for _ in 0..5 {
        rig.frame();
    }
    assert_eq!(rig.global("r2"), json!(1.0));
    rig.ok("detach", json!({}));
    let mut rig = Rig::new();
    rig.start(source, json!({"breakpoints":[{"bp":1,"line":2,"enabled":true,"log":"pass"}]}));
    for _ in 0..5 {
        rig.frame();
    }
    let logs = rig.events.iter().filter(|e| e["type"] == "log").count();
    assert_eq!(logs, 1, "{:?}", rig.events);
    rig.ok("detach", json!({}));
}

#[test]
fn review_r3_caught_error_snapshots_are_bounded() {
    let mut rig = Rig::new();
    let source = "for i = 1, 200 do\n  task.spawn(function() pcall(error, 'x') end)\nend\ngetgenv().r3 = true\n";
    rig.start(source, json!({"pause_on":{"uncaught":true,"caught":true}}));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("r3"), json!(true));
    let caught = rig.events.iter().filter(|e| e["type"] == "caught").count();
    assert!((1..=20).contains(&caught), "{caught} caught snapshots");
    rig.ok("detach", json!({}));
}

#[test]
fn e2e_e1_post_mortem_locals_of_a_vm_raised_error_are_the_frames_own() {
    // The VM raises the error inside the script's own frame (no error() frame above it): the dead
    // thread's top sits inside that frame's registers. The snapshot must not push over them.
    let source = "local a = 7\nlocal t = {x = 1}\nlocal total = 6\nlocal bad = nil\nprint(bad.field)\n";
    let mut rig = Rig::new();
    rig.start(source, json!({"pause_on":{"uncaught":true}}));
    let stop = rig.stopped(5);
    assert_eq!((stop["reason"].as_str(), stopped_line(&stop)), (Some("exception"), 5), "{stop}");
    let locals = rig.locals(&stop);
    for want in [("a", "7"), ("total", "6"), ("bad", "nil")] {
        assert!(locals.contains(&(want.0.into(), want.1.into())), "{want:?} in {locals:?}");
    }
    let t = locals.iter().find(|(n, _)| n == "t").map(|(_, v)| v.clone()).unwrap_or_default();
    assert!(t.contains("1 entr"), "t = {t}");
    let frame = json!({"stop":stop["stop"],"thread":stop["thread"],"level":0});
    let w = rig.ok("eval", json!({"frame":frame,"expr":"total * 10 + a","context":"watch"}));
    assert_eq!(w["result"]["value"], "67", "{w}");
    // The main thread is over: the run says idle (handlers could still stop), not running.
    assert!(rig.until(5, |e| e["type"] == "state" && e["state"] == "idle").is_some(), "{:?}", rig.events);
    assert_eq!(rig.ok("runs", json!({}))["runs"][0]["state"], "idle");
    rig.ok("detach", json!({}));
}

#[test]
fn e2e_e2_caught_snapshot_locals_of_a_vm_raised_error_are_the_frames_own() {
    let source = "local ok = pcall(function()\n  local k = 41\n  local z = nil\n  return z.y\nend)\ngetgenv().e2 = ok\n";
    let mut rig = Rig::new();
    rig.start(source, json!({"pause_on":{"uncaught":true,"caught":true}}));
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(rig.global("e2"), json!(false));
    let caught = rig.events.iter().find(|e| e["type"] == "caught").cloned().unwrap_or_else(|| panic!("{:?}", rig.events));
    let snap = &caught["snapshot"];
    let level = snap["frames"].as_array().unwrap().iter().position(|f| f["source"] == "script").unwrap();
    let frame = json!({"stop":snap["stop"],"thread":caught["thread"],"level":level});
    let locals = rig.vars_of(frame, "Locals");
    assert!(locals.contains(&("k".into(), "41".into())) && locals.contains(&("z".into(), "nil".into())), "{locals:?}");
    rig.ok("detach", json!({}));
}
