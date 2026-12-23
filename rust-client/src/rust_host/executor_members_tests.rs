//! The DataModel members Rove adds for the executor (game.GetObjects,
//! game:HttpGet, game:HttpPost) are not there for game scripts. A real 0.751
//! client answers a LocalScript `GetObjects is not a valid member of DataModel
//! "Ugc"`, and Jailbreak's anticheat reports a client whose scripts can index
//! it (`pcall(function() local _ = game.GetObjects end)` succeeding).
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
