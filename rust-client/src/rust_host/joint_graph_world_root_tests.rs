//! CanCollideWith on parts out of the world, as a real 0.751 client answers
//! (place 192800, 23 Dec 2026): both in the Workspace, true; either part
//! parented to nil (CanCollide false too) or destroyed, the WorldRoot error.
use super::*;
use crate::rust_host::world::World;
use serde_json::json;

#[test]
fn can_collide_with_needs_both_parts_in_one_world_root() {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    crate::rust_host::install_bindings(&lua, &ctx).unwrap();
    let report: String = lua.load(r#"
        local root = "CanCollideWith expects both parts to be descendants of the same WorldRoot."
        local a = Instance.new("Part")
        a.Anchored = true
        a.Parent = workspace
        local b = Instance.new("Part")
        b.Anchored = true
        b.Parent = workspace
        local seen = {}
        local function case(name, x, y)
            local ok, result = pcall(x.CanCollideWith, x, y)
            seen[#seen + 1] = name .. "=" .. (ok and tostring(result) or (result == root and "root" or result))
        end
        case("both", a, b)
        b.Parent = nil
        case("other_nil", a, b)
        case("self_nil", b, a)
        b.CanCollide = false
        case("self_nil_cc_false", b, a)
        b.CanCollide = true
        b:Destroy()
        case("other_destroyed", a, b)
        local model = Instance.new("WorldModel", workspace)
        local c = Instance.new("Part", model)
        case("other_world", a, c)
        return table.concat(seen, " ")
    "#).eval().unwrap();
    assert_eq!(
        report,
        "both=true other_nil=root self_nil=root self_nil_cc_false=root other_destroyed=root other_world=root"
    );
}
