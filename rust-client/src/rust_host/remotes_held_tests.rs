//! Server events held before anything listens keep the Instances they carried
//! when they arrived (0.751 holds the read argument tuple, whose Instance
//! values are strong references).
use crate::rust_host::{
    scheduler::{self, Scheduler},
    signals,
    world::{self, World},
};
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn runtime() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"event","class_name":"RemoteEvent","name":"Event","parent":"ws","properties":{},"server_owned":true},
        {"id":"gun","class_name":"Part","name":"Gun","parent":"ws","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(Scheduler::new()));
    lua.set_app_data(scheduler.clone());
    scheduler::install(&lua, &scheduler).unwrap();
    signals::install(&lua, &ctx).unwrap();
    world::install(&lua, &ctx).unwrap();
    super::install(&lua, &ctx).unwrap();
    (lua, ctx, scheduler)
}

fn apply(ctx: &world::WorldRef, actions: serde_json::Value) {
    let mut w = ctx.borrow_mut();
    let sequence = w.sequence + 1;
    let actions: Vec<_> = actions
        .as_array()
        .unwrap()
        .iter()
        .map(|action| {
            let mut action = action.clone();
            action["sequence"] = json!(sequence);
            action
        })
        .collect();
    w.apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None)
        .unwrap();
}

fn step(lua: &Lua, scheduler: &scheduler::SchedulerRef) {
    let stepped = scheduler::step(lua, scheduler, Instant::now(), Duration::from_millis(50));
    assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
}

#[test]
fn held_event_keeps_an_instance_destroyed_before_the_first_listener() {
    // Arsenal's MapDat carries a gun the server replaces while the client is
    // still loading; Viewmodels connects later and indexes the gun it got.
    let (lua, ctx, scheduler) = runtime();
    super::fire_client_event(&lua, &ctx, "event", &json!([{"$ref":"gun"}, "Skin"])).unwrap();
    apply(&ctx, json!([{"kind":"remove","id":"gun"}]));
    // Nothing in Luau holds the gun; a collection must not lose it.
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    let cache = world::instance_cache_table(&lua, &ctx).unwrap();
    assert!(!cache.raw_get::<mlua::Value>("gun").unwrap().is_nil());
    lua.load(r#"
        workspace.Event.OnClientEvent:Connect(function(gun, skin)
            got = {gun = gun, skin = skin, name = gun and gun.Name, parent = gun and gun.Parent,
                found = gun and gun:FindFirstChild("Real")}
        end)
    "#).exec().unwrap();
    step(&lua, &scheduler);
    step(&lua, &scheduler);
    lua.load(r#"
        assert(got, "listener did not run")
        assert(typeof(got.gun) == "Instance", "held Instance became " .. typeof(got.gun))
        assert(got.name == "Gun" and got.parent == nil and got.found == nil and got.skin == "Skin")
    "#).exec().unwrap();
}

#[test]
fn held_event_instance_the_client_lacked_on_arrival_stays_nil() {
    // 0.751 reads the reference on arrival: an Instance it did not have then
    // is nil, even if it arrives before the listener connects.
    let (lua, ctx, scheduler) = runtime();
    super::fire_client_event(&lua, &ctx, "event", &json!([{"$ref":"late"}, {"$ref":"gun"}])).unwrap();
    apply(&ctx, json!([{"kind":"create","node":{"id":"late","class_name":"Part","name":"Late","parent":"ws"}}]));
    lua.load(r#"
        workspace.Event.OnClientEvent:Connect(function(late, gun)
            got = {late = late, gun = gun}
        end)
    "#).exec().unwrap();
    step(&lua, &scheduler);
    step(&lua, &scheduler);
    lua.load(r#"
        assert(got, "listener did not run")
        assert(got.late == nil, "reference resolved late")
        assert(got.gun == workspace.Gun)
    "#).exec().unwrap();
}

#[test]
fn delivered_event_still_nils_an_instance_destroyed_before_arrival() {
    // Only a held event keeps what it carried; a reference to an Instance
    // already gone when the event arrives is nil as before.
    let (lua, ctx, scheduler) = runtime();
    lua.load("workspace.Event.OnClientEvent:Connect(function(gun) got = {gun = gun} end)").exec().unwrap();
    apply(&ctx, json!([{"kind":"remove","id":"gun"}]));
    super::fire_client_event(&lua, &ctx, "event", &json!([{"$ref":"gun"}])).unwrap();
    step(&lua, &scheduler);
    lua.load("assert(got and got.gun == nil)").exec().unwrap();
}

#[test]
fn held_event_keeps_instances_nested_in_tables_and_repeated() {
    // The tuple is held whole: a destroyed Instance inside a dictionary or an
    // array, or carried twice, reaches the listener every time it was sent.
    let (lua, ctx, scheduler) = runtime();
    super::fire_client_event(
        &lua,
        &ctx,
        "event",
        &json!([{"gun": {"$ref":"gun"}}, [{"$ref":"gun"}, {"$ref":"missing"}], {"$ref":"gun"}]),
    )
    .unwrap();
    apply(&ctx, json!([{"kind":"remove","id":"gun"}]));
    lua.gc_collect().unwrap();
    lua.load(r#"
        workspace.Event.OnClientEvent:Connect(function(map, list, gun)
            got = {map = map, list = list, gun = gun}
        end)
    "#).exec().unwrap();
    step(&lua, &scheduler);
    step(&lua, &scheduler);
    lua.load(r#"
        assert(got, "listener did not run")
        assert(typeof(got.gun) == "Instance" and got.gun.Name == "Gun")
        assert(got.map.gun == got.gun, "dictionary lost the held Instance")
        assert(got.list[1] == got.gun, "array lost the held Instance")
        assert(got.list[2] == nil, "an Instance never received resolved")
    "#).exec().unwrap();
}
