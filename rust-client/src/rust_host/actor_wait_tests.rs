//! A WaitForChild parked in an Actor's VM is answered from the Actor's own
//! world, which learns of root's instances when it syncs (adopted records and
//! order growth, or a full rebuild). Parked waits are looked up again only
//! when that world's header log shows a change under their id, so these pin
//! that every way root can bring the child still resumes the Actor's wait.
use super::*;

fn state(lua: &Lua) -> String {
    with_actor(lua, "worker", |vm, _, _| {
        vm.load(
            r#"
            local g = _G.got or {}
            return table.concat({tostring(g.made), tostring(g.renamed), tostring(g.moved),
                tostring(g.received), tostring(g.handle)}, "|")
        "#,
        )
        .eval::<String>()
    })
    .unwrap()
    .unwrap()
}

/// One frame: the Actors' step, then root's own scheduler (where root's
/// resumed waits run).
fn pump(lua: &Lua, world: &WorldRef, pool: &SharedTableRegistry) {
    advance(lua, world, pool);
    let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    scheduler::step(lua, &sched, Instant::now(), Duration::from_millis(50));
}

#[test]
fn an_actor_wait_resumes_when_root_brings_its_child_by_any_route() {
    let (lua, world, pool) = setup();
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"box","class_name":"Folder","name":"Box","parent":"workspace"}},
        {"kind":"create","sequence":2,"node":{"id":"shelf","class_name":"Folder","name":"Shelf","parent":"workspace"}},
        {"kind":"create","sequence":3,"node":{"id":"spare","class_name":"Folder","name":"Spare","parent":"shelf"}}
    ]}), None).unwrap();
    advance(&lua, &world, &pool);
    lua.load(
        r#"
        run_on_actor(workspace.worker, [[
            local box = workspace:WaitForChild("Box")
            _G.got = {}
            task.spawn(function() _G.got.made = box:WaitForChild("Made").Name end)
            task.spawn(function() _G.got.renamed = box:WaitForChild("Renamed"):GetFullName() end)
            task.spawn(function() _G.got.moved = box:WaitForChild("Spare"):GetFullName() end)
            task.spawn(function() _G.got.received = box:WaitForChild("Sent"):GetFullName() end)
            task.spawn(function() _G.got.handle = workspace:WaitForChild("Later"):GetFullName() end)
        ]])
        function noise()
            for i = 1, 20 do
                local f = Instance.new("Folder")
                f.Name = "Noise" .. i
                f.Parent = workspace.Shelf
                f.Name = "Made"
            end
        end
    "#,
    )
    .exec()
    .unwrap();
    for _ in 0..3 {
        advance(&lua, &world, &pool);
    }
    assert_eq!(state(&lua), "nil|nil|nil|nil|nil");
    let before = world::WAITER_LOOKUPS.with(|count| count.get());
    lua.load("noise()").exec().unwrap();
    advance(&lua, &world, &pool);
    // The sync brought only writes under Shelf: the Actor's parked waits
    // were skipped, so the routes below resume them through the log.
    assert_eq!(world::WAITER_LOOKUPS.with(|count| count.get()) - before, 0);
    assert_eq!(state(&lua), "nil|nil|nil|nil|nil");

    // Made in root under the waited parent.
    lua.load(r#"local f = Instance.new("Folder") f.Name = "Made" f.Parent = workspace.Box"#).exec().unwrap();
    advance(&lua, &world, &pool);
    advance(&lua, &world, &pool);
    assert_eq!(state(&lua), "Made|nil|nil|nil|nil");

    // An existing child renamed in root, after syncs that saw it unnamed.
    lua.load(r#"local f = Instance.new("Folder") f.Name = "Other" f.Parent = workspace.Box"#).exec().unwrap();
    advance(&lua, &world, &pool);
    lua.load("noise()").exec().unwrap();
    advance(&lua, &world, &pool);
    assert_eq!(state(&lua), "Made|nil|nil|nil|nil");
    lua.load(r#"workspace.Box.Other.Name = "Renamed""#).exec().unwrap();
    advance(&lua, &world, &pool);
    advance(&lua, &world, &pool);
    assert_eq!(state(&lua), "Made|Workspace.Box.Renamed|nil|nil|nil");

    // A received child moved in from another parent.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set","sequence":4,"id":"spare","fields":{"Parent":{"$ref":"box"}}}
    ]}), None).unwrap();
    advance(&lua, &world, &pool);
    advance(&lua, &world, &pool);
    assert_eq!(state(&lua), "Made|Workspace.Box.Renamed|Workspace.Box.Spare|nil|nil");

    // A received instance under the waited parent, and one under Workspace.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":6,"actions":[
        {"kind":"create","sequence":5,"node":{"id":"sent","class_name":"Folder","name":"Sent","parent":"box"}},
        {"kind":"create","sequence":6,"node":{"id":"later","class_name":"Folder","name":"Later","parent":"workspace"}}
    ]}), None).unwrap();
    advance(&lua, &world, &pool);
    advance(&lua, &world, &pool);
    assert_eq!(
        state(&lua),
        "Made|Workspace.Box.Renamed|Workspace.Box.Spare|Workspace.Box.Sent|Workspace.Later"
    );
}

/// Root's own parked waits, woken by a received rename and by a clone.
#[test]
fn a_received_rename_and_a_clone_resume_parked_waits() {
    let (lua, world, pool) = setup();
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"box","class_name":"Folder","name":"Box","parent":"workspace"}},
        {"kind":"create","sequence":2,"node":{"id":"kid","class_name":"Folder","name":"Kid","parent":"box"}},
        {"kind":"create","sequence":3,"node":{"id":"model","class_name":"Model","name":"Model","parent":"workspace"}},
        {"kind":"create","sequence":4,"node":{"id":"inner","class_name":"Part","name":"Inner","parent":"model"}}
    ]}), None).unwrap();
    lua.load(
        r#"
        got = {}
        local box = workspace.Box
        task.spawn(function() got.renamed = box:WaitForChild("Grown"):GetFullName() end)
        task.spawn(function() got.cloned = box:WaitForChild("Copy"):GetFullName() end)
        task.spawn(function() got.deep = box:WaitForChild("Copy"):WaitForChild("Inner"):GetFullName() end)
    "#,
    )
    .exec()
    .unwrap();
    for _ in 0..2 {
        pump(&lua, &world, &pool);
    }
    let read = || {
        lua.load(r#"return tostring(got.renamed) .. "|" .. tostring(got.cloned) .. "|" .. tostring(got.deep)"#)
            .eval::<String>()
            .unwrap()
    };
    assert_eq!(read(), "nil|nil|nil");

    // A received rename of a child already under the waited parent.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"set","sequence":5,"id":"kid","fields":{"Name":"Grown"}}
    ]}), None).unwrap();
    pump(&lua, &world, &pool);
    assert_eq!(read(), "Workspace.Box.Grown|nil|nil");

    // A clone (with its children) renamed and parented in.
    lua.load(r#"local c = workspace.Model:Clone() c.Name = "Copy" c.Parent = workspace.Box"#).exec().unwrap();
    pump(&lua, &world, &pool);
    pump(&lua, &world, &pool);
    assert_eq!(read(), "Workspace.Box.Grown|Workspace.Box.Copy|Workspace.Box.Copy.Inner");
}
