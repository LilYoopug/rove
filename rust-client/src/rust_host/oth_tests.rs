//! `oth` hook family: a hook runs on its own thread in place of the target,
//! `get_original_thread`/`is_hook_thread` report that context, `origCallback`
//! steps one level inward, and identity/caller/script oracles still read the
//! original thread. Hooks run synchronously (the dispatcher resumes the hook
//! coroutine inline), so these assertions need no scheduler stepping.
use crate::rust_host::{
    closures,
    errors,
    scheduler::{self, Scheduler},
    script_threads,
};
use mlua::Lua;
use std::{cell::RefCell, rc::Rc};

fn fixture() -> (Lua, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    errors::install(&lua).unwrap();
    closures::install(&lua).unwrap();
    script_threads::install(&lua).unwrap();
    super::install(&lua).unwrap();
    (lua, sched)
}

#[test]
fn hook_redirects_call_and_origcallback_runs_the_pre_hook_function() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target(x) return "orig:" .. x end
        local origcb
        origcb = oth.hook(target, function(x) return "hook:" .. origcb(x) end)
        assert(target("A") == "hook:orig:A", "hook replaces and proxies via origCallback")
        -- origCallback alone runs the pre-hook function.
        assert(origcb("B") == "orig:B", "origCallback runs the original")
    "#,
    )
    .exec()
}

#[test]
fn two_hooks_chain_outer_to_inner_and_root_reaches_the_original() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target(x) return "O:" .. x end
        local cb1
        cb1 = oth.hook(target, function(x) return "H1:" .. cb1(x) end)
        local cb2
        cb2 = oth.hook(target, function(x) return "H2:" .. cb2(x) end)
        assert(target("z") == "H2:H1:O:z", "outer -> inner -> original, got " .. target("z"))
        local root = oth.get_root_callback()
        assert(root(target)("z") == "O:z", "root callback reaches the true original")
    "#,
    )
    .exec()
}

#[test]
fn unhook_removes_one_hook_and_the_last_restores_the_original() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target(x) return "O:" .. x end
        local cb1
        cb1 = oth.hook(target, function(x) return "H1:" .. cb1(x) end)
        local cb2
        cb2 = oth.hook(target, function(x) return "H2:" .. cb2(x) end)
        assert(oth.unhook(target) == true, "unhook returns true")
        assert(target("z") == "H1:O:z", "outermost hook removed")
        assert(oth.unhook(target) == true, "unhook the last returns true")
        assert(target("z") == "O:z", "original restored")
        assert(oth.unhook(target) == false, "nothing left to unhook")
    "#,
    )
    .exec()
}

#[test]
fn unhook_by_callback_removes_the_named_inner_hook() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target(x) return "O:" .. x end
        local function hA(x) return "HA:" .. x end
        local function hB(x) return "HB:" .. x end
        -- hA is inner (hooked first), hB outer.
        oth.hook(target, hA)
        oth.hook(target, hB)
        assert(oth.unhook(target, hA) == true, "remove the inner hook by callback")
        assert(target("z") == "HB:z", "only the outer hook remains, got " .. target("z"))
        assert(oth.unhook(target, hA) == false, "already removed")
    "#,
    )
    .exec()
}

#[test]
fn hook_thread_context_is_reported_only_inside_the_hook_body() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        assert(oth.is_hook_thread() == false, "ordinary code is not a hook thread")
        assert(oth.get_original_thread() == nil, "no original thread outside a hook")

        -- coroutine.running() is nil on the main thread in Luau; getcurrentthread
        -- returns the real running thread.
        local main = getcurrentthread()
        local function target() return oth.is_hook_thread() end
        local seen_hook, seen_original
        local cb
        cb = oth.hook(target, function()
            seen_hook = oth.is_hook_thread()
            seen_original = oth.get_original_thread()
            return cb()
        end)
        target()
        assert(seen_hook == true, "is_hook_thread is true inside the hook body")
        assert(seen_original == main, "get_original_thread is the calling thread")

        -- Running the original through origCallback on the main thread: not a hook thread.
        assert(cb() == false, "origCallback on the calling thread is not a hook thread")
    "#,
    )
    .exec()
}

#[test]
fn identity_and_caller_oracles_report_the_original_thread_inside_a_hook() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    // A plain executor thread: checkcaller()==true, getidentity()==8,
    // getcallingscript()==nil; inside a hook the redirect must keep that.
    lua.load(
        r#"
        local function target() end
        local id, caller, script
        oth.hook(target, function()
            id = getidentity()
            caller = checkcaller()
            script = getcallingscript()
        end)
        target()
        assert(id == 8, "identity reported as the original thread's (8), got " .. tostring(id))
        assert(caller == true, "checkcaller reports the original thread")
        assert(script == nil, "getcallingscript reports the original thread's script")
    "#,
    )
    .exec()
}

#[test]
fn hook_works_for_c_closure_targets() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local cfn = newcclosure(function(x) return x * 3 end)
        assert(iscclosure(cfn), "precondition: target is a C closure")
        local origcb
        origcb = oth.hook(cfn, function(x) return origcb(x) + 1 end)
        assert(cfn(10) == 31, "hook on a C closure forwards and proxies, got " .. tostring(cfn(10)))
    "#,
    )
    .exec()
}

#[test]
fn argument_type_errors_match_the_named_shape() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local ok, err = pcall(oth.hook, nil, function() end)
        assert(not ok and tostring(err):find("invalid argument #1 to 'hook' %(function expected, got nil%)"), tostring(err))
        local ok2, err2 = pcall(oth.hook, function() end, 5)
        assert(not ok2 and tostring(err2):find("invalid argument #2 to 'hook' %(function expected, got number%)"), tostring(err2))
    "#,
    )
    .exec()
}

// --- fidelity probes (independent verification against the sUNC contract) ---

/// With two hooks chained, each hook body runs on its own hook thread;
/// is_hook_thread() is true in both, and get_original_thread() resolves to the
/// root calling (main) thread through the hook-thread chain.
#[test]
fn probe_nested_hooks_resolve_original_thread_to_the_root() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local main = getcurrentthread()
        local function target() end
        local seen = {}
        local cb1
        cb1 = oth.hook(target, function(...)
            seen.h1_is_hook = oth.is_hook_thread()
            seen.h1_orig = oth.get_original_thread()
            return cb1(...)
        end)
        local cb2
        cb2 = oth.hook(target, function(...)
            seen.h2_is_hook = oth.is_hook_thread()
            seen.h2_orig = oth.get_original_thread()
            return cb2(...)
        end)
        target()
        assert(seen.h2_is_hook == true, "outer hook runs on a hook thread")
        assert(seen.h2_orig == main, "outer hook original thread is the calling (main) thread")
        assert(seen.h1_is_hook == true, "inner hook runs on a hook thread")
        assert(seen.h1_orig == main, "inner hook original thread resolves through the chain to main")
    "#,
    )
    .exec()
}

/// get_root_callback() returns the true, unhooked original even while hooks are
/// installed, and calling it does not run any hook body (is_hook_thread stays
/// false on the calling thread).
#[test]
fn probe_root_callback_bypasses_all_hooks() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        local function target(x) return "O:" .. x end
        oth.hook(target, function(x) error("hook must not run via root") end)
        local root = oth.get_root_callback()
        local original = root(target)
        assert(original("q") == "O:q", "root callback reaches the unhooked original")
        -- An unhooked function: root hands it straight back.
        local plain = function() return 1 end
        assert(root(plain) == plain, "root callback of an unhooked target is the target itself")
    "#,
    )
    .exec()
}

#[test]
fn returned_callbacks_are_executor_closures() -> mlua::Result<()> {
    let (lua, _sched) = fixture();
    lua.load(
        r#"
        assert(isexecutorclosure(oth.hook), "oth.hook is an executor closure")
        assert(isexecutorclosure(oth.get_root_callback), "oth.get_root_callback is an executor closure")
        local function target() end
        local cb = oth.hook(target, function() end)
        assert(isexecutorclosure(cb), "origCallback is an executor closure")
        local root = oth.get_root_callback()
        assert(isexecutorclosure(root), "root callback is an executor closure")
    "#,
    )
    .exec()
}
