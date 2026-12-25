//! mlua's protected-call helper closures (the C functions every protected
//! host call runs through) read their argument as a raw pointer, so a script
//! that got hold of one and called it would crash the VM. They are kept for
//! the VM's lifetime, where no script can reach them: these tests enumerate
//! everything a script can enumerate and inspect and find none. The same goes
//! for the thread whose stack holds the host's references (mlua's reference
//! thread): a script that resumed or closed it would wreck them.
use super::{
    scheduler::{self, Scheduler},
    world::{World, WorldRef},
};
use mlua::{Function, Lua, MultiValue, Table, Thread, Value};
use serde_json::json;
use std::{
    cell::RefCell,
    ffi::c_int,
    rc::Rc,
    time::{Duration, Instant},
};

unsafe extern "C-unwind" {
    /// Whether closures of this C function are hidden from scripts (vendor/luau ldo.cpp).
    fn rove_cfunction_hidden(f: Option<mlua::ffi::lua_CFunction>) -> c_int;
    /// Hidden closures alive in the VM's heap (rust-runtime-sys vm_inspection.cpp).
    fn rove_vm_count_hidden_closures(state: *mut mlua::ffi::lua_State) -> c_int;
    /// The thread the VM keeps for the host, or null (vendor/luau ldo.cpp).
    fn rove_host_thread(state: *mut mlua::ffi::lua_State) -> *mut mlua::ffi::lua_State;
}

fn setup() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","PathfindingService":"paths"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"paths","class_name":"PathfindingService","name":"PathfindingService","parent":"game","properties":{},"server_owned":true},
        {"id":"floor","class_name":"Part","name":"Floor","parent":"ws","properties":{"Anchored":true},"server_owned":true}
    ]});
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

/// Runs `source` as a scheduled task to completion.
fn run(lua: &Lua, sched: &scheduler::SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let source = format!("{source}\n__done = true");
    let f = lua.load(&source).into_function().unwrap();
    scheduler::enqueue_with_policy(lua, f, MultiValue::new(), scheduler::TaskPolicy::default()).unwrap();
    for _ in 0..20 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua.globals().get::<bool>("__done").unwrap() {
            return;
        }
    }
    panic!("task did not finish");
}

/// Hidden helper closures alive in the heap.
fn hidden_alive(lua: &Lua) -> i64 {
    unsafe {
        lua.exec_raw::<i64>((), |state| {
            let count = rove_vm_count_hidden_closures(state);
            mlua::ffi::lua_pushnumber(state, f64::from(count));
        })
    }
    .unwrap()
}

/// Whether `function` is a closure of a hidden helper.
fn is_hidden(lua: &Lua, function: &Function) -> bool {
    unsafe {
        lua.exec_raw::<bool>((function.clone(),), |state| {
            let hidden = rove_cfunction_hidden(mlua::ffi::lua_tocfunction(state, -1)) != 0;
            mlua::ffi::lua_pop(state, 1);
            mlua::ffi::lua_pushboolean(state, c_int::from(hidden));
        })
    }
    .unwrap()
}

/// Whether `thread` is the host's own thread; panics if the VM has none.
fn is_host_thread(lua: &Lua, thread: &Thread) -> bool {
    unsafe {
        lua.exec_raw::<bool>((thread.clone(),), |state| {
            let host = rove_host_thread(state);
            assert!(!host.is_null(), "the VM keeps no host thread");
            let same = mlua::ffi::lua_tothread(state, -1) == host;
            mlua::ffi::lua_pop(state, 1);
            mlua::ffi::lua_pushboolean(state, c_int::from(same));
        })
    }
    .unwrap()
}

/// Everything a script can enumerate: both heap snapshots, every filtergc
/// kind, the registry and all tables reachable from any of them (keys and
/// values), then the frames and registers of a stack with a helper on it.
const ENUMERATE: &str = r##"
    local found, seen, threads = {}, {}, {}
    local function add(value)
        if type(value) == "function" and not seen[value] then
            seen[value] = true
            found[#found + 1] = value
        elseif type(value) == "thread" and not seen[value] then
            seen[value] = true
            threads[#threads + 1] = value
        end
    end
    -- A thread of the script's own, kept where the walk below finds it.
    local own = coroutine.create(function() end)
    getgenv().__own_thread = own
    -- Host calls of many kinds, so that their helpers exist.
    local part = Instance.new("Part")
    part.Name = "Probe"
    part.Parent = workspace
    local _ = part.CFrame * CFrame.new(1, 2, 3), workspace:FindFirstChild("Probe"), #workspace:GetChildren()
    local bindable = Instance.new("BindableEvent")
    bindable.Event:Connect(function() end)
    bindable:Fire(1)
    pcall(function() return part.NoSuchMember end)
    game:GetService("PathfindingService"):CreatePath({ AgentRadius = 2 })

    local visited, queue = {}, {}
    visited[visited], visited[queue], visited[found], visited[seen] = true, true, true, true
    visited[threads] = true
    local function walk(root)
        if type(root) ~= "table" or visited[root] then return end
        visited[root] = true
        queue[#queue + 1] = root
        while #queue > 0 do
            local current = table.remove(queue)
            for key, value in next, current do
                add(key)
                add(value)
                if type(key) == "table" and not visited[key] then visited[key] = true queue[#queue + 1] = key end
                if type(value) == "table" and not visited[value] then visited[value] = true queue[#queue + 1] = value end
            end
        end
    end
    local function take(list)
        for _, value in ipairs(list) do
            add(value)
            walk(value)
        end
    end
    take(getgc())
    take(getgc(true))
    take(filtergc("function", {}))
    take(filtergc("function", { IgnoreExecutor = false }))
    take(filtergc("table", {}))
    take(filtergc("table", { IgnoreExecutor = false }))
    assert(getreg() == debug.getregistry() and getreg() == getregistry())
    walk(getreg())
    walk(getrenv())
    walk(getgenv())
    take(getallthreads())
    take(getthreads())
    assert(seen[own], "the walk did not find the script's own thread")

    -- A metamethod the host runs from inside a protected call has the helper
    -- as the frame above it: __index <- helper <- __probe.
    local standin
    local probe = setmetatable({}, { __index = function()
        assert(debug.info(3, "f") == __probe, "expected __index <- helper <- __probe")
        standin = debug.info(2, "f")
        for level = 1, 12 do
            local ok, f = pcall(debug.info, level + 1, "f")
            if ok then add(f) end
            local got, info = pcall(debug.getinfo, level + 1)
            if got and type(info) == "table" then add(info.func) end
            local read, registers = pcall(debug.getstack, level + 1)
            if read and type(registers) == "table" then
                for _, value in pairs(registers) do add(value) walk(value) end
            end
        end
        return nil
    end })
    __probe(probe)
    -- What stack inspection gives for the helper's frame looks like it did
    -- (an unnamed C function) and does nothing when called.
    assert(type(standin) == "function" and iscclosure(standin) and standin ~= __probe)
    assert(debug.info(standin, "n") == "" and debug.info(standin, "s") == "[C]")
    assert(select("#", standin(1, {}, "x")) == 0)
    add(standin)
    __reachable = found
    __threads = threads
"##;

#[test]
fn no_enumeration_or_stack_inspection_gives_a_script_a_protected_call_helper() {
    let (lua, _ctx, sched) = setup();
    let probe = lua
        .create_function(|_, table: Table| {
            // A non-raw read: mlua runs `__index` inside a protected call.
            let _: Value = table.get("anything")?;
            Ok(())
        })
        .unwrap();
    lua.globals().set("__probe", probe).unwrap();
    run(&lua, &sched, ENUMERATE);

    // The helpers exist (the error handler and one per kind of protected call)...
    let alive = hidden_alive(&lua);
    assert!(alive >= 2, "expected the VM to hold helper closures, found {alive}");
    // ...and a script found a great many functions, none of them a helper.
    let reachable: Table = lua.globals().get("__reachable").unwrap();
    let mut checked = 0;
    for function in reachable.sequence_values::<Function>() {
        let function = function.unwrap();
        assert!(
            !is_hidden(&lua, &function),
            "a script reached a protected-call helper: {:?}",
            function.info().name
        );
        checked += 1;
    }
    assert!(checked > 300, "expected to check the VM's functions, saw only {checked}");

    // Nor is any thread it found the one holding the host's references.
    let threads: Table = lua.globals().get("__threads").unwrap();
    let mut threads_checked = 0;
    for thread in threads.sequence_values::<Thread>() {
        assert!(
            !is_host_thread(&lua, &thread.unwrap()),
            "a script reached the host's reference thread"
        );
        threads_checked += 1;
    }
    assert!(threads_checked >= 1);
}

/// Stacks the first test does not read: the thread that resumed the running
/// one (its frames are read through `debug.info(thread, level, "f")`), a
/// chain of nested host calls, and a frame whose host call ends in an error.
const OTHER_STACKS: &str = r##"
    local found, seen = {}, {}
    local function add(value)
        if type(value) == "function" and not seen[value] then
            seen[value] = true
            found[#found + 1] = value
        end
    end

    -- A coroutine reads the frames of the thread that resumed it, which is
    -- inside a host call: resume <- __index <- helper <- __probe.
    local frames = {}
    __probe(setmetatable({}, { __index = function()
        local me = coroutine.running()
        local reader = coroutine.create(function()
            local at
            for level = 0, 60 do
                local ok, f = pcall(debug.info, me, level, "f")
                if not ok or f == nil then break end
                add(f)
                frames[#frames + 1] = f
                if f == __probe and not at then at = #frames end
            end
            return at
        end)
        local ok, at = coroutine.resume(reader)
        assert(ok, at)
        assert(at and at > 1, "__probe is not on the resuming thread's stack")
        local above = frames[at - 1]
        assert(iscclosure(above) and above ~= __probe and debug.info(above, "n") == "")
        assert(select("#", above(1, {}, "x")) == 0)
        return nil
    end }))
    __other_thread_frames = #frames

    -- Twenty host calls nested in each other: every frame and register of
    -- the whole stack, read at the bottom.
    local unnamed_c = 0
    local function deep(n)
        __probe(setmetatable({}, { __index = function()
            if n < 20 then
                deep(n + 1)
                return nil
            end
            for level = 1, 400 do
                local got, f = pcall(debug.info, level, "f")
                if not got or f == nil then break end
                add(f)
                if iscclosure(f) and f ~= __probe and debug.info(f, "n") == "" then unnamed_c += 1 end
                local read, registers = pcall(debug.getstack, level)
                if read and type(registers) == "table" then
                    for _, value in pairs(registers) do add(value) end
                end
            end
            return nil
        end }))
    end
    deep(1)
    assert(unnamed_c >= 20, "expected a frame per nested host call, saw " .. unnamed_c)
    __nested_frames = unnamed_c

    -- What a script kept from a frame is still inert after an error went
    -- through that frame, and after collections.
    local held
    local ok = pcall(__probe, setmetatable({}, { __index = function()
        held = debug.info(2, "f")
        error("thrown through the helper")
    end }))
    assert(not ok and type(held) == "function" and iscclosure(held))
    for _ = 1, 3 do getgc(true) end
    assert(select("#", held(1, {}, "x")) == 0)
    add(held)
    __reachable = found
"##;

#[test]
fn no_other_stack_a_script_can_read_gives_it_a_protected_call_helper() {
    let (lua, _ctx, sched) = setup();
    let probe = lua
        .create_function(|_, table: Table| {
            // A non-raw read: mlua runs `__index` inside a protected call.
            let _: Value = table.get("anything")?;
            Ok(())
        })
        .unwrap();
    lua.globals().set("__probe", probe).unwrap();
    run(&lua, &sched, OTHER_STACKS);

    assert!(hidden_alive(&lua) >= 2);
    assert!(lua.globals().get::<i64>("__other_thread_frames").unwrap() >= 4);
    assert!(lua.globals().get::<i64>("__nested_frames").unwrap() >= 20);
    let reachable: Table = lua.globals().get("__reachable").unwrap();
    let mut checked = 0;
    for function in reachable.sequence_values::<Function>() {
        let function = function.unwrap();
        assert!(
            !is_hidden(&lua, &function),
            "a script reached a protected-call helper: {:?}",
            function.info().name
        );
        checked += 1;
    }
    assert!(checked >= 30, "expected to check the stacks' functions, saw only {checked}");
}

#[test]
fn writing_back_the_registers_a_script_read_leaves_the_hosts_helpers_in_place() {
    let (lua, _ctx, sched) = setup();
    let probe = lua
        .create_function(|_, table: Table| {
            // A non-raw read: mlua runs `__index` inside a protected call.
            let _: Value = table.get("anything")?;
            Ok(())
        })
        .unwrap();
    lua.globals().set("__probe", probe).unwrap();
    // The registers of `outer` above its live values are the stack of the
    // host call it is making. A helper there reads as nil, so a script that
    // writes back what it read (index by index) used to put nil in place of
    // the host's error handler: the error below then came back as "error in
    // error handling".
    run(
        &lua,
        &sched,
        r#"
        local function sink(...) end
        local function outer()
            -- Many temporaries, so the frame's registers reach over the host call.
            sink(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
                21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40)
            local kept = "kept"
            local written = 0
            local ok, err = pcall(__probe, setmetatable({}, { __index = function()
                for level = 1, 10 do
                    for index = 1, 400 do
                        local read, value = pcall(debug.getstack, level, index)
                        if not read then break end
                        if pcall(debug.setstack, level, index, value) then written += 1 end
                    end
                end
                error("raised after the round trip")
            end }))
            return ok, err, kept, written
        end
        local ok, err, kept, written = outer()
        assert(written > 40, "the round trip wrote only " .. written .. " registers")
        assert(not ok and string.find(tostring(err), "raised after the round trip", 1, true), tostring(err))
        assert(kept == "kept")
        -- The host goes on working.
        local part = Instance.new("Part")
        part.Name = "After"
        part.Parent = workspace
        assert(workspace:FindFirstChild("After") == part)
    "#,
    );
}

#[test]
fn numbers_written_over_a_running_host_call_are_refused_with_an_error() {
    // From a metamethod CreatePath runs, a script wrote numbers over every
    // register of the outer frames that held a function, userdata or nil.
    // Those of a frame calling CreatePath are the host's stack and the
    // function slots of running calls: the client crashed (SIGSEGV) when
    // debug.info walked the stack or the host call went on. Run on the 2 MB
    // stack the session worker gives scripts.
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let (lua, _ctx, sched) = setup();
            run(
                &lua,
                &sched,
                r#"
                local paths = game:GetService("PathfindingService")
                local taken, refused, messages = 0, 0, {}
                local walked, traceback = 0, ""
                local ran = false
                local function outer()
                    -- A register of the frame's own below the call it makes.
                    local own = select(2, 1)
                    local ok, path = pcall(function()
                        return paths:CreatePath(setmetatable({}, { __index = function()
                            if ran then return nil end
                            ran = true
                            for level = 2, 8 do
                                for index = 1, 400 do
                                    local read, value = pcall(debug.getstack, level, index)
                                    if not read then break end
                                    if type(value) == "userdata" or type(value) == "function" or value == nil then
                                        local wrote, err = pcall(debug.setstack, level, index, 12345)
                                        if wrote then
                                            taken += 1
                                        else
                                            refused += 1
                                            messages[tostring(err)] = true
                                        end
                                    end
                                end
                            end
                            for level = 1, 30 do
                                local got, f = pcall(debug.info, level, "f")
                                if got and type(f) == "function" then walked += 1 end
                                pcall(debug.info, level, "sln")
                            end
                            traceback = debug.traceback()
                            return nil
                        end }))
                    end)
                    return ok, path, own
                end
                local ok, path, own = outer()
                assert(ok and typeof(path) == "Instance" and path.ClassName == "Path", tostring(path))
                assert(own == 12345, "the frame's own register was not written: " .. tostring(own))
                assert(taken > 0 and refused > 0, "taken " .. taken .. ", refused " .. refused)
                assert(messages["stack index belongs to a running C function"], "no write into the host's stack was refused")
                assert(messages["stack index holds a running function"], "no write over a running function was refused")
                assert(walked >= 6 and #traceback > 0, "walked " .. walked .. " frames")
                -- The host goes on working.
                local part = Instance.new("Part")
                part.Name = "After"
                part.Parent = workspace
                assert(workspace:FindFirstChild("After") == part)
                -- (Not `paths`: a register of this chunk's, it may have taken a number.)
                assert(game:GetService("PathfindingService"):CreatePath({ AgentRadius = 2 }).ClassName == "Path")
            "#,
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn the_setstack_usages_of_unc_and_the_sunc_documentation_still_work() {
    let (lua, _ctx, sched) = setup();
    // Compiled by the environment's own loadstring, as an executor script is.
    run(
        &lua,
        &sched,
        r#"
        local function check(name, source, want)
            local f = assert(loadstring(source))
            local got = table.pack(pcall(f))
            local shown = {}
            for i = 2, got.n do shown[#shown + 1] = tostring(got[i]) end
            local text = table.concat(shown, " ")
            assert(got[1] and text == want, name .. ": got " .. text .. ", want " .. want)
        end
        check("UNC debug.setstack", [[
            local function test()
                return "fail", debug.setstack(1, 1, "success")
            end
            return test()
        ]], "success")
        check("setstack replaces the function about to be called", [[
            return error(debug.setstack(1, 1, function()
                return function() return "Replaced" end
            end))()
        ]], "Replaced")
        check("setstack(2, 1, 100) changes the caller's first local", [[
            local OuterValue = 10
            local function InnerFunction()
                OuterValue += 9
                debug.setstack(2, 1, 100)
            end
            InnerFunction()
            return OuterValue
        ]], "100")
        check("getstack(1, 1) and getstack(1)[1] read the first register", [[
            local _ = "a" .. "b"
            return debug.getstack(1, 1), debug.getstack(1)[1]
        ]], "ab ab")
        check("getstack(2) reads the caller's locals", [[
            local function DummyFunction() return "Hello" end
            local Var = 5
            Var += 1
            return (function()
                return debug.getstack(2)[1](), debug.getstack(2)[2]
            end)()
        ]], "Hello 6")
        check("setstack(2, 3) from a nested call writes the third local", [[
            local a, b, c = 1, 2, 3
            local function set() debug.setstack(2, 3, "written") end
            set()
            return a, b, c
        ]], "1 2 written")
        check("setstack out of range errors", [[ return (pcall(function() debug.setstack(1, 100000, 1) end)) ]], "false")
        check("getstack level out of range errors", [[ return (pcall(function() return debug.getstack(1000) end)) ]], "false")
    "#,
    );
}

#[test]
fn closing_every_thread_a_script_can_find_leaves_the_host_working() {
    let (lua, _ctx, sched) = setup();
    // Scripts that clean up after themselves do this (sUNC's getreg test
    // closes a thread it finds there).
    run(
        &lua,
        &sched,
        r#"
        local me = coroutine.running()
        local part = Instance.new("Part")
        part.Name = "Before"
        part.Parent = workspace
        local parked = coroutine.create(function() coroutine.yield() end)
        coroutine.resume(parked)
        getgenv().__parked = parked
        local closed = 0
        local function close(value)
            if type(value) == "thread" and value ~= me and pcall(coroutine.close, value) then
                closed += 1
            end
        end
        for _, thread in getallthreads() do close(thread) end
        for _, value in next, getreg() do close(value) end
        close(getgenv().__parked)
        assert(closed >= 1 and coroutine.status(parked) == "dead")
        -- Values the host held across that are intact and it can take more.
        assert(part.Name == "Before" and workspace:FindFirstChild("Before") == part)
        local after = Instance.new("Part")
        after.Name = "After"
        after.Parent = workspace
        assert(workspace:FindFirstChild("After") == after and #workspace:GetChildren() >= 3)
        __closed = closed
    "#,
    );
    assert!(lua.globals().get::<i64>("__closed").unwrap() >= 1);
    // The host's own references made before the script ran still resolve.
    let workspace: Value = lua.load("return workspace").eval().unwrap();
    assert!(matches!(workspace, Value::UserData(_)));
}

#[test]
fn a_new_helper_changes_nothing_scripts_can_count() {
    let (lua, _ctx, _sched) = setup();
    // What sUNC and Myriad count or search: both snapshots, filtergc of each
    // kind, and the registry. Objects a script made must be in them.
    let measure: Function = lua
        .load(
            r#"
            local marker = function() return "marker-constant" end
            local wrapped = newcclosure(marker)
            local keyed = { __host_helper_test_key = true }
            _G.__keep = { marker, wrapped, keyed }
            return function()
                local functions, tables, userdata = 0, 0, 0
                local saw_marker, saw_wrapped, saw_keyed = false, false, false
                for _, value in ipairs(getgc(true)) do
                    local kind = type(value)
                    if kind == "function" then functions += 1
                    elseif kind == "table" then tables += 1
                    elseif kind == "userdata" then userdata += 1 end
                    if value == marker then saw_marker = true end
                    if value == wrapped then saw_wrapped = true end
                    if value == keyed then saw_keyed = true end
                end
                assert(saw_marker and saw_wrapped and saw_keyed, "getgc(true) lost a script object")
                local plain = 0
                saw_marker, saw_wrapped = false, false
                for _, value in ipairs(getgc()) do
                    if type(value) == "function" then plain += 1 end
                    if value == marker then saw_marker = true end
                    if value == wrapped then saw_wrapped = true end
                end
                assert(saw_marker and saw_wrapped, "getgc() lost a script function")
                assert(plain == functions, "getgc() and getgc(true) disagree on functions")
                local unmarked = filtergc("function", {})
                local everything = filtergc("function", { IgnoreExecutor = false })
                saw_marker, saw_wrapped = false, false
                for _, value in ipairs(unmarked) do
                    if value == marker then saw_marker = true end
                end
                for _, value in ipairs(everything) do
                    if value == wrapped then saw_wrapped = true end
                end
                assert(saw_marker and saw_wrapped, "filtergc lost a script function")
                local registry, registry_functions = 0, 0
                for _, value in next, getreg() do
                    registry += 1
                    if type(value) == "function" then registry_functions += 1 end
                end
                return functions, tables, userdata,
                    #unmarked, #everything, #filtergc("table", {}), registry, registry_functions
            end
        "#,
        )
        .call(())
        .unwrap();
    type Counts = (i64, i64, i64, i64, i64, i64, i64, i64);
    // First uses (this test's own helpers included) happen here.
    let _: Counts = measure.call(()).unwrap();
    hidden_alive(&lua);
    let before: Counts = measure.call(()).unwrap();
    let helpers_before = hidden_alive(&lua);

    // A protected call of a kind the VM has not seen (this closure's type is
    // its own) makes exactly one new helper...
    unsafe { lua.exec_raw::<()>((), |_state| {}) }.unwrap();
    assert_eq!(hidden_alive(&lua), helpers_before + 1);
    // ...and no count a script can take moves.
    let after: Counts = measure.call(()).unwrap();
    assert_eq!(after, before);
}
