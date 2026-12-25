//! A thread that ends where the scheduler does not see it (finished or failed
//! under a script's `coroutine.resume`, closed with `coroutine.close`, or
//! collected while it was suspended) leaves no record behind. Records are kept
//! by thread address, and the VM gives a dead thread's address to a later one:
//! a record marked as waiting for an event made the task that inherited it
//! stop for good at its first yield (20 of 4000 new tasks never woke from
//! `task.wait` after 20 coroutines were closed inside `Event:Wait()`).
use super::*;

fn runtime() -> (Lua, SchedulerRef) {
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(Scheduler::new()));
    install(&lua, &scheduler).unwrap();
    (lua, scheduler)
}

fn run(lua: &Lua, scheduler: &SchedulerRef, source: &str) {
    lua.load(source).exec().unwrap();
    let report = step(lua, scheduler, Instant::now(), Duration::from_millis(200));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

fn collect(lua: &Lua) {
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
}

/// Start `count` tasks that each wait one step, and return how many of them
/// never came back from the wait.
fn tasks_that_never_wake(lua: &Lua, scheduler: &SchedulerRef, count: usize) -> usize {
    lua.load(format!(
        "woke, started = 0, 0
        for _ = 1, {count} do
            task.spawn(function()
                started += 1
                task.wait()
                woke += 1
            end)
        end"
    ))
    .exec()
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let report = step(lua, scheduler, Instant::now(), Duration::from_millis(200));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let (woke, started): (usize, usize) = lua.load("return woke, started").eval().unwrap();
        assert_eq!(started, count);
        if woke == count || (report.ready == 0 && report.sleeping == 0) || Instant::now() >= deadline {
            return count - woke;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Twenty tasks suspended in a plain `coroutine.yield()`, kept in `threads`.
const SUSPENDED: &str = "threads = {}
    for i = 1, 20 do
        task.spawn(function()
            threads[i] = coroutine.running()
            coroutine.yield()
            if fail then error('failed after the script resumed it') end
        end)
    end";

fn records(scheduler: &SchedulerRef) -> (usize, usize) {
    let snapshot = snapshot(scheduler);
    (snapshot.active_tasks, snapshot.waiting)
}

#[test]
fn a_task_the_script_resumes_to_its_end_leaves_no_record() {
    let (lua, scheduler) = runtime();
    run(&lua, &scheduler, SUSPENDED);
    assert_eq!(records(&scheduler), (20, 20));
    run(&lua, &scheduler, "for _, thread in threads do assert(coroutine.resume(thread)) end");
    assert_eq!(records(&scheduler), (0, 0), "finished tasks kept their records");
    // The same through coroutine.wrap's resume, and for a task that fails.
    run(&lua, &scheduler, SUSPENDED);
    run(
        &lua,
        &scheduler,
        "fail = true
        for _, thread in threads do assert(not coroutine.resume(thread)) end
        fail = false",
    );
    assert_eq!(records(&scheduler), (0, 0), "failed tasks kept their records");
    run(&lua, &scheduler, "threads = nil");
    collect(&lua);
    assert_eq!(tasks_that_never_wake(&lua, &scheduler, 2000), 0);
    assert_eq!(records(&scheduler), (0, 0));
}

#[test]
fn a_job_the_script_resumes_to_its_end_is_reported_finished() {
    // A job whose result the host waits for (an executed script) yields, and
    // another thread resumes it to its end: its values go to that resumer.
    // The job used to stay "running" for good, as nothing would resume it.
    let (lua, scheduler) = runtime();
    let job = enqueue_with_policy(
        &lua,
        lua.load("job = coroutine.running() coroutine.yield() return 'for the resumer'").into_function().unwrap(),
        MultiValue::new(),
        TaskPolicy::default(),
    )
    .unwrap();
    step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(matches!(take_outcome(&scheduler, &job), Some(TaskOutcome::Yielded(_))));
    run(&lua, &scheduler, "resumed = table.pack(coroutine.resume(job))");
    let resumed: String = lua.load("return tostring(resumed[1]) .. ' ' .. tostring(resumed[2])").eval().unwrap();
    assert_eq!(resumed, "true for the resumer");
    assert!(matches!(take_outcome(&scheduler, &job), Some(TaskOutcome::Completed(_))));
    assert_eq!(records(&scheduler), (0, 0));
}

#[test]
fn a_resume_refused_at_the_c_call_limit_leaves_the_task_its_record() {
    // At the C-call limit the VM refuses to resume a coroutine ("C stack
    // overflow") and leaves it suspended as it was. Such a resume also returns
    // an error, and it was taken for the end of the task: the task, still
    // waiting, lost its record and was reported finished.
    let (lua, scheduler) = runtime();
    let job = enqueue_with_policy(
        &lua,
        lua.load("target = coroutine.running() while true do coroutine.yield() end").into_function().unwrap(),
        MultiValue::new(),
        TaskPolicy::default(),
    )
    .unwrap();
    step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(matches!(take_outcome(&scheduler, &job), Some(TaskOutcome::Yielded(_))));
    assert_eq!(records(&scheduler), (1, 1));
    run(
        &lua,
        &scheduler,
        r#"local function at(n, f)
            for _ = 1, n do f = coroutine.wrap(f) end
            return pcall(f)
        end
        -- The depth at which a resume is refused, found with coroutines of
        -- its own: one level less, a resumed coroutine runs and fails there.
        local limit
        for n = 120, 240 do
            local probe = coroutine.create(function() end)
            local ok, resumed = at(n, function() return coroutine.resume(probe) end)
            if ok and resumed == false and coroutine.status(probe) == "suspended" then limit = n break end
        end
        assert(limit, "no depth refused a resume")
        local _, resumed, problem = at(limit, function() return coroutine.resume(target) end)
        refused = resumed == false and tostring(problem) or nil
        status = coroutine.status(target)"#,
    );
    let (refused, status): (Option<String>, String) = lua.load("return refused, status").eval().unwrap();
    assert!(refused.as_deref().is_some_and(|text| text.contains("C stack overflow")), "{refused:?}");
    assert_eq!(status, "suspended");
    assert_eq!(records(&scheduler), (1, 1), "the task the VM did not resume lost its record");
    assert!(take_outcome(&scheduler, &job).is_none(), "the task was reported finished");
    // It runs on as before, and its end is still seen.
    run(&lua, &scheduler, "assert(coroutine.resume(target)) assert(coroutine.status(target) == 'suspended')");
    assert_eq!(records(&scheduler), (1, 1));
    run(&lua, &scheduler, "assert(coroutine.close(target)) target = nil");
    assert_eq!(records(&scheduler), (0, 0));
}

#[test]
fn a_task_closed_while_it_is_suspended_leaves_no_record() {
    let (lua, scheduler) = runtime();
    run(&lua, &scheduler, SUSPENDED);
    assert_eq!(records(&scheduler), (20, 20));
    run(&lua, &scheduler, "for _, thread in threads do assert(coroutine.close(thread)) end threads = nil");
    assert_eq!(records(&scheduler), (0, 0), "closed tasks kept their records");
    collect(&lua);
    assert_eq!(tasks_that_never_wake(&lua, &scheduler, 2000), 0);
    assert_eq!(records(&scheduler), (0, 0));
}

#[test]
fn a_task_collected_while_it_is_suspended_leaves_no_record() {
    let (lua, scheduler) = runtime();
    // Nothing keeps these: no script holds them and no event will resume them.
    run(&lua, &scheduler, "for _ = 1, 20 do task.spawn(function() coroutine.yield() end) end");
    assert_eq!(records(&scheduler), (20, 20));
    collect(&lua);
    assert_eq!(records(&scheduler), (0, 0), "collected tasks kept their records");
    assert_eq!(tasks_that_never_wake(&lua, &scheduler, 2000), 0);
    assert_eq!(records(&scheduler), (0, 0));
}

#[test]
fn a_coroutine_closed_while_it_sleeps_or_is_queued_is_retired_at_its_turn() {
    let (lua, scheduler) = runtime();
    // A coroutine the script resumed that sleeps in task.wait, one queued by
    // task.defer and one delayed, each closed before its turn. Their queue
    // entries hold the threads, so no other thread gets their addresses
    // before the turn that retires them.
    run(
        &lua,
        &scheduler,
        "local sleeper = coroutine.create(function() task.wait(0.01) end)
        coroutine.resume(sleeper)
        coroutine.close(sleeper)
        local deferred = coroutine.create(function() end)
        task.defer(deferred)
        coroutine.close(deferred)
        local delayed = task.delay(0.01, function() end)
        coroutine.close(delayed)",
    );
    let report = step(&lua, &scheduler, Instant::now() + Duration::from_millis(50), Duration::from_millis(50));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!((report.ready, report.sleeping), (0, 0), "their queue entries were kept");
    assert_eq!(records(&scheduler), (0, 0), "closed coroutines kept their records");
    collect(&lua);
    assert_eq!(tasks_that_never_wake(&lua, &scheduler, 2000), 0);
}

#[test]
fn a_thread_freed_while_the_scheduler_is_busy_is_retired_before_the_next_record() {
    let (lua, scheduler) = runtime();
    run(&lua, &scheduler, "task.spawn(function() coroutine.yield() end)");
    assert_eq!(records(&scheduler), (1, 1));
    {
        // The collector runs wherever the VM allocates, also inside a
        // scheduler call: the freed thread's record waits for the call's end.
        let _busy = scheduler.borrow_mut();
        collect(&lua);
    }
    assert!(!scheduler.borrow().freed.0.borrow().is_empty(), "the freed thread was not noted");
    assert_eq!(records(&scheduler), (1, 1));
    assert_eq!(tasks_that_never_wake(&lua, &scheduler, 500), 0);
    assert!(scheduler.borrow().freed.0.borrow().is_empty());
    assert_eq!(records(&scheduler), (0, 0));
}

#[test]
fn a_new_thread_never_takes_over_the_record_at_its_address() {
    // Whatever left a record behind, a thread the VM has just made cannot be
    // the task that record describes.
    let (lua, scheduler) = runtime();
    let thread = lua.create_thread(lua.load("coroutine.yield()").into_function().unwrap()).unwrap();
    let key = thread_key(&thread);
    {
        let mut state = scheduler.borrow_mut();
        state.set_task_parked(key, true);
        let task = state.tasks.get_mut(&key).unwrap();
        task.identity = 2;
        task.context_cached = true;
        task.owner = Arc::from("script:stale");
    }
    assert_eq!(records(&scheduler), (1, 1));
    assert!(is_parked(&scheduler, &thread));
    // The VM's notice of a new thread at this address.
    let state = thread.to_pointer() as *mut mlua::ffi::lua_State;
    unsafe { thread_event(state, state) };
    assert_eq!(records(&scheduler), (0, 0));
    assert!(!is_parked(&scheduler, &thread));
}

fn world_runtime() -> (Lua, super::super::world::WorldRef, SchedulerRef) {
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(Scheduler::new()));
    install(&lua, &scheduler).unwrap();
    let ctx = Rc::new(RefCell::new(
        super::super::world::World::from_snapshot(
            &serde_json::json!({
                "version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
                    {"id":"game","class_name":"DataModel","name":"game"},
                    {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    super::super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, scheduler)
}

#[test]
fn a_coroutine_closed_inside_an_engine_wait_leaves_no_record() {
    // The waits scripts spend their time in: Event:Wait() and WaitForChild.
    let (lua, _ctx, scheduler) = world_runtime();
    run(&lua, &scheduler, "");
    let before = records(&scheduler);
    run(
        &lua,
        &scheduler,
        r#"local event = Instance.new("BindableEvent")
        local folder = Instance.new("Folder")
        for index = 1, 10 do
            local waiting = coroutine.create(function() event.Event:Wait() end)
            coroutine.resume(waiting)
            assert(coroutine.status(waiting) == "suspended")
            coroutine.close(waiting)
            local looking = coroutine.create(function() folder:WaitForChild("Never" .. index) end)
            coroutine.resume(looking)
            assert(coroutine.status(looking) == "suspended")
            coroutine.close(looking)
            -- One the script resumes itself, to its end.
            local resumed = coroutine.create(function() event.Event:Wait() end)
            coroutine.resume(resumed)
            coroutine.resume(resumed)
            assert(coroutine.status(resumed) == "dead")
        end
        event:Fire()"#,
    );
    assert_eq!(records(&scheduler), before, "coroutines that died in a wait kept their records");
    collect(&lua);
    assert_eq!(tasks_that_never_wake(&lua, &scheduler, 2000), 0);
    assert_eq!(records(&scheduler), before);
}
