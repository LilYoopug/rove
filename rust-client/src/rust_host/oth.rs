//! `oth` — "on this thread" hook family (sUNC-Utilities/docs#95).
//!
//! `oth.hook(orig, hookFn)` runs `hookFn` in place of `orig`, but on its own
//! coroutine, and returns the pre-hook callback. Inside the hook body,
//! `oth.is_hook_thread()` is true and `oth.get_original_thread()` gives the
//! thread that made the call, while identity/caller/script oracles still report
//! the *original* thread's context — achieved by a weak `thread -> original`
//! registry (`OthHookThreads`) that the scheduler/script/debug oracles consult
//! through [`effective_thread`]. `oth.get_root_callback()` returns a function
//! that hands back the true, unhooked original of a target.
//!
//! The chain (two hooks form outer -> inner -> original) is maintained in a
//! small Lua helper installed here; the body swap reuses the existing
//! `hookfunction`/`restorefunction`/`clonefunction` C primitives, so it works
//! for both C and Lua targets. The only shared state this module owns is the
//! hook-thread origin registry; nothing else references it, which is what keeps
//! `oth` from fighting the signal/trampoline features over scheduler state.

use mlua::{Function, Lua, Result, Table, Thread, Value};
use std::sync::atomic::{AtomicBool, Ordering};

/// True once any hook thread has been registered in this process. Gates the
/// origin lookup so the redirect costs the common (no-`oth`) path a single
/// relaxed atomic load and nothing more.
static OTH_ACTIVE: AtomicBool = AtomicBool::new(false);

/// App-data: a weak-keyed `thread -> original_thread` table. Created in
/// [`install`]; absent on VMs where `oth` was never installed.
struct OthHookThreads(Table);

fn registry(lua: &Lua) -> Option<Table> {
    lua.app_data_ref::<OthHookThreads>().map(|r| r.0.clone())
}

/// The ultimate non-hook thread behind `thread`: follow the hook-thread chain
/// to its root. `None` when `thread` is not a hook thread.
pub(crate) fn origin_of(lua: &Lua, thread: &Thread) -> Option<Thread> {
    if !OTH_ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let table = registry(lua)?;
    let mut current = thread.clone();
    let mut steps = 0usize;
    loop {
        let next: Option<Thread> = table.get(current.clone()).ok().flatten();
        match next {
            Some(parent) => {
                current = parent;
                steps += 1;
                // A corrupt cycle must never hang the oracle.
                if steps > 4096 {
                    break;
                }
            }
            None => break,
        }
    }
    (steps > 0).then_some(current)
}

/// App-data: a weak-keyed `hook thread -> depth` table of the `trampoline_call`
/// forges active ON that hook thread. A trampoline_call made inside a hook body
/// forges the hook thread's own context; while it runs, the oracles must report
/// that forged context rather than redirect to the original thread (otherwise
/// `options.identity`/`script`/`thread` would silently do nothing in a hook).
struct OthForgedThreads(Table);

fn forged_registry(lua: &Lua) -> Option<Table> {
    lua.app_data_ref::<OthForgedThreads>().map(|r| r.0.clone())
}

/// Mark `thread` (the caller of a `trampoline_call`) as carrying a forged
/// context, if it is an `oth` hook thread. Returns whether it was marked; a
/// marked thread must be unmarked with [`end_forge`] when the forge is undone.
pub(crate) fn begin_forge(lua: &Lua, thread: &Thread) -> Result<bool> {
    if origin_of(lua, thread).is_none() {
        return Ok(false);
    }
    let Some(forged) = forged_registry(lua) else {
        return Ok(false);
    };
    let depth = forged.raw_get::<Option<i64>>(thread.clone())?.unwrap_or(0);
    forged.raw_set(thread.clone(), depth + 1)?;
    Ok(true)
}

/// Undo one [`begin_forge`] mark on `thread`.
pub(crate) fn end_forge(lua: &Lua, thread: &Thread) -> Result<()> {
    let Some(forged) = forged_registry(lua) else {
        return Ok(());
    };
    let depth = forged.raw_get::<Option<i64>>(thread.clone())?.unwrap_or(0);
    if depth > 1 {
        forged.raw_set(thread.clone(), depth - 1)
    } else {
        forged.raw_set(thread.clone(), Value::Nil)
    }
}

/// The thread whose security context the identity/caller/script oracles should
/// report for the running thread: the original caller when running inside an
/// `oth` hook, otherwise the running thread itself. A hook thread carrying a
/// `trampoline_call` forge reports its own (forged) context, and so do the hook
/// threads it starts. Cheap on the common path.
pub(crate) fn effective_thread(lua: &Lua) -> Thread {
    let current = lua.current_thread();
    if !OTH_ACTIVE.load(Ordering::Relaxed) {
        return current;
    }
    let Some(table) = registry(lua) else {
        return current;
    };
    let forged = forged_registry(lua);
    let is_forged = |thread: &Thread| {
        forged
            .as_ref()
            .is_some_and(|f| f.raw_get::<Option<i64>>(thread.clone()).ok().flatten().is_some())
    };
    let mut thread = current;
    for _ in 0..=4096 {
        if is_forged(&thread) {
            return thread;
        }
        match table.get::<Option<Thread>>(thread.clone()).ok().flatten() {
            Some(parent) => thread = parent,
            None => return thread,
        }
    }
    // A corrupt cycle must never hang the oracle.
    thread
}

fn weak_key_table(lua: &Lua) -> Result<Table> {
    let table = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.set("__mode", "k")?;
    table.set_metatable(Some(meta))?;
    Ok(table)
}

/// The Lua helper that implements the chain. `h` carries the Rust primitives it
/// needs (registry writes and reads live in Rust so the redirect can see them).
const OTH_LUA: &str = r#"
local h = ...
local hookfunction, restorefunction, clonefunction = hookfunction, restorefunction, clonefunction
local co_create, co_resume = coroutine.create, coroutine.resume
-- Luau's coroutine.running() returns nil on the main thread, so use the Rust
-- helper, which yields the real running thread (main included).
local current_thread = h.current_thread
local tpack, tunpack = table.pack, table.unpack
local typeof = typeof or type

-- target -> { original = <pristine clone>, top = <entry|nil> }
local chains = setmetatable({}, { __mode = "k" })

-- Run `fn` on a fresh hook thread registered to the current (calling) thread,
-- so inside it is_hook_thread()/get_original_thread() and the redirected
-- identity/caller/script oracles resolve to the caller.
local function run_on_hook_thread(fn, ...)
    local caller = current_thread()
    local t = co_create(fn)
    h.register(t, caller)
    local packed = tpack(co_resume(t, ...))
    if not packed[1] then
        error(packed[2], 0)
    end
    return tunpack(packed, 2, packed.n)
end

local function check_fn(v, n, name)
    if typeof(v) ~= "function" then
        error("invalid argument #" .. n .. " to '" .. name .. "' (function expected, got " .. typeof(v) .. ")", 0)
    end
end

local oth = {}

function oth.hook(orig, hookFn)
    check_fn(orig, 1, "hook")
    check_fn(hookFn, 2, "hook")
    local info = chains[orig]
    if not info then
        info = { original = clonefunction(orig), top = nil }
        chains[orig] = info
        -- One dispatcher for the target; it reads the live chain top each call,
        -- so later hook/unhook needs no re-hook.
        hookfunction(orig, function(...)
            local top = info.top
            if not top then
                return info.original(...)
            end
            return top.run(...)
        end)
    end
    local entry = { hookFn = hookFn, below = info.top }
    -- origCallback: the behaviour below this hook, run on the calling thread.
    entry.orig_cb = h.mark(function(...)
        local b = entry.below
        if b then
            return b.run(...)
        end
        return info.original(...)
    end)
    -- run: the hook itself, on its own thread.
    entry.run = function(...)
        return run_on_hook_thread(hookFn, ...)
    end
    info.top = entry
    return entry.orig_cb
end

function oth.unhook(hooked, which)
    local info = chains[hooked]
    if not info or not info.top then
        return false
    end
    local target
    if which == nil then
        target = info.top
    elseif typeof(which) == "function" then
        local e = info.top
        while e do
            if e.hookFn == which or e.orig_cb == which then
                target = e
                break
            end
            e = e.below
        end
    else
        -- A thread or any other selector: hook threads are per-call and cannot
        -- be matched, so remove the outermost hook (documented behaviour).
        target = info.top
    end
    if not target then
        return false
    end
    if info.top == target then
        info.top = target.below
    else
        local e = info.top
        while e and e.below ~= target do
            e = e.below
        end
        if not e then
            return false
        end
        e.below = target.below
    end
    if not info.top then
        restorefunction(hooked)
        chains[hooked] = nil
    end
    return true
end

function oth.is_hook_thread()
    return h.is_hook_thread()
end

function oth.get_original_thread()
    return h.get_original_thread()
end

function oth.get_root_callback()
    return h.mark(function(target)
        local info = chains[target]
        if info then
            return info.original
        end
        return target
    end)
end

return oth
"#;

pub fn install(lua: &Lua) -> Result<()> {
    if lua.app_data_ref::<OthHookThreads>().is_none() {
        lua.set_app_data(OthHookThreads(weak_key_table(lua)?));
    }
    if lua.app_data_ref::<OthForgedThreads>().is_none() {
        lua.set_app_data(OthForgedThreads(weak_key_table(lua)?));
    }

    let helpers = lua.create_table()?;
    let register = lua.create_function(|lua, (thread, original): (Thread, Thread)| {
        if let Some(reg) = registry(lua) {
            reg.set(thread, original)?;
            OTH_ACTIVE.store(true, Ordering::Relaxed);
        }
        Ok(())
    })?;
    helpers.set("register", register)?;
    let current_thread = lua.create_function(|lua, ()| Ok(lua.current_thread()))?;
    helpers.set("current_thread", current_thread)?;
    let is_hook_thread = lua.create_function(|lua, ()| {
        if !OTH_ACTIVE.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let current = lua.current_thread();
        Ok(registry(lua)
            .and_then(|r| r.get::<Option<Thread>>(current).ok().flatten())
            .is_some())
    })?;
    helpers.set("is_hook_thread", is_hook_thread)?;
    let get_original_thread = lua.create_function(|lua, ()| {
        let current = lua.current_thread();
        Ok(origin_of(lua, &current).map(Value::Thread).unwrap_or(Value::Nil))
    })?;
    helpers.set("get_original_thread", get_original_thread)?;
    let mark = lua.create_function(|lua, function: Function| {
        super::closures::mark_executor_closure(lua, &function)?;
        Ok(function)
    })?;
    helpers.set("mark", mark)?;

    let chunk: Function = lua.load(OTH_LUA).set_name("=[C]").into_function()?;
    super::closures::mark_executor_closure(lua, &chunk)?;
    let oth: Table = chunk.call(helpers)?;
    // The `oth.*` members are executor closures with their own debug names.
    for name in ["hook", "unhook", "is_hook_thread", "get_original_thread", "get_root_callback"] {
        if let Ok(function) = oth.get::<Function>(name) {
            super::closures::mark_executor_closure(lua, &function)?;
            super::closures::set_cname(lua, &function, name)?;
        }
    }
    lua.globals().set("oth", oth)?;
    Ok(())
}

#[cfg(test)]
#[path = "oth_tests.rs"]
mod tests;
