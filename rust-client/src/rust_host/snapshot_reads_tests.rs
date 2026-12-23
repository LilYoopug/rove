//! A real 0.751 client answers every read of a live instance's property: the
//! class default, or a value it works out (a part's assembly motion). Rove's
//! internal "unavailable in snapshot" marker must never reach a script.
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{cell::RefCell, rc::Rc};

fn runtime(extra: Vec<Json>) -> (Lua, WorldRef) {
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}}),
        json!({"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}),
    ];
    nodes.extend(extra);
    let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"workspace"},"nodes":nodes});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx)
}

/// A part the server sent whole, with no motion of its own (most of a map).
fn received_part(id: &str, size: f64, velocity: Option<[f64; 3]>) -> Json {
    let mut properties = json!({
        "Size":{"$vector3":[size, size, size]},
        "CFrame":{"$cframe":[0,10,0,1,0,0,0,1,0,0,0,1]},
        "Anchored":false,
    });
    if let Some(v) = velocity {
        properties["AssemblyLinearVelocity"] = json!({"$vector3":v});
    }
    json!({"id":id,"class_name":"Part","name":id,"parent":"workspace","server_owned":true,
           "received_creation_complete":true,"properties":properties})
}

fn eval(lua: &Lua, chunk: &str) -> String {
    lua.load(chunk).eval::<String>().unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn a_clone_of_a_received_part_is_at_rest() {
    // Jailbreak clones received parts and reads their motion (23 Dec 2026):
    // the clone holds no motion field, and a real client reads zero.
    let (lua, _ctx) = runtime(vec![received_part("Recv", 2.0, None)]);
    let out = eval(&lua, r#"
        local c = workspace.Recv:Clone()
        c.Parent = workspace
        local p = Instance.new("Part")
        return table.concat({
            tostring(c.AssemblyLinearVelocity), tostring(c.AssemblyAngularVelocity),
            tostring(c:GetVelocityAtPosition(Vector3.zero)), tostring(c.Velocity),
            tostring(p.AssemblyLinearVelocity), tostring(p:GetVelocityAtPosition(Vector3.zero)),
        }, "|")
    "#);
    assert_eq!(out, "0, 0, 0|0, 0, 0|0, 0, 0|0, 0, 0|0, 0, 0|0, 0, 0");
}

#[test]
fn a_clone_keeps_the_motion_it_was_cloned_with() {
    let (lua, _ctx) = runtime(vec![received_part("Recv", 2.0, Some([1.0, 2.0, 3.0]))]);
    let out = eval(&lua, r#"
        local c = workspace.Recv:Clone()
        return tostring(workspace.Recv.AssemblyLinearVelocity) .. "|" .. tostring(c.AssemblyLinearVelocity)
    "#);
    assert_eq!(out, "1, 2, 3|1, 2, 3");
}

#[test]
fn a_clone_welded_to_a_moving_assembly_moves_with_its_root() {
    // The big received part is the assembly root; the clone welded to it has
    // no motion of its own and reads the root's, as a real client does.
    let (lua, _ctx) = runtime(vec![
        received_part("Root", 10.0, Some([0.0, 5.0, 0.0])),
        received_part("Small", 1.0, None),
    ]);
    let out = eval(&lua, r#"
        local c = workspace.Small:Clone()
        c.Parent = workspace
        local w = Instance.new("WeldConstraint")
        w.Part0 = c
        w.Part1 = workspace.Root
        w.Parent = c
        return tostring(c.AssemblyRootPart) .. "|" .. tostring(c.AssemblyLinearVelocity)
    "#);
    assert_eq!(out, "Root|0, 5, 0");
}

#[test]
fn a_received_model_still_arriving_has_scale_one() {
    let (lua, _ctx) = runtime(vec![
        json!({"id":"m","class_name":"Model","name":"M","parent":"workspace","server_owned":true,"properties":{}}),
    ]);
    assert_eq!(eval(&lua, "return tostring(workspace.M:GetScale())"), "1");
}

#[test]
fn a_part_still_arriving_answers_attributes_and_takes_writes() {
    // No attributes, no Anchored yet: a real client reads none and writes fine.
    let (lua, _ctx) = runtime(vec![
        json!({"id":"p","class_name":"Part","name":"P","parent":"workspace","server_owned":true,"properties":{}}),
    ]);
    let out = eval(&lua, r#"
        local p = workspace.P
        local n = 0
        for _ in p:GetAttributes() do n += 1 end
        p.Anchored = true
        return tostring(p:GetAttribute("Speed")) .. "|" .. n .. "|" .. tostring(p.Anchored)
            .. "|" .. typeof(p.BrickColor) .. "|" .. tostring(p.AssemblyLinearVelocity)
    "#);
    assert_eq!(out, "nil|0|true|BrickColor|0, 0, 0");
}

/// Reads of every property a game script may read, on one instance of every
/// creatable class, and the reads that failed with Rove's marker.
fn sweep(complete: bool, cloned: bool) -> Vec<String> {
    let classes = super::reflection::scriptable_properties_by_class();
    let nodes: Vec<Json> = classes
        .iter()
        .enumerate()
        .map(|(i, (class, _))| {
            json!({"id":format!("n{i}"),"class_name":class,"name":format!("N{i}"),
                   "parent":"workspace","server_owned":true,"received_creation_complete":complete,
                   "properties":{}})
        })
        .collect();
    let (lua, ctx) = runtime(nodes);
    let check = lua
        .load(r#"
            local object, names, bad, cloned = ...
            if cloned then
                object.Archivable = true
                object = object:Clone() or object
            end
            for _, name in names do
                local ok, e = pcall(function() return object[name] end)
                if not ok and string.find(tostring(e), "unavailable in snapshot", 1, true) then
                    table.insert(bad, object.ClassName .. "." .. name .. ": " .. tostring(e))
                end
            end
        "#)
        .into_function()
        .unwrap();
    let bad = lua.create_table().unwrap();
    for (i, (_, names)) in classes.iter().enumerate() {
        let object = super::world::instance(&lua, &ctx, &format!("n{i}")).unwrap();
        let names = lua.create_sequence_from(names.iter().copied()).unwrap();
        check.call::<()>((object, names, bad.clone(), cloned)).unwrap();
    }
    bad.sequence_values::<String>().map(Result::unwrap).collect()
}

fn assert_none(bad: Vec<String>) {
    assert!(bad.is_empty(), "{} reads failed:\n{}", bad.len(), bad.join("\n"));
}

/// The server sent the instance whole: what it left out holds the default.
#[test]
fn no_read_of_a_received_instance_reports_unavailable_in_snapshot() {
    assert_none(sweep(true, false));
}

/// A clone is made here and holds what it was not given at its default.
#[test]
fn no_read_of_a_clone_reports_unavailable_in_snapshot() {
    assert_none(sweep(false, true));
}

/// An instance still arriving: a real client has the server's value, and the
/// class default is the best answer Rove has.
#[test]
fn no_read_of_an_instance_still_arriving_reports_unavailable_in_snapshot() {
    assert_none(sweep(false, false));
}

/// Every service a script can get, and every property a game script may read
/// on it (UserInputService.TouchEnabled, Lighting.ClockTime ...).
#[test]
fn no_read_of_a_service_reports_unavailable_in_snapshot() {
    let (lua, _ctx) = runtime(vec![]);
    let check = lua
        .load(r#"
            local class, names, bad = ...
            local ok, service = pcall(function() return game:GetService(class) end)
            if not ok or service == nil then return 0 end
            for _, name in names do
                local read, e = pcall(function() return service[name] end)
                if not read and string.find(tostring(e), "unavailable in snapshot", 1, true) then
                    table.insert(bad, class .. "." .. name .. ": " .. tostring(e))
                end
            end
            return 1
        "#)
        .into_function()
        .unwrap();
    let bad = lua.create_table().unwrap();
    let mut reached = 0;
    for (class, names) in super::reflection::scriptable_properties_by_service() {
        let names = lua.create_sequence_from(names.iter().copied()).unwrap();
        reached += check.call::<i64>((class, names, bad.clone())).unwrap();
    }
    // Most services are gettable here: the sweep reads something.
    assert!(reached > 50, "only {reached} services were reached");
    assert_none(bad.sequence_values::<String>().map(Result::unwrap).collect());
}

/// The engine's stats items (Stats.Network.ServerStatsItem, ChangeHistory ...)
/// before they have reported anything: GetValue reads 0 and GetValueString
/// reads empty, never Rove's marker.
#[test]
fn stats_items_answer_before_any_report() {
    let (lua, _ctx) = runtime(vec![]);
    let out = eval(&lua, r#"
        local stats = game:GetService("Stats")
        local _ = stats.Network
        local items, bad = 0, {}
        for _, item in stats:GetDescendants() do
            if item:IsA("StatsItem") then
                items += 1
                local ok, value = pcall(item.GetValue, item)
                local ok2, text = pcall(item.GetValueString, item)
                if not (ok and value == 0 and ok2 and text == "") then
                    table.insert(bad, item:GetFullName() .. " " .. tostring(value) .. " " .. tostring(text))
                end
            end
        end
        return items .. "|" .. table.concat(bad, ";")
    "#);
    let (count, bad) = out.split_once('|').unwrap();
    assert!(count.parse::<usize>().unwrap() >= 4, "{out}");
    assert_eq!(bad, "");
}
