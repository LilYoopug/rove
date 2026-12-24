//! BindableEvent after Destroy, as a real 0.751 client has it (read 24 Dec
//! 2026 in Work at a Pizza Place): Fire still works and raises nothing.
//! Destroy disconnected the handlers it had; one connected afterwards runs.

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[test]
fn a_destroyed_bindable_event_still_fires() {
    let snapshot = json!({
        "version": 1, "sequence": 1, "services": {"Workspace": "ws"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local event = Instance.new("BindableEvent")
        before, after = 0, 0
        event.Event:Connect(function() before += 1 end)
        event:Destroy()
        assert(event:Fire(1) == nil)
        event.Event:Connect(function(value) after += value end)
        event:Fire(5)
    "#).exec().unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load(r#"assert(before == 0, "Destroy disconnects earlier handlers"); assert(after == 5, tostring(after))"#)
        .exec().unwrap();
}
