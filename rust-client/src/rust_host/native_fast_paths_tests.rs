//! The native member and datatype paths give exactly what the ordinary paths
//! behind them give: Instance `__index` against the generated helper it
//! stands in front of, each datatype front end against the function it wraps.

use super::world::{World, WorldRef};
use mlua::{ffi, Function, Lua, MultiValue, Table, Value};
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

/// Replaces upvalue `index` of a function.
fn set_upvalue(lua: &Lua, function: &Function, index: c_int, value: Value) {
    unsafe {
        lua.exec_raw::<()>((function.clone(), value), |state| {
            ffi::lua_setupvalue(state, -2, index);
            ffi::lua_pop(state, 1);
        })
    }
    .unwrap();
}

/// A function standing where a front end's wrapped function was: whatever
/// reaches it was not answered natively.
fn slow_path_sentinel(lua: &Lua) -> Value {
    let sentinel = lua
        .create_function(|_, _: MultiValue| -> mlua::Result<()> { Err(mlua::Error::runtime("slow path taken")) })
        .unwrap();
    Value::Function(sentinel)
}

/// Luau: `bits(...)` is the exact text of every value (numbers with all 17
/// digits) and `same(what, fast, slow, ...)` checks that two functions give
/// the same values or the same error for the same arguments.
const COMPARE: &str = r#"
    local function bits(...)
        local t = table.pack(...)
        for i = 1, t.n do
            local v = t[i]
            local kind = typeof(v)
            if kind == "CFrame" then
                local c = { v:GetComponents() }
                for j = 1, 12 do c[j] = string.format("%.17g", c[j]) end
                t[i] = "CFrame(" .. table.concat(c, ",") .. ")"
            elseif kind == "Vector3" then
                t[i] = string.format("Vector3(%.17g,%.17g,%.17g)", v.X, v.Y, v.Z)
            elseif kind == "Vector2" then
                t[i] = string.format("Vector2(%.17g,%.17g)", v.X, v.Y)
            elseif kind == "Color3" then
                t[i] = string.format("Color3(%.17g,%.17g,%.17g)", v.R, v.G, v.B)
            elseif kind == "UDim2" then
                t[i] = string.format("UDim2(%.17g,%d,%.17g,%d)", v.X.Scale, v.X.Offset, v.Y.Scale, v.Y.Offset)
            elseif kind == "number" then
                t[i] = string.format("%.17g", v)
            elseif kind == "function" then
                t[i] = "function"
            else
                t[i] = kind .. ":" .. tostring(v)
            end
        end
        return table.concat(t, " ", 1, t.n)
    end
    local function same(what, fast, slow, ...)
        local a = bits(pcall(fast, ...))
        local b = bits(pcall(slow, ...))
        if a ~= b then error(what .. ": " .. a .. " ~= " .. b, 0) end
    end
"#;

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

#[test]
fn cframe_front_ends_give_what_the_functions_they_wrap_give() {
    let (lua, _ctx) = setup();
    // A front end makes its value itself only with ample room under a memory limit.
    lua.set_memory_limit(1 << 30).unwrap();
    let cframe: Table = lua.globals().get("CFrame").unwrap();
    let new: Function = cframe.get("new").unwrap();
    let sample: Value = new.call((1, 2, 3)).unwrap();
    let Value::Function(mul) = metamethod(&lua, sample.clone(), c"__mul") else { panic!("no __mul") };
    let Value::Function(index) = metamethod(&lua, sample, c"__index") else { panic!("no __index") };
    let wrapped = |front: &Function| match upvalue(&lua, front, 1) {
        Some(Value::Function(function)) => function,
        other => panic!("upvalue 1 is the wrapped function, got {other:?}"),
    };
    let (slow_new, slow_mul, slow_index) = (wrapped(&new), wrapped(&mul), wrapped(&index));
    for front in [&new, &mul, &index] {
        assert_eq!(front.info().what, "C");
    }
    lua.load(format!("{COMPARE}{}", r#"
        local new, slow_new, mul, slow_mul, index, slow_index = ...
        for _, t in { { 0.1, 2.5, -3 }, { 1e40, -1e40, 0 / 0 }, { 1 / 3, 2 ^ 60, 1e-45 }, { -0, 0, 5e-324 },
            { math.huge, -math.huge, 1 }, { 16777217, 0.1 + 0.2, -1e-39 } } do
            same("new", new, slow_new, t[1], t[2], t[3])
        end
        same("new()", new, slow_new)
        same("new(v3)", new, slow_new, Vector3.new(1, 2, 3))
        same("new(v3, v3)", new, slow_new, Vector3.new(1, 2, 3), Vector3.new(4, 5, 6))
        same("new(strings)", new, slow_new, "1", "2.5", "x")
        same("new(1, 2, nil)", new, slow_new, 1, 2, nil)
        same("new(true, {}, 3)", new, slow_new, true, {}, 3)
        same("new(1, 2)", new, slow_new, 1, 2)
        same("new(4 numbers)", new, slow_new, 1, 2, 3, 4)
        same("new(7 numbers)", new, slow_new, 1, 2, 3, 0, 0.7071, 0, 0.7071)
        same("new(12 numbers)", new, slow_new, 1, 2, 3, 1, 0, 0, 0, 1, 0, 0, 0, 1)

        local a = CFrame.new(1.5, -2.25, 3.125) * CFrame.Angles(0.3, 1.1, -0.7)
        local b = CFrame.fromAxisAngle(Vector3.new(1, 2, 3).Unit, 0.9) + Vector3.new(7, 8, 9)
        local operands = { a, b, CFrame.identity, CFrame.new(1, 2, 3), CFrame.new(0.1, 1e30, -0),
            Vector3.new(7, 8, 9), Vector3.new(0.1, 0.2, 0.3), Vector3.new(1e20, 1, -1), 2, "x", Color3.new(), workspace }
        for i, x in operands do
            for j, y in operands do
                same("mul " .. i .. " " .. j, mul, slow_mul, x, y)
            end
        end
        same("mul nil", mul, slow_mul, a, nil)
        same("mul one operand", mul, slow_mul, a)
        assert(bits(a * b) == bits(slow_mul(a, b)) and bits(a * a * a) == bits(slow_mul(slow_mul(a, a), a)))
        assert(bits(a * Vector3.new(7, 8, 9)) == bits(slow_mul(a, Vector3.new(7, 8, 9))))

        local keys = { "Position", "p", "X", "Y", "Z", "x", "y", "z", "LookVector", "RightVector", "UpVector",
            "XVector", "YVector", "ZVector", "lookVector", "rightVector", "upVector", "xVector", "yVector",
            "zVector", "Rotation", "Inverse", "Nope", "position", "", 1 }
        for _, cf in { a, b, CFrame.identity, CFrame.new(0.1, 1e30, -0) } do
            for _, key in keys do
                same("index " .. tostring(key), index, slow_index, cf, key)
                if type(key) == "string" then
                    assert(bits(pcall(function() return cf[key] end)) == bits(pcall(slow_index, cf, key)), key)
                end
            end
        end
        same("index nil", index, slow_index, a, nil)
        same("index of a number", index, slow_index, 5, "X")
        assert(typeof(a.Inverse) == "function" and a.Inverse ~= a.Inverse)
        assert(bits(a:Inverse()) == bits(a.Inverse(a)) and a:Inverse() * a ~= nil)
    "#))
    .call::<()>((new.clone(), slow_new.clone(), mul.clone(), slow_mul.clone(), index.clone(), slow_index.clone()))
    .unwrap();

    // The plain cases are answered without the wrapped function.
    for front in [&new, &mul, &index] {
        set_upvalue(&lua, front, 1, slow_path_sentinel(&lua));
    }
    lua.load(r#"
        local a = CFrame.new(1, 2, 3)
        local b = a * CFrame.new(0.5, 0, 0)
        local v = a * Vector3.new(1, 1, 1)
        assert(b.X == 1.5 and b.Y == 2 and b.Z == 3 and v == Vector3.new(2, 3, 4))
        assert(a.Position == Vector3.new(1, 2, 3) and a.p == a.Position)
        assert(a.LookVector == Vector3.new(0, 0, -1) and a.RightVector == Vector3.new(1, 0, 0) and a.UpVector == Vector3.new(0, 1, 0))
        assert(a.XVector == Vector3.new(1, 0, 0) and a.YVector == Vector3.new(0, 1, 0) and a.ZVector == Vector3.new(0, 0, 1))
        for _, other in { function() return CFrame.new("1", 2, 3) end, function() return CFrame.new() end,
            function() return a.Rotation end, function() return a * 2 end, function() return a:Inverse() end } do
            local ok, message = pcall(other)
            assert(not ok and string.find(tostring(message), "slow path taken", 1, true), tostring(message))
        end
    "#)
    .exec()
    .unwrap();
    set_upvalue(&lua, &new, 1, Value::Function(slow_new));
    set_upvalue(&lua, &mul, 1, Value::Function(slow_mul));
    set_upvalue(&lua, &index, 1, Value::Function(slow_index));
}
