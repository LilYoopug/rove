//! A script that nests calls and resumes deeper than the native stack holds
//! ends in a "C stack overflow" error and runs on, as Luau does at its C-call
//! limit, instead of overflowing the stack and aborting the client. The
//! session worker runs scripts on a 2 MB thread, so the shapes run on one.
use super::{
    scheduler::{self, Scheduler, SchedulerRef},
    world::{World, WorldRef},
};
use mlua::{Lua, MultiValue};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const WORKER_STACK: usize = 2 * 1024 * 1024;

fn runtime(immediate: bool) -> (Lua, WorldRef, SchedulerRef) {
    let mut workspace = json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}});
    if immediate {
        workspace["properties"]["SignalBehavior"] = json!({"$enum":{"type":"SignalBehavior","value":1}});
    }
    let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        workspace
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

/// Runs `source` as a game script on a new thread with a native stack of
/// `stack` bytes until it sets `__done`, and returns its `__result` and the
/// errors the scheduler reported for its threads. A native stack overflow
/// aborts the test binary.
fn run_on_stack(stack: usize, immediate: bool, source: &'static str) -> (String, Vec<String>) {
    let (result, errors, _) = run_on_stack_measured(stack, immediate, source);
    (result, errors)
}

/// The size of the calling thread's native stack, as the VM's native stack
/// guard reads it (rust-runtime-sys native_stack.cpp), or 0 where it cannot.
fn native_stack_size() -> usize {
    unsafe extern "C" {
        fn rove_thread_stack_bounds(low: *mut usize, high: *mut usize) -> std::os::raw::c_int;
    }
    let (mut low, mut high) = (0usize, 0usize);
    if unsafe { rove_thread_stack_bounds(&mut low, &mut high) } == 0 {
        return 0;
    }
    high - low
}

/// `run_on_stack`, and the size of the native stack the thread really got.
fn run_on_stack_measured(stack: usize, immediate: bool, source: &'static str) -> (String, Vec<String>, usize) {
    std::thread::Builder::new()
        .name("native-stack-test".into())
        .stack_size(stack)
        .spawn(move || {
            let actual = native_stack_size();
            let (lua, _ctx, sched) = runtime(immediate);
            lua.globals().set("__done", false).unwrap();
            let f = lua
                .load(format!("{source}\n__done = true"))
                .set_name("=Workspace.LocalScript")
                .into_function()
                .unwrap();
            // A slice no wall clock ends: the shapes run to their end in one go.
            let policy = scheduler::TaskPolicy::new(Duration::from_secs(600), Duration::from_secs(600), true)
                .unwrap();
            scheduler::enqueue_with_policy(&lua, f, MultiValue::new(), policy).unwrap();
            let started = Instant::now();
            let mut errors = Vec::new();
            while !lua.globals().get::<bool>("__done").unwrap() {
                assert!(started.elapsed() < Duration::from_secs(120), "the script did not finish");
                errors.extend(scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50)).errors);
            }
            errors.extend(scheduler::drain_errors(&sched));
            (lua.globals().get::<String>("__result").unwrap(), errors, actual)
        })
        .unwrap()
        .join()
        .unwrap()
}

fn depth(result: &str) -> u32 {
    result.parse().unwrap_or_else(|_| panic!("not a depth: {result}"))
}

fn overflowed(errors: &[String]) -> bool {
    errors.iter().any(|error| error.contains("C stack overflow"))
}

#[test]
fn task_spawn_recursing_into_itself_still_runs_200_levels() {
    // The scheduler's own nesting limit, unchanged: 200 nested task.spawn
    // calls run and the next fails with "C stack overflow". On a stack big
    // enough for an unoptimized build's frames.
    let (result, errors) = run_on_stack(
        64 * 1024 * 1024,
        false,
        r#"
        local depth = 0
        local function f() depth += 1 task.spawn(f) end
        f()
        __result = tostring(depth)
        "#,
    );
    assert_eq!(depth(&result), 201, "{errors:?}");
    assert!(overflowed(&errors), "{errors:?}");
}

#[test]
fn task_spawn_recursing_into_itself_on_a_small_stack_ends_in_c_stack_overflow() {
    // Where 200 levels of the scheduler's own frames do not fit (an
    // unoptimized build on the worker's stack, or a smaller stack), the
    // native stack guard ends the recursion instead. glibc hands a new
    // thread a cached stack of up to four times the size it asks for, so the
    // small stack stays under a quarter of an earlier test thread's 2 MB (a
    // 512 KB thread ran on one of those).
    for stack in [WORKER_STACK, 448 * 1024] {
        let (result, errors, actual) = run_on_stack_measured(
            stack,
            false,
            r#"
            local depth = 0
            local function f() depth += 1 task.spawn(f) end
            f()
            __result = tostring(depth)
            "#,
        );
        if stack < WORKER_STACK {
            assert!(actual <= 2 * stack, "asked for a {stack}-byte stack, ran on {actual} bytes");
        }
        assert!((1..=201).contains(&depth(&result)), "{result}");
        assert!(overflowed(&errors), "{stack}: {errors:?}");
    }
}

#[test]
fn task_spawn_nested_under_deep_coroutine_wraps_ends_in_c_stack_overflow() {
    // The shape that crashed the client: each level calls task.spawn at the
    // bottom of 190 nested coroutine.wrap calls, and the spawned function
    // does it again. Each scheduler resume started a fresh C-call count, so
    // about 35 levels filled a 2 MB stack; now the levels held below a resume
    // carry over and the fifth nested task.spawn fails.
    let (result, errors) = run_on_stack(
        WORKER_STACK,
        false,
        r#"
        local depth = 0
        local function nest()
            depth += 1
            local f = function() task.spawn(nest) end
            for _ = 1, 190 do f = coroutine.wrap(f) end
            f()
        end
        local ok, e = pcall(nest)
        assert(ok, tostring(e))
        -- the script and its other threads run on
        local ran = false
        task.spawn(function() ran = true end)
        assert(ran)
        __result = tostring(depth)
        "#,
    );
    let depth = depth(&result);
    assert!((2..=10).contains(&depth), "{depth} {errors:?}");
    assert!(overflowed(&errors), "{errors:?}");
}

#[test]
fn a_suspended_thread_task_spawn_resumes_under_deep_coroutine_wraps_ends_in_c_stack_overflow() {
    let (result, errors) = run_on_stack(
        WORKER_STACK,
        false,
        r#"
        local depth = 0
        local function nest()
            depth += 1
            local co = coroutine.create(function() coroutine.yield() nest() end)
            coroutine.resume(co)
            local f = function() task.spawn(co) end
            for _ = 1, 190 do f = coroutine.wrap(f) end
            f()
        end
        local ok, e = pcall(nest)
        assert(ok, tostring(e))
        __result = tostring(depth)
        "#,
    );
    let depth = depth(&result);
    assert!((2..=10).contains(&depth), "{depth} {errors:?}");
    assert!(overflowed(&errors), "{errors:?}");
}

#[test]
fn coroutine_resume_nested_under_deep_coroutine_wraps_fails_where_the_c_call_count_runs_out() {
    // coroutine.resume carries the resuming thread's C-call count, as Luau's
    // lua_resume does: the second level's wraps reach the limit.
    let (result, errors) = run_on_stack(
        WORKER_STACK,
        false,
        r#"
        local depth, failure = 0, nil
        local function nest()
            depth += 1
            local f = function()
                local ok, e = coroutine.resume(coroutine.create(nest))
                if not ok then failure = e end
            end
            for _ = 1, 190 do f = coroutine.wrap(f) end
            f()
        end
        local ok, e = pcall(nest)
        assert(ok, tostring(e))
        assert(string.find(tostring(failure), "C stack overflow", 1, true), tostring(failure))
        __result = tostring(depth)
        "#,
    );
    assert_eq!(depth(&result), 2, "{errors:?}");
}

#[test]
fn deferred_threads_under_deep_coroutine_wraps_run_one_at_a_time() {
    // task.defer runs the thread at the end of the step, not on the caller's
    // native stack: every level runs, up to Roblox's re-entrancy limit (80).
    let (result, _errors) = run_on_stack(
        WORKER_STACK,
        false,
        r#"
        local depth = 0
        local function nest()
            depth += 1
            local f = function() task.defer(nest) end
            for _ = 1, 190 do f = coroutine.wrap(f) end
            f()
        end
        nest()
        local last, still = -1, 0
        while still < 10 do
            task.wait()
            if depth == last then still += 1 else last, still = depth, 0 end
        end
        __result = tostring(depth)
        "#,
    );
    assert_eq!(depth(&result), 81);
}

#[test]
fn immediate_event_handlers_nested_under_deep_coroutine_wraps_wait_for_the_next_resumption() {
    // In an Immediate place a handler runs inside Fire, on the firing
    // script's native stack. Where the VM would refuse to resume it, the
    // delivery stays queued and runs at the next resumption point instead,
    // as when the native stack runs low, up to Roblox's re-entrancy limit.
    let (result, errors) = run_on_stack(
        WORKER_STACK,
        true,
        r#"
        local depth = 0
        local event = Instance.new("BindableEvent")
        local function nest()
            depth += 1
            local f = function() event:Fire() end
            for _ = 1, 190 do f = coroutine.wrap(f) end
            f()
        end
        event.Event:Connect(nest)
        local ok, e = pcall(nest)
        assert(ok, tostring(e))
        local nested = depth
        assert(nested >= 2 and nested <= 10, nested)
        local last, still = -1, 0
        while still < 10 do
            task.wait()
            if depth == last then still += 1 else last, still = depth, 0 end
        end
        __result = tostring(depth)
        "#,
    );
    assert_eq!(depth(&result), 81, "{errors:?}");
    assert!(!overflowed(&errors), "{errors:?}");
}
