//! Parked `WaitForChild` calls are looked up again only when a header (name,
//! parent, class, lifecycle) under the id they wait on changed since the last
//! scan. Every Name and Parent write scans the waiters; Jailbreak parks
//! hundreds of them during its startup run, and looking each one up on every
//! write was half of that run. These pin that every way a child can arrive
//! still resumes the wait at the same point, and that unrelated writes no
//! longer look the parked waits up.
use super::{
    scheduler::{self, Scheduler, SchedulerRef},
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn runtime() -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"box","class_name":"Folder","name":"Box","parent":"ws","properties":{},"server_owned":true},
        {"id":"shelf","class_name":"Folder","name":"Shelf","parent":"ws","properties":{},"server_owned":true},
        {"id":"spare","class_name":"Folder","name":"Spare","parent":"shelf","properties":{},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched: SchedulerRef = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::integrity::install(&lua).unwrap();
    super::source_helpers::install(&lua, &world).unwrap();
    world::install(&lua, &world).unwrap();
    (lua, world, sched)
}

fn step(lua: &Lua, sched: &SchedulerRef) {
    let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(200));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

fn eval(lua: &Lua, code: &str) -> String {
    lua.load(code).eval::<String>().unwrap()
}

fn lookups() -> usize {
    world::WAITER_LOOKUPS.with(|count| count.get())
}

#[test]
fn a_wait_resumes_on_the_write_that_brings_its_child_by_any_route() {
    let (lua, world, sched) = runtime();
    lua.load(r#"
        got = {}
        local box, shelf = workspace.Box, workspace.Shelf
        task.spawn(function() got.created = box:WaitForChild("Made").Name end)
        task.spawn(function() got.renamed = box:WaitForChild("Renamed"):GetFullName() end)
        task.spawn(function() got.moved = box:WaitForChild("Spare"):GetFullName() end)
        task.spawn(function() got.nested = shelf:WaitForChild("Inner"):GetFullName() end)
        task.spawn(function() got.received = box:WaitForChild("Sent"):GetFullName() end)
        function state()
            return table.concat({tostring(got.created), tostring(got.renamed), tostring(got.moved),
                tostring(got.nested), tostring(got.received)}, "|")
        end
        -- Writes under other parents, and names that match nothing.
        function noise()
            for i = 1, 20 do
                local f = Instance.new("Folder")
                f.Name = "Noise" .. i
                f.Parent = workspace.Shelf.Spare
                f.Name = "Made"
            end
        end
    "#).exec().unwrap();
    step(&lua, &sched);
    lua.load("noise()").exec().unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return state()"), "nil|nil|nil|nil|nil");

    // A new instance parented under the waited parent.
    lua.load(r#"local f = Instance.new("Folder") f.Name = "Made" f.Parent = workspace.Box"#).exec().unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return state()"), "Made|nil|nil|nil|nil");

    // An existing child renamed to the waited name.
    lua.load(r#"local f = Instance.new("Folder") f.Name = "Other" f.Parent = workspace.Box"#).exec().unwrap();
    lua.load("noise()").exec().unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return state()"), "Made|nil|nil|nil|nil");
    lua.load(r#"workspace.Box.Other.Name = "Renamed""#).exec().unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return state()"), "Made|Workspace.Box.Renamed|nil|nil|nil");

    // A child moved in from another parent.
    lua.load(r#"workspace.Shelf.Spare.Parent = workspace.Box"#).exec().unwrap();
    step(&lua, &sched);
    assert_eq!(
        eval(&lua, "return state()"),
        "Made|Workspace.Box.Renamed|Workspace.Box.Spare|nil|nil"
    );

    // An instance built while unparented, children and all, then parented.
    lua.load(r#"local f = Instance.new("Folder") local g = Instance.new("Folder") g.Name = "Inner" g.Parent = f f.Name = "Kept" f.Parent = workspace"#).exec().unwrap();
    step(&lua, &sched);
    assert!(eval(&lua, "return state()").ends_with("|nil|nil"));
    lua.load(r#"workspace.Kept.Inner.Parent = workspace.Shelf"#).exec().unwrap();
    step(&lua, &sched);
    assert!(eval(&lua, "return state()").ends_with("|Workspace.Shelf.Inner|nil"));

    // A received instance.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"sent","class_name":"Folder","name":"Sent","parent":"box"}}
    ]}), None).unwrap();
    step(&lua, &sched);
    assert_eq!(
        eval(&lua, "return state()"),
        "Made|Workspace.Box.Renamed|Workspace.Box.Spare|Workspace.Shelf.Inner|Workspace.Box.Sent"
    );
}

#[test]
fn a_wait_on_a_destroyed_parent_ends_with_a_child_parented_in_and_a_handle_wait_resolves() {
    let (lua, world, sched) = runtime();
    lua.load(r#"
        got = {}
        local parent = Instance.new("Folder")
        parent.Name = "Doomed"
        parent.Parent = workspace
        task.spawn(function() got.child = "resumed with " .. tostring(parent:WaitForChild("Never", 30)) end)
        task.spawn(function() local f = Instance.new("Folder") f.Parent = workspace.Shelf end)
    "#).exec().unwrap();
    let handle = world::value_from_json(&lua, &world, &json!({"$instance_handle":"later"})).unwrap();
    let wait: mlua::Function = lua.load("return function(h) got.handle = h:Wait().Name end").eval().unwrap();
    scheduler::enqueue(&lua, wait, mlua::MultiValue::from_vec(vec![handle])).unwrap();
    step(&lua, &sched);
    lua.load(r#"local spare = workspace.Shelf.Spare for i = 1, 10 do spare.Name = "Spare" .. i end"#).exec().unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return tostring(got.child) .. '|' .. tostring(got.handle)"), "nil|nil");

    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"later","class_name":"Folder","name":"Later","parent":"ws"}}
    ]}), None).unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return tostring(got.handle)"), "Later");

    lua.load("doomed = workspace.Doomed; doomed:Destroy()").exec().unwrap();
    step(&lua, &sched);
    // A destroyed parent ends no wait; a child of that name parented into it
    // does (real 0.751 client, probe dwn F01).
    assert_eq!(eval(&lua, "return tostring(got.child)"), "nil");
    lua.load(r#"local never = Instance.new("Folder") never.Name = "Never" never.Parent = doomed"#).exec().unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return tostring(got.child)"), "resumed with Never");
}

#[test]
fn unrelated_name_and_parent_writes_do_not_look_up_parked_waits() {
    let (lua, _world, sched) = runtime();
    lua.load(r#"
        got = 0
        for i = 1, 50 do
            local folder = Instance.new("Folder")
            folder.Name = "Waiting" .. i
            folder.Parent = workspace.Box
            task.spawn(function() folder:WaitForChild("Arrives"); got += 1 end)
        end
    "#).exec().unwrap();
    step(&lua, &sched);
    let before = lookups();
    lua.load(r#"
        for i = 1, 200 do
            local f = Instance.new("Folder")
            f.Name = "Elsewhere" .. i
            f.Parent = workspace.Shelf
        end
    "#).exec().unwrap();
    step(&lua, &sched);
    let looked = lookups() - before;
    // 400 writes scanned 50 waits each: only the first scan looks them up.
    assert!(looked <= 50, "looked up {looked} parked waits");
    assert_eq!(lua.load("return got").eval::<i64>().unwrap(), 0);

    // A write under one of them looks up that one and resumes it.
    let before = lookups();
    lua.load(r#"local f = Instance.new("Folder") f.Name = "Arrives" f.Parent = workspace.Box.Waiting7"#).exec().unwrap();
    step(&lua, &sched);
    assert!(lookups() - before <= 2, "looked up {} parked waits", lookups() - before);
    assert_eq!(lua.load("return got").eval::<i64>().unwrap(), 1);
}

#[test]
fn a_header_log_that_cannot_answer_looks_every_wait_up() {
    let (lua, world, sched) = runtime();
    lua.load(r#"
        got = nil
        task.spawn(function() got = workspace.Box:WaitForChild("Spare"):GetFullName() end)
    "#).exec().unwrap();
    step(&lua, &sched);
    lua.load(r#"workspace.Shelf.Name = "Rack""#).exec().unwrap();
    // The child moves in first (no new node: only the header log shows it),
    // then more header changes than the log keeps, with no scan between them.
    let mut actions = vec![json!({"kind":"set","sequence":4,"id":"spare","fields":{"Parent":{"$ref":"box"}}})];
    for i in 0..9000u64 {
        actions.push(json!({"kind":"create","sequence":5 + i,
            "node":{"id":format!("n{i}"),"class_name":"Folder","name":format!("N{i}"),"parent":"shelf"}}));
    }
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":9004,"actions":actions}), None).unwrap();
    assert_eq!(eval(&lua, "return tostring(got)"), "nil");
    world::resolve_instance_handle_waiters(&lua, &world).unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return tostring(got)"), "Workspace.Box.Spare");
}

#[test]
fn a_record_listed_in_the_order_after_its_header_changed_resumes_its_wait() {
    let (lua, world, sched) = runtime();
    lua.load(r#"
        got = nil
        task.spawn(function() got = workspace.Box:WaitForChild("Late"):GetFullName() end)
    "#).exec().unwrap();
    step(&lua, &sched);
    // The record arrives (its header is logged) before the world lists it in
    // its order, and a scan in between finds nothing (child lookups walk the
    // order).
    world.borrow_mut().nodes.insert("late".into(), world::Node {
        id: "late".into(), class_name: "Folder".into(), name: "Late".into(), parent: Some("box".into()),
        destroyed: false, parent_locked: false, server_owned: false, received_creation_complete: true,
        attributes_known: true, collection_tags_known: true, projected: None, data: None,
    });
    world::resolve_instance_handle_waiters(&lua, &world).unwrap();
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return tostring(got)"), "nil");
    // Listed later with no header change of its own, then a write elsewhere
    // (child lookups answer from a cache until some header changes): only the
    // order's growth shows that the wait may now find its child.
    world.borrow_mut().record_order("late");
    let before = lookups();
    lua.load(r#"workspace.Shelf.Name = "Rack""#).exec().unwrap();
    assert_eq!(lookups() - before, 1);
    step(&lua, &sched);
    assert_eq!(eval(&lua, "return tostring(got)"), "Workspace.Box.Late");
}
