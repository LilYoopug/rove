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
    std::thread::Builder::new()
        .name("native-stack-test".into())
        .stack_size(stack)
        .spawn(move || {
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
            (lua.globals().get::<String>("__result").unwrap(), errors)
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
    // native stack guard ends the recursion instead.
    for stack in [WORKER_STACK, 512 * 1024] {
        let (result, errors) = run_on_stack(
            stack,
            false,
            r#"
            local depth = 0
            local function f() depth += 1 task.spawn(f) end
            f()
            __result = tostring(depth)
            "#,
        );
        assert!((1..=201).contains(&depth(&result)), "{result}");
        assert!(overflowed(&errors), "{stack}: {errors:?}");
    }
}
