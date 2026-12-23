//! A packet received while the admitted frame's Heartbeat callbacks are still
//! queued (the step ran out of time before they started) has its handlers run
//! before those callbacks, as a real client reads network data before the
//! frame's Heartbeat. Jailbreak's Std.Interval (on Heartbeat) walked
//! InventoryItem objects whose binder had not yet seen CollectionService's
//! removed signal for a leaving Player's items: `item.Parent.Parent` of an
//! item already taken out ("InventoryItem:60: attempt to index nil with
//! 'Parent'").
use super::{
    frame_phases,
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
    let snapshot = json!({"version":1,"sequence":3,
        "services":{"Players":"players","CollectionService":"cs","Workspace":"ws","RunService":"run"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":0}}}},
        {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"cs","class_name":"CollectionService","name":"CollectionService","parent":"game","properties":{},"server_owned":true},
        {"id":"other","class_name":"Player","name":"Other","parent":"players","properties":{},"server_owned":true},
        {"id":"bag","class_name":"Folder","name":"Folder","parent":"other","properties":{},"server_owned":true},
        {"id":"gun","class_name":"BoolValue","name":"Pistol","parent":"bag","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set_tags","sequence":4,"id":"gun","tags":["InventoryItem"]}
    ]}), None).unwrap();
    // A binder of tagged items and a Heartbeat walk over it, as Jailbreak has.
    lua.load(r#"
        local cs = game:GetService("CollectionService")
        items, log = {}, {}
        for _, item in cs:GetTagged("InventoryItem") do items[item] = true end
        cs:GetInstanceRemovedSignal("InventoryItem"):Connect(function(item)
            items[item] = nil
            table.insert(log, "removed")
        end)
        game:GetService("RunService").Heartbeat:Connect(function()
            for item in items do
                local ok = pcall(function() return item.Parent.Parent end)
                table.insert(log, ok and "heartbeat" or "stale")
            end
            if next(items) == nil then table.insert(log, "heartbeat") end
        end)
    "#).exec().unwrap();
    (lua, ctx, sched)
}

fn frame(lua: &Lua, ctx: &WorldRef, sched: &SchedulerRef, budget: Duration) {
    frame_phases::step(lua, ctx, sched, Instant::now(), 1.0 / 60.0, budget).unwrap();
}

fn log(lua: &Lua) -> String {
    lua.load("return table.concat(log, ',')").eval::<String>().unwrap()
}

/// Admit a frame whose callbacks get no time to start, then receive the
/// leaving Player's removal.
fn removal_during_unstarted_frame(lua: &Lua, ctx: &WorldRef, sched: &SchedulerRef, reorder: bool) {
    frame(lua, ctx, sched, Duration::ZERO);
    assert_eq!(log(lua), "", "the frame's Heartbeat must still be queued");
    let mark = scheduler::enqueue_mark(lua);
    world::apply_delta_with_lua(lua, ctx, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"remove","sequence":5,"id":"other"}
    ]}), None).unwrap();
    if reorder {
        assert_eq!(frame_phases::receipt_before_unstarted_frame_callbacks(lua, sched, mark), 1);
    }
    frame(lua, ctx, sched, Duration::from_millis(100));
}

#[test]
fn received_removal_handlers_run_before_unstarted_heartbeat_callbacks() {
    let (lua, ctx, sched) = runtime();
    removal_during_unstarted_frame(&lua, &ctx, &sched, true);
    assert_eq!(log(&lua), "removed,heartbeat");
}

#[test]
fn without_the_reorder_heartbeat_sees_the_removed_item_first() {
    // The gap the reorder closes: the queued Heartbeat walks an item that is
    // out of the DataModel before the binder hears of it.
    let (lua, ctx, sched) = runtime();
    removal_during_unstarted_frame(&lua, &ctx, &sched, false);
    assert_eq!(log(&lua), "stale,removed");
}

#[test]
fn receipt_that_queues_nothing_moves_nothing() {
    let (lua, ctx, sched) = runtime();
    frame(&lua, &ctx, &sched, Duration::ZERO);
    let mark = scheduler::enqueue_mark(&lua);
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":5,"actions":[]}), None).unwrap();
    assert_eq!(frame_phases::receipt_before_unstarted_frame_callbacks(&lua, &sched, mark), 0);
    frame(&lua, &ctx, &sched, Duration::from_millis(100));
    assert_eq!(log(&lua), "heartbeat");
}

#[test]
fn finished_frame_leaves_receipt_order_alone() {
    // With the frame's callbacks done, a receipt's handlers simply run at the
    // next step, ahead of the next frame's Heartbeat.
    let (lua, ctx, sched) = runtime();
    frame(&lua, &ctx, &sched, Duration::from_millis(100));
    assert_eq!(log(&lua), "heartbeat");
    let mark = scheduler::enqueue_mark(&lua);
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"remove","sequence":5,"id":"other"}
    ]}), None).unwrap();
    assert_eq!(frame_phases::receipt_before_unstarted_frame_callbacks(&lua, &sched, mark), 0);
    frame(&lua, &ctx, &sched, Duration::from_millis(100));
    assert_eq!(log(&lua), "heartbeat,removed,heartbeat");
}

#[test]
fn a_frame_waits_behind_a_bounded_number_of_receipts() {
    // A client receiving faster than its scripts drain still reaches its
    // Heartbeat: after 16 receipts the frame's callbacks keep their place.
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        workspace.ChildAdded:Connect(function() table.insert(log, "added") end)
    "#).exec().unwrap();
    frame(&lua, &ctx, &sched, Duration::ZERO);
    let mut moved = 0;
    for n in 0..20u64 {
        let mark = scheduler::enqueue_mark(&lua);
        world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":5 + n,"actions":[
            {"kind":"create","sequence":5 + n,"node":{"id":format!("f{n}"),"class_name":"Folder",
             "name":"F","parent":"ws","properties":{},"server_owned":true}}
        ]}), None).unwrap();
        moved += frame_phases::receipt_before_unstarted_frame_callbacks(&lua, &sched, mark);
    }
    assert_eq!(moved, 16);
    frame(&lua, &ctx, &sched, Duration::from_millis(100));
    let log = log(&lua);
    let heartbeat = log.split(',').position(|entry| entry == "heartbeat").unwrap();
    assert_eq!(heartbeat, 16, "{log}");
}
