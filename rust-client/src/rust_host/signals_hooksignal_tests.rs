//! `hooksignal` / `restoresignal`: a hook stands in for each of a signal's
//! connections when it fires, with a `PreservedInfo` first argument whose
//! `Connection`/`Index`/`Function` line up with `getconnections`. These tests
//! drive the real signal hub + scheduler, firing through both the engine-event
//! path (`fire`) and the executor `firesignal` global.
use super::*;
use crate::rust_host::{
    errors,
    scheduler::{self, Scheduler},
    world::{World, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::json;
use std::time::{Duration, Instant};

fn fixture() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let snapshot = json!({"version":1,"sequence":0,"nodes":[]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    errors::install(&lua).unwrap();
    install(&lua, &world).unwrap();
    (lua, world, sched)
}

/// Run the scheduler until its queue drains (queued hook/callback coroutines).
fn drain(lua: &Lua, sched: &scheduler::SchedulerRef) {
    for _ in 0..64 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        if report.resumed == 0 {
            break;
        }
    }
}

/// Install a signal under a global name on instance `inst`/event `Event`.
fn put_signal(lua: &Lua, world: &WorldRef, global: &str) {
    lua.globals()
        .set(global, signal(lua, world, "inst", "Event").unwrap())
        .unwrap();
}

#[test]
fn hook_replaces_each_connection_dispatch_with_ascending_index() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.log = {}
        _G.cb_a = function(...) table.insert(_G.log, {"a", ...}) end
        _G.cb_b = function(...) table.insert(_G.log, {"b", ...}) end
        sig:Connect(_G.cb_a)   -- connection 1 (oldest)
        sig:Connect(_G.cb_b)   -- connection 2 (newest)
        _G.hooklog = {}
        hooksignal(sig, function(info, ...)
            table.insert(_G.hooklog, {index = info.Index, fn = info.Function, args = {...}})
        end)
    "#,
    )
    .exec()?;
    // Engine-event path.
    fire(&lua, &world, "inst", "Event", MultiValue::from_vec(vec![Value::Integer(7)]))?;
    drain(&lua, &sched);
    lua.load(
        r#"
        assert(#_G.log == 0, "hook that never calls Function suppresses the original")
        assert(#_G.hooklog == 2, "hook runs once per connection, got " .. #_G.hooklog)
        -- Newest connection first, like Roblox dispatch: Index counts up in
        -- getconnections order (newest = index 1).
        assert(_G.hooklog[1].index == 1, "first hook index")
        assert(_G.hooklog[2].index == 2, "second hook index")
        assert(_G.hooklog[1].fn == _G.cb_b, "index 1 is the newest connection")
        assert(_G.hooklog[2].fn == _G.cb_a, "index 2 is the oldest connection")
        assert(_G.hooklog[1].args[1] == 7 and _G.hooklog[2].args[1] == 7, "fire args forwarded")
        -- PreservedInfo.Function must equal getconnections(sig)[Index].Function.
        local conns = getconnections(sig)
        assert(conns[1].Function == _G.hooklog[1].fn, "Connection[1].Function matches Index 1")
        assert(conns[2].Function == _G.hooklog[2].fn, "Connection[2].Function matches Index 2")
    "#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn hook_proxies_original_when_it_calls_the_connection_function() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.ran = {}
        sig:Connect(function(x) table.insert(_G.ran, x * 2) end)
        hooksignal(sig, function(info, ...)
            -- Proxy: run the original via Connection.Function.
            return info.Connection.Function(...)
        end)
    "#,
    )
    .exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::from_vec(vec![Value::Integer(5)]))?;
    drain(&lua, &sched);
    lua.load(r#"assert(#_G.ran == 1 and _G.ran[1] == 10, "original ran via proxy")"#)
        .exec()?;
    Ok(())
}

#[test]
fn firesignal_global_on_a_hooked_signal_invokes_the_hook() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.hits = 0
        sig:Connect(function() end)
        hooksignal(sig, function(info) _G.hits = _G.hits + 1 end)
        firesignal(sig, "ignored")
    "#,
    )
    .exec()?;
    drain(&lua, &sched);
    lua.load(r#"assert(_G.hits == 1, "firesignal routed through the hook")"#)
        .exec()?;
    Ok(())
}

#[test]
fn waiters_are_not_hooked_and_still_resume() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.woke = nil
        _G.hooked = 0
        task.spawn(function() _G.woke = sig:Wait() end)
        hooksignal(sig, function(info) _G.hooked = _G.hooked + 1 end)
    "#,
    )
    .exec()?;
    drain(&lua, &sched);
    fire(&lua, &world, "inst", "Event", MultiValue::from_vec(vec![Value::Integer(42)]))?;
    drain(&lua, &sched);
    lua.load(
        r#"
        assert(_G.woke == 42, "a Wait()ing thread still resumes with the fire args")
        assert(_G.hooked == 0, "waiters are never hooked")
    "#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn connections_after_hook_are_intercepted_and_restoresignal_reverts() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.hooked = 0
        _G.direct = 0
        hooksignal(sig, function() _G.hooked = _G.hooked + 1 end)
        -- Connected AFTER the hook: still intercepted.
        sig:Connect(function() _G.direct = _G.direct + 1 end)
    "#,
    )
    .exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::new())?;
    drain(&lua, &sched);
    lua.load(r#"assert(_G.hooked == 1 and _G.direct == 0, "late connection intercepted")"#)
        .exec()?;
    lua.load(r#"restoresignal(sig)"#).exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::new())?;
    drain(&lua, &sched);
    lua.load(
        r#"assert(_G.hooked == 1 and _G.direct == 1, "restoresignal fully reverts to the original")"#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn rehooking_replaces_the_previous_hook() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.first = 0
        _G.second = 0
        sig:Connect(function() end)
        hooksignal(sig, function() _G.first = _G.first + 1 end)
        hooksignal(sig, function() _G.second = _G.second + 1 end)
    "#,
    )
    .exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::new())?;
    drain(&lua, &sched);
    lua.load(r#"assert(_G.first == 0 and _G.second == 1, "re-hook replaces, one call per connection")"#)
        .exec()?;
    Ok(())
}

#[test]
fn restoresignal_on_never_hooked_is_a_noop() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.ran = 0
        sig:Connect(function() _G.ran = _G.ran + 1 end)
        -- No error, returns nil.
        assert(restoresignal(sig) == nil)
    "#,
    )
    .exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::new())?;
    drain(&lua, &sched);
    lua.load(r#"assert(_G.ran == 1, "a never-hooked signal still dispatches normally")"#)
        .exec()?;
    Ok(())
}

#[test]
fn hooksignal_argument_errors_match_the_named_shape() -> mlua::Result<()> {
    let (lua, world, _sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        local ok, err = pcall(function() return hooksignal(nil, function() end) end)
        assert(not ok and tostring(err):find("invalid argument #1 to 'hooksignal' %(RBXScriptSignal expected, got nil%)"), tostring(err))
        local ok2, err2 = pcall(function() return hooksignal(sig, 5) end)
        assert(not ok2 and tostring(err2):find("invalid argument #2 to 'hooksignal' %(function expected, got number%)"), tostring(err2))
        local ok3, err3 = pcall(function() return restoresignal(42) end)
        assert(not ok3 and tostring(err3):find("invalid argument #1 to 'restoresignal' %(RBXScriptSignal expected, got number%)"), tostring(err3))
    "#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn isexecutorclosure_classifies_the_hook_globals() -> mlua::Result<()> {
    let (lua, _world, _sched) = fixture();
    // closures::install provides isexecutorclosure; it must be present for this
    // assertion, so install it on top of the signal hub.
    super::super::closures::install(&lua)?;
    lua.load(
        r#"
        assert(isexecutorclosure(hooksignal), "hooksignal is an executor closure")
        assert(isexecutorclosure(restoresignal), "restoresignal is an executor closure")
    "#,
    )
    .exec()?;
    Ok(())
}

// --- fidelity probes (independent verification against the sUNC contract) ---

/// PreservedInfo.Connection must expose the full getconnections Connection shape
/// (Enabled, ForeignState, LuaConnection, Function, Thread, Connected) and every
/// field must equal getconnections(sig)[Index].<field>. Contract: PreservedInfo
/// = { Connection, Index } with Connection the same shape getconnections returns.
#[test]
fn probe_preserved_info_connection_full_shape_matches_getconnections() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        _G.cap = nil
        _G.cb = function() end
        sig:Connect(_G.cb)
        hooksignal(sig, function(info, ...)
            local c = info.Connection
            _G.cap = {
                Index = info.Index,
                InfoFunction = info.Function,
                Connected = c.Connected,
                Enabled = c.Enabled,
                ForeignState = c.ForeignState,
                LuaConnection = c.LuaConnection,
                Function = c.Function,
                Thread = c.Thread,
                tostr = tostring(c),
                fntype = typeof(c.Function),
            }
        end)
    "#,
    )
    .exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::new())?;
    drain(&lua, &sched);
    lua.load(
        r#"
        local cap = _G.cap
        assert(cap ~= nil, "hook ran")
        local gc = getconnections(sig)[cap.Index]
        assert(gc ~= nil, "getconnections has the same Index")
        assert(cap.InfoFunction == _G.cb, "PreservedInfo.Function is the connected callback")
        assert(cap.Function == _G.cb, "Connection.Function is the connected callback")
        assert(cap.Function == gc.Function, "Connection.Function matches getconnections")
        assert(cap.Connected == gc.Connected and cap.Connected == true, "Connected matches, got " .. tostring(cap.Connected))
        assert(cap.Enabled == gc.Enabled and cap.Enabled == true, "Enabled matches, got " .. tostring(cap.Enabled))
        assert(cap.ForeignState == gc.ForeignState and cap.ForeignState == false, "ForeignState matches, got " .. tostring(cap.ForeignState))
        assert(cap.LuaConnection == gc.LuaConnection and cap.LuaConnection == true, "LuaConnection matches, got " .. tostring(cap.LuaConnection))
        assert(cap.Thread == gc.Thread, "Thread field matches getconnections")
        assert(cap.tostr == "Connection", "tostring is 'Connection', got " .. tostring(cap.tostr))
    "#,
    )
    .exec()?;
    Ok(())
}

/// Destroying an instance must drop a `hooksignal` interposer on it even when
/// the signal has no connection/waiter record -- a hook set before any Connect
/// (the supported "intercept connections added later" case) never registers the
/// signal's name in `keyed_instances`, so the destroy sweep must reach it or the
/// hook (and its SignalKey) leak for good.
#[test]
fn destroy_drops_a_hook_set_before_any_connect() -> mlua::Result<()> {
    let (lua, world, _sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(r#"hooksignal(sig, function() end)"#).exec()?;
    let hub = app_hub(&lua)?;
    let world_id = world_key(&world);
    assert!(
        hub.borrow()
            .hook_for(&SignalKeyRef(world_id, "inst", "Event"))
            .is_some(),
        "hook installed before any Connect"
    );
    // Destroy the instance.
    cleanup_instance(&lua, &world, "inst")?;
    assert!(
        hub.borrow().signal_hooks.is_empty(),
        "destroy swept the hooksignal interposer (no leak across destroys)"
    );
    Ok(())
}

/// The same leak also appears after connect-then-full-disconnect: the full
/// disconnect unindexes the signal's name from `keyed_instances` while the hook
/// stays, so a later destroy finds no `keyed_instances` entry to visit. The
/// sweep must still remove the hook.
#[test]
fn destroy_drops_a_hook_that_outlived_a_full_disconnect() -> mlua::Result<()> {
    let (lua, world, _sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        local c = sig:Connect(function() end)
        hooksignal(sig, function() end)
        c:Disconnect()   -- removes the last record; unindexes the name
    "#,
    )
    .exec()?;
    let hub = app_hub(&lua)?;
    let world_id = world_key(&world);
    assert!(
        hub.borrow()
            .hook_for(&SignalKeyRef(world_id, "inst", "Event"))
            .is_some(),
        "hook survives a full disconnect"
    );
    cleanup_instance(&lua, &world, "inst")?;
    assert!(
        hub.borrow().signal_hooks.is_empty(),
        "destroy swept the hook even with no surviving connection record"
    );
    Ok(())
}

/// Disabling a connection through PreservedInfo.Connection.Enabled must take
/// effect: a hook that proxies Connection.Function should still fire (the hook
/// stands in for dispatch), but getconnections must report Enabled=false after.
#[test]
fn probe_preserved_info_connection_enabled_is_writable() -> mlua::Result<()> {
    let (lua, world, sched) = fixture();
    put_signal(&lua, &world, "sig");
    lua.load(
        r#"
        sig:Connect(function() end)
        _G.before, _G.after = nil, nil
        hooksignal(sig, function(info)
            _G.before = info.Connection.Enabled
            info.Connection.Enabled = false
            _G.after = info.Connection.Enabled
        end)
    "#,
    )
    .exec()?;
    fire(&lua, &world, "inst", "Event", MultiValue::new())?;
    drain(&lua, &sched);
    lua.load(
        r#"
        assert(_G.before == true, "connection started enabled")
        assert(_G.after == false, "Connection.Enabled is writable through PreservedInfo")
        assert(getconnections(sig)[1].Enabled == false, "disable persisted to getconnections")
    "#,
    )
    .exec()?;
    Ok(())
}
