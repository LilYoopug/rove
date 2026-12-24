//! `Listeners` answers per instance what `observed_ids` lists for a world:
//! live script, engine and waiting connections count; disconnected, native,
//! cancelled waiters and other worlds' connections do not.
use super::*;
use crate::rust_host::{errors, scheduler::{self, Scheduler}, world::World};
use serde_json::json;

fn world() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":0,"nodes":[]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

const NAMES: [&str; 4] = ["ChildAdded", "AncestryChanged", "Destroying", "DescendantAdded"];

fn agree(lua: &Lua, ctx: &WorldRef, ids: &[&str]) {
    let listeners = listeners(lua, ctx);
    for name in NAMES {
        let listed = observed_ids(lua, ctx, &[name]).remove(name).unwrap_or_default();
        for id in ids {
            assert_eq!(listeners.listens(name, id), listed.contains(*id), "{name} {id}");
        }
        assert_eq!(*listeners.every(name), listed, "{name}");
        assert!(listeners.bound(name) >= listed.len(), "{name}");
        assert_eq!(listeners.none(&[name]), listed.is_empty(), "{name}");
    }
    let all = observed_ids(lua, ctx, &NAMES);
    assert_eq!(listeners.none(&NAMES), all.is_empty());
}

#[test]
fn listeners_answer_like_the_full_listing() -> mlua::Result<()> {
    let lua = Lua::new();
    let (here, there) = (world(), world());
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    errors::install(&lua)?;
    install(&lua, &here)?;
    let ids = ["a", "b", "c", "d", "e", "f", "g", "missing"];
    agree(&lua, &here, &ids);
    let globals = lua.globals();
    globals.set("a", signal(&lua, &here, "a", "AncestryChanged")?)?;
    globals.set("b", signal(&lua, &here, "b", "AncestryChanged")?)?;
    globals.set("d", signal(&lua, &here, "d", "ChildAdded")?)?;
    globals.set("e", signal(&lua, &here, "e", "ChildAdded")?)?;
    globals.set("f", signal(&lua, &there, "f", "AncestryChanged")?)?;
    globals.set("g", signal(&lua, &here, "g", "DescendantAdded")?)?;
    lua.load(r#"
        a:Connect(function() end)
        b:Connect(function() end):Disconnect()
        waiting = task.spawn(function() d:Wait() end)
        cancelled = task.spawn(function() e:Wait() end)
        task.cancel(cancelled)
        f:Connect(function() end)
        g:Once(function() end)
    "#).exec()?;
    connect_native(&lua, &here, "c", "Destroying", "engine")?;
    let callback = lua.create_function(|_, ()| Ok(()))?;
    connect_owned(&lua, &here, "g", "Destroying", callback, "engine", false)?;
    agree(&lua, &here, &ids);
    agree(&lua, &there, &ids);
    assert!(listeners(&lua, &here).listens("AncestryChanged", "a"));
    assert!(!listeners(&lua, &here).listens("AncestryChanged", "b"));
    assert!(listeners(&lua, &here).listens("ChildAdded", "d"));
    assert!(!listeners(&lua, &here).listens("ChildAdded", "e"));
    assert!(!listeners(&lua, &here).listens("AncestryChanged", "f"));
    assert!(listeners(&lua, &there).listens("AncestryChanged", "f"));
    // Many keys of one name: the listing switches to one pass over the hub.
    for i in 0..300 {
        let callback = lua.create_function(|_, ()| Ok(()))?;
        connect_owned(&lua, &here, &format!("n{i}"), "AncestryChanged", callback, "bulk", false)?;
    }
    disconnect_owned(&lua, &here, "n7", "AncestryChanged", "bulk")?;
    let many: Vec<String> = (0..300).map(|i| format!("n{i}")).collect();
    let mut all_ids: Vec<&str> = many.iter().map(String::as_str).collect();
    all_ids.extend(ids);
    agree(&lua, &here, &all_ids);
    lua.load("task.cancel(waiting)").exec()?;
    agree(&lua, &here, &all_ids);
    Ok(())
}
