//! The native member and datatype paths give exactly what the ordinary paths
//! behind them give: Instance `__index` against the generated helper it
//! stands in front of, each datatype front end against the function it wraps.

use super::world::{World, WorldRef};
use mlua::{ffi, Function, Lua, Value};
use serde_json::json;
use std::{cell::RefCell, os::raw::c_int, rc::Rc};

fn setup() -> (Lua, WorldRef) {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","Players":"players"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2},"server_owned":true},
            {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
            {"id":"floor","class_name":"Part","name":"Floor","parent":"ws","properties":{"Anchored":true},"server_owned":true}
        ]});
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx)
}

/// The raw metamethod `name` of a value's metatable.
fn metamethod(lua: &Lua, value: Value, name: &std::ffi::CStr) -> Value {
    unsafe {
        lua.exec_raw((value,), |state| {
            if ffi::lua_getmetatable(state, -1) == 0 {
                ffi::lua_pushnil(state);
            } else {
                ffi::lua_pushstring(state, name.as_ptr());
                ffi::lua_rawget(state, -2);
                ffi::lua_remove(state, -2);
            }
            ffi::lua_remove(state, -2);
        })
    }
    .unwrap()
}

/// Upvalue `index` of a function, or `None` past the last one.
fn upvalue(lua: &Lua, function: &Function, index: c_int) -> Option<Value> {
    let (value, found): (Value, bool) = unsafe {
        lua.exec_raw((function.clone(),), |state| {
            let found = !ffi::lua_getupvalue(state, -1, index).is_null();
            if !found {
                ffi::lua_pushnil(state);
            }
            ffi::lua_pushboolean(state, found as c_int);
            ffi::lua_remove(state, -3);
        })
    }
    .unwrap();
    found.then_some(value)
}

#[test]
fn instance_index_answers_natively_what_the_generated_helper_answers() {
    let (lua, _ctx) = setup();
    let game: Value = lua.globals().get("game").unwrap();
    let Value::Function(index) = metamethod(&lua, game, c"__index") else {
        panic!("Instance has no __index function");
    };
    assert_eq!(index.info().what, "C");
    // The native __index holds the helper it stands in front of, the type's
    // field getters, its methods and the host's own lookup.
    let Some(Value::Function(helper)) = upvalue(&lua, &index, 1) else {
        panic!("upvalue 1 is the generated helper");
    };
    assert_eq!(helper.info().what, "Lua");
    assert!(matches!(upvalue(&lua, &index, 2), Some(Value::Table(_))), "field getters");
    assert!(matches!(upvalue(&lua, &index, 3), Some(Value::Table(_))), "methods");
    assert!(matches!(upvalue(&lua, &index, 4), Some(Value::Function(_))), "host __index");
    assert!(upvalue(&lua, &index, 5).is_none());

    lua.load(r#"
        local index, helper = ...
        local part = Instance.new("Part")
        part.Name = "P"
        part.Parent = workspace
        local kid = Instance.new("Folder")
        kid.Name = "Kid"
        kid.Parent = part
        part:SetAttribute("a", 1)
        local function same(a, b)
            if rawequal(a, b) then return true end
            if type(a) == "function" and type(b) == "function" then return true end
            return typeof(a) == typeof(b) and tostring(a) == tostring(b)
        end
        -- Field getters, methods, properties and children the host looks up,
        -- deprecated spellings, missing members, and numbers (looked up as text).
        local keys = { "Name", "ClassName", "Parent", "Archivable", "Transparency", "Anchored", "CFrame",
            "Position", "Size", "Material", "Shape", "Color", "BrickColor", "Kid", "Floor", "Players",
            "IsA", "FindFirstChild", "GetAttribute", "GetFullName", "GetChildren", "Destroy", "Clone",
            "GetService", "service", "FindService", "Changed", "Touched", "AncestryChanged", "NotAMember",
            "", "name", "className", "archivable", "isA", "children", "Gravity", "PlaceId", 1, 1.5, -0 }
        local compared = 0
        for _, target in { part, kid, workspace, game } do
            for _, key in keys do
                local fast = table.pack(pcall(index, target, key))
                local slow = table.pack(pcall(helper, target, key))
                local direct = table.pack(pcall(function() return target[key] end))
                local where = tostring(target) .. "[" .. tostring(key) .. "]: "
                assert(fast.n == slow.n and fast[1] == slow[1] and same(fast[2], slow[2]),
                    where .. tostring(fast[2]) .. " ~= " .. tostring(slow[2]))
                assert(direct.n == fast.n and direct[1] == fast[1] and same(direct[2], fast[2]),
                    where .. tostring(direct[2]) .. " ~= " .. tostring(fast[2]))
                compared += 1
            end
        end
        assert(compared == 4 * #keys)
        -- A method comes from the type's method table: the same function each time.
        assert(rawequal(part.IsA, part.IsA) and rawequal(part.IsA, kid.IsA))
        assert(part.ClassName == "Part" and part.Name == "P" and part.Parent == workspace and part.Kid == kid)
        assert(part:IsA("BasePart") and part:FindFirstChild("Kid") == kid and part:GetAttribute("a") == 1)
        -- obj:Property() finds no member: Roblox's Instance method lookup
        -- only finds methods.
        local function refused(call, name)
            local ok, message = pcall(call)
            assert(not ok and message == name .. ' is not a valid member of Part "Workspace.P"', tostring(message))
        end
        refused(function() return part:ClassName() end, "ClassName")
        refused(function() return part:Name() end, "Name")
        refused(function() return part:Parent() end, "Parent")
        -- The lookup is one native frame, as on Roblox: no helper frame shows.
        local _, trace = xpcall(function() return part.NotAMember end, debug.traceback)
        assert(string.find(trace, "NotAMember is not a valid member of Part", 1, true), trace)
        assert(not string.find(trace, "__mlua", 1, true), trace)
    "#)
    .call::<()>((index, helper))
    .unwrap();
}
