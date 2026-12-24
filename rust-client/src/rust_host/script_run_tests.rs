//! A game script's run between two yields is never split by the frame.
//!
//! Rove's scheduler ends a resume when its time slice or the step's budget runs
//! out. Roblox never does that to a script: physics, frame events and other
//! scripts all wait until it yields. A run cut this way therefore goes on in
//! the same step, before the step returns. Executor jobs keep their slices, and
//! a cut the host asks for (a full mutation journal) still waits a frame.

use crate::rust_host::{frame_phases, scheduler, world};
use mlua::{Function, Lua, MultiValue, Thread, Value};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn setup() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let snapshot = json!({
        "version": 1,
        "sequence": 0,
        "services": {"Workspace": "ws", "RunService": "run", "Players": "players"},
        "nodes": [
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2}},
            {"id":"run","class_name":"RunService","name":"RunService","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"s","class_name":"LocalScript","name":"Trains","parent":"game"}
        ]
    });
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    crate::rust_host::install_bindings(&lua, &ctx).unwrap();
    frame_phases::install_world(&ctx);
    crate::rust_host::write_rules::off_for_tests();
    (lua, ctx, sched)
}

/// Queue `source` as a thread owned by `owner` ("script:<id>" for a game script).
fn queue(lua: &Lua, owner: &str, source: &str) -> Thread {
    let function = lua.load(source).into_function().unwrap();
    scheduler::enqueue_owned(lua, function, MultiValue::new(), owner.into()).unwrap()
}

fn global(lua: &Lua, name: &str) -> Value {
    lua.globals().get(name).unwrap()
}

const BUSY_THEN_WAIT: &str = r#"
    local t = os.clock()
    while os.clock() - t < 0.05 do end
    ran = true
    task.wait()
    after = true
"#;

#[test]
fn a_game_script_run_past_the_step_budget_ends_in_that_step() {
    let (lua, _ctx, sched) = setup();
    let thread = queue(&lua, "script:s", BUSY_THEN_WAIT);
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.preempted >= 1, "the slice still ends the resume");
    assert_eq!(global(&lua, "ran"), Value::Boolean(true));
    assert_eq!(global(&lua, "after"), Value::Nil, "task.wait() still yields");
    assert!(thread.is_resumable());
}

#[test]
fn an_executor_run_past_the_step_budget_still_goes_on_next_step() {
    let (lua, _ctx, sched) = setup();
    let thread = queue(&lua, "", BUSY_THEN_WAIT);
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    assert!(report.preempted >= 1);
    assert_eq!(global(&lua, "ran"), Value::Nil, "cut at the budget");
    let mut steps = 1;
    while global(&lua, "ran") == Value::Nil && steps < 200 {
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
        steps += 1;
    }
    assert_eq!(global(&lua, "ran"), Value::Boolean(true));
    assert!(steps > 2, "spread over {steps} steps");
    assert!(thread.is_resumable());
}

#[test]
fn physics_never_steps_inside_a_game_script_run() {
    // Jailbreak's TrainSystem pivots a new car 13 studs above the fallen-parts
    // height, and `WeldAllTo` unanchors it before `base.Anchored = true`.
    let (lua, ctx, sched) = setup();
    lua.load(
        r#"
        setphysicsenabled(true)
        workspace.Gravity = 2000
        workspace.FallenPartsDestroyHeight = -350
        local car = Instance.new("Model")
        car.Name = "Car"
        local base = Instance.new("Part")
        base.Name = "Base"
        base.Anchored = true
        base.Size = Vector3.new(4, 1, 4)
        base.CFrame = CFrame.new(0, -349, 0)
        base.Parent = car
        car.Parent = workspace
        "#,
    )
    .exec()
    .unwrap();
    queue(
        &lua,
        "script:s",
        r#"
        local base = workspace.Car.Base
        base.Anchored = false
        local t = os.clock()
        while os.clock() - t < 0.08 do end
        base.Anchored = true
        done = true
        "#,
    );
    let started = Instant::now();
    for _ in 0..8 {
        let report = frame_phases::step(&lua, &ctx, &sched, started, 1.0 / 60.0, Duration::from_millis(20)).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert_eq!(global(&lua, "done"), Value::Boolean(true));
    let (parent, y, anchored): (String, f64, bool) = lua
        .load(
            r#"
            local base = game:GetService("Workspace"):FindFirstChild("Car") and workspace.Car:FindFirstChild("Base")
            if not base then return "gone", 0, false end
            return base.Parent:GetFullName(), base.Position.Y, base.Anchored
            "#,
        )
        .eval()
        .unwrap();
    assert_eq!(parent, "Workspace.Car");
    assert_eq!(y, -349.0, "the car never moved while it was unanchored");
    assert!(anchored);
}

#[test]
fn a_game_script_task_spawn_returns_after_the_thread_yields() {
    // task.spawn runs the new thread up to its first yield before it returns,
    // however long that takes (Rove gives it 100 ms before cutting it).
    let (lua, _ctx, sched) = setup();
    queue(
        &lua,
        "script:s",
        r#"
        local seen
        task.spawn(function()
            local t = os.clock()
            while os.clock() - t < 0.15 do end
            seen = "spawned ran"
            task.wait()
            seen = "resumed"
        end)
        order = seen
        "#,
    );
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let order: Option<String> = lua.globals().get("order").unwrap();
    assert_eq!(order.as_deref(), Some("spawned ran"));
}

#[test]
fn a_cut_the_host_asks_for_still_waits_for_the_next_step() {
    let (lua, _ctx, sched) = setup();
    lua.globals()
        .set(
            "fill_journal",
            lua.create_function(|_, ()| {
                scheduler::request_preemption();
                Ok(())
            })
            .unwrap(),
        )
        .unwrap();
    let thread = queue(
        &lua,
        "script:s",
        r#"
        local t = os.clock()
        while os.clock() - t < 0.02 do end
        fill_journal()
        local n = 0
        for i = 1, 1000 do n += i end
        after_cut = n
        "#,
    );
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    assert_eq!(global(&lua, "after_cut"), Value::Nil, "the frame ends first");
    assert!(thread.is_resumable());
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    assert_eq!(global(&lua, "after_cut"), Value::Integer(500500));
}

#[test]
fn a_game_script_that_never_yields_still_times_out() {
    let (lua, _ctx, sched) = setup();
    // A new thread takes the running thread's policy: queue the game script
    // from a parent whose non-yielding limit is short.
    lua.globals()
        .set(
            "queue_script",
            lua.create_function(|lua, function: Function| {
                scheduler::enqueue_owned(lua, function, MultiValue::new(), "script:s".into())
            })
            .unwrap(),
        )
        .unwrap();
    let mut policy = scheduler::TaskPolicy::default();
    policy.non_yielding_limit = Duration::from_millis(60);
    let parent = lua
        .load("child = queue_script(function() while true do end end)")
        .into_function()
        .unwrap();
    scheduler::enqueue_with_policy(&lua, parent, MultiValue::new(), policy).unwrap();
    let started = Instant::now();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
    assert!(
        report.errors.iter().any(|error| error.starts_with(scheduler::SCRIPT_TIMEOUT)),
        "{:?}",
        report.errors
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    let child: Thread = lua.globals().get("child").unwrap();
    assert!(!child.is_resumable() || scheduler::snapshot(&sched).pending_tasks == 0);
}
