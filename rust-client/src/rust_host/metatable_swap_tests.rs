//! A script can put any datatype's, Instance's or the binding's own metatable
//! on a value of another type: setrawmetatable on a table, a newproxy or
//! another datatype's userdata, and on nil, numbers, strings or light
//! userdata (which sets that type's global metatable). The metatable's
//! functions then raise an error, as Roblox's checks of self do; they used to
//! take the value for one of theirs, read the wrong memory and crash.

use super::world::{World, WorldRef};
use mlua::{LightUserData, Lua};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

const SWAP_ALL: &str = include_str!("../../../tests/fixtures/metatable-swap.luau");
const SWAP_ARGUMENTS: &str = include_str!("../../../tests/fixtures/metatable-swap-arguments.luau");

fn world() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","Players":"players"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2},"server_owned":true},
            {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true}
        ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

/// A VM with every binding, its native front ends on (they make values only
/// while the memory limit is far away) and the Instance metatable's native
/// __namecall, which executor code's first job gives it.
fn setup() -> (Lua, WorldRef) {
    setup_with(None)
}

/// `setup` with a task scheduler, which parenting instances and bindables need.
fn setup_scheduled() -> (Lua, WorldRef, super::scheduler::SchedulerRef) {
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    let (lua, ctx) = setup_with(Some(&scheduler));
    (lua, ctx, scheduler)
}

fn setup_with(scheduler: Option<&super::scheduler::SchedulerRef>) -> (Lua, WorldRef) {
    let lua = Lua::new();
    lua.set_memory_limit(1 << 30).unwrap();
    if let Some(scheduler) = scheduler {
        super::scheduler::install(&lua, scheduler).unwrap();
    }
    let ctx = world();
    super::install_bindings(&lua, &ctx).unwrap();
    super::source_helpers::executor_chunk_name(&lua);
    let namecall: mlua::Value = lua.load("return getrawmetatable(game).__namecall").eval().unwrap();
    assert!(matches!(namecall, mlua::Value::Function(_)), "{namecall:?}");
    (lua, ctx)
}

/// Runs `f` on a thread with the session worker's 2 MB stack.
fn on_worker_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new().stack_size(2 << 20).spawn(f).unwrap().join().unwrap()
}

static LIGHT_TARGET: u8 = 0;

#[test]
fn every_datatype_and_instance_metatable_on_a_value_of_another_type_raises_instead_of_reading_it() {
    let (summary, names, accepted) = on_worker_stack(|| {
        let (lua, _ctx) = setup();
        let light = LightUserData(std::ptr::addr_of!(LIGHT_TARGET) as *mut _);
        lua.globals().set("LIGHT", light).unwrap();
        lua.load(SWAP_ALL)
            .set_name("=Workspace.LocalScript")
            .eval::<(String, String, String)>()
            .unwrap()
    });
    assert!(summary.starts_with("DONE "), "{summary}");
    // Every function of every metatable refused a table, a newproxy and every
    // other type's value as its self.
    assert!(accepted.is_empty(), "{summary}\n{accepted}");
    let names: Vec<&str> = names.split(',').collect();
    // Each of these was swapped onto a table, newproxies, every other
    // datatype's userdata and every type's global metatable.
    for expected in [
        "CFrame", "Vector3", "Vector2", "Vector3int16", "Vector2int16", "Color3", "BrickColor", "UDim", "UDim2",
        "Rect", "NumberRange", "NumberSequence", "NumberSequenceKeypoint", "ColorSequence",
        "ColorSequenceKeypoint", "TweenInfo", "Ray", "Region3", "Region3int16", "Axes", "Faces",
        "PhysicalProperties", "Random", "DateTime", "Font", "RaycastParams", "OverlapParams", "PathWaypoint",
        "CatalogSearchParams", "FloatCurveKey", "RotationCurveKey", "Path2DControlPoint", "Content",
        "SharedTable", "Instance", "RBXScriptSignal", "RBXScriptConnection", "EnumItem", "Enum", "Enums",
    ] {
        assert!(names.contains(&expected), "{expected} was not covered: {names:?}");
    }
    // The binding's own userdata (its error values, callback state) as well.
    assert!(names.iter().any(|name| name.starts_with("gc:")), "{names:?}");
}

#[test]
fn a_value_given_another_types_metatable_is_refused_by_the_host_functions_and_properties_that_read_it() {
    // Property setters, attributes, tween goals, spatial queries, bindables,
    // remotes and the executor's Instance functions read their arguments as
    // Roblox values: each such value must raise or pass as what it really is,
    // and a typed property must refuse it (a Color3 wearing UDim2's metatable
    // was stored in Frame.Position as a Color3).
    let (summary, accepted) = on_worker_stack(|| {
        let (lua, _ctx, _scheduler) = setup_scheduled();
        lua.load(SWAP_ARGUMENTS)
            .set_name("=Workspace.LocalScript")
            .eval::<(String, String)>()
            .unwrap()
    });
    assert!(summary.starts_with("DONE "), "{summary}");
    assert!(accepted.is_empty(), "{summary}\n{accepted}");
}

#[test]
fn a_value_given_a_datatypes_metatable_is_named_in_the_error() {
    let messages = on_worker_stack(|| {
        let (lua, _ctx) = setup();
        lua.load(
            r#"
            local cf = CFrame.new(1, 2, 3)
            local mt = getrawmetatable(cf)
            local c3 = Color3.new(1, 0, 0)
            local function message(f, ...)
                local ok, err = pcall(f, ...)
                assert(not ok, "no error")
                return tostring(err)
            end
            local t = setrawmetatable({}, mt)
            local p = setrawmetatable(newproxy(true), mt)
            local swapped = setrawmetatable(Color3.new(0, 1, 0), mt)
            local list = {
                message(function() return t.X end),
                message(function() return p.X end),
                message(function() return p.Position end),
                message(function() return t:Lerp(cf, 0.5) end),
                message(function() return swapped.LookVector end),
                message(mt.__index, c3, "X"),
                message(mt.__index, 5, "X"),
                message(mt.__tostring, t),
                message(function() return t * cf end),
                message(function() return cf * p end),
                message(function() return t.Name end),
            }
            local imt = getrawmetatable(game)
            local fake = setrawmetatable({}, imt)
            table.insert(list, message(function() return fake.Name end))
            table.insert(list, message(function() return fake:GetService("Players") end))
            table.insert(list, message(function() return setrawmetatable(newproxy(), imt):IsA("Part") end))
            table.insert(list, message(function() return fake.Destroy end))
            table.insert(list, message(imt.__index, cf, "Destroy"))
            table.insert(list, message(mt.__index, {}, "Lerp"))
            table.insert(list, message(cloneref, fake))
            -- Instance's own __namecall dispatches Instances only.
            table.insert(list, message(function()
                setnamecallmethod("Inverse")
                return imt.__namecall(cf)
            end))
            setnamecallmethod("GetFullName")
            assert(imt.__namecall(workspace) == "Workspace")
            -- Each integer vector type's operators are its own.
            local v2, v3 = Vector2int16.new(1, 2), Vector3int16.new(1, 2, 3)
            table.insert(list, message(getrawmetatable(v2).__mul, v3, 2))
            table.insert(list, message(getrawmetatable(v3).__add, v2, v2))
            table.insert(list, message(function() return 2 * setrawmetatable(Vector3int16.new(), getrawmetatable(v2)) end))
            -- A value stays what it was made as, whatever metatable it has
            -- now: a Part with another metatable is a Part to the members it
            -- reaches, as on Roblox, and cloneref still clones it.
            local part = Instance.new("Part")
            local own = getrawmetatable(part)
            setrawmetatable(part, { __index = function(self, key) return own.__index(self, key) end })
            assert(part.Name == "Part" and part.IsA(part, "BasePart") and cloneref(part).ClassName == "Part")
            -- The real values still work, and so does the swapped one once
            -- it has its own metatable back.
            setrawmetatable(swapped, getrawmetatable(c3))
            assert(cf.X == 1 and c3.R == 1 and swapped.G == 1 and game.Name ~= nil)
            return list
            "#,
        )
        .set_name("=Workspace.LocalScript")
        .eval::<Vec<String>>()
        .unwrap()
    });
    let expected = [
        "invalid argument #1 to 'X' (CFrame expected, got table)",
        "invalid argument #1 to 'X' (CFrame expected, got userdata)",
        "invalid argument #1 to 'Position' (CFrame expected, got userdata)",
        "invalid argument #1 to 'Lerp' (CFrame expected, got table)",
        // A value goes by its typeof, as in Luau's own argument errors: the
        // Color3 wearing CFrame's metatable is a "CFrame".
        "invalid argument #1 to 'LookVector' (CFrame expected, got CFrame)",
        "invalid argument #1 to 'X' (CFrame expected, got Color3)",
        "invalid argument #1 to 'X' (CFrame expected, got number)",
        "invalid argument #1 to '__tostring' (CFrame expected, got table)",
        "invalid argument #1 (CFrame expected, got table)",
        "invalid argument #2 (Vector3 expected, got userdata)",
        "invalid argument #1 to 'Name' (CFrame expected, got table)",
        "Expected ':' not '.' calling member function Name",
        "Expected ':' not '.' calling member function GetService",
        "Expected ':' not '.' calling member function IsA",
        "Expected ':' not '.' calling member function Destroy",
        "Expected ':' not '.' calling member function Destroy",
        "invalid argument #1 to 'Lerp' (CFrame expected, got table)",
        "expected Instance",
        "Expected ':' not '.' calling member function Inverse",
        "invalid argument #1 (Vector2int16 expected, got Vector3int16)",
        "invalid argument #1 (Vector3int16 expected, got Vector2int16)",
        "invalid argument #2 (Vector2int16 expected, got Vector2int16)",
    ];
    assert_eq!(messages.len(), expected.len(), "{messages:#?}");
    for (message, expected) in messages.iter().zip(expected) {
        assert!(message.ends_with(expected), "{message:?} does not end with {expected:?}");
    }
}

#[test]
fn the_binding_error_metatable_on_a_newproxy_is_no_error_value() {
    // A host function's argument that is one of the binding's error values
    // is read as one: a newproxy with that metatable was, from memory it does
    // not have (here an empty "syntax error" of type "error").
    let (kind, message) = on_worker_stack(|| {
        let (lua, _ctx) = setup();
        lua.load(
            r#"
            local errmt
            for _, v in getgc() do
                local mt = type(v) == "userdata" and getrawmetatable(v)
                if mt and rawget(mt, "__type") == "error" then errmt = mt break end
            end
            assert(errmt, "no binding error value in the heap")
            local p = setrawmetatable(newproxy(false), errmt)
            assert(not pcall(errmt.__tostring, p))
            local ok, err = pcall(CFrame.new, p)
            assert(not ok)
            return typeof(p), tostring(err)
            "#,
        )
        .set_name("=Workspace.LocalScript")
        .eval::<(String, String)>()
        .unwrap()
    });
    assert_eq!(kind, "userdata");
    assert!(message.ends_with("(Vector3 expected, got userdata)"), "{message}");
}

#[test]
fn a_datatype_value_takes_no_more_lua_memory_for_its_type() {
    // A value's type is kept in the value (its stamp, see mlua
    // util/userdata.rs): the binding's two-word storage, the stamp and Luau's
    // destructor pointer are 32 bytes of data, as the storage and the
    // destructor were before, so a value is still a 48-byte object (its
    // 16-byte header and the data) and not one of Luau's 64-byte ones.
    let sizes = on_worker_stack(|| {
        let (lua, _ctx) = setup();
        lua.gc_stop();
        lua.load(
            r#"
            local N = 4096
            local sizes = {}
            local function size(name, make)
                -- (A type's first values make its metatable and caches.)
                for i = 1, 16 do
                    make(i)
                end
                local keep = table.create(N)
                local before = collectgarbage("count")
                for i = 1, N do
                    keep[i] = make(i)
                end
                sizes[name] = (collectgarbage("count") - before) * 1024 / N
            end
            size("Color3", function(i) return Color3.new(i, 0, 0) end)
            size("CFrame", function(i) return CFrame.new(i, 0, 0) end)
            size("UDim2", function(i) return UDim2.new(0, i, 0, 0) end)
            size("Vector2", function(i) return Vector2.new(i, 0) end)
            size("Random", function(i) return Random.new(i) end)
            size("Instance", function() return cloneref(workspace) end)
            return sizes
            "#,
        )
        .set_name("=Workspace.LocalScript")
        .eval::<std::collections::BTreeMap<String, f64>>()
        .unwrap()
    });
    assert_eq!(sizes.len(), 6, "{sizes:?}");
    for (name, bytes) in &sizes {
        assert!((bytes - 48.0).abs() < 0.5, "{name}: {sizes:?}");
    }
}
