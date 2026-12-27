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
    let (held, ticket) = event_pins::before_receive(lua, ctx, &delta, None).unwrap();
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

/// A handler handed a container (a character, a map, Workspace) that stays:
/// what is removed inside it applies with its batch, as for any other script.
#[test]
fn a_removal_inside_a_pinned_instance_that_stays_applies_with_its_batch() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(r#"
        log = {}
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(model, space)
            table.insert(log, "tool:" .. tostring(model:FindFirstChild("Tool") ~= nil))
        end)
    "#).exec().unwrap();
    receive(&lua, &ctx, vec![
        json!({"kind":"create","sequence":11,"node":{"id":"char","class_name":"Model","name":"Character","parent":"ws","properties":{}}}),
        json!({"kind":"create","sequence":12,"node":{"id":"tool","class_name":"Tool","name":"Tool","parent":"char","properties":{}}}),
        json!({"kind":"create","sequence":13,"node":{"id":"shell","class_name":"Part","name":"Shell","parent":"ignore","properties":{}}}),
    ]);
    receive(&lua, &ctx, vec![
        json!({"kind":"event","sequence":14,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"char"},{"$ref":"ws"}]}),
        json!({"kind":"remove","sequence":15,"id":"tool"}),
        json!({"kind":"remove","sequence":16,"id":"shell"}),
    ]);
    assert_eq!(event_pins::held_count(&lua), 0);
    let found = "return tostring(workspace.Character:FindFirstChild('Tool')), tostring(workspace.Ray_Ignore:FindFirstChild('Shell'))";
    assert_eq!(lua.load(found).eval::<(String, String)>().unwrap(), ("nil".into(), "nil".into()));
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "tool:false");
}

/// Only an event a script hears (a connection or a waiter) pins what it carries.
#[test]
fn an_event_no_script_hears_pins_nothing() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = vec![json!({"kind":"create","sequence":11,"node":{
        "id":"other","class_name":"RemoteEvent","name":"Other","parent":"rs","properties":{}}})];
    batch.extend(rocket(12));
    batch.push(json!({"kind":"create","sequence":14,"node":{"id":"flare","class_name":"Part","name":"Flare","parent":"ignore","properties":{}}}));
    batch.push(fire(15));
    batch.push(json!({"kind":"event","sequence":16,"id":"other","name":"OnClientEvent","arguments":[{"$ref":"flare"}]}));
    batch.push(json!({"kind":"remove","sequence":17,"id":"flare"}));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(lua.load("return tostring(workspace.Ray_Ignore:FindFirstChild('Flare'))").eval::<String>().unwrap(), "nil");
    frame(&lua, &ctx, &sched);
}

/// Arsenal removes a rocket's children as well as the rocket, in either order.
#[test]
fn children_removed_with_their_pinned_parent_wait_with_it() {
    for children_first in [false, true] {
        let (lua, ctx, sched) = runtime(0);
        lua.load(HANDLER).exec().unwrap();
        let mut batch = rocket(11);
        batch.push(fire(13));
        if children_first {
            batch.push(json!({"kind":"remove","sequence":14,"id":"speed"}));
            batch.push(remove(15));
        } else {
            batch.push(remove(14));
            batch.push(json!({"kind":"remove","sequence":15,"id":"speed"}));
        }
        receive(&lua, &ctx, batch);
        assert_eq!(event_pins::held_count(&lua), 2, "children_first={children_first}");
        frame(&lua, &ctx, &sched);
        frame(&lua, &ctx, &sched);
        assert_eq!(log(&lua), "speed:120,parent:Ray_Ignore,later:nil", "children_first={children_first}");
        assert_eq!(rocket_parent(&lua), "nil");
        assert!(!world::in_data_model(&ctx.borrow(), "speed"));
    }
}

/// A child removed before the event that hands its parent over is gone for the
/// handler too: only what the event carried as it was then is kept.
#[test]
fn a_child_removed_before_the_event_is_not_held() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(json!({"kind":"remove","sequence":13,"id":"speed"}));
    batch.push(fire(14));
    batch.push(remove(15));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    assert!(!world::in_data_model(&ctx.borrow(), "speed"));
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "speed:nil,parent:Ray_Ignore,later:nil");
}

/// An event hands over a car, a later one its seat, then the car is removed.
/// The car's hold running out (or its handler starting) must not take the
/// seat away from the later handler, which has not started yet.
#[test]
fn an_earlier_hold_running_out_keeps_what_a_later_event_handed_over() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(r#"
        log = {}
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(inst)
            table.insert(log, inst.Name .. ":" .. tostring(inst.Parent))
        end)
    "#).exec().unwrap();
    receive(&lua, &ctx, vec![
        json!({"kind":"create","sequence":11,"node":{"id":"car","class_name":"Model","name":"Car","parent":"ws","properties":{}}}),
        json!({"kind":"create","sequence":12,"node":{"id":"seat","class_name":"Part","name":"Seat","parent":"car","properties":{}}}),
        json!({"kind":"event","sequence":13,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"car"}]}),
    ]);
    receive(&lua, &ctx, vec![
        json!({"kind":"event","sequence":14,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"seat"}]}),
    ]);
    receive(&lua, &ctx, vec![json!({"kind":"remove","sequence":15,"id":"car"})]);
    assert_eq!(event_pins::held_count(&lua), 1);
    event_pins::expire_oldest(&lua);
    event_pins::release_due(&lua, &ctx).unwrap();
    assert_eq!(event_pins::held_count(&lua), 1);
    assert!(world::in_data_model(&ctx.borrow(), "car"));
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "Car:Workspace,Seat:Car");
    // The removal took the car out of the DataModel, its seat still in it.
    assert!(!world::in_data_model(&ctx.borrow(), "car"));
    assert!(!world::in_data_model(&ctx.borrow(), "seat"));
    assert_eq!(ctx.borrow().nodes.parent("seat"), Some(Some("car".to_owned())));
}

/// The ready-queue scan behind every release answers each range at once.
#[test]
fn queued_in_ranges_answers_every_range() {
    let (lua, _ctx, sched) = runtime(0);
    let noop = lua.load("return nil").into_function().unwrap();
    let mut marks = Vec::new();
    for _ in 0..4 {
        let mark = scheduler::enqueue_mark(&lua).unwrap();
        scheduler::enqueue(&lua, noop.clone(), mlua::MultiValue::new()).unwrap();
        scheduler::enqueue(&lua, noop.clone(), mlua::MultiValue::new()).unwrap();
        marks.push((mark, scheduler::enqueue_mark(&lua).unwrap()));
    }
    // Ranges in any order; an empty range never has anything queued.
    let ranges = [marks[2], marks[0], (marks[3].1, marks[3].1 + 5), marks[3], marks[1]];
    assert_eq!(scheduler::queued_in_ranges(&lua, &ranges), vec![true, true, false, true, true]);
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(scheduler::queued_in_ranges(&lua, &ranges), vec![false; 5]);
    let held = sched.borrow_mut();
    assert_eq!(scheduler::queued_in_ranges(&lua, &ranges), vec![true; 5]);
    drop(held);
}

/// A later batch that re-sends an already applied prefix (the rocket's
/// create among it) writes nothing: the hold stays.
#[test]
fn a_resent_stale_prefix_keeps_the_hold() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(HANDLER).exec().unwrap();
    let mut batch = rocket(11);
    batch.push(fire(13));
    batch.push(remove(14));
    receive(&lua, &ctx, batch.clone());
    assert_eq!(event_pins::held_count(&lua), 1);
    batch.push(json!({"kind":"create","sequence":15,"node":{
        "id":"other","class_name":"Part","name":"Other","parent":"ignore","properties":{}}}));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    assert_eq!(rocket_parent(&lua), "Ray_Ignore");
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "speed:120,parent:Ray_Ignore,later:nil");
    assert_eq!(rocket_parent(&lua), "nil");
}
