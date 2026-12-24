//! A host preemption (the scheduler's deadline interrupt) is not a yield a
//! Roblox client makes: a script must measure the same C-stack limits whether
//! or not it was preempted. Luau resumes a yielded thread at its base C-call
//! count, so each pending yieldable C call (pcall of a C function, a for
//! loop's iterator call) used to lose the level it cost after a preemption,
//! and `pcall` of 197 nested `coroutine.wrap`s stopped overflowing under load.
use super::{scheduler, world::World};
use mlua::{Lua, MultiValue};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn setup() -> (Lua, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":1,"services":{"Workspace":"ws","RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{}}
            ]}),
            None,
        )
        .unwrap(),
    ));
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    // Ends the running slice at the next interrupt point, exactly as an
    // exhausted time budget does.
    let preempt = lua.create_function(|_, ()| {
        scheduler::request_preemption();
        Ok(())
    });
    lua.globals().set("__preempt", preempt.unwrap()).unwrap();
    (lua, sched)
}

/// Runs `source` as a game script with a slice no wall clock can end, so the
/// only preemptions are the script's own `__preempt()` calls. Returns the
/// script's `__result` and how many times the task was preempted.
fn run(lua: &Lua, sched: &scheduler::SchedulerRef, source: &str) -> (String, usize) {
    lua.globals().set("__done", false).unwrap();
    let source = format!(
        r#"
        local function at(n, f)
            for _ = 1, n do f = coroutine.wrap(f) end
            return pcall(f)
        end
        -- Which of 194..199 nested wraps around f run: Luau raises "C stack
        -- overflow" only when the count lands exactly on the limit.
        local function row(f)
            local out = {{}}
            for n = 194, 199 do
                local ok, e = at(n, f)
                assert(ok or string.find(e, "C stack overflow", 1, true), e)
                table.insert(out, ok and "1" or "0")
            end
            return table.concat(out)
        end
        local function spin() local y = 0 for i = 1, 3 do y += i end return y end
        {source}
        __done = true"#
    );
    let f = lua.load(&source).set_name("=Workspace.LocalScript").into_function().unwrap();
    let policy =
        scheduler::TaskPolicy::new(Duration::from_secs(600), Duration::from_secs(600), true).unwrap();
    scheduler::enqueue_with_policy(lua, f, MultiValue::new(), policy).unwrap();
    let started = Instant::now();
    let mut preempted = 0;
    while !lua.globals().get::<bool>("__done").unwrap() {
        assert!(started.elapsed() < Duration::from_secs(120), "task did not finish");
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_secs(60));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        preempted += report.preempted;
    }
    (lua.globals().get::<String>("__result").unwrap(), preempted)
}

#[test]
fn a_preempted_wrap_chain_overflows_at_the_same_depth_as_one_that_ran_on() {
    let (lua, sched) = setup();
    let (result, preempted) = run(
        &lua,
        &sched,
        r#"
        local folder = Instance.new("Folder")
        local proxy = setmetatable({}, {__index = function() return 1 end})
        local ops = {
            function() return folder.Name end,
            function() return proxy.x end,
            function() return (string.gsub("a", "a", function() return "b" end)) end,
        }
        local out = {}
        for _, preempt in {false, true} do
            for _, op in ops do
                table.insert(out, row(function()
                    if preempt then __preempt() spin() end
                    return op()
                end))
            end
        end
        __result = table.concat(out, " ")
        "#,
    );
    // Each chain that reached its function was really cut: 194..198 nested
    // wraps x 3 operations (199 fails to resume before it gets there).
    assert!(preempted >= 15, "preempted {preempted} times");
    // 196 run, 197 lands on the limit, 198 steps over it (as on a Roblox
    // client); before the fix the preempted rows read 111100.
    assert_eq!(result, ["111010"; 6].join(" "));
}

#[test]
fn a_preempted_iterator_call_keeps_the_level_it_costs() {
    let (lua, sched) = setup();
    let (result, preempted) = run(
        &lua,
        &sched,
        r#"
        local folder = Instance.new("Folder")
        local op = function() return folder.Name end
        local out = {row(op)}
        -- A for loop calls a function iterator through a yieldable C call,
        -- one C-call level deeper than the loop.
        for _, preempt in {false, true} do
            for value in function(_, last)
                if last then return nil end
                if preempt then __preempt() spin() end
                return row(op)
            end do
                table.insert(out, value)
            end
        end
        -- Back in the loop's frame the level is gone again.
        table.insert(out, row(op))
        __result = table.concat(out, " ")
        "#,
    );
    assert!(preempted >= 1, "preempted {preempted} times");
    assert_eq!(result, "111010 110100 110100 111010");
}

#[test]
fn a_real_yield_still_drops_a_suspended_calls_level_like_luau() {
    // Not a preemption: Luau (and so a Roblox client) resumes the iterator
    // at the thread's base count, the depth the loop itself runs at.
    let (lua, sched) = setup();
    let (result, preempted) = run(
        &lua,
        &sched,
        r#"
        local folder = Instance.new("Folder")
        local op = function() return folder.Name end
        local out = {}
        for value in function(_, last)
            if last then return nil end
            local before = row(op)
            task.wait()
            return before .. ">" .. row(op)
        end do
            table.insert(out, value)
        end
        table.insert(out, row(op))
        __result = table.concat(out, " ")
        "#,
    );
    assert_eq!(preempted, 0);
    assert_eq!(result, "110100>111010 111010");
}

#[test]
fn a_preempted_call_that_errors_leaves_the_caller_at_its_own_depth() {
    let (lua, sched) = setup();
    let (result, preempted) = run(
        &lua,
        &sched,
        r#"
        local folder = Instance.new("Folder")
        local op = function() return folder.Name end
        local out = {row(op)}
        for _ = 1, 3 do
            local ok, e = pcall(coroutine.wrap(function()
                __preempt() spin()
                error("boom", 0)
            end))
            assert(not ok and e == "boom", e)
            -- and a preempted call that returns normally
            assert(pcall(coroutine.wrap(function() __preempt() spin() return 1 end)))
        end
        table.insert(out, row(op))
        -- Preempted again later, the thread's real yields still behave.
        task.wait()
        table.insert(out, row(op))
        __result = table.concat(out, " ")
        "#,
    );
    assert!(preempted >= 6, "preempted {preempted} times");
    assert_eq!(result, "111010 111010 111010");
}

/// The same script, run once straight through and once preempted at every
/// `maybe()`, measures the same C-stack depth at every point: inside and after
/// iterator calls, pcalls of C functions, wrap chains, caught errors (nested,
/// in a wrapped coroutine, through an xpcall handler) and real yields mixed
/// with preemptions.
#[test]
fn preemptions_never_change_the_depth_a_script_measures() {
    let script = r#"
        local folder = Instance.new("Folder")
        local op = function() return folder.Name end
        local function maybe() if P then __preempt() spin() end end
        local out = {}
        -- an iterator inside a pcall, preempted in the iterator and the body
        table.insert(out, (select(2, pcall(function()
            local acc = {}
            for v in function(_, last) if last then return nil end maybe() return row(op) end do
                table.insert(acc, v)
                maybe()
                table.insert(acc, row(op))
            end
            maybe()
            table.insert(acc, row(op))
            return table.concat(acc, ",")
        end))))
        -- nested pcalls: an inner error caught after a preemption, then one further out
        table.insert(out, (select(2, pcall(function()
            local acc = {}
            local ok = pcall(function()
                maybe()
                pcall(function() maybe() error("inner") end)
                table.insert(acc, row(op))
                maybe()
                error("mid")
            end)
            table.insert(acc, row(op))
            maybe()
            table.insert(acc, tostring(ok))
            return table.concat(acc, ",")
        end))))
        -- an xpcall handler's depth
        table.insert(out, (select(2, pcall(function()
            local seen = "?"
            xpcall(function() maybe() error("x") end, function(e) seen = row(op) return e end)
            return seen .. ">" .. row(op)
        end))))
        -- a wrap chain that pcalls a C function (the next wrap) at each level
        table.insert(out, (select(2, pcall(function()
            local f = function() maybe() return row(op) end
            for _ = 1, 5 do
                local g = f
                f = coroutine.wrap(function() local _, v = pcall(g) maybe() return v .. "/" .. row(op) end)
            end
            return f()
        end))))
        -- an iterator inside a wrapped coroutine that then errors
        table.insert(out, (select(2, pcall(function()
            local acc = {}
            local ok = pcall(coroutine.wrap(function()
                for v in function(_, last) if last then return nil end maybe() return row(op) end do
                    table.insert(acc, v)
                end
                maybe()
                error("wrapped")
            end))
            table.insert(acc, row(op))
            return table.concat(acc, ",") .. ":" .. tostring(ok)
        end))))
        -- built-in iterators and a non-yieldable comparator
        table.insert(out, (select(2, pcall(function()
            local acc = {}
            for _ in ipairs({1, 2}) do maybe() table.insert(acc, row(op)) end
            local t = {3, 1, 2}
            table.sort(t, function(a, b) return a < b end)
            maybe()
            table.insert(acc, row(op))
            return table.concat(acc, ",")
        end))))
        -- preemptions before and after real yields inside nested pcalls
        table.insert(out, (select(2, pcall(function()
            local acc = {}
            pcall(function()
                maybe()
                table.insert(acc, row(op))
                task.wait()
                table.insert(acc, row(op))
                maybe()
                table.insert(acc, row(op))
                pcall(function() maybe() task.wait() maybe() table.insert(acc, row(op)) end)
                table.insert(acc, row(op))
            end)
            table.insert(acc, row(op))
            return table.concat(acc, ",")
        end))))
        __result = table.concat(out, " | ")
    "#;
    let mut results = Vec::new();
    for preempt in [false, true] {
        let (lua, sched) = setup();
        lua.globals().set("P", preempt).unwrap();
        let (result, preempted) = run(&lua, &sched, script);
        assert_eq!(preempted > 0, preempt, "preempted {preempted} times");
        results.push(result);
    }
    // Run straight through, the iterator measures one level deeper than its loop.
    assert!(results[0].starts_with("110100,111010,111010 |"), "{}", results[0]);
    assert_eq!(results[1], results[0]);
}
