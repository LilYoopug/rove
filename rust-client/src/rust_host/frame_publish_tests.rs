//! A frame's figures (FrameTime, HeartbeatTime, the render counts) become the
//! last frame's once its callbacks have finished. A real client runs a frame's
//! callbacks to the end before it finishes the frame, so one run of a callback
//! never sees them change; VM preemption here can carry a callback past the end
//! of the frame step, and the frame stays open until it finishes.
use super::*;
use crate::rust_host::world::World;
use serde_json::json;

fn setup() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","RunService":"run","Stats":"stats"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{},"server_owned":true},
        {"id":"stats","class_name":"Stats","name":"Stats","parent":"game","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

fn triangles(lua: &Lua) -> i64 {
    lua.load("return game:GetService('Stats').SceneTriangleCount").eval().unwrap()
}

/// Runs frames of `budget` until the script sets `result`; returns how many
/// times VM preemption cut a run.
fn frames_until_result(lua: &Lua, ctx: &world::WorldRef, sched: &scheduler::SchedulerRef, budget: Duration) -> usize {
    let mut preempted = 0;
    for _ in 0..400 {
        let report = step(lua, ctx, sched, Instant::now(), 1. / 60., budget).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        preempted += report.preempted;
        if lua.globals().get::<Value>("result").unwrap() != Value::Nil {
            return preempted;
        }
    }
    panic!("the script did not finish");
}

const HEARTBEAT_READS: &str = r#"
    local stats = game:GetService("Stats")
    game:GetService("RunService").Heartbeat:Wait()
    local function figures()
        return stats.SceneTriangleCount .. " " .. stats.HeartbeatTime
    end
    local before = figures()
    for i = 1, PARTS do Instance.new("Part", workspace) end
    local started = os.clock()
    while os.clock() - started < SPIN do end
    result = before .. " / " .. figures()
"#;

fn run_heartbeat_reads(parts: u32, spin: f64, budget: Duration) -> (String, usize, i64, Lua) {
    let (lua, ctx, sched) = setup();
    step(&lua, &ctx, &sched, Instant::now(), 1. / 60., Duration::from_millis(20)).unwrap();
    let drawn = triangles(&lua);
    lua.globals().set("PARTS", parts).unwrap();
    lua.globals().set("SPIN", spin).unwrap();
    let f = lua.load(HEARTBEAT_READS).into_function().unwrap();
    scheduler::enqueue_with_policy(&lua, f, MultiValue::new(), scheduler::TaskPolicy::default()).unwrap();
    let preempted = frames_until_result(&lua, &ctx, &sched, budget);
    let result: String = lua.globals().get("result").unwrap();
    // The frame the callback ran in is over at the next frame.
    step(&lua, &ctx, &sched, Instant::now(), 1. / 60., Duration::from_millis(20)).unwrap();
    assert!(triangles(&lua) > drawn, "the next frame draws the new parts");
    (result, preempted, drawn, lua)
}

#[test]
fn a_preempted_callback_reads_one_frames_figures() {
    let (result, preempted, _, _lua) = run_heartbeat_reads(300, 0.03, Duration::from_millis(4));
    assert!(preempted > 0, "the callback outran its frame step");
    let (before, after) = result.split_once(" / ").unwrap();
    assert_eq!(before, after, "figures changed within one run of a callback");
}

#[test]
fn a_callback_that_finishes_in_its_frame_reads_one_frames_figures() {
    let (result, _, drawn, _lua) = run_heartbeat_reads(3, 0.0, Duration::from_millis(20));
    let (before, after) = result.split_once(" / ").unwrap();
    assert_eq!(before, after);
    assert!(before.starts_with(&format!("{drawn} ")), "{before} reads the frame drawn before it");
}
