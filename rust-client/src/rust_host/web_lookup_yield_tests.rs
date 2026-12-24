//! When a yielding web lookup answers. A Roblox client's web call resumes its
//! caller in a later resumption, so a thread the caller deferred just before
//! the call has run by the time it returns. Rove's reply comes from a worker
//! thread: when the worker finished before the first poll, the call used to
//! return inside itself, and `task.defer(f)` then `GetFriendsInServerAsync()`
//! saw the roster before `f` ran (about one run in a few hundred).
use super::DRIVER;
use crate::rust_host::scheduler;
use mlua::{Function, Lua, MultiValue, Value};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

/// A lookup made by the real driver over `start`/`poll` stand-ins: `start`
/// either answers (`ready`) or hands out a token whose reply is already in.
fn lookup(lua: &Lua, ready: bool, polls: Rc<Cell<u32>>) -> Function {
    let start = lua
        .create_function(move |lua, (_can_wait, _args): (bool, MultiValue)| {
            Ok(if ready {
                MultiValue::from_vec(vec![Value::Boolean(true), Value::String(lua.create_string("cached")?)])
            } else {
                MultiValue::from_vec(vec![Value::Boolean(false), Value::Number(1.0)])
            })
        })
        .unwrap();
    let poll = lua
        .create_function(move |lua, _token: f64| {
            polls.set(polls.get() + 1);
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string("ok")?),
                Value::String(lua.create_string("fetched")?),
            ]))
        })
        .unwrap();
    let factory: Function = lua.load(DRIVER).set_name("=[C]").eval().unwrap();
    factory.call(("GetFriendsInServerAsync", start, poll)).unwrap()
}

fn run(lua: &Lua, sched: &scheduler::SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let f = lua.load(format!("{source}\n__done = true")).into_function().unwrap();
    scheduler::enqueue(lua, f, MultiValue::new()).unwrap();
    let started = Instant::now();
    while !lua.globals().get::<bool>("__done").unwrap() {
        assert!(started.elapsed() < Duration::from_secs(60), "task did not finish");
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
}

fn setup() -> (Lua, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    (lua, sched)
}

#[test]
fn a_reply_that_is_already_in_still_answers_after_deferred_threads_run() {
    let (lua, sched) = setup();
    let polls = Rc::new(Cell::new(0));
    lua.globals().set("lookup", lookup(&lua, false, polls.clone())).unwrap();
    run(&lua, &sched, r#"
        local order = {}
        task.defer(function() table.insert(order, "deferred") end)
        table.insert(order, lookup())
        assert(table.concat(order, " ") == "deferred fetched", table.concat(order, " "))
    "#);
    assert_eq!(polls.get(), 1);
}

#[test]
fn an_answer_the_lookup_already_has_returns_inside_the_call() {
    // Records and cached replies (Start::Ready, the reply cache) are not a
    // web call: they answer at once, before a deferred thread.
    let (lua, sched) = setup();
    let polls = Rc::new(Cell::new(0));
    lua.globals().set("lookup", lookup(&lua, true, polls.clone())).unwrap();
    run(&lua, &sched, r#"
        local order = {}
        task.defer(function() table.insert(order, "deferred") end)
        table.insert(order, lookup())
        assert(table.concat(order, " ") == "cached", table.concat(order, " "))
        task.wait()
        assert(table.concat(order, " ") == "cached deferred", table.concat(order, " "))
    "#);
    assert_eq!(polls.get(), 0);
}
