//! `trampoline_call`: call a target with a forged call stack. Both Rove's
//! `debug.getinfo` and the native `debug.info` must report the forged frame,
//! `getfenv`/identity/caller must read the forged context, and the return is
//! `(ok, ...results|error)`. The forged frames are real Luau frames; the target
//! runs on a fresh thread carrying the forged context.
use crate::rust_host::{
    closures,
    errors,
    scheduler::{self, Scheduler},
};
use mlua::Lua;
use std::{cell::RefCell, rc::Rc};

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
fn yielding_target_does_not_report_ok_with_the_yielded_tuple() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // A target that yields never completes across the trampoline's Rust
    // boundary. It must NOT return (true, <yielded values>); it reports the
    // failure instead, and the runner thread is not left dangling with the
    // forged context.
    lua.load(
        r#"
        local function yielder()
            coroutine.yield("partial")   -- never resumed by trampoline_call
            return "never reached"
        end
        local ok, err = trampoline_call(yielder, {{ source = "=S", currentLine = 1 }})
        assert(ok == false, "a yield across trampoline_call is a failure, got ok=" .. tostring(ok))
        assert(err ~= "partial", "the yielded value is not passed off as a result")
        assert(type(err) == "string" and err:find("yield"), "error explains the yield, got " .. tostring(err))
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
/// caller's own context is untouched after trampoline_call returns (the target
/// runs on a fresh thread, per the contract).
#[test]
fn probe_forged_context_is_isolated_to_the_target_thread() -> mlua::Result<()> {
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
