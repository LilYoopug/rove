//! Executor functions scripts ask for that Rove lacked or got wrong
//! (~/relcheck/sunc-more/DEMAND.md): the encoding and compression globals
//! taking buffers (sUNC v3, docs issue #256) and filtergc's `Source` filter
//! (docs issues #228/#245).
use super::{
    scheduler::{self, Scheduler, SchedulerRef, TaskPolicy},
    world::{World, WorldRef},
};
use mlua::{Lua, MultiValue};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn setup() -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","Players":"players"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"Ugc","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true}
    ]});
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

fn run_executor(lua: &Lua, sched: &SchedulerRef, name: &str, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let f = lua
        .load(format!("{source}\n__done = true"))
        .set_name(name)
        .into_function()
        .unwrap();
    scheduler::enqueue_with_policy(lua, f, MultiValue::new(), TaskPolicy::default()).unwrap();
    for _ in 0..20 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua.globals().get::<bool>("__done").unwrap() {
            return;
        }
    }
    panic!("task did not finish");
}

#[test]
fn encoding_and_compression_take_buffers_and_answer_in_kind() {
    let (lua, _ctx, sched) = setup();
    run_executor(&lua, &sched, "=codecs", r#"
        local text = "Hello, world! Hello, world! \0\1\2\255"
        local b = buffer.fromstring(text)
        -- Strings stay strings, with the documented values.
        assert(base64encode("DummyString\0\2") == "RHVtbXlTdHJpbmcAAg==")
        assert(type(base64decode("RHVtbXlTdHJpbmcAAg==")) == "string")
        -- A buffer in, a buffer out, with the same bytes a string gives.
        local e = base64encode(b)
        assert(typeof(e) == "buffer" and buffer.tostring(e) == base64encode(text))
        local d = base64decode(buffer.fromstring(base64encode(text)))
        assert(typeof(d) == "buffer" and buffer.tostring(d) == text)
        for _, pair in { {lz4compress, lz4decompress}, {zstdcompress, zstddecompress} } do
            local compress, decompress = pair[1], pair[2]
            local c = compress(b)
            assert(typeof(c) == "buffer")
            assert(decompress(buffer.tostring(c)) == text)
            local back = decompress(c)
            assert(typeof(back) == "buffer" and buffer.tostring(back) == text)
            assert(type(compress(text)) == "string")
        end
        assert(buffer.tostring(lz4decompress(lz4compress(b), #text)) == text)
        assert(typeof(zstdcompress(b, 3)) == "buffer")
        -- The aliases are the same functions.
        assert(crypt.base64encode == base64encode and crypt.base64.encode == base64encode)
        assert(crypt.lz4compress == lz4compress)
        -- Numbers still coerce as luaL_checkstring does; other types fail.
        assert(base64encode(12) == "MTI=")
        local ok, e1 = pcall(base64encode, {})
        assert(not ok and tostring(e1):find("invalid argument #1 to 'base64encode' %(string expected, got table%)"), e1)
        local ok2, e2 = pcall(lz4compress)
        assert(not ok2 and tostring(e2):find("missing argument #1 to 'lz4compress'"), e2)
        local ok3, e3 = pcall(base64decode, nil)
        assert(not ok3 and tostring(e3):find("invalid argument #1 to 'base64decode' %(string expected, got nil%)"), e3)
        assert(zstddecompress(zstdcompress("level", 3)) == "level")
        assert(lz4decompress(lz4compress("sized"), 5) == "sized")
        assert(not pcall(zstdcompress, b, 99))
        assert(not pcall(lz4decompress, lz4compress(b), 3))
        -- Still executor functions, still C functions.
        assert(isexecutorclosure(base64encode) and iscclosure(lz4compress))
    "#);
}

#[test]
fn filtergc_matches_functions_by_source() {
    let (lua, _ctx, sched) = setup();
    run_executor(&lua, &sched, "=ReplicatedStorage.Whatever", r#"
        local function testFunction() return "first" end
        getgenv().keep = testFunction
    "#);
    run_executor(&lua, &sched, "=ReplicatedStorage.Other", r#"
        local function testFunction() return "second" end
        getgenv().keep2 = testFunction
    "#);
    run_executor(&lua, &sched, "=probe", r#"
        local first, second = getgenv().keep, getgenv().keep2
        assert(debug.info(first, "s") == "ReplicatedStorage.Whatever")
        -- The issue's own example: Name and Source together, returnOne.
        local found = filtergc("function", { Source = "ReplicatedStorage.Whatever", Name = "testFunction", IgnoreExecutor = false }, true)
        assert(found == first, "Source + Name did not pick the right function")
        local all = filtergc("function", { Source = "ReplicatedStorage.Other", IgnoreExecutor = false })
        assert(#all >= 1)
        for _, f in all do assert(debug.info(f, "s") == "ReplicatedStorage.Other") end
        assert(table.find(all, second) and not table.find(all, first))
        assert(filtergc("function", { Source = "Nowhere.At.All", IgnoreExecutor = false }, true) == nil)
        -- Name alone still finds both.
        local named = filtergc("function", { Name = "testFunction", IgnoreExecutor = false })
        assert(table.find(named, first) and table.find(named, second))
        -- Source must be a string; unknown options still fail.
        assert(not pcall(filtergc, "function", { Source = 5 }))
        assert(not pcall(filtergc, "function", { Sauce = "x" }))
    "#);
}
