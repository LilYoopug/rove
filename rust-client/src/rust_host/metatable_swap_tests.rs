//! A script can put any datatype's, Instance's or the binding's own metatable
//! on a value of another type: setrawmetatable on a table, a newproxy or
//! another datatype's userdata, and on nil, numbers, strings or light
//! userdata (which sets that type's global metatable). The metatable's
//! functions then raise an error, as Roblox's checks of self do; they used to
//! take the value for one of theirs, read the wrong memory and crash.

use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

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
    let lua = Lua::new();
    lua.set_memory_limit(1 << 30).unwrap();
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
