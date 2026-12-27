//! Handlers of a received removal see the removed subtree as it was when it
//! left the DataModel (descendants still under their parents), as a real
//! 0.751 client runs them inside the root's unparenting. Jailbreak's
//! InventoryItem binder reads `item.Parent.Parent` of a tagged item in a
//! leaving Player from CollectionService's removed signal.
use super::{
    removal_view,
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

/// A server with `Workspace.SignalBehavior` Default (Immediate on 0.751).
fn runtime() -> (Lua, WorldRef, SchedulerRef) {
    runtime_with(0)
}

fn runtime_with(signal_behavior: i64) -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":3,
        "services":{"Players":"players","CollectionService":"cs","Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":signal_behavior}}}},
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
    (lua, ctx, sched)
}

fn pump(lua: &Lua, sched: &SchedulerRef) {
    scheduler::step(lua, sched, Instant::now(), Duration::from_millis(100));
}

fn remove_player(lua: &Lua, ctx: &WorldRef) {
    world::apply_delta_with_lua(lua, ctx, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"remove","sequence":5,"id":"other"}
    ]}), None).unwrap();
}

fn text(lua: &Lua, chunk: &str) -> String {
    lua.load(chunk).eval::<String>().unwrap()
}

#[test]
fn tag_removed_handler_sees_descendants_under_their_parents() {
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        local cs = game:GetService("CollectionService")
        log = {}
        cs:GetInstanceRemovedSignal("InventoryItem"):Connect(function(item)
            local folder = item.Parent
            local owner = folder and folder.Parent
            table.insert(log, "first:" .. tostring(folder and folder.Name) .. "/" .. tostring(owner and owner.Name)
                .. "/" .. tostring(owner and owner.Parent))
            -- A coroutine the handler runs is still inside the removal.
            coroutine.wrap(function()
                table.insert(log, "nested:" .. tostring(item.Parent and item.Parent.Name))
            end)()
            task.wait()
            table.insert(log, "later:" .. tostring(item.Parent))
        end)
        game.DescendantRemoving:Connect(function(d)
            if d.Name == "Pistol" then
                table.insert(log, "removing:" .. tostring(d.Parent and d.Parent.Name))
            end
        end)
    "#).exec().unwrap();
    remove_player(&lua, &ctx);
    assert_eq!(removal_view::scope_count(&lua), 1);
    // Outside the handlers the committed world shows: the subtree is gone.
    assert_eq!(text(&lua, "return tostring(game:GetService('Players'):FindFirstChild('Other'))"), "nil");
    pump(&lua, &sched);
    pump(&lua, &sched);
    let log = text(&lua, "return table.concat(log, ',')");
    // The leaving Player itself is still under Players for this handler.
    assert!(log.contains("first:Folder/Other/Players"), "{log}");
    assert!(log.contains("nested:Folder"), "{log}");
    assert!(log.contains("removing:Folder"), "{log}");
    // Only the Player was unparented: the rest stays under it for good.
    assert!(log.contains("later:Folder"), "{log}");
    // Every handler has yielded or finished: nothing is kept.
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":6,"actions":[]}), None).unwrap();
    assert_eq!(removal_view::scope_count(&lua), 0);
}

#[test]
fn other_threads_see_the_removed_root_unparented() {
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        gun = game:GetService("Players").Other.Folder.Pistol
        game:GetService("CollectionService"):GetInstanceRemovedSignal("InventoryItem"):Connect(function() end)
        seen = "unset"
        task.defer(function() seen = tostring(gun.Parent) .. "/" .. tostring(gun.Parent.Parent.Parent) end)
    "#).exec().unwrap();
    remove_player(&lua, &ctx);
    // The main chunk is not a handler of the removal: the Player is out of
    // the DataModel, and what was under it still is under it.
    assert_eq!(text(&lua, "return tostring(gun.Parent) .. '/' .. tostring(gun.Parent.Parent.Parent)"), "Folder/nil");
    pump(&lua, &sched);
    assert_eq!(text(&lua, "return seen"), "Folder/nil");
}

#[test]
fn removal_without_handlers_keeps_nothing() {
    let (lua, ctx, sched) = runtime();
    lua.load("gun = game:GetService('Players').Other.Folder.Pistol").exec().unwrap();
    remove_player(&lua, &ctx);
    assert_eq!(removal_view::scope_count(&lua), 0);
    pump(&lua, &sched);
    assert_eq!(text(&lua, "return tostring(gun.Parent) .. '/' .. tostring(gun.Parent.Parent.Parent)"), "Folder/nil");
    assert!(ctx.borrow().received_removal_parents.is_empty());
}

#[test]
fn removed_root_keeps_its_parent_only_before_it_is_unparented() {
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        local cs = game:GetService("CollectionService")
        local gun = game:GetService("Players").Other.Folder.Pistol
        local folder = gun.Parent
        log = {}
        local function note(event, item)
            local parent = item.Parent
            local owner = parent and parent.Parent
            table.insert(log, event .. ":" .. tostring(parent and parent.Name) .. "/" .. tostring(owner and owner.Name))
        end
        cs:GetInstanceRemovedSignal("InventoryItem"):Connect(function(item) note("tag", item) end)
        game.DescendantRemoving:Connect(function(d) if d == gun then note("removing", d) end end)
        folder.ChildRemoved:Connect(function(child) note("childremoved", child) end)
        gun.AncestryChanged:Connect(function(child) note("ancestry", child) end)
    "#).exec().unwrap();
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"destroy","sequence":5,"id":"gun"}
    ]}), None).unwrap();
    pump(&lua, &sched);
    let log = text(&lua, "return table.concat(log, ',')");
    assert!(log.contains("tag:Folder/Other"), "{log}");
    assert!(log.contains("removing:Folder/Other"), "{log}");
    assert!(log.contains("childremoved:nil/nil"), "{log}");
    assert!(!log.contains("ancestry:Folder"), "{log}");
    assert_eq!(text(&lua, "return tostring(game:GetService('Players').Other.Folder:FindFirstChild('Pistol'))"), "nil");
}

#[test]
fn ancestor_queries_agree_with_parent_inside_the_handler() {
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        log = {}
        game:GetService("CollectionService"):GetInstanceRemovedSignal("InventoryItem"):Connect(function(item)
            local players = game:GetService("Players")
            table.insert(log, "player:" .. tostring(item:FindFirstAncestorOfClass("Player")))
            table.insert(log, "named:" .. tostring(item:FindFirstAncestor("Folder")))
            table.insert(log, "isa:" .. tostring(item:FindFirstAncestorWhichIsA("Player")))
            table.insert(log, "desc:" .. tostring(item:IsDescendantOf(players)))
            table.insert(log, "anc:" .. tostring(players:IsAncestorOf(item)))
            table.insert(log, "full:" .. item:GetFullName())
            task.wait()
            table.insert(log, "later:" .. item:GetFullName() .. "/" .. tostring(item:IsDescendantOf(game))
                .. "/" .. tostring(item:FindFirstAncestorOfClass("Player")))
        end)
    "#).exec().unwrap();
    remove_player(&lua, &ctx);
    // Outside the handler nothing changes.
    assert_eq!(text(&lua, "return tostring(game:GetService('Players'):FindFirstChild('Other'))"), "nil");
    pump(&lua, &sched);
    pump(&lua, &sched);
    let log = text(&lua, "return table.concat(log, ',')");
    for expected in ["player:Other", "named:Folder", "isa:Other", "desc:true", "anc:true",
                     "full:Players.Other.Folder.Pistol", "later:Other.Folder.Pistol/false/Other"] {
        assert!(log.contains(expected), "{expected} missing from {log}");
    }
}

#[test]
fn deferred_signal_behavior_shows_the_committed_world() {
    // A Deferred server runs the handlers once the removal is done, on a
    // real client as well: the Player unparented, the rest under it.
    let (lua, ctx, sched) = runtime_with(2);
    lua.load(r#"
        seen = "unset"
        game:GetService("CollectionService"):GetInstanceRemovedSignal("InventoryItem"):Connect(function(item)
            seen = tostring(item.Parent) .. "/" .. item:GetFullName()
        end)
    "#).exec().unwrap();
    remove_player(&lua, &ctx);
    assert_eq!(removal_view::scope_count(&lua), 0);
    pump(&lua, &sched);
    assert_eq!(text(&lua, "return seen"), "Folder/Other.Folder.Pistol");
}
