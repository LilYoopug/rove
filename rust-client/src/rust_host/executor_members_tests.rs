//! The DataModel members Rove adds for the executor (game.GetObjects,
//! game:HttpGet, game:HttpPost) are not there for game scripts. A real 0.751
//! client answers a LocalScript `GetObjects is not a valid member of DataModel
//! "Ugc"`, and Jailbreak's anticheat reports a client whose scripts can index
//! it (`pcall(function() local _ = game.GetObjects end)` succeeding). The same
//! holds in the callbacks a game script sets (OnClientInvoke runs as the
//! script), and for the DataModel methods only Studio has.
use super::{
    scheduler::{self, Scheduler, SchedulerRef, TaskPolicy},
    world::{World, WorldRef},
};
use mlua::{Function, Lua, MultiValue, Table, Value};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn setup() -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","Players":"players"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"Ugc","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true}
    ]});
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

fn finish(lua: &Lua, sched: &SchedulerRef) {
    for _ in 0..20 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua.globals().get::<bool>("__done").unwrap() {
            return;
        }
    }
    panic!("task did not finish");
}

/// Runs `source` as a game script does: owned by a script, at identity 2, in
/// the game's environment.
fn run_game_script(lua: &Lua, sched: &SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let renv: Table = lua.load("return getrenv()").eval().unwrap();
    // The game's environment has no setthreadidentity: the script gets the
    // executor's as an argument, to start where a game script starts.
    let set_identity: Function = lua.globals().get("setthreadidentity").unwrap();
    let done = lua.create_function(|lua, ()| lua.globals().set("__done", true)).unwrap();
    let source = format!("local setthreadidentity, done = ...\nsetthreadidentity(2)\n{source}\ndone()");
    let f = lua
        .load(&source)
        .set_name("=Players.LocalPlayer.PlayerScripts.LocalScript")
        .set_environment(renv)
        .into_function()
        .unwrap();
    let args = MultiValue::from_vec(vec![Value::Function(set_identity), Value::Function(done)]);
    scheduler::enqueue_owned(lua, f, args, "script:local-test".into()).unwrap();
    finish(lua, sched);
}

fn run_executor(lua: &Lua, sched: &SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let f = lua.load(format!("{source}\n__done = true")).into_function().unwrap();
    scheduler::enqueue_with_policy(lua, f, MultiValue::new(), TaskPolicy::default()).unwrap();
    finish(lua, sched);
}

const GAME_SCRIPT_CHECKS: &str = r#"
    local function why(f) local ok, e = pcall(f) assert(not ok, "no error") return tostring(e) end
    local function check()
        -- Jailbreak's check, verbatim.
        local success = pcall(function() local _getObjects = game.GetObjects end)
        assert(not success, "game.GetObjects indexable")
        assert(why(function() return game.GetObjects end) == 'GetObjects is not a valid member of DataModel "Ugc"',
            why(function() return game.GetObjects end))
        assert(why(function() return game:GetObjects("rbxassetid://1") end) == 'GetObjects is not a valid member of DataModel "Ugc"')
        for _, name in {"HttpGet", "HttpPost"} do
            local e = why(function() return game[name] end)
            assert(e == name .. ' is not a valid member of DataModel "Ugc"', e)
        end
        assert(why(function() return game:HttpGet("https://example.com") end) == 'HttpGet is not a valid member of DataModel "Ugc"')
        -- The DataModel's own members: readable, not callable by a game script.
        for _, name in {"HttpGetAsync", "HttpPostAsync"} do
            local f = game[name]
            assert(type(f) == "function", name)
            local e = why(function() return f(game, "https://example.com", "") end)
            assert(e == "The current thread cannot call '" .. name .. "' (lacking capability RobloxScript)", e)
            assert(why(function() return game[name](game, "https://example.com") end) == e)
        end
    end
    check()
    -- The origin, not the identity number, decides; children inherit it.
    setthreadidentity(8)
    local ok, e = pcall(function() return game.GetObjects end)
    assert(not ok and tostring(e) == 'GetObjects is not a valid member of DataModel "Ugc"', tostring(e))
    setthreadidentity(2)
    local child_done = false
    task.spawn(function() check() child_done = true end)
    assert(child_done)
    local co = coroutine.create(check)
    assert(coroutine.resume(co))
"#;

#[test]
fn game_scripts_do_not_see_the_executor_data_model_members() {
    let (lua, _ctx, sched) = setup();
    run_game_script(&lua, &sched, GAME_SCRIPT_CHECKS);
}

#[test]
fn the_executor_keeps_its_data_model_members_at_any_identity() {
    let (lua, _ctx, sched) = setup();
    // The real executor (0.751, 23 Dec 2026) hands its own thread GetObjects
    // after setthreadidentity(2) too.
    run_executor(
        &lua,
        &sched,
        r#"
        for _, identity in {8, 2} do
            setthreadidentity(identity)
            for _, name in {"GetObjects", "HttpGet", "HttpGetAsync", "HttpPost", "HttpPostAsync"} do
                local f = game[name]
                assert(type(f) == "function" and isexecutorclosure(f), name .. " at " .. identity)
            end
            assert(rawequal(game.HttpGet, game.HttpGetAsync) and rawequal(game.HttpPost, game.HttpPostAsync))
        end
        setthreadidentity(8)
    "#,
    );
}

#[test]
fn executor_and_game_script_reads_do_not_share_an_answer() {
    // A read by one kind of caller must not be remembered for the other.
    let (lua, _ctx, sched) = setup();
    for _ in 0..2 {
        run_executor(&lua, &sched, "assert(isexecutorclosure(game.GetObjects))");
        run_game_script(&lua, &sched, "assert(not pcall(function() return game.GetObjects end))");
    }
}

fn setup_with_remotes() -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","Players":"players"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"Ugc","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"function","class_name":"RemoteFunction","name":"Function","parent":"ws","properties":{},"server_owned":true},
        {"id":"event","class_name":"RemoteEvent","name":"Event","parent":"ws","properties":{},"server_owned":true}
    ]});
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

/// Starts `source` the way the lifecycle starts a LocalScript: owned by the
/// script, with its own environment (over the game's) as the thread's
/// globals. The script's first argument is `report(name, ...)`, which stores
/// what a check saw in `__seen[name]`.
fn start_game_script(lua: &Lua, sched: &SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    lua.globals().set("__seen", lua.create_table().unwrap()).unwrap();
    let env: Table = lua
        .load("return setmetatable({}, {__index = getrenv()})")
        .eval()
        .unwrap();
    let report = lua
        .create_function(|lua, (name, seen): (String, Value)| {
            lua.globals().get::<Table>("__seen")?.set(name, seen)
        })
        .unwrap();
    let done = lua.create_function(|lua, ()| lua.globals().set("__done", true)).unwrap();
    let f = lua
        .load(format!("local report, done = ...\n{source}\ndone()"))
        .set_name("=Players.LocalPlayer.PlayerScripts.LocalScript")
        .set_environment(env.clone())
        .into_function()
        .unwrap();
    let args = MultiValue::from_vec(vec![Value::Function(report), Value::Function(done)]);
    let thread = scheduler::enqueue_owned(lua, f, args, "script:local-test".into()).unwrap();
    super::source_helpers::set_thread_environment(lua, &thread, env).unwrap();
    finish(lua, sched);
}

fn deliver_server_traffic(lua: &Lua, ctx: &WorldRef, sched: &SchedulerRef) -> Vec<serde_json::Value> {
    super::remotes::fire_client_event(lua, ctx, "event", &json!([])).unwrap();
    super::remotes::queue_client_invocation(lua, ctx, "function", 7, json!([])).unwrap();
    super::remotes::dispatch_client_invocations(lua, ctx).unwrap();
    for _ in 0..5 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    super::remotes::collect_client_invocations(lua, ctx, sched).unwrap()
}

/// What a check in a game script's callback saw: whether game.GetObjects was
/// readable, and whether the thread's globals were the script's own.
const CALLBACK_CHECK: &str = r#"
    local env = getfenv(0)
    local function seen()
        return (pcall(function() return game.GetObjects end)) and "GetObjects"
            or getfenv(0) ~= env and "other globals"
            or "engine"
    end
"#;

#[test]
fn a_game_scripts_callbacks_run_as_the_game_script() {
    // A game's checks often run in callbacks: Jailbreak's CheatCheck runs on
    // Heartbeat, and a server can ask a client to answer through its
    // OnClientInvoke. Each runs in a thread made from the one that connected
    // or set it, whoever delivers the call: the executor, or the session pump
    // for the server's requests. OnClientInvoke ran as the session pump
    // (identity 8, checkcaller() true, the executor's globals).
    let (lua, ctx, sched) = setup_with_remotes();
    start_game_script(&lua, &sched, &format!("{CALLBACK_CHECK}{}", r#"
        report("main", seen())
        local bindable = Instance.new("BindableEvent")
        bindable.Event:Connect(function() report("Event handler, fired by the executor", seen()) end)
        _G.fire = function() bindable:Fire() end
        workspace.Event.OnClientEvent:Connect(function() report("OnClientEvent", seen()) end)
        workspace.Function.OnClientInvoke = function()
            report("OnClientInvoke", seen())
            return seen()
        end
        task.defer(function() report("task.defer", seen()) end)
        task.delay(0, function() report("task.delay", seen()) end)
    "#));
    run_executor(&lua, &sched, "getrenv()._G.fire()");
    let replies = deliver_server_traffic(&lua, &ctx, &sched);
    assert_eq!(
        replies,
        vec![json!({"node":"function","request_id":7,"ok":true,"values":["engine"]})]
    );
    let seen: Table = lua.globals().get("__seen").unwrap();
    for name in ["main", "Event handler, fired by the executor", "OnClientEvent", "OnClientInvoke", "task.defer", "task.delay"] {
        assert_eq!(seen.get::<Option<String>>(name).unwrap().as_deref(), Some("engine"), "{name}");
    }
}

#[test]
fn an_executors_on_client_invoke_still_runs_as_the_executor() {
    let (lua, ctx, sched) = setup_with_remotes();
    run_executor(
        &lua,
        &sched,
        r#"workspace.Function.OnClientInvoke = function()
            return checkcaller(), isexecutorclosure(game.GetObjects), getthreadidentity()
        end"#,
    );
    let replies = deliver_server_traffic(&lua, &ctx, &sched);
    assert_eq!(
        replies,
        vec![json!({"node":"function","request_id":7,"ok":true,"values":[true, true, 8.0]})]
    );
}

/// Reads of the DataModel methods only Studio has (reflection's
/// STUDIO_ONLY_METHODS), by any caller.
const STUDIO_ONLY_CHECKS: &str = r#"
    local listed = {}
    for _, m in game:GetService("ReflectionService"):GetMethodsOfClass("DataModel") do
        listed[m.Name] = true
    end
    for _, name in {"GetObjectsAllOrNone", "GetObjectsAsync", "GetObjectsList",
        "InsertObjectsAndJoinIfLegacyAsync", "SetFastFlagForTesting", "SetFastIntForTesting",
        "SetFastStringForTesting", "SetPlaceId", "SetUniverseId"} do
        local ok, e = pcall(function() return game[name] end)
        assert(not ok and tostring(e) == name .. ' is not a valid member of DataModel "Ugc"', name .. ": " .. tostring(e))
        assert(not listed[name], name .. " is listed")
    end
    local ok, e = pcall(function() return game:GetObjectsAsync("rbxassetid://1") end)
    assert(not ok and tostring(e) == 'GetObjectsAsync is not a valid member of DataModel "Ugc"', tostring(e))
    ok, e = pcall(function() return game:SetPlaceId(1) end)
    assert(not ok and tostring(e) == 'SetPlaceId is not a valid member of DataModel "Ugc"', tostring(e))
    -- Lower-case spellings are no members either.
    ok, e = pcall(function() return game.getObjectsAsync end)
    assert(not ok and tostring(e) == 'getObjectsAsync is not a valid member of DataModel "Ugc"', tostring(e))
    -- What the client does have stays: listed and readable.
    assert(not listed.GetObjects and listed.HttpGetAsync and listed.HttpPostAsync and listed.GetJobsInfo and listed.SavePlace)
    assert(type(game.GetJobsInfo) == "function" and type(game.SavePlace) == "function")
"#;

#[test]
fn the_client_has_no_studio_only_data_model_methods() {
    // A real 0.751 client (23 Dec 2026, at identity 8 and 2): each of these
    // is "not a valid member", and its ReflectionService lists 77 DataModel
    // methods without them. Rove handed every caller a stand-in function, so
    // a check like Jailbreak's game.GetObjects one found Rove through any of
    // them; unlike GetObjects, no executor adds these.
    let (lua, _ctx, sched) = setup();
    run_executor(&lua, &sched, STUDIO_ONLY_CHECKS);
    run_game_script(&lua, &sched, STUDIO_ONLY_CHECKS);
}
