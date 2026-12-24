//! Constraint:GetDebugAppliedForce and GetDebugAppliedTorque on a client.

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn run(source: &str) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "services": {"Workspace": "ws"},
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
    lua.load(source).exec().unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

const HELPERS: &str = r#"
    local function check(name, got, want)
        assert(got == want, name .. ": got " .. got .. ", want " .. want)
    end
"#;

/// Real 0.751 client (23 Dec 2026): Constraint:GetDebugAppliedForce and
/// GetDebugAppliedTorque check their argument and then always fail.
#[test]
fn a_client_refuses_debug_load_queries() {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            super::frame_phases::local_physics::REFUSE_LOAD_QUERIES.with(|c| c.set(false));
        }
    }
    let _restore = Restore;
    super::frame_phases::local_physics::REFUSE_LOAD_QUERIES.with(|c| c.set(true));
    run(&format!("{HELPERS}{}", r#"
        local function try(fn)
            local ok, e = pcall(fn)
            return ok and "OK" or tostring(e)
        end
        local refused = "Querying applied forces is not currently supported."
        local p = Instance.new("Part")
        p.Anchored = true
        p.Parent = workspace
        local q = Instance.new("Part")
        q.Parent = workspace
        local rope = Instance.new("RopeConstraint")
        rope.Attachment0, rope.Attachment1 = Instance.new("Attachment", p), Instance.new("Attachment", q)
        rope.Parent = workspace
        check("force 0", try(function() return rope:GetDebugAppliedForce(0) end), refused)
        check("force 1", try(function() return rope:GetDebugAppliedForce(1) end), refused)
        check("torque", try(function() return rope:GetDebugAppliedTorque(0) end), refused)
        check("index 5", try(function() return rope:GetDebugAppliedForce(5) end), refused)
        check("no argument", try(function() return rope:GetDebugAppliedForce() end), "Argument 1 missing or nil")
        check("string", try(function() return rope:GetDebugAppliedForce("x") end), "Unable to cast string to int")
        check("vector force", try(function() return Instance.new("VectorForce"):GetDebugAppliedForce(0) end), refused)
        check("align", try(function() return Instance.new("AlignPosition"):GetDebugAppliedTorque(0) end), refused)
        local spring = Instance.new("SpringConstraint")
        spring:Destroy()
        check("destroyed", try(function() return spring:GetDebugAppliedForce(0) end), refused)
    "#));
}
