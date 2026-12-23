//! A server event's handlers find the Instances it carried as they were when
//! the event was read, even when the server destroys them right after firing
//! (Arsenal's `Interpolate` rocket and its `Speed` NumberValue), while the
//! handlers still run after the whole batch is applied (a model's children
//! received in the same batch are all there).
use super::{
    event_pins,
    scheduler::{self, Scheduler, SchedulerRef},
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

/// `signal_behavior` 0 is Default (Immediate on 0.751), 2 Deferred.
fn runtime(signal_behavior: i64) -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":10,"services":{"Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":signal_behavior}}}},
        {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
        {"id":"interp","class_name":"RemoteEvent","name":"Interpolate","parent":"rs","properties":{},"server_owned":true},
        {"id":"ignore","class_name":"Folder","name":"Ray_Ignore","parent":"ws","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

/// What `Session::receive` does with one received batch.
fn receive(lua: &Lua, ctx: &WorldRef, actions: Vec<Json>) {
    let sequence = actions.iter().filter_map(|a| a["sequence"].as_u64()).max().unwrap();
    let delta = json!({"version":1,"delta":true,"sequence":sequence,"actions":actions});
    let (held, ticket) = event_pins::before_receive(lua, ctx, &delta).unwrap();
    let delta = held.as_ref().unwrap_or(&delta);
    let previous = ctx.borrow().sequence;
    world::apply_delta_with_lua(lua, ctx, delta, None).unwrap();
    let mark = scheduler::enqueue_mark(lua);
    super::remotes::process_delta_events(lua, ctx, delta, previous).unwrap();
    event_pins::after_events(lua, ctx, ticket, mark).unwrap();
}

/// One frame: the scheduler step, then what it let go.
fn frame(lua: &Lua, ctx: &WorldRef, sched: &SchedulerRef) {
    let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    event_pins::release_due(lua, ctx).unwrap();
}

fn rocket(sequence: u64) -> Vec<Json> {
    vec![
        json!({"kind":"create","sequence":sequence,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ignore","properties":{}}}),
        json!({"kind":"create","sequence":sequence + 1,"node":{"id":"speed","class_name":"NumberValue","name":"Speed","parent":"rocket","properties":{"Value":120}}}),
    ]
}

fn fire(sequence: u64) -> Json {
    json!({"kind":"event","sequence":sequence,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]})
}

fn remove(sequence: u64) -> Json {
    json!({"kind":"remove","sequence":sequence,"id":"rocket"})
}

const HANDLER: &str = r#"
    log = {}
    game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(rocket)
        table.insert(log, "speed:" .. tostring(rocket and rocket:FindFirstChild("Speed") and rocket.Speed.Value))
        table.insert(log, "parent:" .. tostring(rocket and rocket.Parent))
        task.wait()
        table.insert(log, "later:" .. tostring(rocket and rocket.Parent))
    end)
"#;

fn log(lua: &Lua) -> String {
    lua.load("return table.concat(log, ',')").eval::<String>().unwrap()
}

fn rocket_parent(lua: &Lua) -> String {
    lua.load("local r = workspace.Ray_Ignore:FindFirstChild('Rocket') return tostring(r and r.Parent)")
        .eval::<String>().unwrap()
}

#[test]
fn rocket_removed_in_the_same_batch_reaches_the_handler_whole() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    // Until the handler starts, the rocket is still there.
    assert_eq!(rocket_parent(&lua), "Ray_Ignore");
    assert_eq!(ctx.borrow().sequence, 14);
    frame(&lua, &ctx, &sched);
    assert_eq!(event_pins::held_count(&lua), 0);
    // The removal applied once the handler yielded.
    assert_eq!(rocket_parent(&lua), "nil");
    assert_eq!(ctx.borrow().sequence, 14);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "speed:120,parent:Ray_Ignore,later:nil");
}

#[test]
fn rocket_removed_by_a_later_batch_reaches_the_handler_whole() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    receive(&lua, &ctx, batch);
    receive(&lua, &ctx, vec![remove(14), json!({"kind":"create","sequence":15,"node":{
        "id":"other","class_name":"Part","name":"Other","parent":"ignore","properties":{}}})]);
    assert_eq!(event_pins::held_count(&lua), 1);
    // The rest of the later batch applied.
    assert_eq!(lua.load("return tostring(workspace.Ray_Ignore:FindFirstChild('Other'))").eval::<String>().unwrap(), "Other");
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "speed:120,parent:Ray_Ignore,later:nil");
    assert_eq!(rocket_parent(&lua), "nil");
    assert_eq!(ctx.borrow().sequence, 15);
    // The next batch applies normally after the replayed removal.
    receive(&lua, &ctx, vec![json!({"kind":"create","sequence":16,"node":{
        "id":"third","class_name":"Part","name":"Third","parent":"ignore","properties":{}}})]);
    assert_eq!(lua.load("return tostring(workspace.Ray_Ignore:FindFirstChild('Third'))").eval::<String>().unwrap(), "Third");
}

#[test]
fn removal_signals_still_fire_when_the_held_removal_applies() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    lua.load(r#"
        removed = {}
        workspace.Ray_Ignore.ChildRemoved:Connect(function(child) table.insert(removed, child.Name) end)
    "#).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch);
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    assert_eq!(lua.load("return table.concat(removed, ',')").eval::<String>().unwrap(), "Rocket");
}

#[test]
fn nothing_is_held_without_a_handler() {
    let (lua, ctx, _sched) = runtime(0);
    // A listener-less event is held by the remote itself (it keeps its Instances).
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(rocket_parent(&lua), "nil");
}

#[test]
fn deferred_places_apply_the_removal_with_its_batch() {
    let (lua, ctx, sched) = runtime(2);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(rocket_parent(&lua), "nil");
    frame(&lua, &ctx, &sched);
}

#[test]
fn a_removal_parented_back_in_the_same_batch_applies_as_sent() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    batch.push(json!({"kind":"create","sequence":15,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ws","properties":{}}}));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 0);
    frame(&lua, &ctx, &sched);
    assert_eq!(lua.load("return tostring(workspace:FindFirstChild('Rocket') and workspace.Rocket.Parent)").eval::<String>().unwrap(), "Workspace");
}

#[test]
fn a_later_batch_that_parents_it_back_applies_the_held_removal_first() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    receive(&lua, &ctx, vec![json!({"kind":"create","sequence":15,"node":{
        "id":"rocket","class_name":"Part","name":"Rocket","parent":"ws","properties":{}}})]);
    assert_eq!(event_pins::held_count(&lua), 0);
    frame(&lua, &ctx, &sched);
    assert_eq!(lua.load("return tostring(workspace:FindFirstChild('Rocket') and workspace.Rocket.Parent)").eval::<String>().unwrap(), "Workspace");
}

#[test]
fn an_unrelated_batch_keeps_the_hold() {
    let (lua, ctx, _sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    // No frame runs; an unrelated batch arrives within the limit.
    receive(&lua, &ctx, vec![json!({"kind":"create","sequence":15,"node":{
        "id":"other","class_name":"Part","name":"Other","parent":"ignore","properties":{}}})]);
    assert_eq!(event_pins::held_count(&lua), 1);
    assert_eq!(rocket_parent(&lua), "Ray_Ignore");
}

#[test]
fn a_handler_that_never_yields_sees_the_rocket_and_lets_it_go_after_the_frame() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(r#"
        log = {}
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(rocket)
            table.insert(log, "speed:" .. tostring(rocket and rocket:FindFirstChild("Speed") and rocket.Speed.Value))
        end)
    "#).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    receive(&lua, &ctx, batch);
    receive(&lua, &ctx, vec![remove(14)]);
    assert_eq!(event_pins::held_count(&lua), 1);
    frame(&lua, &ctx, &sched);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(log(&lua), "speed:120");
    assert_eq!(rocket_parent(&lua), "nil");
}

#[test]
fn a_later_batch_removing_inside_a_held_instance_waits_with_it() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(r#"
        log = {}
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(rocket)
            table.insert(log, "trail:" .. tostring(rocket:FindFirstChild("Trail") ~= nil))
        end)
    "#).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    receive(&lua, &ctx, batch);
    // A child created and removed by a later batch, inside the held rocket.
    receive(&lua, &ctx, vec![
        json!({"kind":"create","sequence":14,"node":{"id":"trail","class_name":"Folder","name":"Trail","parent":"rocket","properties":{}}}),
        json!({"kind":"remove","sequence":15,"id":"trail"}),
        remove(16),
    ]);
    assert_eq!(event_pins::held_count(&lua), 2);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "trail:true");
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(rocket_parent(&lua), "nil");
}
