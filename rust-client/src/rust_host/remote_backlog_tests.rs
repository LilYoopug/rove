//! One RemoteEvent backlog for the whole session (0.751 keeps the delayed
//! queue on the RemoteEvent, sub_1040F2E98): an Actor VM that does not listen
//! holds no copy of what the root VM received, and whichever VM connects first
//! takes the backlog once.
use super::*;
use crate::rust_host::{scheduler, shared_tables::SharedTableRegistry, world};
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn setup() -> (Lua, WorldRef, SharedTableRegistry) {
    let snapshot = json!({
        "version":1,"sequence":1,
        "services":{"Workspace":"workspace","RunService":"run"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{}},
            {"id":"worker","class_name":"Actor","name":"worker","parent":"workspace","properties":{}},
            {"id":"worker2","class_name":"Actor","name":"worker2","parent":"workspace","properties":{}},
            {"id":"event","class_name":"RemoteEvent","name":"E","parent":"workspace","properties":{},"server_owned":true}
        ]
    });
    let world = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();
    let pool = lua.app_data_ref::<SharedTableRegistry>().unwrap().clone();
    super::actors::install(&lua, &world, pool.clone()).unwrap();
    for actor in ["worker", "worker2"] {
        actors::ensure_actor(&lua, &world, &pool, actor).unwrap();
    }
    (lua, world, pool)
}

fn step_root(lua: &Lua) {
    let scheduler = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let stepped = scheduler::step(lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
}

fn in_actor<R>(lua: &Lua, actor: &str, run: impl FnOnce(&Lua) -> mlua::Result<R>) -> R {
    actors::with_actor(lua, actor, |lua, _, _| run(lua)).unwrap().unwrap()
}

fn step_actor(lua: &Lua, actor: &str) {
    actors::with_actor(lua, actor, |lua, _, scheduler| {
        let stepped = scheduler::step(lua, scheduler, Instant::now(), Duration::from_millis(50));
        assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
        Ok(())
    })
    .unwrap()
    .unwrap();
}

/// The session's order: the root VM takes a received batch, the Actor VMs get
/// the same events after their next step.
fn receive(lua: &Lua, world: &WorldRef, router: &mut ActorIoRouter, first: u64, count: u64) {
    let actions = (first..first + count)
        .map(|sequence| json!({"sequence":sequence,"kind":"event","id":"event","name":"OnClientEvent",
            "arguments":[sequence, {"UserId": 1234567, "Score": 0.1 + sequence as f64, "MessageText": "x".repeat(40)}]}))
        .collect::<Vec<_>>();
    let last = first + count - 1;
    let delta = json!({"version":1,"delta":true,"sequence":last,"actions":actions});
    router.queue_delta_events(&delta, first - 1).unwrap();
    remotes::process_delta_events(lua, world, &delta, first - 1).unwrap();
}

fn deliver_to_actors(lua: &Lua, world: &WorldRef, router: &mut ActorIoRouter) {
    let mut status = json!([
        {"actor_id":"worker","world_effects":{"remote_server_events":[],"remote_server_calls":[]}},
        {"actor_id":"worker2","world_effects":{"remote_server_events":[],"remote_server_calls":[]}}
    ]);
    router.collect_after_step(lua, world, &mut status, &json!([]), &[]).unwrap();
}

fn listen(lua: &Lua) {
    lua.load("got = {}; workspace.E.OnClientEvent:Connect(function(n, data) got[#got + 1] = n; last = data end)")
        .exec()
        .unwrap();
}

fn received(lua: &Lua) -> Vec<u64> {
    lua.globals().get::<Option<Vec<u64>>>("got").unwrap().unwrap_or_default()
}

#[test]
fn actor_vms_that_do_not_listen_hold_no_copy_of_root_events() {
    // PS99: the main VM listens, nine Actor VMs do not; each Actor used to keep
    // up to 256 JSON copies per remote and log 'queue exhausted'.
    let (lua, world, _) = setup();
    listen(&lua);
    let mut router = ActorIoRouter::default();
    for batch in 0..20 {
        receive(&lua, &world, &mut router, 2 + batch * 50, 50);
        deliver_to_actors(&lua, &world, &mut router);
        step_root(&lua);
    }
    assert_eq!(received(&lua).len(), 1000);
    assert_eq!(remotes::held_client_events(&lua), 0);
    for actor in ["worker", "worker2"] {
        assert_eq!(in_actor(&lua, actor, |lua| Ok(remotes::held_client_events(lua))), 0);
    }
}

#[test]
fn nobody_listening_keeps_one_backlog_that_the_first_connecting_actor_takes_once() {
    let (lua, world, _) = setup();
    let mut router = ActorIoRouter::default();
    receive(&lua, &world, &mut router, 2, 10);
    // One backlog for the session, seen from every VM.
    assert_eq!(remotes::held_client_events(&lua), 10);
    assert_eq!(in_actor(&lua, "worker", |lua| Ok(remotes::held_client_events(lua))), 10);
    // The Actor connects before it got its own late copy of these events.
    in_actor(&lua, "worker", |lua| {
        listen(lua);
        Ok(())
    });
    assert_eq!(remotes::held_client_events(&lua), 0);
    step_actor(&lua, "worker");
    deliver_to_actors(&lua, &world, &mut router);
    step_actor(&lua, "worker");
    assert_eq!(in_actor(&lua, "worker", |lua| Ok(received(lua))), (2..12).collect::<Vec<_>>());
    // Exact values after the compact (JSON text) hold.
    let score: f64 = in_actor(&lua, "worker", |lua| lua.load("return last.Score").eval());
    assert_eq!(score, 0.1 + 11.0);
    // Later listeners elsewhere get no backlog: it was taken.
    listen(&lua);
    in_actor(&lua, "worker2", |lua| {
        listen(lua);
        Ok(())
    });
    step_root(&lua);
    step_actor(&lua, "worker2");
    assert!(received(&lua).is_empty());
    assert!(in_actor(&lua, "worker2", |lua| Ok(received(lua))).is_empty());
    // New events reach every listener once.
    receive(&lua, &world, &mut router, 12, 2);
    deliver_to_actors(&lua, &world, &mut router);
    step_root(&lua);
    step_actor(&lua, "worker");
    step_actor(&lua, "worker2");
    assert_eq!(received(&lua), vec![12, 13]);
    assert_eq!(in_actor(&lua, "worker", |lua| Ok(received(lua))), (2..14).collect::<Vec<_>>());
    assert_eq!(in_actor(&lua, "worker2", |lua| Ok(received(lua))), vec![12, 13]);
}

#[test]
fn an_actor_connection_means_no_queue_for_a_root_that_connects_later() {
    let (lua, world, _) = setup();
    in_actor(&lua, "worker", |lua| {
        listen(lua);
        Ok(())
    });
    let mut router = ActorIoRouter::default();
    receive(&lua, &world, &mut router, 2, 5);
    assert_eq!(remotes::held_client_events(&lua), 0);
    deliver_to_actors(&lua, &world, &mut router);
    step_actor(&lua, "worker");
    assert_eq!(in_actor(&lua, "worker", |lua| Ok(received(lua))), (2..7).collect::<Vec<_>>());
    listen(&lua);
    step_root(&lua);
    assert!(received(&lua).is_empty());
}

#[test]
fn the_backlog_stays_bounded_and_goes_with_its_remote() {
    let (lua, world, _) = setup();
    let mut router = ActorIoRouter::default();
    for batch in 0..10 {
        receive(&lua, &world, &mut router, 2 + batch * 100, 100);
        deliver_to_actors(&lua, &world, &mut router);
    }
    // 0.751's RemoteEventDelayedQueueLimit, once for the session (not per VM).
    assert_eq!(remotes::held_client_events(&lua), 256);
    // A replicated removal only unparents (0.751, see World::apply_delta): a
    // script still holding the RemoteEvent can connect and take the backlog.
    world.borrow_mut().apply_delta(
        &json!({"version":1,"delta":true,"sequence":2000,"actions":[{"sequence":2000,"kind":"remove","id":"event"}]}),
        None,
    ).unwrap();
    remotes::cleanup_destroyed_instances(&lua, &world).unwrap();
    assert_eq!(remotes::held_client_events(&lua), 256);
    // Destroyed (or forgotten once nothing can reach it): the backlog goes too.
    world.borrow_mut().apply_delta(
        &json!({"version":1,"delta":true,"sequence":2001,"actions":[{"sequence":2001,"kind":"destroy","id":"event"}]}),
        None,
    ).unwrap();
    remotes::cleanup_destroyed_instances(&lua, &world).unwrap();
    assert_eq!(remotes::held_client_events(&lua), 0);
}
