use super::tests::{pump_frames, setup_world};
use super::*;
use crate::rust_host::scheduler;

const HZ: f64 = DEFAULT_STEP_HZ;
const STEP: f64 = 1. / HZ;

#[test]
fn automatic_dt_without_a_budget_or_a_measured_cost_is_the_capped_frame() {
    assert_eq!(automatic_dt(0.1, None, None, HZ), 0.1);
    assert_eq!(automatic_dt(2.0, None, Some(50.), HZ), MAX_AUTO_DT);
    assert_eq!(automatic_dt(2.0, Some(0.05), None, HZ), MAX_AUTO_DT);
    // A cost that cannot be measured leaves the frame alone.
    for cost in [0., -1., f64::NAN, f64::INFINITY] {
        assert_eq!(automatic_dt(0.2, Some(0.05), Some(cost), HZ), 0.2);
    }
}

#[test]
fn automatic_dt_fits_whole_solver_steps_in_the_budget_and_always_keeps_one() {
    // 0.1 s of wall time per simulated second: 50 ms fits 30 steps, more
    // than a quarter second needs (15), so the cap still applies.
    assert_eq!(automatic_dt(1.0, Some(0.05), Some(0.1), HZ), MAX_AUTO_DT);
    // 2 s per simulated second: 50 ms fits 1.5 steps, so one step.
    assert_eq!(automatic_dt(1.0, Some(0.05), Some(2.0), HZ), STEP);
    // 0.6 s per simulated second: 5 whole steps.
    assert!((automatic_dt(1.0, Some(0.05), Some(0.6), HZ) - 5. * STEP).abs() < 1e-12);
    // However slow, the simulation still advances one step per frame.
    assert_eq!(automatic_dt(1.0, Some(0.05), Some(1e6), HZ), STEP);
    // A short frame is never lengthened.
    assert_eq!(automatic_dt(0.004, Some(0.05), Some(1e6), HZ), 0.004);
    assert_eq!(automatic_dt(0.03, Some(0.05), Some(0.01), HZ), 0.03);
    // Under the Fixed method the solver's step is 1/240 s, and so is the floor.
    assert_eq!(automatic_dt(1.0, Some(0.05), Some(1e6), 240.), 1. / 240.);
    assert!((automatic_dt(1.0, Some(0.05), Some(2.0), 240.) - 6. / 240.).abs() < 1e-12);
}

#[test]
fn measured_cost_rises_at_once_and_falls_by_halves() {
    assert_eq!(next_auto_cost(None, 0.2, 0.1), Some(2.0));
    assert_eq!(next_auto_cost(Some(1.0), 0.4, 0.1), Some(4.0));
    assert_eq!(next_auto_cost(Some(4.0), 0.0, 0.1), Some(2.0));
    // Nothing simulated or an unusable reading keeps the estimate.
    assert_eq!(next_auto_cost(Some(3.0), 0.2, 0.0), Some(3.0));
    assert_eq!(next_auto_cost(Some(3.0), f64::NAN, 0.1), Some(3.0));
    assert_eq!(next_auto_cost(None, -1.0, 0.1), None);
}

#[test]
fn a_run_is_charged_to_the_whole_solver_steps_it_took() {
    // 17 ms is two 60 Hz steps, a short frame still one, a float 1/60 one.
    assert_eq!(stepped_span(0.017, HZ), 2. * STEP);
    assert_eq!(stepped_span(0.004, HZ), STEP);
    assert_eq!(stepped_span(STEP, HZ), STEP);
    assert_eq!(stepped_span((1.0_f32 / 60.) as f64, HZ), STEP);
    assert_eq!(stepped_span(0.005, 240.), 2. / 240.);
    // Two 9 ms steps for a 17 ms frame: 0.54 s per simulated second, so a
    // following long frame gets the 5 steps that fit in 50 ms. Charged to
    // the 17 ms instead (1.06 s per second), it would get only 2.
    let cost = next_auto_cost(None, 0.018, stepped_span(0.017, HZ));
    assert!((automatic_dt(1.0, Some(0.05), cost, HZ) - 5. * STEP).abs() < 1e-12, "{cost:?}");
    let charged_to_elapsed = next_auto_cost(None, 0.018, 0.017);
    assert!((automatic_dt(1.0, Some(0.05), charged_to_elapsed, HZ) - 2. * STEP).abs() < 1e-12);
}

fn falling_world() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let (lua, ctx, sched) = setup_world(vec![json!({
        "id":"box","class_name":"Part","name":"Box","parent":"ws",
        "properties":{
            "Anchored":false,"CanCollide":true,"Size":{"$vector3":[2.0,2.0,2.0]},
            "Position":{"$vector3":[0.0,200.0,0.0]},
            "CFrame":{"$cframe":{"position":[0.0,200.0,0.0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "AssemblyLinearVelocity":{"$vector3":[0.0,0.0,0.0]},
            "AssemblyAngularVelocity":{"$vector3":[0.0,0.0,0.0]}
        }
    })]);
    lua.load("setphysicsenabled(true)").exec().unwrap();
    pump_frames(&lua, &ctx, &sched, 1, STEP);
    (lua, ctx, sched)
}

fn simulated_time(lua: &Lua) -> f64 {
    lua.app_data_ref::<LocalPhysicsRef>().unwrap().0.borrow().workspace_time
}

fn auto_cost(lua: &Lua) -> Option<f64> {
    lua.app_data_ref::<LocalPhysicsRef>().unwrap().0.borrow().auto_cost
}

fn force_cost(lua: &Lua, cost: f64) {
    lua.app_data_ref::<LocalPhysicsRef>().unwrap().0.borrow_mut().auto_cost = Some(cost);
}

#[test]
fn automatic_runs_measure_their_cost_and_manual_steps_leave_it() {
    let (lua, ctx, sched) = falling_world();
    pump_frames(&lua, &ctx, &sched, 1, STEP);
    let cost = auto_cost(&lua);
    assert!(cost.is_some_and(|c| c.is_finite() && c >= 0.), "{cost:?}");
    // StepPhysics is a script's own clock, not the frame's.
    force_cost(&lua, 123.);
    lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
    assert_eq!(auto_cost(&lua), Some(123.));
}

#[test]
fn an_unbudgeted_long_frame_simulates_up_to_the_cap() {
    let (lua, ctx, sched) = falling_world();
    force_cost(&lua, 1e3);
    let before = simulated_time(&lua);
    pump_frames(&lua, &ctx, &sched, 1, 1.0);
    assert!((simulated_time(&lua) - before - MAX_AUTO_DT).abs() < 1e-9);
    let throttle: i64 = lua.load("return workspace:GetPhysicsThrottling()").eval().unwrap();
    assert_eq!(throttle, 25);
}

#[test]
fn a_budgeted_long_frame_simulates_what_fits_and_reports_the_throttle() {
    let (lua, ctx, sched) = falling_world();
    set_frame_budget(&lua, Some(std::time::Duration::from_millis(50)));
    // Each simulated second took far longer than the budget: one step.
    force_cost(&lua, 1e3);
    let (before, y0) = (simulated_time(&lua), lua.load("return workspace.Box.Position.Y").eval::<f64>().unwrap());
    pump_frames(&lua, &ctx, &sched, 1, 0.25);
    assert!((simulated_time(&lua) - before - STEP).abs() < 1e-9);
    let throttle: i64 = lua.load("return workspace:GetPhysicsThrottling()").eval().unwrap();
    assert_eq!(throttle, 7, "1/60 s of a 0.25 s frame");
    // The part still moved: the simulation slows down, it does not stop.
    let y1: f64 = lua.load("return workspace.Box.Position.Y").eval().unwrap();
    assert!(y1 < y0, "{y1} vs {y0}");
    // The run measured its own cost again; a cheap scene simulates the
    // whole frame once the estimate allows it.
    force_cost(&lua, 1e-3);
    let before = simulated_time(&lua);
    pump_frames(&lua, &ctx, &sched, 1, 0.25);
    assert!((simulated_time(&lua) - before - 0.25).abs() < 1e-9);
    // Removing the budget restores unthrottled frames.
    set_frame_budget(&lua, None);
    force_cost(&lua, 1e3);
    let before = simulated_time(&lua);
    pump_frames(&lua, &ctx, &sched, 1, 0.25);
    assert!((simulated_time(&lua) - before - 0.25).abs() < 1e-9);
}

#[test]
fn a_fixed_rate_place_is_throttled_to_one_of_its_own_solver_steps() {
    let (lua, ctx, sched) = falling_world();
    world::set_engine_property(&ctx, "ws", "PhysicsSteppingMethod",
        json!({"$enum":{"type":"PhysicsSteppingMethod","value":1}}), None).unwrap();
    set_frame_budget(&lua, Some(std::time::Duration::from_millis(50)));
    force_cost(&lua, 1e3);
    let before = simulated_time(&lua);
    pump_frames(&lua, &ctx, &sched, 1, 0.25);
    assert!((simulated_time(&lua) - before - 1. / 240.).abs() < 1e-9);
}
