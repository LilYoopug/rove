use super::{host_io_bindings as host, scheduler, world};
use mlua::{Lua, MultiValue};
use serde_json::json;
use std::{
    cell::RefCell,
    io::{Read, Write},
    net::TcpListener,
    rc::Rc,
    time::{Duration, Instant},
};

fn fixture() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        world::World::from_snapshot(
            &json!({
                "version":1,"sequence":0,"nodes":[{"id":"game","class_name":"DataModel",
                "name":"game","parent":null,"properties":{}}]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    (lua, world, scheduler)
}

fn drive(lua: &Lua, scheduler: &scheduler::SchedulerRef, thread: &mlua::Thread) -> MultiValue {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        host::pump(lua).unwrap();
        scheduler::step(lua, scheduler, Instant::now(), Duration::from_millis(10));
        match scheduler::take_outcome(scheduler, thread) {
            Some(scheduler::TaskOutcome::Completed(values)) => return values,
            Some(scheduler::TaskOutcome::Error(error)) => panic!("host call failed: {error}"),
            _ => {}
        }
        assert!(
            Instant::now() < deadline,
            "local host operation did not finish"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn http_await_uses_local_worker_and_preserves_binary_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut input = Vec::new();
        while !input.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            input.push(byte[0]);
            assert!(input.len() < 16_384);
        }
        let request = String::from_utf8_lossy(&input).to_lowercase();
        assert!(!request.contains("\r\ncookie:"));
        assert!(!request.contains("\r\nauthorization:"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\na\0b")
            .unwrap();
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load("local url=...; local r=request({Url=url}); return r.StatusCode, r.Body")
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_i64(), Some(200));
    assert_eq!(result[1].as_string().unwrap().as_bytes().as_ref(), b"a\0b");
    host::close(&lua);
    server.join().unwrap();
}

/// A request made inside a coroutine the script resumed itself: the resumer
/// gets control back with no values, and the coroutine continues with the
/// response. Roblox (checked with MarketplaceService:GetProductInfo): wrap
/// returns nothing, resume returns only true, the status is "suspended"
/// while waiting and "dead" afterwards.
#[test]
fn http_await_inside_a_script_resumed_coroutine_suspends_it_and_continues() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for body in ["one", "two"] {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut input = Vec::new();
            while !input.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                input.push(byte[0]);
                assert!(input.len() < 16_384);
            }
            stream
                .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{body}").as_bytes())
                .unwrap();
        }
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"local url = ...
            local seen = {}
            local wrapped = table.pack(coroutine.wrap(function()
                local ok, response = pcall(request, {Url = url})
                seen.wrap = ok and response.Body or response
            end)())
            while seen.wrap == nil do task.wait() end
            local thread = coroutine.create(function()
                seen.resume = request({Url = url}).Body
            end)
            local resumed = table.pack(coroutine.resume(thread))
            local status = coroutine.status(thread)
            while seen.resume == nil do task.wait() end
            return wrapped.n, seen.wrap, resumed.n, resumed[1], status, seen.resume, coroutine.status(thread)"#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert_eq!(result[0].as_i64(), Some(0), "wrap returned values");
    assert_eq!(text(1), "one");
    assert_eq!((result[2].as_i64(), result[3].as_boolean()), (Some(1), Some(true)), "resume returned values");
    assert_eq!(text(4), "suspended");
    assert_eq!(text(5), "two");
    assert_eq!(text(6), "dead");
    host::close(&lua);
    server.join().unwrap();
}

/// Answers one request per body, in order, then stops.
fn serve(listener: TcpListener, bodies: &'static [&'static str]) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for body in bodies {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut input = Vec::new();
            while !input.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                input.push(byte[0]);
                assert!(input.len() < 16_384);
            }
            stream
                .write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                        .as_bytes(),
                )
                .unwrap();
        }
    })
}

/// The scheduler has run this coroutine before (it took over its task.wait),
/// but the request is made while the script resumes it: that resume returns
/// only `true`, not the host's wait marker, and the response still arrives.
#[test]
fn http_await_in_a_coroutine_the_scheduler_ran_before_yields_nothing_to_its_resumer() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve(listener, &["one"]);
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"local url = ...
            local seen = {}
            local thread = coroutine.create(function()
                task.wait()
                seen.ready = true
                coroutine.yield()
                seen.body = request({Url = url}).Body
            end)
            coroutine.resume(thread)
            while not seen.ready do task.wait() end
            task.wait()
            local resumed = table.pack(coroutine.resume(thread))
            while seen.body == nil do task.wait() end
            return resumed.n, resumed[1], seen.body"#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!((result[0].as_i64(), result[1].as_boolean()), (Some(1), Some(true)), "resume returned values");
    assert_eq!(result[2].as_string().map(|s| s.to_string_lossy()).as_deref(), Some("one"));
    host::close(&lua);
    server.join().unwrap();
}

/// A new coroutine can get the address of a finished task, whose diagnostics
/// row the scheduler still keeps. A request inside it (the script resumed it)
/// must not be taken for that task: its yield would go to its resumer instead
/// of the scheduler, and its result would be thrown away as belonging to a
/// completed task, so the call would never return.
#[test]
fn http_await_in_a_coroutine_at_a_finished_tasks_address_still_gets_its_result() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve(listener, &["one"]);
    let (lua, _world, scheduler) = fixture();
    let run = |source: &str, args: Vec<mlua::Value>| {
        let function = lua.load(source).into_function().unwrap();
        let task = scheduler::enqueue_with_policy(
            &lua,
            function,
            MultiValue::from_vec(args),
            scheduler::TaskPolicy::default(),
        )
        .unwrap();
        drive(&lua, &scheduler, &task)
    };
    run("for _ = 1, 64 do task.spawn(function() end) end", Vec::new());
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    let rows = scheduler.clone();
    let known = lua
        .create_function(move |_, thread: mlua::Thread| Ok(scheduler::diagnostics(&rows, &thread).is_some()))
        .unwrap();
    let result = run(
        r#"local url, known = ...
        local keep, body, chosen = {}, nil, nil
        for index = 1, 512 do
            local thread = coroutine.create(function() body = request({Url = url}).Body end)
            if known(thread) then chosen = thread break end
            keep[index] = thread
        end
        if not chosen then return "no coroutine got a finished task's address" end
        local resumed = table.pack(coroutine.resume(chosen))
        while body == nil do task.wait() end
        return body, resumed.n"#,
        vec![mlua::Value::String(lua.create_string(url).unwrap()), mlua::Value::Function(known)],
    );
    assert_eq!(result[0].as_string().map(|s| s.to_string_lossy()).as_deref(), Some("one"));
    assert_eq!(result[1].as_i64(), Some(1), "resume returned values");
    host::close(&lua);
    server.join().unwrap();
}

/// game:HttpGet inside coroutine.wrap, with pcall around the call, and from a
/// coroutine resumed inside another one, as a script that loads other scripts
/// may call it. Each call returns its body; none of them hands the host's
/// wait marker to the script that resumed it. (Luarmor's own loader is not
/// known to call it so: its test script passed before this worked again.)
#[test]
fn game_http_get_inside_nested_script_resumed_coroutines_returns_its_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve(listener, &["one", "two"]);
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"local url = ...
            local seen = {}
            local wrapped = table.pack(pcall(coroutine.wrap(function()
                seen.get = game:HttpGet(url)
            end)))
            while seen.get == nil do task.wait() end
            local inner_resumed
            local outer = table.pack(coroutine.wrap(function()
                local inner = coroutine.create(function()
                    local ok, body = pcall(function() return game:HttpGet(url) end)
                    seen.nested = ok and body or ("failed: " .. tostring(body))
                end)
                inner_resumed = table.pack(coroutine.resume(inner))
            end)())
            while seen.nested == nil do task.wait() end
            return wrapped.n, wrapped[1], seen.get, outer.n, inner_resumed.n, inner_resumed[1], seen.nested"#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert_eq!((result[0].as_i64(), result[1].as_boolean()), (Some(1), Some(true)), "the wrapped call handed its resumer values");
    assert_eq!(text(2), "one");
    assert_eq!(result[3].as_i64(), Some(0), "the outer wrap returned values");
    assert_eq!((result[4].as_i64(), result[5].as_boolean()), (Some(1), Some(true)), "the inner resume returned values");
    assert_eq!(text(6), "two");
    host::close(&lua);
    server.join().unwrap();
}

/// A coroutine the script closes while its request is still on the way leaves
/// nothing behind in the scheduler once the answer arrives. Its record used
/// to stay, marked as waiting for an event, and a task started later at the
/// same address inherited the mark: it never woke from its first task.wait.
#[test]
fn a_coroutine_closed_while_its_request_is_pending_leaves_no_scheduler_record() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve(listener, &["one"]);
    let (lua, _world, scheduler) = fixture();
    let run = |source: &str, args: Vec<mlua::Value>| {
        let function = lua.load(source).into_function().unwrap();
        let task = scheduler::enqueue_with_policy(
            &lua,
            function,
            MultiValue::from_vec(args),
            scheduler::TaskPolicy::default(),
        )
        .unwrap();
        drive(&lua, &scheduler, &task)
    };
    let records = scheduler.clone();
    let parked = lua
        .create_function(move |_, thread: mlua::Thread| Ok(scheduler::is_parked(&records, &thread)))
        .unwrap();
    let closed = run(
        r#"local url, parked = ...
        local thread = coroutine.create(function() request({Url = url}) end)
        coroutine.resume(thread)
        local waiting = parked(thread)
        coroutine.close(thread)
        -- The answer arrives for a coroutine that is dead by then.
        for _ = 1, 200 do
            if not parked(thread) then break end
            task.wait()
        end
        return waiting, parked(thread)"#,
        vec![mlua::Value::String(lua.create_string(url).unwrap()), mlua::Value::Function(parked.clone())],
    );
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    let later = run(
        r#"local parked = ...
        local keep, found, woke = {}, false, false
        for index = 1, 512 do
            task.spawn(function()
                keep[index] = coroutine.running()
                if not parked(keep[index]) then return end
                found = true
                task.wait()
                woke = true
            end)
            if found then break end
        end
        if not found then return "no record" end
        for _ = 1, 100 do
            if woke then break end
            task.wait()
        end
        return woke and "woke" or "never woke""#,
        vec![mlua::Value::Function(parked)],
    );
    let later = later[0].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert_ne!(later, "never woke", "a task at the closed coroutine's address stayed parked");
    assert_eq!(
        (closed[0].as_boolean(), closed[1].as_boolean()),
        (Some(true), Some(false)),
        "the closed coroutine's record was kept"
    );
    assert_eq!(scheduler::snapshot(&scheduler).waiting, 0);
    host::close(&lua);
    server.join().unwrap();
}

/// Answers one request with `body`, `delay` after reading it.
fn serve_late(listener: TcpListener, delay: Duration, body: &'static str) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut input = Vec::new();
        while !input.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            input.push(byte[0]);
            assert!(input.len() < 16_384);
        }
        std::thread::sleep(delay);
        // Whether the client still listens is not this helper's business.
        let _ = stream.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
        );
    })
}

/// A script resumes a coroutine that waits in request() before the answer
/// has come: request() raises there. The answer that comes later belonged to
/// that call. It used to resume the coroutine once more, wherever it had
/// yielded by then, and hand that yield the response table.
#[test]
fn an_answer_that_comes_after_the_script_resumed_the_coroutine_is_dropped() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve_late(listener, Duration::from_millis(150), "late");
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"local url = ...
            local seen = {}
            local thread = coroutine.create(function()
                local ok, problem = pcall(request, {Url = url})
                seen.request = ok and "answered" or problem
                -- It goes on to wait for something of its own.
                seen.first = table.pack(coroutine.yield("first"))
                seen.second = table.pack(coroutine.yield("second"))
            end)
            coroutine.resume(thread)
            local early = table.pack(coroutine.resume(thread, "early"))
            -- The answer comes while the coroutine sits in its own yield.
            local deadline = os.clock() + 0.6
            while os.clock() < deadline do task.wait() end
            local status, untouched = coroutine.status(thread), seen.first == nil
            local mine = table.pack(coroutine.resume(thread, "mine"))
            return tostring(seen.request), early[2], status, untouched, seen.first[1], mine[2], seen.second == nil"#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert!(text(0).contains("the waiting coroutine was resumed before its result arrived"), "{}", text(0));
    assert_eq!(text(1), "first");
    assert_eq!(text(2), "suspended");
    assert_eq!(result[3].as_boolean(), Some(true), "the late answer resumed the coroutine in its own yield");
    assert_eq!(text(4), "mine");
    assert_eq!(text(5), "second");
    assert_eq!(result[6].as_boolean(), Some(true), "the coroutine was resumed once more than the script did");
    host::close(&lua);
    server.join().unwrap();
}

/// The same for a task the scheduler runs, resumed early by another script:
/// request() raises the same error, and the wait the task starts afterwards
/// runs its own length and returns its own elapsed time, not the response.
#[test]
fn a_task_resumed_before_its_answer_keeps_its_next_wait_to_itself() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve_late(listener, Duration::from_millis(150), "late");
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"local url = ...
            local seen = {}
            local worker = task.spawn(function()
                local ok, problem = pcall(request, {Url = url})
                seen.request = ok and "answered" or problem
                seen.waited = table.pack(task.wait(0.5))
            end)
            task.spawn(worker, "early")
            while seen.waited == nil do task.wait() end
            local elapsed = seen.waited[1]
            return tostring(seen.request), seen.waited.n, type(elapsed), type(elapsed) == "number" and elapsed >= 0.45"#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert!(text(0).contains("the waiting coroutine was resumed before its result arrived"), "{}", text(0));
    assert_eq!(result[1].as_i64(), Some(1));
    assert_eq!(text(2), "number", "the wait returned the late answer");
    assert_eq!(result[3].as_boolean(), Some(true), "the late answer cut the wait short");
    assert_eq!(scheduler::snapshot(&scheduler).waiting, 0);
    host::close(&lua);
    server.join().unwrap();
}

/// The answer is already queued for the coroutine when a script, running
/// first, resumes it: the queued answer is dropped at its turn.
#[test]
fn an_answer_already_queued_is_dropped_when_a_script_resumes_the_coroutine_first() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let server = serve(listener, &["ready"]);
    let (lua, _world, scheduler) = fixture();
    lua.globals().set("url", url).unwrap();
    lua.load(
        r#"seen = {}
        thread = coroutine.create(function()
            local ok, problem = pcall(request, {Url = url})
            seen.request = ok and "answered" or problem
            seen.first = table.pack(coroutine.yield("first"))
        end)
        coroutine.resume(thread)"#,
    )
    .exec()
    .unwrap();
    // The answer is ready before anything takes it.
    server.join().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    lua.load("task.defer(function() early = table.pack(coroutine.resume(thread, 'early')) end)").exec().unwrap();
    assert_eq!(host::pump(&lua).unwrap(), 1, "the answer was not ready in time for this test");
    let report = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let (request, early, status, untouched): (String, String, String, bool) = lua
        .load("return tostring(seen.request), tostring(early and early[2]), coroutine.status(thread), seen.first == nil")
        .eval()
        .unwrap();
    assert!(request.contains("the waiting coroutine was resumed before its result arrived"), "{request}");
    assert_eq!(early, "first");
    assert_eq!(status, "suspended");
    assert!(untouched, "the queued answer resumed the coroutine in its own yield");
    assert_eq!(scheduler::snapshot(&scheduler).ready, 0);
    host::close(&lua);
}

/// A request made where its thread cannot yield (in a table.sort comparator)
/// fails there as its yield does, and starts nothing. The request used to go
/// out first: its answer came with no wait to take it and resumed the
/// coroutine at its next yield, handing that yield the response table.
#[test]
fn a_request_where_the_thread_cannot_yield_fails_there_and_sends_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    // Answers a request that comes while the test runs; says whether one came.
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut input = Vec::new();
            while !input.ends_with(b"\r\n\r\n") && input.len() < 16_384 {
                let mut byte = [0];
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                input.push(byte[0]);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nlate");
            return true;
        }
        false
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"local url = ...
            local seen = {}
            local thread = coroutine.create(function()
                local ok, problem = pcall(table.sort, {3, 1, 2}, function(a, b)
                    request({Url = url})
                    return a < b
                end)
                seen.request = ok and "answered" or tostring(problem)
                seen.first = table.pack(coroutine.yield("first"))
            end)
            coroutine.resume(thread)
            -- Time for an answer to come, were a request on its way.
            local deadline = os.clock() + 0.8
            while os.clock() < deadline do task.wait() end
            local status, untouched = coroutine.status(thread), seen.first == nil
            local mine = table.pack(coroutine.resume(thread, "mine"))
            return seen.request, status, untouched, seen.first and seen.first[1], mine[1]"#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert!(text(0).contains("attempt to yield across metamethod/C-call boundary"), "{}", text(0));
    assert_eq!(text(1), "suspended");
    assert_eq!(result[2].as_boolean(), Some(true), "an answer resumed the coroutine at its next yield");
    assert_eq!(text(3), "mine");
    assert_eq!(result[4].as_boolean(), Some(true));
    assert_eq!(scheduler::snapshot(&scheduler).waiting, 0, "the coroutine was left waiting for an answer");
    host::close(&lua);
    assert!(!server.join().unwrap(), "the request went out");
}

/// A server that answers one request with each of `status_lines` (what
/// follows "HTTP/1.1 " on the first line), in order, and a body of "nope".
fn answer_with(listener: TcpListener, status_lines: &'static [&'static str]) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for status in status_lines {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut input = Vec::new();
            while !input.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                input.push(byte[0]);
                assert!(input.len() < 16_384);
            }
            let head = String::from_utf8_lossy(&input).to_lowercase();
            let body_len = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0; body_len];
            stream.read_exact(&mut body).unwrap();
            if head.contains("transfer-encoding: chunked") {
                let mut chunked = Vec::new();
                while !chunked.ends_with(b"0\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    chunked.push(byte[0]);
                    assert!(chunked.len() < 16_384);
                }
            }
            stream
                .write_all(
                    format!("HTTP/1.1 {status}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope")
                        .as_bytes(),
                )
                .unwrap();
        }
    })
}

/// What `source` returns, called with `url`, once its requests are done.
fn run_with_url(lua: &Lua, scheduler: &scheduler::SchedulerRef, source: &str, url: String) -> MultiValue {
    let function = lua.load(source).into_function().unwrap();
    let task = scheduler::enqueue_with_policy(
        lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    drive(lua, scheduler, &task)
}

#[test]
fn http_get_and_post_report_a_failed_status_the_way_roblox_does() {
    // Roblox raises "HTTP 404 (Not Found)" from game:HttpGet / HttpPost: the status
    // code, then the server's reason phrase in brackets. Scripts match on that text.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/gone", listener.local_addr().unwrap());
    let server = answer_with(listener, &["404 Not Found", "503 Backend.max_conn reached"]);
    let (lua, _world, scheduler) = fixture();
    let result = run_with_url(
        &lua,
        &scheduler,
        r#"
        local url = ...
        local ok1, e1 = pcall(function() return game:HttpGet(url) end)
        local ok2, e2 = pcall(function() return game:HttpPost(url, "x") end)
        return ok1, e1, ok2, e2
    "#,
        url,
    );
    assert_eq!(result[0].as_boolean(), Some(false));
    assert_eq!(result[1].as_string().unwrap().to_str().unwrap(), "HTTP 404 (Not Found)");
    assert_eq!(result[2].as_boolean(), Some(false));
    assert_eq!(
        result[3].as_string().unwrap().to_str().unwrap(),
        "HTTP 503 (Backend.max_conn reached)"
    );
    host::close(&lua);
    server.join().unwrap();
}

#[test]
fn a_failed_status_with_no_reason_phrase_is_the_code_alone() {
    // The client has two formats, "HTTP %d (%s)" and "HTTP %d", and uses the
    // second when the server's status line carries no reason phrase: a
    // server may end the line after the code, or after a space.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/gone", listener.local_addr().unwrap());
    let server = answer_with(listener, &["404 ", "503", "500 Internal Server Error"]);
    let (lua, _world, scheduler) = fixture();
    let result = run_with_url(
        &lua,
        &scheduler,
        r#"
        local url = ...
        local _, e1 = pcall(function() return game:HttpGet(url) end)
        local _, e2 = pcall(function() return game:HttpPost(url, "x") end)
        local _, e3 = pcall(function() return game:HttpGetAsync(url) end)
        return e1, e2, e3
    "#,
        url,
    );
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    assert_eq!(text(0), "HTTP 404");
    assert_eq!(text(1), "HTTP 503");
    assert_eq!(text(2), "HTTP 500 (Internal Server Error)");
    host::close(&lua);
    server.join().unwrap();
}

#[test]
fn http_get_and_post_report_a_request_that_got_no_answer_the_way_roblox_does() {
    // Roblox's HTTP stack names a request that got no answer, and raises
    // "HttpError: " and the name: ConnectFail when nothing listens there,
    // InvalidUrl for an address that is not HTTP. `request` is the
    // executor's own function and keeps Rove's account of the failure.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (lua, _world, scheduler) = fixture();
    let result = run_with_url(
        &lua,
        &scheduler,
        r#"
        local url = ...
        local ok1, e1 = pcall(function() return game:HttpGet(url) end)
        local ok2, e2 = pcall(function() return game:HttpPost(url, "x") end)
        local ok3, e3 = pcall(function() return game:HttpGetAsync(url) end)
        local ok4, e4 = pcall(function() return game:HttpGet("gopher://example.invalid/") end)
        local ok5, e5 = pcall(function() return request({Url = url}) end)
        return ok1, e1, ok2, e2, ok3, e3, ok4, e4, ok5, tostring(e5)
    "#,
        format!("http://{closed}/"),
    );
    let text = |index: usize| result[index].as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
    for index in [0, 2, 4, 6, 8] {
        assert_eq!(result[index].as_boolean(), Some(false), "call {}", index / 2 + 1);
    }
    assert_eq!(text(1), "HttpError: ConnectFail");
    assert_eq!(text(3), "HttpError: ConnectFail");
    assert_eq!(text(5), "HttpError: ConnectFail");
    assert_eq!(text(7), "HttpError: InvalidUrl");
    let request_error = text(9);
    assert!(
        request_error.contains("network: ") && request_error.contains("Connection Failed") && !request_error.contains("HttpError"),
        "{request_error}"
    );
    host::close(&lua);
}

#[test]
fn setclipboard_never_raises_without_a_clipboard_and_getclipboard_reads_it_back() {
    // Unit tests see a machine with no clipboard (host_io), as a server with no
    // graphical session is. An executor's setclipboard returns nothing there too.
    let (lua, _world, _scheduler) = fixture();
    lua.load(
        r#"
        local ok, value = pcall(setclipboard, "copied by a script")
        assert(ok and value == nil, tostring(value))
        assert(select('#', setclipboard("again")) == 0)
        assert(getclipboard() == "again")
        toclipboard("from toclipboard")
        assert(getclipboard() == "from toclipboard")
        setrbxclipboard("from setrbxclipboard")
        assert(getclipboard() == "from setrbxclipboard")
        local big_ok, big_error = pcall(setclipboard, string.rep("a", 128 * 1024 + 1))
        assert(not big_ok and tostring(big_error):find("exceeds 128 KiB", 1, true))
        assert(getclipboard() == "from setrbxclipboard")
    "#,
    )
    .exec()
    .unwrap();
    host::close(&lua);
}

#[test]
fn websocket_delivers_buffered_frames_and_binary_echo_then_closes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/echo", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        socket
            .send(tungstenite::Message::Text("ready".into()))
            .unwrap();
        let message = socket.read().unwrap();
        assert!(message.is_binary());
        socket.send(message).unwrap();
        assert!(socket.read().unwrap().is_close());
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"
        local socket = WebSocket.connect(...)
        local messages, closes = {}, 0
        socket.OnMessage:Connect(function(data) table.insert(messages,data) end)
        socket.OnClose:Connect(function() closes += 1 end)
        socket:Send("a\0b", true)
        while #messages < 2 do task.wait(0.002) end
        socket:Close()
        task.wait(0)
        return messages[1], messages[2], closes
    "#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_string().unwrap().to_str().unwrap(), "ready");
    assert_eq!(result[1].as_string().unwrap().as_bytes().as_ref(), b"a\0b");
    assert_eq!(result[2].as_i64(), Some(1));
    host::close(&lua);
    server.join().unwrap();
}

#[test]
fn console_input_resumes_only_the_pending_request_and_destroy_wakes_waiters() {
    let (lua, _world, scheduler) = fixture();
    let function = lua.load("return rconsoleinput()").into_function().unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::new(),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(20));
    let events = host::drain(&lua);
    let id = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "input")
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    assert!(host::command(&lua, &json!({"action":"input","id":id+1,"text":"wrong"})).is_err());
    host::command(&lua, &json!({"action":"input","id":id,"text":"answer"})).unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_string().unwrap().to_str().unwrap(), "answer");
    let function = lua
        .load("return pcall(rconsoleinput)")
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::new(),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(20));
    lua.load("rconsoledestroy()").exec().unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_boolean(), Some(false));
    assert!(result[1]
        .as_string()
        .unwrap()
        .to_string_lossy()
        .contains("destroyed"));
    host::close(&lua);
}

#[test]
fn teleport_queue_and_clear_aliases_validate_and_reclaim_capacity() {
    let (lua, _world, _scheduler) = fixture();
    lua.load(
        r#"
        assert(rawequal(queue_on_teleport, queueonteleport))
        assert(rawequal(queue_on_teleport, queueontp))
        assert(rawequal(clearteleportqueue, clear_teleport_queue))
        assert(rawequal(clearteleportqueue, cleartpqueue))
        assert(rawequal(clearteleportqueue, clear_queue_on_teleport))
        assert(rawequal(clearteleportqueue, clearqueueonteleport))

        queue_on_teleport("return 'first'")
        queueonteleport("return 'second'")
        assert(not pcall(queue_on_teleport, "if then syntax error"))

        local queued = getteleportqueue()
        assert(#queued == 2 and queued[1] == "return 'first'" and queued[2] == "return 'second'")
    "#,
    )
    .exec()
    .unwrap();

    let peek = host::command(&lua, &json!({ "action": "teleport_peek" })).unwrap();
    let peek_items = peek.as_array().unwrap();
    assert_eq!(peek_items.len(), 2);
    assert_eq!(peek_items[0]["source"], "return 'first'");
    assert_eq!(peek_items[1]["source"], "return 'second'");
    assert_eq!(
        host::command(&lua, &json!({ "action": "state" })).unwrap()["queued_scripts"],
        2
    );

    lua.load("clearteleportqueue(); assert(#getteleportqueue() == 0)")
        .exec()
        .unwrap();
    assert_eq!(
        host::command(&lua, &json!({ "action": "teleport_peek" }))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        host::command(&lua, &json!({ "action": "state" })).unwrap()["queued_scripts"],
        0
    );

    // Fill the 16-entry teleport queue, clear via clear_teleport_queue, and verify capacity resets.
    lua.load(
        r#"
        for idx = 1, 16 do
            queue_on_teleport("return " .. tostring(idx))
        end
        assert(#getteleportqueue() == 16)
        assert(not pcall(queue_on_teleport, "return 17"))
        clear_teleport_queue()
        assert(#getteleportqueue() == 0)
        queueonteleport("return 'after_clear'")
        local after = getteleportqueue()
        assert(#after == 1 and after[1] == "return 'after_clear'")
    "#,
    )
    .exec()
    .unwrap();
    host::close(&lua);
}

#[test]
fn host_io_closures_are_marked_executor_and_excluded_from_getrenv_and_filtergc() {
    let (lua, _world, _scheduler) = fixture();
    let ok: bool = lua
        .load(
            r#"
            local host_closures = {
                request, http_request, http.request,
                HttpGet, httpget, http.HttpGet,
                game.HttpGet, game.HttpGetAsync,
                decompile,
                WebSocket.connect, WebSocket.Connect,
                queue_on_teleport, queueonteleport, queueontp,
                clearteleportqueue, clear_teleport_queue, cleartpqueue,
                clear_queue_on_teleport, clearqueueonteleport, getteleportqueue,
                setclipboard, toclipboard, setrbxclipboard,
                rconsoleprint, consoleprint, rprintconsole, printconsole,
                rconsolewarn, consolewarn, rconsoleinfo, consoleinfo,
                rconsoleerror, rconsoleerr, consoleerror,
                rconsolecreate, consolecreate, rconsoleshow,
                rconsolehide, consolehide,
                rconsoleclear, consoleclear,
                rconsolesettitle, rconsolename, consolesettitle,
                rconsolereset, rconsoledestroy, consoledestroy,
                rconsoleinput, consoleinput, rconsoleinputsubmit,
            }
            for idx, fn_val in ipairs(host_closures) do
                assert(type(fn_val) == "function", "missing host I/O closure at index " .. tostring(idx))
                assert(isexecutorclosure(fn_val), "unmarked host I/O closure at index " .. tostring(idx))
                assert(checkclosure(fn_val), "checkclosure false on host I/O closure at index " .. tostring(idx))
                assert(isourclosure(fn_val), "isourclosure false on host I/O closure at index " .. tostring(idx))
            end

            local renv = getrenv()
            for _, forbidden in ipairs({
                "request", "http_request", "http", "HttpGet", "httpget",
                "decompile", "WebSocket", "Websocket", "websocket", "ws",
                "queue_on_teleport", "queueonteleport", "queueontp",
                "clearteleportqueue", "clear_teleport_queue", "cleartpqueue",
                "clear_queue_on_teleport", "clearqueueonteleport", "getteleportqueue",
                "setclipboard", "toclipboard", "setrbxclipboard",
                "rconsoleprint", "consoleprint", "rprintconsole", "printconsole",
                "rconsolewarn", "consolewarn", "rconsoleinfo", "consoleinfo",
                "rconsoleerror", "rconsoleerr", "consoleerror",
                "rconsolecreate", "consolecreate", "rconsoleshow",
                "rconsolehide", "consolehide",
                "rconsoleclear", "consoleclear",
                "rconsolesettitle", "rconsolename", "consolesettitle",
                "rconsolereset", "rconsoledestroy", "consoledestroy",
                "rconsoleinput", "consoleinput", "rconsoleinputsubmit",
            }) do
                assert(renv[forbidden] == nil, "host I/O symbol leaked into getrenv: " .. forbidden)
            end

            local non_executor_functions = filtergc("function")
            for _, candidate in ipairs(non_executor_functions) do
                assert(not isexecutorclosure(candidate), "filtergc returned an executor closure")
                assert(candidate ~= request and candidate ~= decompile and candidate ~= WebSocket.connect)
                assert(candidate ~= rconsoleinput and candidate ~= queue_on_teleport)
                assert(candidate ~= clearteleportqueue)
            end
            return true
        "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    host::close(&lua);
}

#[test]
fn request_reads_options_headers_and_cookies_through_metatables() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/meta", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut input = Vec::new();
        while !input.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            input.push(byte[0]);
            assert!(input.len() < 16_384);
        }
        let head = String::from_utf8_lossy(&input).to_lowercase();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
            .unwrap_or(0);
        let mut body = vec![0; len];
        stream.read_exact(&mut body).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
        (head, String::from_utf8(body).unwrap())
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"
        local url = ...
        local base = {["X-Inherited"] = "from-index", ["X-Own"] = "shadowed"}
        local headers = setmetatable({["X-Own"] = "own"}, {__index = base})
        local iterated = setmetatable({}, {__iter = function()
            return next, {["X-Iter"] = "from-iter"}
        end})
        local merged = setmetatable({}, {__index = setmetatable(iterated, {__iter = getmetatable(iterated).__iter, __index = headers})})
        local cookies = setmetatable({}, {__index = {session = "abc"}})
        local defaults = {Url = url, Method = "post", Body = "hi", Headers = merged, Cookies = cookies}
        local options = setmetatable({}, {__index = function(_, key) return defaults[key] end})
        local r = request(options)
        return r.StatusCode, r.Body
    "#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_i64(), Some(200));
    assert_eq!(result[1].as_string().unwrap().to_str().unwrap(), "ok");
    host::close(&lua);
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("post /meta "), "{head}");
    assert!(head.contains("\r\nx-iter: from-iter"), "{head}");
    assert!(head.contains("\r\nx-own: own"), "{head}");
    assert!(head.contains("\r\nx-inherited: from-index"), "{head}");
    assert!(head.contains("\r\ncookie: session=abc"), "{head}");
    assert_eq!(body, "hi");
}

#[test]
fn request_options_index_sees_request_directly_above_it() {
    // An executor's request is a C function: an __index on its options runs
    // with request at debug level 2 and request's caller at level 3. Rove's
    // Luau glue used to put two extra frames between them.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/levels", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut input = Vec::new();
        while !input.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            input.push(byte[0]);
            assert!(input.len() < 16_384);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"
        local url = ...
        local fields = {Url = url, Method = "GET"}
        local seen = {}
        local caller
        local options = setmetatable({}, {__index = function(_, key)
            table.insert(seen, key .. "=" .. tostring(debug.info(2, "f") == request) .. "," .. tostring(debug.info(3, "f") == caller))
            return fields[key]
        end})
        caller = function() return request(options) end
        local r = caller()
        return r.StatusCode, table.concat(seen, " ")
    "#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    host::close(&lua);
    server.join().unwrap();
    assert_eq!(result[0].as_i64(), Some(200));
    let seen = result[1].as_string().unwrap().to_str().unwrap().to_string();
    assert!(!seen.is_empty());
    for entry in seen.split(' ') {
        assert!(entry.ends_with("=true,true"), "{seen}");
    }
}

/// A buffer sent over a WebSocket goes as a binary frame unless the caller
/// asks for text (sUNC v2.2.2's binary/text check), and a request Body may
/// be a buffer (it is sent as its bytes).
#[test]
fn websocket_sends_a_buffer_as_binary_and_request_takes_a_buffer_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/echo", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        let first = socket.read().unwrap();
        assert!(first.is_binary(), "{first:?}");
        assert_eq!(first.into_data().as_ref(), b"\xff\0b");
        let second = socket.read().unwrap();
        assert!(second.is_text(), "{second:?}");
        socket.send(tungstenite::Message::Text("done".into())).unwrap();
        assert!(socket.read().unwrap().is_close());
    });
    let (lua, _world, scheduler) = fixture();
    let function = lua
        .load(
            r#"
        local socket = WebSocket.connect(...)
        local messages = {}
        socket.OnMessage:Connect(function(data) table.insert(messages, data) end)
        socket:Send(buffer.fromstring("\255\0b"))
        socket:Send(buffer.fromstring("text"), false)
        assert(not pcall(socket.Send, socket, {}))
        while #messages < 1 do task.wait(0.002) end
        socket:Close()
        return messages[1]
    "#,
        )
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_string().unwrap().to_str().unwrap(), "done");
    server.join().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/post", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut input = Vec::new();
        while !input.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            input.push(byte[0]);
            assert!(input.len() < 16_384);
        }
        let head = String::from_utf8_lossy(&input).to_lowercase();
        assert!(head.contains("content-length: 3"), "{head}");
        let mut body = [0u8; 3];
        stream.read_exact(&mut body).unwrap();
        assert_eq!(&body, b"a\0z");
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
    });
    let function = lua
        .load("local url=...; local r=request({Url=url, Method='POST', Body=buffer.fromstring('a\\0z')}); return r.StatusCode, r.Body")
        .into_function()
        .unwrap();
    let task = scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![mlua::Value::String(lua.create_string(url).unwrap())]),
        scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let result = drive(&lua, &scheduler, &task);
    assert_eq!(result[0].as_i64(), Some(200));
    assert_eq!(result[1].as_string().unwrap().to_str().unwrap(), "ok");
    host::close(&lua);
    server.join().unwrap();
}
