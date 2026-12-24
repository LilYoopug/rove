//! An Actor hears a received batch's property events as the root VM does: a
//! silent physics observation moves the comparison state without an event, so
//! an explicit write of the same pose in the same batch changes nothing, in
//! the Actor as in the root.
use super::*;

fn frame(x: f64) -> Json {
    json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}})
}

fn velocity(x: f64) -> Json {
    json!({"$vector3":[x,0,0]})
}

/// A physics report of the pose and velocity, then an explicit write of
/// `explicit`, received in one batch starting at `sequence`.
fn batch(sequence: u64, physics: f64, explicit: f64) -> Json {
    json!({"version":1,"delta":true,"sequence":sequence + 1,"actions":[
        {"kind":"set","sequence":sequence,"id":"part",
         "fields":{"CFrame":frame(physics),"AssemblyLinearVelocity":velocity(physics)},
         "_physics_fields":["CFrame","AssemblyLinearVelocity"]},
        {"kind":"set","sequence":sequence + 1,"id":"part",
         "fields":{"CFrame":frame(explicit),"AssemblyLinearVelocity":velocity(explicit)}}
    ]})
}

const LISTEN: &str = r#"
    local p = workspace.Part
    counts = {changed = 0, position = 0, velocity = 0}
    p.Changed:Connect(function() counts.changed += 1 end)
    p:GetPropertyChangedSignal("Position"):Connect(function() counts.position += 1 end)
    p:GetPropertyChangedSignal("AssemblyLinearVelocity"):Connect(function() counts.velocity += 1 end)
    function sample()
        return p.Position.X, p.AssemblyLinearVelocity.X, counts.position, counts.velocity, counts.changed
    end
"#;

fn receive(lua: &Lua, root: &WorldRef, alua: &Lua, actor: &WorldRef, delta: &Json) {
    world::apply_delta_with_lua(lua, root, delta, None).unwrap();
    let journal = delta["actions"].as_array().unwrap().clone();
    world::sync_actor_fork_with_lua(alua, actor, root, &journal).unwrap();
    for vm in [lua, alua] {
        let queue = vm.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let step = scheduler::step(vm, &queue, Instant::now(), Duration::from_secs(1));
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    }
}

fn sample(vm: &Lua) -> (f64, f64, i64, i64, i64) {
    vm.load("return sample()").eval().unwrap()
}

#[test]
fn an_equal_explicit_write_after_silent_physics_fires_nothing_in_an_actor() {
    let (lua, root, alua, actor) = setup_worlds();
    world::sync_actor_fork_with_lua(&alua, &actor, &root, &[]).unwrap();
    for vm in [&lua, &alua] {
        vm.load(LISTEN).exec().unwrap();
    }
    receive(&lua, &root, &alua, &actor, &batch(1, 10., 10.));
    let root_view = sample(&lua);
    assert_eq!(root_view, (10., 10., 0, 0, 0));
    assert_eq!(sample(&alua), root_view, "the Actor replayed the silent move");
}

#[test]
fn an_explicit_write_that_differs_from_silent_physics_fires_once_in_an_actor() {
    let (lua, root, alua, actor) = setup_worlds();
    world::sync_actor_fork_with_lua(&alua, &actor, &root, &[]).unwrap();
    receive(&lua, &root, &alua, &actor, &batch(1, 10., 10.));
    for vm in [&lua, &alua] {
        vm.load(LISTEN).exec().unwrap();
    }
    // Physics moves the part to 20 without an event; the explicit write back to
    // 10 is then a change, although it ends where the batch started.
    receive(&lua, &root, &alua, &actor, &batch(3, 20., 10.));
    let root_view = sample(&lua);
    assert_eq!((root_view.0, root_view.1, root_view.2, root_view.3), (10., 10., 1, 1));
    assert!(root_view.4 >= 2, "{root_view:?}");
    assert_eq!(sample(&alua), root_view);
}
