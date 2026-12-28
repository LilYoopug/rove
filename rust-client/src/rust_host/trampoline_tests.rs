//! `trampoline_call`: call a target with a forged call stack. Both Rove's
//! `debug.getinfo` and the native `debug.info` must report the forged frame,
//! `getfenv`/identity/caller must read the forged context, and the return is
//! `(ok, ...results|error)`. The forged frames are real Luau frames; the target
//! runs INLINE on the caller's own thread, so `coroutine.running()` and thread
//! identity are the caller's, a yielding target suspends the caller the way any
//! yield does, and `debug.getinfo`/`traceback` reach the caller's real frames
//! below the forged ones. A guard forges the caller's identity/script for the
//! duration and restores it on every outcome (return, error, yield+resume).
use crate::rust_host::{
    closures,
    errors,
    scheduler::{self, Scheduler},
};
use mlua::{Lua, MultiValue};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn fixture() -> (Lua, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    errors::install(&lua).unwrap();
    closures::install(&lua).unwrap();
    (lua, sched)
}

#[test]
fn getinfo_inside_target_reports_the_forged_frame() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target()
            local i = debug.getinfo(1)
            return i.source, i.short_src, i.currentline, i.name, i.numparams, i.is_vararg
        end
        local ok, src, short, line, name, np, va = trampoline_call(target, {
            { source = "=forged_src", currentLine = 123, name = "forgedName", numparams = 2, is_vararg = false },
        })
        assert(ok == true, "ok is true")
        assert(src == "=forged_src", "forged source, got " .. tostring(src))
        assert(short == "forged_src", "forged short_src, got " .. tostring(short))
        assert(line == 123, "forged current line, got " .. tostring(line))
        assert(name == "forgedName", "forged name, got " .. tostring(name))
        assert(np == 2, "forged numparams, got " .. tostring(np))
        assert(va == 0, "forged is_vararg false, got " .. tostring(va))
    "#,
    )
    .exec()
}

#[test]
fn native_debug_info_agrees_with_the_forged_frame() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // debug.info is the native Luau function; it must see the same forged frame.
    lua.load(
        r#"
        local function target()
            local s = debug.info(1, "s")
            local l = debug.info(1, "l")
            local n = debug.info(1, "n")
            local np, va = debug.info(1, "a")
            return s, l, n, np, va
        end
        local ok, s, l, n, np, va = trampoline_call(target, {
            { source = "=X", currentLine = 7, name = "nm", numparams = 1, is_vararg = true },
        })
        assert(ok == true)
        assert(s == "X", "native short_src, got " .. tostring(s))
        assert(l == 7, "native currentline, got " .. tostring(l))
        assert(n == "nm", "native name, got " .. tostring(n))
        assert(np == 1, "native numparams, got " .. tostring(np))
        assert(va == true, "native is_vararg, got " .. tostring(va))
    "#,
    )
    .exec()
}

#[test]
fn return_shape_is_ok_then_results_and_errors_come_second() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function ret() return "a", "b" end
        local ok, a, b = trampoline_call(ret, {{ source = "=S", currentLine = 1 }})
        assert(ok == true and a == "a" and b == "b", "results follow ok")

        local function boom() error("kaboom") end
        local ok2, msg = trampoline_call(boom, {{ source = "=S", currentLine = 1 }})
        assert(ok2 == false, "errors give ok=false")
        assert(type(msg) == "string" and msg:find("kaboom"), "error message carried, got " .. tostring(msg))
    "#,
    )
    .exec()
}

#[test]
fn error_value_is_preserved_not_stringified() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // A target that errors with a non-string value must come back as
    // (false, <the original value>), matching pcall's shape, not a string.
    lua.load(
        r#"
        local payload = { code = 1, marker = "authored" }
        local function boom() error(payload) end
        local ok, err = trampoline_call(boom, {{ source = "=S", currentLine = 1 }})
        assert(ok == false, "ok=false on error")
        assert(type(err) == "table", "error value kept as a table, got " .. typeof(err))
        assert(rawequal(err, payload), "the original error table is returned, not a copy/string")
        assert(err.code == 1 and err.marker == "authored", "table fields intact")

        -- A userdata error value (e.g. an Instance) is likewise preserved.
        local proxy = newproxy()
        local function boom2() error(proxy) end
        local ok2, err2 = trampoline_call(boom2, {{ source = "=S", currentLine = 1 }})
        assert(ok2 == false and rawequal(err2, proxy), "userdata error value preserved")
    "#,
    )
    .exec()
}

#[test]
fn yielding_target_on_a_nonyieldable_caller_is_a_caught_error() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // Running inline means a yielding target can only yield where its caller
    // could: here the caller is a top-level chunk (not resumable), so the
    // target's yield raises "cannot yield across..." exactly as it would for any
    // inline call. The yieldable protected call catches it, pcall-shaped, and
    // the forged context is still restored afterwards (checked below).
    lua.load(
        r#"
        local function yielder()
            coroutine.yield("partial")
            return "never reached"
        end
        local ok, err = trampoline_call(yielder, {{ source = "=S", currentLine = 1 }})
        assert(ok == false, "a yield with no resumable caller fails, got ok=" .. tostring(ok))
        assert(err ~= "partial", "the yielded value is not passed off as a result")
        assert(type(err) == "string" and err:find("yield"), "error explains the yield, got " .. tostring(err))
    "#,
    )
    .exec()
}

#[test]
fn coroutine_yield_target_returns_its_real_results_after_a_resume() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // With a resumable caller the target's yield propagates to the caller's
    // resumer like any yield, and when resumed the target runs to completion;
    // trampoline_call then returns the target's REAL results, (ok, ...).
    lua.load(
        r#"
        local function target()
            local resumed = coroutine.yield("partial")
            return "done", resumed
        end
        local results
        local co = coroutine.create(function()
            results = table.pack(trampoline_call(target, {{ source = "=S", currentLine = 1 }}))
        end)
        local ok1, yielded = coroutine.resume(co)
        assert(ok1 == true, "first resume ran to the yield")
        assert(yielded == "partial", "the target's yield surfaces to the caller's resumer, got " .. tostring(yielded))
        assert(results == nil, "trampoline_call has not returned across the yield yet")
        local ok2 = coroutine.resume(co, "again")
        assert(ok2 == true, "second resume ran the target to completion")
        assert(results ~= nil and results[1] == true, "trampoline_call returned ok=true after the yield")
        assert(results[2] == "done" and results[3] == "again", "the target's real results come back")
        assert(results.n == 3, "no extra values")
    "#,
    )
    .exec()
}

#[test]
fn coroutine_running_inside_the_target_is_the_caller_thread() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // The target runs on the caller's thread, so coroutine.running() inside it
    // is the caller's thread (the fresh-thread design saw a different thread).
    lua.load(
        r#"
        local results
        local co = coroutine.create(function()
            local caller_thread = coroutine.running()
            local function target() return coroutine.running() end
            local ok, inner = trampoline_call(target, {{ source = "=S", currentLine = 1 }})
            results = { ok, inner == caller_thread }
        end)
        assert(coroutine.resume(co))
        assert(results[1] == true, "ok")
        assert(results[2] == true, "coroutine.running() inside the target IS the caller thread")
    "#,
    )
    .exec()
}

#[test]
fn task_wait_target_returns_its_real_results() -> mlua::Result<()> {
    let (lua, sched) = fixture();
    // A yielding scheduler primitive (task.wait) works too: the caller suspends
    // through the scheduler and, once resumed, the target completes and
    // trampoline_call returns its real result.
    let body = lua
        .load(
            r#"
            local function target()
                task.wait()
                return "after-wait"
            end
            local ok, value = trampoline_call(target, {{ source = "=S", currentLine = 1 }})
            _G.tw_ok = ok
            _G.tw_value = value
        "#,
        )
        .into_function()?;
    scheduler::enqueue_owned(&lua, body, MultiValue::new(), "script:waiter".into())?;
    let mut steps = 0;
    while lua.globals().get::<mlua::Value>("tw_ok")?.is_nil() && steps < 200 {
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
        steps += 1;
    }
    assert_eq!(lua.globals().get::<bool>("tw_ok")?, true, "task.wait target completed");
    assert_eq!(lua.globals().get::<String>("tw_value")?, "after-wait", "its real result came back");
    Ok(())
}

#[test]
fn forged_frames_sit_on_top_of_the_caller_real_frames() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // Levels 1..n are the forged frames; level n+1 climbs into the caller's real
    // stack (the fresh-thread design bottomed out at nil there).
    lua.load(
        r#"
        local function target()
            local f1 = debug.getinfo(1)
            local f2 = debug.getinfo(2)
            local below = debug.getinfo(3)
            return f1.short_src, f2.short_src, below ~= nil, below and below.what or nil
        end
        local ok, s1, s2, has_below, below_what = trampoline_call(target, {
            { source = "=forged_one", currentLine = 1 },
            { source = "=forged_two", currentLine = 2 },
        })
        assert(ok == true, "ok")
        assert(s1 == "forged_one" and s2 == "forged_two", "forged frames are on top, got " .. tostring(s1) .. "," .. tostring(s2))
        assert(has_below == true, "a real caller frame sits below the forged frames")
        assert(type(below_what) == "string", "the caller frame is a real frame, what=" .. tostring(below_what))
    "#,
    )
    .exec()
}

#[test]
fn context_is_restored_after_an_error_in_the_target() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local before = getidentity()
        local function boom() error("x") end
        local ok = trampoline_call(boom, {{ source = "=S", currentLine = 1 }}, { identity = 3 })
        assert(ok == false, "the target errored")
        assert(getidentity() == before, "caller identity restored after an error, got " .. tostring(getidentity()))
    "#,
    )
    .exec()
}

#[test]
fn context_is_reapplied_across_a_yield_and_restored_after() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // The forged identity holds before the yield, STILL holds after the target
    // resumes (the context crosses the yield on the suspended caller thread),
    // and is restored once the whole call completes.
    lua.load(
        r#"
        local results = {}
        local co = coroutine.create(function()
            results.before = getidentity()
            local function target()
                local mid = getidentity()
                coroutine.yield()
                return getidentity(), mid
            end
            local ok, after_target, mid = trampoline_call(target, {{ source = "=S", currentLine = 1 }}, { identity = 6 })
            results.ok = ok
            results.mid = mid
            results.after_target = after_target
            results.after_call = getidentity()
        end)
        assert(coroutine.resume(co))   -- to the yield
        assert(coroutine.resume(co))   -- resume the target to completion
        assert(results.ok == true, "ok")
        assert(results.mid == 6, "forged identity before the yield, got " .. tostring(results.mid))
        assert(results.after_target == 6, "forged identity STILL applies after the resume, got " .. tostring(results.after_target))
        assert(results.after_call == results.before, "caller identity restored after the call, got " .. tostring(results.after_call))
    "#,
    )
    .exec()
}

#[test]
fn options_thread_supplies_the_forged_identity() -> mlua::Result<()> {
    let (lua, sched) = fixture();
    // A donor thread with a known identity (5), kept alive and suspended on a
    // long task.wait, so options.thread can read its context.
    let donor_body = lua.load("setthreadidentity(5) task.wait(60)").into_function()?;
    let donor = scheduler::enqueue_owned(&lua, donor_body, MultiValue::new(), "script:donor".into())?;
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    lua.globals().set("donor", donor)?;
    lua.load(
        r#"
        local function target() return getidentity() end
        -- No options.identity: the forged identity comes from options.thread (5).
        local ok, id = trampoline_call(target, {{ source = "=S", currentLine = 1 }}, { thread = donor })
        assert(ok == true, "ok")
        assert(id == 5, "options.thread supplies the forged identity, got " .. tostring(id))
        -- options.identity still wins over options.thread.
        local ok2, id2 = trampoline_call(target, {{ source = "=S", currentLine = 1 }}, { thread = donor, identity = 3 })
        assert(ok2 == true and id2 == 3, "options.identity overrides options.thread, got " .. tostring(id2))
    "#,
    )
    .exec()
}

#[test]
fn empty_callstack_runs_target_with_its_real_frame() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target()
            local i = debug.getinfo(1)
            return i.currentline, i.what
        end
        local ok, line, what = trampoline_call(target, {})
        assert(ok == true)
        assert(type(line) == "number", "frame 1 is the target's real frame")
        assert(what == "Lua")
    "#,
    )
    .exec()
}

#[test]
fn func_entry_derives_arity_but_current_line_comes_from_the_entry() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function other(a, b, c) return 0 end   -- numparams 3
        local function target()
            local i = debug.getinfo(1)
            return i.numparams, i.currentline
        end
        local ok, np, cl = trampoline_call(target, {{ func = other, currentLine = 99 }})
        assert(ok == true)
        assert(np == 3, "numparams derived from func, got " .. tostring(np))
        assert(cl == 99, "currentLine from entry, got " .. tostring(cl))
    "#,
    )
    .exec()
}

#[test]
fn options_identity_sets_the_running_identity() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target() return getidentity() end
        local ok, id = trampoline_call(target, {{}}, { identity = 3 })
        assert(ok == true and id == 3, "forged identity, got " .. tostring(id))
        -- Default (no options): the caller's identity (8 for a plain thread).
        local ok2, id2 = trampoline_call(target, {{}})
        assert(ok2 == true and id2 == 8, "default identity, got " .. tostring(id2))
    "#,
    )
    .exec()
}

#[test]
fn options_env_is_seen_by_getfenv() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local fakeenv = setmetatable({}, { __index = getfenv() })
        local function target() return getfenv(1) end
        local ok, env = trampoline_call(target, {{ env = fakeenv }})
        assert(ok == true, "ok")
        assert(env == fakeenv, "getfenv(1) sees the forged env")
    "#,
    )
    .exec()
}

#[test]
fn argument_and_field_type_errors_match_the_named_shape() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local ok, err = pcall(trampoline_call, 5, {})
        assert(not ok and tostring(err):find("invalid argument #1 to 'trampoline_call' %(function expected, got number%)"), tostring(err))
        local ok2, err2 = pcall(trampoline_call, function() end, "nope")
        assert(not ok2 and tostring(err2):find("invalid argument #2 to 'trampoline_call' %(table expected, got string%)"), tostring(err2))
        local ok3, err3 = pcall(trampoline_call, function() end, { { source = 5 } })
        assert(not ok3 and tostring(err3):find("invalid field 'source' %(string expected, got number%)"), tostring(err3))
        local ok4, err4 = pcall(trampoline_call, function() end, {}, { script = 5 })
        assert(not ok4 and tostring(err4):find("invalid field 'script' %(Instance expected, got number%)"), tostring(err4))
    "#,
    )
    .exec()
}

#[test]
fn trampoline_call_is_an_executor_closure() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(r#"assert(isexecutorclosure(trampoline_call), "trampoline_call is an executor closure")"#)
        .exec()
}

// --- fidelity probes (independent verification against the sUNC contract) ---

/// A fixture with the identity/caller/script oracles installed so the forged
/// context and its restoration can be observed from Luau.
fn fixture_with_oracles() -> (Lua, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    errors::install(&lua).unwrap();
    closures::install(&lua).unwrap();
    crate::rust_host::script_threads::install(&lua).unwrap();
    (lua, sched)
}

/// The forged identity/caller/script are visible inside the target, and the
/// caller's own context is back to normal after trampoline_call returns — now
/// because the inline guard restores it, not because a separate thread held it.
#[test]
fn probe_forged_context_is_restored_after_the_call() -> mlua::Result<()> {
    let (lua, _sched) = fixture_with_oracles();
    lua.load(
        r#"
        local before_id = getidentity()
        local before_caller = checkcaller()
        local before_script = getcallingscript()
        local function target() return getidentity(), checkcaller(), getcallingscript() end
        local ok, id, caller, scr = trampoline_call(target, {{}}, { identity = 4 })
        assert(ok == true, "ok")
        assert(id == 4, "forged identity inside target, got " .. tostring(id))
        assert(type(caller) == "boolean", "checkcaller returns a boolean inside the target")
        -- caller context must be unchanged afterwards
        assert(getidentity() == before_id, "caller identity restored, got " .. tostring(getidentity()))
        assert(checkcaller() == before_caller, "caller checkcaller restored")
        assert(getcallingscript() == before_script, "caller script restored")
    "#,
    )
    .exec()
}

/// debug.getinfo levels above the forged frames climb into the real stack
/// without crashing, and an out-of-range level returns nil (Luau behaviour).
#[test]
fn probe_getinfo_above_forged_frames_is_safe() -> mlua::Result<()> {
    let (lua, _sched) = fixture_with_oracles();
    lua.load(
        r#"
        local function target()
            -- Deep level beyond the forged frames must not panic; Luau returns nil.
            local deep = debug.getinfo(50)
            return deep == nil
        end
        local ok, nilled = trampoline_call(target, {{ source = "=S", currentLine = 1 }})
        assert(ok == true, "target ran, got " .. tostring(nilled))
        assert(nilled == true, "out-of-range debug.getinfo returns nil, not a crash")
    "#,
    )
    .exec()
}

#[test]
fn multiple_forged_frames_report_in_order() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target()
            return debug.getinfo(1).short_src, debug.getinfo(2).short_src
        end
        local ok, l1, l2 = trampoline_call(target, {
            { source = "=frame_one", currentLine = 1 },
            { source = "=frame_two", currentLine = 2 },
        })
        assert(ok == true)
        assert(l1 == "frame_one", "level 1 forged, got " .. tostring(l1))
        assert(l2 == "frame_two", "level 2 forged, got " .. tostring(l2))
    "#,
    )
    .exec()
}

// --- adversarial review probes ---

/// An error raised AFTER the target yielded and was resumed goes through
/// Luau's resume error handler, which leaves the error object at the stack top
/// (not at the pcall slot): the original error value must still come back.
#[test]
fn error_after_a_yield_returns_the_original_error_value() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local sentinel = { tag = "after-yield" }
        local results
        local co = coroutine.create(function()
            local before = getidentity()
            results = table.pack(trampoline_call(function(a, b)
                local pad1, pad2, pad3 = "x", "y", "z"
                coroutine.yield()
                error(sentinel)
            end, {{ source = "=S", currentLine = 1 }}, { identity = 3 }))
            results.after = getidentity()
            results.before = before
        end)
        assert(coroutine.resume(co))
        assert(coroutine.resume(co))
        assert(results.n == 2, "(false, err) after a post-yield error, got n=" .. tostring(results.n))
        assert(results[1] == false, "ok=false")
        assert(results[2] == sentinel, "the original error value survives a yield, got " .. tostring(results[2]))
        assert(results.after == results.before, "identity restored after a post-yield error")
    "#,
    )
    .exec()
}

#[test]
fn string_error_after_a_yield_keeps_its_message() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local results
        local co = coroutine.create(function()
            results = table.pack(trampoline_call(function()
                coroutine.yield()
                error("late failure", 0)
            end, {{ source = "=S", currentLine = 1 }, { source = "=T", currentLine = 2 }}))
        end)
        assert(coroutine.resume(co))
        assert(coroutine.resume(co))
        assert(results[1] == false and results[2] == "late failure", "got " .. tostring(results[2]))
        assert(results.n == 2)
    "#,
    )
    .exec()
}

/// A target returning close to the C stack limit: the result shaping pushes two
/// extra slots and must grow the stack rather than write past it.
#[test]
fn a_target_returning_thousands_of_values_is_shaped_safely() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local t = table.create(7990, 1)
        local r = table.pack(trampoline_call(function() return table.unpack(t) end, {{}}))
        assert(r[1] == true and r.n == 7991, "n=" .. tostring(r.n))
        local co = coroutine.create(function()
            return table.pack(trampoline_call(function() coroutine.yield() return table.unpack(t) end, {{}}))
        end)
        coroutine.resume(co)
        local ok, r2 = coroutine.resume(co)
        assert(ok and r2[1] == true and r2.n == 7991, tostring(r2))
    "#,
    )
    .exec()
}

/// Nested trampoline_calls that each yield restore LIFO, ending at the
/// caller's own identity.
#[test]
fn nested_yielding_trampolines_restore_in_order() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local seen = {}
        local co = coroutine.create(function()
            seen.outer_before = getidentity()
            local ok = trampoline_call(function()
                seen.outer_in = getidentity()
                coroutine.yield()
                local ok2 = trampoline_call(function()
                    seen.inner_in = getidentity()
                    coroutine.yield()
                    error({})
                end, {{}}, { identity = 2 })
                seen.inner_ok = ok2
                seen.after_inner = getidentity()
                coroutine.yield()
                return
            end, {{}}, { identity = 6 })
            seen.outer_ok = ok
            seen.final = getidentity()
        end)
        while coroutine.status(co) ~= "dead" do assert(coroutine.resume(co)) end
        assert(seen.outer_in == 6 and seen.inner_in == 2, "forged identities")
        assert(seen.inner_ok == false, "inner error caught")
        assert(seen.after_inner == 6, "inner restore lands on the outer forged identity, got " .. tostring(seen.after_inner))
        assert(seen.outer_ok == true)
        assert(seen.final == seen.outer_before, "outer restore lands on the caller identity")
    "#,
    )
    .exec()
}

/// A coroutine abandoned while its trampoline target is suspended must be
/// collectable: nothing held for the restore may root the caller thread.
#[test]
fn an_abandoned_suspended_caller_is_collected() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local weak = setmetatable({}, { __mode = "k" })
        do
            local co = coroutine.create(function()
                trampoline_call(function() coroutine.yield() end, {{}}, { identity = 3 })
            end)
            assert(coroutine.resume(co))
            weak[co] = true
            co = nil
        end
        for _ = 1, 4 do collectgarbage("collect") end
        assert(next(weak) == nil, "the abandoned caller thread was collected")
    "#,
    )
    .exec()
}

/// setthreadidentity inside the target only lasts for the call: the caller's
/// own identity comes back afterwards, also when the target then errors.
#[test]
fn identity_set_inside_the_target_is_scoped_to_the_call() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local before = getidentity()
        local ok = trampoline_call(function() setthreadidentity(2) error("x") end, {{}})
        assert(ok == false)
        assert(getidentity() == before, "got " .. tostring(getidentity()))
    "#,
    )
    .exec()
}

/// A scheduled game-script task with a cached context: options.script forges
/// the caller/script oracles and the task cache comes back exactly.
#[test]
fn scheduled_task_cache_is_restored_after_a_yielding_forge() -> mlua::Result<()> {
    let (lua, sched) = fixture_with_oracles();
    let body = lua
        .load(
            r#"
            local before = { getidentity(), checkcaller() }
            local ok, id, cc = trampoline_call(function()
                task.wait()
                return getidentity(), checkcaller()
            end, {{}}, { identity = 7 })
            _G.st = { ok = ok, id = id, cc = cc, b_id = before[1], b_cc = before[2], a_id = getidentity(), a_cc = checkcaller() }
        "#,
        )
        .into_function()?;
    scheduler::enqueue_owned(&lua, body, MultiValue::new(), "script:game".into())?;
    let mut steps = 0;
    while lua.globals().get::<mlua::Value>("st")?.is_nil() && steps < 200 {
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
        steps += 1;
    }
    lua.load(
        r#"
        assert(st.ok == true and st.id == 7, "forged across task.wait, got " .. tostring(st.id))
        assert(st.a_id == st.b_id, "identity restored")
        assert(st.a_cc == st.b_cc and st.cc == st.b_cc, "checkcaller unchanged/restored")
    "#,
    )
    .exec()
}

/// Inside an `oth` hook body the oracles report the original thread; a forged
/// identity from trampoline_call there must still be what the target sees, and
/// an un-forged trampoline must reproduce the hook body's reported context.
#[test]
fn forged_identity_applies_inside_an_oth_hook_body() -> mlua::Result<()> {
    let (lua, _sched) = fixture_with_oracles();
    crate::rust_host::oth::install(&lua)?;
    lua.load(
        r#"
        local function hooked() end
        local seen = {}
        oth.hook(hooked, function()
            seen.body = getidentity()
            local ok, id = trampoline_call(function() return getidentity() end, {{}}, { identity = 3 })
            seen.forged = id
            local ok2, id2, cc2 = trampoline_call(function() return getidentity(), checkcaller() end, {{}})
            seen.plain = id2
            seen.plain_cc = cc2
            seen.after = getidentity()
        end)
        hooked()
        assert(seen.forged == 3, "forged identity inside an oth hook, got " .. tostring(seen.forged))
        assert(seen.plain == seen.body, "un-forged trampoline keeps the hook body's identity, got " .. tostring(seen.plain))
        assert(seen.plain_cc == true, "un-forged trampoline keeps checkcaller")
        assert(seen.after == seen.body, "restored inside the hook body")
        assert(getidentity() == 8, "original thread untouched")
    "#,
    )
    .exec()
}

#[test]
fn trampoline_call_classification_is_unchanged() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        assert(iscclosure(trampoline_call) and not islclosure(trampoline_call))
        assert(isexecutorclosure(trampoline_call))
        assert(debug.info(trampoline_call, "s") == "[C]")
        assert(debug.info(trampoline_call, "n") == "trampoline_call", tostring(debug.info(trampoline_call, "n")))
    "#,
    )
    .exec()
}

/// A hook body started from inside a forged trampoline on a hook thread reports
/// the forged context (its caller's), and the plain hook redirect is intact
/// again once the trampoline returns.
#[test]
fn oth_hook_inside_a_forged_hook_body_reports_the_forge() -> mlua::Result<()> {
    let (lua, _sched) = fixture_with_oracles();
    crate::rust_host::oth::install(&lua)?;
    lua.load(
        r#"
        local outer, inner = function() end, function() end
        local seen = {}
        oth.hook(inner, function() seen.inner = getidentity() end)
        oth.hook(outer, function()
            trampoline_call(function() inner() end, {{}}, { identity = 4 })
            inner()
            seen.after = seen.inner
        end)
        local first
        oth.hook(inner, function() seen.inner = getidentity() end)
        outer()
        assert(seen.after == 8, "redirect intact after the trampoline, got " .. tostring(seen.after))
        seen = {}
        oth.hook(outer, function()
            trampoline_call(function() inner() end, {{}}, { identity = 4 })
        end)
        outer()
        assert(seen.inner == 4, "nested hook body reports the forged caller, got " .. tostring(seen.inner))
    "#,
    )
    .exec()
}
