//! A real 0.751 client reads a replication packet item by item, runs each
//! item's Immediate handlers to their first yield before the next item, and
//! never reads a packet while a script runs. Rove commits a whole receipt
//! before its handlers run, so these pin down that every run still sees the
//! world in an order a real client could have shown it:
//!
//! - a run VM preemption cut before a receipt continues on the world it
//!   started in (Jailbreak's main LocalScript, cut during init, walked
//!   InventoryItem objects of a Player who left meanwhile:
//!   "InventoryItemUtils:109: attempt to index nil with 'Parent'");
//! - a handler of an earlier item, or of an earlier receipt, sees what a
//!   later one removed still in place;
//! - unstarted work no receipt queued (a woken `task.wait`, a deferred
//!   thread) runs after the receipt's handlers in an Immediate place.
use super::{
    event_pins,
    frame_phases,
    removal_view,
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

/// A binder of tagged items, as Jailbreak's InventoryItem binder is, with its
/// owner lookup (`item.Parent.Parent`) and a walk over every item it lists.
/// An item out of the DataModel reads as stale: a removed Player's items stay
/// under it (a replicated removal unparents only the Player), so Jailbreak's
/// `item.Parent.Parent` no longer fails there, but the item is gone.
const BINDER: &str = r#"
    local cs = game:GetService("CollectionService")
    items, log = {}, {}
    for _, item in cs:GetTagged("InventoryItem") do
        if item.Name == "Pistol" then pistol = item end
    end
    function owner(item)
        if not item:IsDescendantOf(game) then return "stale" end
        local ok, result = pcall(function() return item.Parent.Parent end)
        return ok and (result and result.Name or "nil") or "stale"
    end
    function walk()
        local seen = {}
        for item in items do table.insert(seen, item.Name .. "@" .. owner(item)) end
        table.sort(seen)
        return table.concat(seen, ";")
    end
    for _, item in cs:GetTagged("InventoryItem") do items[item] = true end
    cs:GetInstanceAddedSignal("InventoryItem"):Connect(function(item)
        items[item] = true
        table.insert(log, "added " .. item.Name .. "@" .. owner(item))
    end)
    cs:GetInstanceRemovedSignal("InventoryItem"):Connect(function(item)
        table.insert(log, "removed " .. item.Name .. " sees " .. walk())
        items[item] = nil
    end)
"#;

/// Two other Players, each with an inventory folder holding a tagged item.
fn runtime(script: &str) -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":3,
        "services":{"Players":"players","CollectionService":"cs","Workspace":"ws","RunService":"run",
            "ReplicatedStorage":"rs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":0}}}},
        {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"cs","class_name":"CollectionService","name":"CollectionService","parent":"game","properties":{},"server_owned":true},
        {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
        {"id":"interp","class_name":"RemoteEvent","name":"Interpolate","parent":"rs","properties":{},"server_owned":true},
        {"id":"other","class_name":"Player","name":"Other","parent":"players","properties":{},"server_owned":true},
        {"id":"bag","class_name":"Folder","name":"Folder","parent":"other","properties":{},"server_owned":true},
        {"id":"gun","class_name":"BoolValue","name":"Pistol","parent":"bag","properties":{},"server_owned":true},
        {"id":"third","class_name":"Player","name":"Third","parent":"players","properties":{},"server_owned":true},
        {"id":"bag3","class_name":"Folder","name":"Folder","parent":"third","properties":{},"server_owned":true},
        {"id":"rifle","class_name":"BoolValue","name":"Rifle","parent":"bag3","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"set_tags","sequence":4,"id":"gun","tags":["InventoryItem"]},
        {"kind":"set_tags","sequence":5,"id":"rifle","tags":["InventoryItem"]}
    ]}), None).unwrap();
    let tick = lua.create_function(|_, ()| {
        std::thread::sleep(Duration::from_millis(1));
        Ok(())
    }).unwrap();
    lua.globals().set("slow_tick", tick).unwrap();
    lua.load(BINDER).exec().unwrap();
    lua.load(script).exec().unwrap();
    (lua, ctx, sched)
}

/// Apply one receipt of `actions` (numbered from `sequence`); returns the
/// enqueue mark from before it.
fn receive(lua: &Lua, ctx: &WorldRef, sequence: u64, actions: Json) -> Option<u64> {
    let last = actions.as_array().into_iter().flatten().filter_map(|action| action["sequence"].as_u64()).max();
    let envelope = last.unwrap_or(sequence).max(sequence);
    let mark = scheduler::enqueue_mark(lua);
    world::apply_delta_with_lua(lua, ctx, &json!({"version":1,"delta":true,"sequence":envelope,"actions":actions}), None)
        .unwrap();
    mark
}

fn remove(sequence: u64, id: &str) -> Json {
    json!({"kind":"remove","sequence":sequence,"id":id})
}

fn step(lua: &Lua, sched: &SchedulerRef, budget: Duration) {
    scheduler::step(lua, sched, Instant::now(), budget);
}

/// Run what is queued to the end, waits included (a slow machine may need
/// several steps for a cut run).
fn drain(lua: &Lua, sched: &SchedulerRef) {
    for _ in 0..20 {
        scheduler::step(lua, sched, Instant::now() + Duration::from_secs(1), Duration::from_millis(100));
    }
}

fn log(lua: &Lua) -> String {
    lua.load("return table.concat(log, ' | ')").eval::<String>().unwrap()
}

/// Step until the script logged `entry` (the run is then cut mid-way).
fn start_and_cut(lua: &Lua, sched: &SchedulerRef, entry: &str) {
    step(lua, sched, Duration::from_millis(2));
    assert_eq!(log(lua), entry, "the run must be cut by VM preemption");
}

/// Jailbreak's main LocalScript: a long init run, cut by VM preemption, that
/// walks every InventoryItem the binder lists.
const LONG_INIT: &str = r#"
    task.defer(function()
        table.insert(log, "init")
        for _ = 1, 12 do slow_tick() end
        table.insert(log, "init walks " .. walk())
    end)
"#;

#[test]
fn a_run_cut_before_a_receipt_continues_on_the_world_it_started_in() {
    let (lua, ctx, sched) = runtime(LONG_INIT);
    start_and_cut(&lua, &sched, "init");
    // The Player leaves while the init run is cut.
    receive(&lua, &ctx, 10, json!([remove(10, "other")]));
    drain(&lua, &sched);
    // A real client finished the run before it read the packet: the walk
    // finds the Pistol with its owner, and the binder hears of the removal
    // afterwards.
    assert_eq!(
        log(&lua),
        "init | init walks Pistol@Other;Rifle@Third | removed Pistol sees Pistol@Other;Rifle@Third"
    );
    // A run that starts afterwards sees the committed world.
    lua.load(r#"task.defer(function() table.insert(log, "later " .. owner(pistol)) end)"#).exec().unwrap();
    drain(&lua, &sched);
    assert!(log(&lua).ends_with(" | later stale"), "{}", log(&lua));
}

#[test]
fn a_cut_run_sees_the_committed_world_once_it_yields() {
    let (lua, ctx, sched) = runtime(r#"
        task.defer(function()
            table.insert(log, "init")
            for _ = 1, 12 do slow_tick() end
            table.insert(log, "before yield " .. owner(pistol))
            task.wait()
            table.insert(log, "after yield " .. owner(pistol))
        end)
    "#);
    start_and_cut(&lua, &sched, "init");
    receive(&lua, &ctx, 10, json!([remove(10, "other")]));
    assert_eq!(removal_view::scope_count(&lua), 1, "the cut run can still see the removal");
    drain(&lua, &sched);
    assert_eq!(
        log(&lua),
        "init | before yield Other | removed Pistol sees Pistol@Other;Rifle@Third | after yield stale"
    );
    // Nothing that is running or queued started before the removal.
    receive(&lua, &ctx, 11, json!([]));
    assert_eq!(removal_view::scope_count(&lua), 0);
}

#[test]
fn spawned_threads_and_signal_runners_share_the_cut_runs_view() {
    // Std.Signal fires each handler in a task.spawn'd runner; the runners of
    // a signal the init run fires walk the binder too (HotbarItem:35).
    let (lua, ctx, sched) = runtime(r#"
        task.defer(function()
            table.insert(log, "init")
            for _ = 1, 12 do slow_tick() end
            task.spawn(function() table.insert(log, "runner walks " .. walk()) end)
            local co = coroutine.wrap(function() table.insert(log, "coroutine walks " .. walk()) end)
            co()
        end)
    "#);
    start_and_cut(&lua, &sched, "init");
    receive(&lua, &ctx, 10, json!([remove(10, "other")]));
    drain(&lua, &sched);
    assert_eq!(
        log(&lua),
        "init | runner walks Pistol@Other;Rifle@Third | coroutine walks Pistol@Other;Rifle@Third \
         | removed Pistol sees Pistol@Other;Rifle@Third"
    );
}

#[test]
fn an_earlier_items_handler_sees_a_later_item_removed_in_the_same_receipt_in_place() {
    // One packet takes out both Players. On a real client the first removal's
    // handler runs before the second removal is read.
    let (lua, ctx, sched) = runtime("");
    receive(&lua, &ctx, 10, json!([remove(10, "other"), remove(11, "third")]));
    drain(&lua, &sched);
    assert_eq!(
        log(&lua),
        "removed Pistol sees Pistol@Other;Rifle@Third | removed Rifle sees Rifle@Third"
    );
}

#[test]
fn an_earlier_receipts_handler_keeps_its_place_and_sees_a_later_removal_undone() {
    let (lua, ctx, sched) = runtime(r#"
        workspace.ChildAdded:Connect(function(child)
            table.insert(log, "child " .. child.Name .. " walks " .. walk())
        end)
    "#);
    receive(&lua, &ctx, 10, json!([{"kind":"create","sequence":10,"node":{"id":"sig","class_name":"Folder",
        "name":"Signal","parent":"ws","properties":{},"server_owned":true}}]));
    let mark = receive(&lua, &ctx, 11, json!([remove(11, "other")]));
    // The earlier receipt's handler is received work: it stays ahead.
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 0));
    drain(&lua, &sched);
    assert_eq!(
        log(&lua),
        "child Signal walks Pistol@Other;Rifle@Third | removed Pistol sees Pistol@Other;Rifle@Third"
    );
}

#[test]
fn an_item_added_then_removed_is_heard_in_that_order() {
    let (lua, ctx, sched) = runtime("");
    receive(&lua, &ctx, 10, json!([
        {"kind":"create","sequence":10,"node":{"id":"knife","class_name":"BoolValue","name":"Knife",
         "parent":"bag","properties":{},"server_owned":true}},
        {"kind":"set_tags","sequence":11,"id":"knife","tags":["InventoryItem"]}
    ]));
    let mark = receive(&lua, &ctx, 12, json!([remove(12, "other")]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 0));
    drain(&lua, &sched);
    let log = log(&lua);
    assert!(log.starts_with("added Knife@Other | removed "), "{log}");
    assert!(log.contains("removed Knife sees Knife@Other;Pistol@Other;Rifle@Third")
        || log.contains("removed Knife sees Knife@Other;Rifle@Third"), "{log}");
    assert_eq!(log.matches("removed ").count(), 2, "{log}");
}

#[test]
fn a_thread_deferred_before_a_receipt_runs_after_its_handlers() {
    let deferred = r#"task.defer(function() table.insert(log, "deferred walks " .. walk()) end)"#;
    let (lua, ctx, sched) = runtime(deferred);
    let mark = receive(&lua, &ctx, 10, json!([remove(10, "other")]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 1));
    drain(&lua, &sched);
    assert_eq!(log(&lua), "removed Pistol sees Pistol@Other;Rifle@Third | deferred walks Rifle@Third");
    // The order the reorder replaces: the deferred thread first, on the
    // committed world, while the binder still lists the removed item.
    let (lua, ctx, sched) = runtime(deferred);
    let mark = receive(&lua, &ctx, 10, json!([remove(10, "other")]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, false), (0, 0));
    drain(&lua, &sched);
    assert_eq!(log(&lua), "deferred walks Pistol@stale;Rifle@Third | removed Pistol sees Pistol@Other;Rifle@Third");
}

#[test]
fn a_thread_woken_from_task_wait_before_a_receipt_runs_after_its_handlers() {
    let (lua, ctx, sched) = runtime(r#"
        task.spawn(function()
            task.wait()
            table.insert(log, "woken walks " .. walk())
        end)
    "#);
    // The wait is over and the thread is ready, but has not run yet.
    scheduler::step(&lua, &sched, Instant::now() + Duration::from_secs(1), Duration::ZERO);
    assert_eq!(log(&lua), "");
    let mark = receive(&lua, &ctx, 10, json!([remove(10, "other")]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 1));
    drain(&lua, &sched);
    assert_eq!(log(&lua), "removed Pistol sees Pistol@Other;Rifle@Third | woken walks Rifle@Third");
}

#[test]
fn work_a_received_handler_started_keeps_its_place_behind_a_later_receipt() {
    // A thread a handler defers belongs to the handler's receipt: a later
    // receipt's handlers go after it, and it sees that receipt's removal
    // undone, as it ran before that receipt on a real client.
    let (lua, ctx, sched) = runtime(r#"
        workspace.ChildAdded:Connect(function()
            table.insert(log, "child")
            task.defer(function() table.insert(log, "deferred walks " .. walk()) end)
            for _ = 1, 12 do slow_tick() end
        end)
    "#);
    receive(&lua, &ctx, 10, json!([{"kind":"create","sequence":10,"node":{"id":"sig","class_name":"Folder",
        "name":"Signal","parent":"ws","properties":{},"server_owned":true}}]));
    start_and_cut(&lua, &sched, "child");
    let mark = receive(&lua, &ctx, 11, json!([remove(11, "other")]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 0));
    drain(&lua, &sched);
    assert_eq!(
        log(&lua),
        "child | deferred walks Pistol@Other;Rifle@Third | removed Pistol sees Pistol@Other;Rifle@Third"
    );
}

#[test]
fn unstarted_work_waits_behind_a_bounded_number_of_receipts() {
    // A client receiving faster than its scripts drain still gets to its
    // other work: after 16 receipts a deferred thread keeps its place.
    let (lua, ctx, sched) = runtime(r#"
        workspace.ChildAdded:Connect(function() table.insert(log, "added") end)
        task.defer(function() table.insert(log, "deferred") end)
    "#);
    let mut moved = 0;
    for n in 0..20u64 {
        let mark = receive(&lua, &ctx, 10 + n, json!([{"kind":"create","sequence":10 + n,"node":{"id":format!("f{n}"),
            "class_name":"Folder","name":"F","parent":"ws","properties":{},"server_owned":true}}]));
        moved += frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true).1;
    }
    assert_eq!(moved, 16);
    drain(&lua, &sched);
    let log = log(&lua);
    let deferred = log.split(" | ").position(|entry| entry == "deferred").unwrap();
    assert_eq!(deferred, 16, "{log}");
}

#[test]
fn a_receipt_that_queues_nothing_moves_nothing() {
    let (lua, ctx, sched) = runtime(r#"task.defer(function() table.insert(log, "deferred") end)"#);
    let mark = receive(&lua, &ctx, 10, json!([]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 0));
    let mark = receive(&lua, &ctx, 11, json!([{"kind":"set_property","sequence":11,"id":"bag","key":"Name",
        "value":"Bag"}]));
    assert_eq!(frame_phases::receipt_before_unstarted_work(&lua, &sched, mark, true), (0, 0));
    drain(&lua, &sched);
    assert_eq!(log(&lua), "deferred");
}

/// What `Session::receive` does with one batch, server events and the
/// removals `event_pins` holds for them included.
fn receive_with_pins(lua: &Lua, ctx: &WorldRef, actions: Vec<Json>) {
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

#[test]
fn a_held_removal_that_applies_after_the_step_runs_its_handlers_before_unstarted_work() {
    // The removal of an Instance a server event handed a handler waits for
    // that handler; when it applies, its handlers go ahead of work no receipt
    // queued, as a receipt's do.
    let (lua, ctx, sched) = runtime(r#"
        listed = {}
        workspace.ChildAdded:Connect(function(child) listed[child.Name] = true end)
        workspace.ChildRemoved:Connect(function(child)
            listed[child.Name] = nil
            table.insert(log, "removed " .. child.Name)
        end)
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(rocket)
            table.insert(log, "event " .. tostring(rocket and rocket.Parent))
        end)
    "#);
    receive_with_pins(&lua, &ctx, vec![
        json!({"kind":"create","sequence":10,"node":{"id":"rocket","class_name":"Part","name":"Rocket",
            "parent":"ws","properties":{}}}),
        json!({"kind":"event","sequence":11,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]}),
    ]);
    receive_with_pins(&lua, &ctx, vec![remove(12, "rocket")]);
    assert_eq!(event_pins::held_count(&lua), 1);
    step(&lua, &sched, Duration::from_millis(100));
    assert_eq!(log(&lua), "event Workspace");
    lua.load(r#"task.defer(function() table.insert(log, "deferred " .. (listed.Rocket and "listed" or "gone")) end)"#)
        .exec()
        .unwrap();
    event_pins::release_due(&lua, &ctx).unwrap();
    assert_eq!(event_pins::held_count(&lua), 0);
    drain(&lua, &sched);
    assert_eq!(log(&lua), "event Workspace | removed Rocket | deferred gone");
}
