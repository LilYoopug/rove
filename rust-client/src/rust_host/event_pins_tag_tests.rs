//! A CollectionService added-handler finds a received tagged Instance as it
//! was when the client read the item that added it, even when the server
//! unparents it later in the same batch or before the handler starts
//! (Jailbreak's DuffelBag binder waits for the bag's `Owner` child), in an
//! Immediate place. Deferred places and Instances no script listens for keep
//! their removals in their batch.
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
    let snapshot = json!({"version":1,"sequence":10,
        "services":{"Workspace":"ws","ReplicatedStorage":"rs","CollectionService":"cs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":signal_behavior}}}},
        {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
        {"id":"cs","class_name":"CollectionService","name":"CollectionService","parent":"game","properties":{},"server_owned":true},
        {"id":"bags","class_name":"Folder","name":"Bags","parent":"rs","properties":{},"server_owned":true}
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

/// A tagged BoolValue with an `Owner` child, as the server sends a bag.
fn bag(sequence: u64, tag: &str) -> Vec<Json> {
    vec![
        json!({"kind":"create","sequence":sequence,"node":{"id":"bag","class_name":"BoolValue","name":"DuffelBag",
            "parent":"bags","properties":{},"collection_tags_known":true,"collection_tags":[tag]}}),
        json!({"kind":"create","sequence":sequence + 1,"node":{"id":"owner","class_name":"ObjectValue","name":"Owner",
            "parent":"bag","properties":{}}}),
    ]
}

fn remove(sequence: u64, id: &str) -> Json {
    json!({"kind":"remove","sequence":sequence,"id":id})
}

/// The binder's added handler reads the bag's parent and its `Owner` child
/// before it yields, as `DuffelBag.new` does; the removed handler logs too.
const BINDER: &str = r#"
    log = {}
    local CollectionService = game:GetService("CollectionService")
    CollectionService:GetInstanceAddedSignal("DuffelBag"):Connect(function(bag)
        local owner = bag:FindFirstChild("Owner")
        table.insert(log, "added:" .. tostring(bag.Parent) .. ":" .. tostring(owner))
        task.wait()
        table.insert(log, "later:" .. tostring(bag.Parent))
    end)
    CollectionService:GetInstanceRemovedSignal("DuffelBag"):Connect(function(bag)
        table.insert(log, "removed")
    end)
"#;

fn log(lua: &Lua) -> String {
    lua.load("return table.concat(log, ',')").eval::<String>().unwrap()
}

fn bag_parent(lua: &Lua) -> String {
    lua.load("local b = game:GetService('ReplicatedStorage').Bags:FindFirstChild('DuffelBag') return tostring(b and b.Parent)")
        .eval::<String>().unwrap()
}

#[test]
fn tagged_instance_removed_in_its_own_batch_reaches_the_added_handler_whole() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(BINDER).exec().unwrap();
    let mut batch = bag(11, "DuffelBag");
    batch.push(json!({"kind":"set","sequence":13,"id":"owner","property":"Name","value":"Owner"}));
    batch.push(remove(14, "bag"));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    // Until the added handler starts, the bag is still where it was sent.
    assert_eq!(bag_parent(&lua), "Bags");
    assert_eq!(ctx.borrow().sequence, 14);
    frame(&lua, &ctx, &sched);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(bag_parent(&lua), "nil");
    assert_eq!(ctx.borrow().sequence, 14);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "added:Bags:Owner,removed,later:nil");
}

#[test]
fn tagged_instance_removed_by_a_later_batch_before_its_handler_starts() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(BINDER).exec().unwrap();
    receive(&lua, &ctx, bag(11, "DuffelBag"));
    // Received before the next frame ran the added handler.
    receive(&lua, &ctx, vec![remove(13, "bag"), remove(14, "owner")]);
    assert_eq!(event_pins::held_count(&lua), 2);
    assert_eq!(bag_parent(&lua), "Bags");
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "added:Bags:Owner,removed,later:nil");
    assert_eq!(bag_parent(&lua), "nil");
    assert!(!world::in_data_model(&ctx.borrow(), "owner"));
    assert_eq!(ctx.borrow().sequence, 14);
}

#[test]
fn a_tag_no_script_listens_for_keeps_the_removal_in_its_batch() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(BINDER).exec().unwrap();
    let mut batch = bag(11, "Unwatched");
    batch.push(remove(13, "bag"));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(bag_parent(&lua), "nil");
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "");
}

#[test]
fn deferred_place_applies_the_removal_with_its_batch() {
    let (lua, ctx, sched) = runtime(2);
    lua.load(BINDER).exec().unwrap();
    let mut batch = bag(11, "DuffelBag");
    batch.push(remove(13, "bag"));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(bag_parent(&lua), "nil");
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    // Out of the DataModel by then, with its Owner still under it.
    assert!(log(&lua).starts_with("added:nil:Owner"), "{}", log(&lua));
}

#[test]
fn a_tag_written_to_a_held_instance_pins_it_like_a_create() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(BINDER).exec().unwrap();
    receive(&lua, &ctx, bag(11, "Unwatched"));
    receive(&lua, &ctx, vec![
        json!({"kind":"set_tags","sequence":13,"id":"bag","tags":["DuffelBag"]}),
        remove(14, "bag"),
    ]);
    assert_eq!(event_pins::held_count(&lua), 1);
    assert_eq!(bag_parent(&lua), "Bags");
    frame(&lua, &ctx, &sched);
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "added:Bags:Owner,removed,later:nil");
    assert_eq!(bag_parent(&lua), "nil");
}

/// One long scheduler step (a game script's run between yields, which is never
/// cut) can outlast `MAX_HOLD` before the added handler queued behind it has
/// had a turn: the bag waits for the step after it. A scheduler whose steps
/// keep ending without starting the handler still lets the removal go.
#[test]
fn a_hold_outlasting_its_time_in_one_long_step_still_waits_for_the_handler() {
    let (lua, ctx, sched) = runtime(0);
    lua.load(BINDER).exec().unwrap();
    let mut batch = bag(11, "DuffelBag");
    batch.push(remove(13, "bag"));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    // The long step ends past `MAX_HOLD` without reaching the handler, and
    // the next packet arrives before the next step.
    event_pins::outlast_max_hold(&lua);
    event_pins::release_due(&lua, &ctx).unwrap();
    receive(&lua, &ctx, vec![
        json!({"kind":"create","sequence":14,"node":{"id":"other","class_name":"Folder","name":"Other","parent":"rs","properties":{}}}),
    ]);
    assert_eq!(event_pins::held_count(&lua), 1);
    assert_eq!(bag_parent(&lua), "Bags");
    frame(&lua, &ctx, &sched);
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(bag_parent(&lua), "nil");
    frame(&lua, &ctx, &sched);
    assert_eq!(log(&lua), "added:Bags:Owner,removed,later:nil");
}

#[test]
fn a_hold_whose_handler_never_gets_a_turn_still_runs_out() {
    let (lua, ctx, _sched) = runtime(0);
    lua.load(BINDER).exec().unwrap();
    let mut batch = bag(11, "DuffelBag");
    batch.push(remove(13, "bag"));
    receive(&lua, &ctx, batch);
    assert_eq!(event_pins::held_count(&lua), 1);
    // Steps keep ending (none reaches the handler) past `MAX_HOLD`.
    event_pins::outlast_max_hold(&lua);
    event_pins::release_due(&lua, &ctx).unwrap();
    assert_eq!(event_pins::held_count(&lua), 1);
    event_pins::release_due(&lua, &ctx).unwrap();
    assert_eq!(event_pins::held_count(&lua), 0);
    assert_eq!(bag_parent(&lua), "nil");
}
