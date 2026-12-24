//! Received batches keep the inputs they pose joined parts from (root ranks,
//! Anchored flags, attachment frames and joint endpoints) between batches.
//! Whatever a script or a later batch changes in between is read again, and
//! the parts, their values and their events come out as when every batch
//! read everything afresh.
use super::*;
use crate::rust_host::scheduler::{self, Scheduler};
use std::time::{Duration, Instant};

fn part(id: &str, parent: &str, size: [f64; 3], position: [f64; 3]) -> Json {
    json!({"id": id, "class_name": "Part", "name": id, "parent": parent, "received_creation_complete": true,
        "properties": {"Anchored": false, "Massless": false, "RootPriority": 0,
            "Size": {"$vector3": size},
            "CFrame": {"$cframe": {"position": position, "rotation_id": 2}}}})
}

fn attachment(id: &str, parent: &str, z: f64) -> Json {
    json!({"id": id, "class_name": "Attachment", "name": id, "parent": parent, "received_creation_complete": true,
        "properties": {"CFrame": {"$cframe": {"position": [0, 0, z], "rotation_id": 2}}}})
}

/// Base (the heaviest part) holds Panel by a RigidConstraint between two
/// attachments, and Panel holds Trim by a WeldConstraint. Panel sits in a
/// Model, Holder.
fn received_rig() -> mlua::Result<(Lua, WorldRef, Rc<RefCell<Scheduler>>)> {
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        {"id": "Holder", "class_name": "Model", "name": "Holder", "parent": "ws", "received_creation_complete": true},
        part("Base", "ws", [4., 1., 2.], [0., 4., 0.]),
        part("Panel", "Holder", [2., 1., 1.], [0., 4., -2.]),
        part("Trim", "ws", [1., 1., 1.], [0., 4., -3.]),
        attachment("a0", "Base", -1.),
        attachment("a1", "Panel", 1.),
        attachment("a2", "Panel", 3.),
        {"id": "rc", "class_name": "RigidConstraint", "name": "rc", "parent": "Base", "received_creation_complete": true,
            "properties": {"Attachment0": {"$ref": "a0"}, "Attachment1": {"$ref": "a1"}, "Enabled": true}},
        {"id": "wc", "class_name": "WeldConstraint", "name": "wc", "parent": "Trim", "received_creation_complete": true,
            "properties": {"Part0Internal": {"$ref": "Panel"}, "Part1Internal": {"$ref": "Trim"}, "Enabled": true,
                "CFrame0": {"$cframe": {"position": [0, 0, -1], "rotation_id": 2}}}}
    ]});
    let world = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    crate::rust_host::install_bindings(&lua, &world)?;
    Ok((lua, world, sched))
}

/// The server moves `id` to x, as a CFrame write.
fn receive(lua: &Lua, world: &WorldRef, sched: &Rc<RefCell<Scheduler>>, seq: u64, id: &str, x: f64, z: f64) -> mlua::Result<()> {
    world::apply_delta_with_lua(lua, world, &json!({"version": 1, "delta": true, "sequence": seq, "actions": [
        {"kind": "set", "sequence": seq, "id": id,
            "fields": {"CFrame": {"$cframe": {"position": [x, 4., z], "rotation_id": 2}}}}
    ]}), None)?;
    let step = scheduler::step(lua, sched, Instant::now(), Duration::from_secs(1));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    Ok(())
}

fn positions(lua: &Lua) -> mlua::Result<String> {
    lua.load(r#"
        local out = {}
        for _, name in {"Base", "Panel", "Trim"} do
            local p = workspace:FindFirstChild(name, true)
            table.insert(out, string.format("%s %g %g", name, p.Position.X, p.Position.Z))
        end
        return table.concat(out, ", ")
    "#).eval()
}

fn reads(lua: &Lua, ctx: &WorldRef) -> mlua::Result<usize> {
    Ok(state(lua, ctx)?.borrow().received.reads)
}

#[test]
fn received_followers_read_what_scripts_change_between_batches() -> mlua::Result<()> {
    let (lua, world, sched) = received_rig()?;
    receive(&lua, &world, &sched, 2, "Base", 10., 0.)?;
    assert_eq!(positions(&lua)?, "Base 10 0, Panel 10 -2, Trim 10 -3");

    // A socket's own frame.
    lua.load("workspace.Holder.Panel.a1.Position = Vector3.new(0, 0, 2)").exec()?;
    receive(&lua, &world, &sched, 3, "Base", 20., 0.)?;
    assert_eq!(positions(&lua)?, "Base 20 0, Panel 20 -3, Trim 20 -4");

    // A joint's endpoint.
    lua.load("workspace.Base.rc.Attachment1 = workspace.Holder.Panel.a2").exec()?;
    receive(&lua, &world, &sched, 4, "Base", 30., 0.)?;
    assert_eq!(positions(&lua)?, "Base 30 0, Panel 30 -4, Trim 30 -5");

    // Anchoring a member makes it the root: moving Base moves only Base.
    lua.load("workspace.Trim.Anchored = true").exec()?;
    receive(&lua, &world, &sched, 5, "Base", 40., 0.)?;
    assert_eq!(positions(&lua)?, "Base 40 0, Panel 30 -4, Trim 30 -5");
    lua.load("workspace.Trim.Anchored = false").exec()?;
    receive(&lua, &world, &sched, 6, "Base", 50., 0.)?;
    assert_eq!(positions(&lua)?, "Base 50 0, Panel 50 -4, Trim 50 -5");

    // A larger Panel outranks Base, so a move of Base no longer carries it,
    // while a move of Panel carries both.
    lua.load("workspace.Holder.Panel.Size = Vector3.new(8, 1, 8)").exec()?;
    receive(&lua, &world, &sched, 7, "Base", 60., 0.)?;
    assert_eq!(positions(&lua)?, "Base 60 0, Panel 50 -4, Trim 50 -5");
    receive(&lua, &world, &sched, 8, "Panel", 70., -4.)?;
    assert_eq!(positions(&lua)?, "Base 70 0, Panel 70 -4, Trim 70 -5");

    // Nothing is written to Panel when its Model goes into an Accessory, yet
    // a part of an Accoutrement ranks as massless: Base is the root again.
    lua.load("workspace.Holder.Parent = Instance.new('Accessory', workspace)").exec()?;
    receive(&lua, &world, &sched, 9, "Base", 80., 0.)?;
    assert_eq!(positions(&lua)?, "Base 80 0, Panel 80 -4, Trim 80 -5");
    Ok(())
}

#[test]
fn received_batches_keep_what_nothing_changed_and_report_the_same_events() -> mlua::Result<()> {
    let (lua, world, sched) = received_rig()?;
    lua.load(r#"
        events = {}
        for _, name in {"Panel", "Trim"} do
            workspace:FindFirstChild(name, true).Changed:Connect(function(key)
                table.insert(events, name .. "." .. key)
            end)
        end
    "#).exec()?;
    let events = || -> mlua::Result<String> {
        lua.load("local s = table.concat(events, ',') events = {} return s").eval()
    };
    receive(&lua, &world, &sched, 2, "Base", 10., 0.)?;
    assert_eq!(events()?, "Panel.CFrame,Panel.Position,Trim.CFrame,Trim.Position");
    let warm = reads(&lua, &world)?;
    assert!(warm > 0);
    // Only the part the server moved was written since: its rank and its
    // Anchored flag are read again, and nothing else.
    receive(&lua, &world, &sched, 3, "Base", 20., 0.)?;
    assert_eq!(positions(&lua)?, "Base 20 0, Panel 20 -2, Trim 20 -3");
    assert_eq!(reads(&lua, &world)? - warm, 2);
    assert_eq!(events()?, "Panel.CFrame,Panel.Position,Trim.CFrame,Trim.Position");
    // The same place again changes nothing and fires nothing.
    receive(&lua, &world, &sched, 4, "Base", 20., 0.)?;
    assert_eq!(events()?, "");
    // A received recolor is no general write: Panel's inputs are still held.
    let before = reads(&lua, &world)?;
    world::apply_delta_with_lua(&lua, &world, &json!({"version": 1, "delta": true, "sequence": 5, "actions": [
        {"kind": "set", "sequence": 5, "id": "Panel", "fields": {"Color": {"$color3": [1, 0, 0]}}}
    ]}), None)?;
    receive(&lua, &world, &sched, 6, "Base", 30., 0.)?;
    assert_eq!(reads(&lua, &world)? - before, 2);
    assert_eq!(events()?, "Panel.BrickColor,Panel.Color,Panel.CFrame,Panel.Position,Trim.CFrame,Trim.Position");
    // Any other write to Panel is: its rank and Anchored flag are read again.
    lua.load("workspace.Holder.Panel.CanTouch = false").exec()?;
    let before = reads(&lua, &world)?;
    receive(&lua, &world, &sched, 7, "Base", 40., 0.)?;
    assert_eq!(reads(&lua, &world)? - before, 4);
    assert_eq!(positions(&lua)?, "Base 40 0, Panel 40 -2, Trim 40 -3");
    Ok(())
}

#[test]
fn a_noted_part_write_names_the_fields_it_changes() -> mlua::Result<()> {
    let (_lua, world, _sched) = received_rig()?;
    let at = |x: f64, z: f64, turn: f64| {
        let (s, c) = turn.sin_cos();
        Frame { p: [x, 4., z], r: [c, 0., s, 0., 1., 0., -s, 0., c] }
    };
    let noted = |next: Frame| {
        let mut keys = Vec::new();
        let write = solver::part_write_noting(&world, "Trim", next, |key| keys.push(key.to_owned()));
        let plain = solver::part_write(&world, "Trim", next);
        assert_eq!(write.as_ref().map(|w| &w.fields), plain.as_ref().map(|w| &w.fields));
        (write.is_some(), keys.join(","))
    };
    assert_eq!(noted(at(0., -3., 0.)), (false, String::new()));
    assert_eq!(noted(at(5., -3., 0.)), (true, "CFrame,Position".to_owned()));
    assert_eq!(noted(at(0., -3., std::f64::consts::FRAC_PI_2)), (true, "CFrame,Orientation,Rotation".to_owned()));
    Ok(())
}
